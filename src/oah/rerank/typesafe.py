# TypeSafe Jev 어댑터 — 공개 API(POST /v1/systemone, Bearer 인증)의 요청 형식을 build/parse 함수에 가두고 urllib 로 시간 제한을 두고 보낸다.
"""TypeSafe Jev provider.

Follows the public API reference at docs.typesafe.ai (`api/system-one.md` and `api/errors.md`, read
2026-10-23): `POST https://api.typesafe.ai/v1/systemone` with `Authorization: Bearer <key>` and a
JSON body `{model, state, questions}`. Every request format lives in the `build_*` and `parse_*`
functions below, so an API change touches only them.

Data sent, and nothing else:
- re-rank: the task kind, the caller's query, and each candidate's name and description (cut to
  DESCRIPTION_LIMIT characters), with one yes/no (Noul) question per candidate in one request;
- difficulty advice: the four difficulty axes and the work text (`oah.rerank.Work`: the task's accepted Intent,
  or the user's request before one exists, then the Scope paths), cut to WORK_LIMIT characters in all, with one
  Choice question over the tiers. Never source code, diffs, file contents or stored values;
- model judgement: the stage, the tier, the four axes and the candidate (model, effort) pairs, with
  one Choice question over the candidates. No task text, code or paths;
- source and material judgement (`oah.rerank.judge`, off unless `[rerank.judgement] enabled = true`): slices of
  verified public snapshots, fixed labels and, only with `send_design_text = true`, design excerpts, with oah's
  closed rubric questions: a Choice plus a Noul on whether any option fits, or one Noul per label. Its reply is
  parsed strictly: a repeated key or a non-finite number fails the whole answer;
- Impact ordering (`oah.project_tools_jev.order_impact`): the re-rank request above, where each candidate is one
  weak row's repository-relative path and line, with its binding, layer and file kind as fixed words. The query
  and task kind are fixed labels. No row detail, queried target, file content or absolute path;
- connection check (`oah.project_tools_jev.run_test`): `build_probe_request`, one fixed sentence and one fixed
  yes/no question, the same bytes for every user, project and machine, sent to `OFFICIAL_URL` alone;
- wiki topics (`oah.project_tools_jev.wiki_classification`): approved, bounded pairs of document excerpts and
  proposed topics, with one Noul question per pair, sent to `OFFICIAL_URL` alone.

`destination(config, key_name)` names where a `[rerank]` table points, from its text alone: official, loopback,
custom or refused. The caller decides from that, before any key lookup, which credential may go there.

The key goes only into the Authorization header. Errors carry a short code, never response text.
"""
from __future__ import annotations

import http.client
import json
import math
import re
import socket
import ssl
import sys
import urllib.error
import urllib.parse
import urllib.request
from typing import Callable, Mapping, Sequence, TypeVar, cast

from oah.rerank.base import (BAD_REQUEST, BAD_RESPONSE, HTTP_ERROR_PREFIX, INSECURE_URL, INVALID_HEADER, NETWORK, JudgeReply,
                             OVERLOADED, RATE_LIMITED, TIMEOUT, TIERS, UNAUTHORIZED, Candidate, ProviderError,
                             _classify_failure, _raise_if_interrupted)
from oah.secrets import Secret

DEFAULT_URL = "https://api.typesafe.ai/v1/systemone"
DEFAULT_MODEL = "jev-latest"
DEFAULT_KEY_NAME = "TYPESAFE_API_KEY"
OFFICIAL_URL = DEFAULT_URL  # the one address a device key, or the shared key name, may reach
OFFICIAL, LOOPBACK, CUSTOM, REFUSED = "official", "loopback", "custom", "refused"
PROBE_QUESTION = "check"
PROBE_TIMEOUT = 10.0
TLS_TRUST = "tls-trust"
TLS_CERTIFICATE = "tls-certificate"
TLS_HANDSHAKE = "tls-handshake"
_MACOS_CA_FILE = "/etc/ssl/cert.pem"
DESCRIPTION_LIMIT = 200
WORK_LIMIT = 16_000  # characters, about 4,000 tokens, over the whole work text
RESPONSE_LIMIT = 4 * 1024 * 1024
PROBABILITY_SUM_TOLERANCE = 0.01
SCORE_TOLERANCE = 0.05
LOOPBACK_HOSTS = ("127.0.0.1", "::1", "localhost")
STATUS_CODES = {401: UNAUTHORIZED, 429: RATE_LIMITED, 529: OVERLOADED}

TIER_CRITERIA = {
    "low": "Routine and well specified: a small, low-risk change that a quick pass can finish.",
    "medium": "Ordinary work that needs care across a few files or some design judgement.",
    "high": "Hard work: several interacting parts, subtle correctness, or real risk if wrong.",
    "max": "The hardest work: critical risk, deep reasoning, or a change that is costly to undo.",
}

_T = TypeVar("_T")
_Failure = str | BaseException | None


def _outcome(action: Callable[..., tuple[_T | None, str | None]],
             *args, **kwargs) -> tuple[_T | None, _Failure]:
    """Finish sensitive work here; never return an exception or its traceback to the caller."""
    try:
        try:
            return action(*args, **kwargs)
        except BaseException as exc:
            return None, _classify_failure(exc)
    finally:
        del action, args, kwargs


def _finish(result: _T | None, code: _Failure) -> _T:
    """Raise only after sensitive helpers returned and their callers dropped every input."""
    try:
        if isinstance(code, BaseException):
            raise BaseException.with_traceback(code, None) from None
        if code is not None:
            raise ProviderError(code).with_traceback(None) from None
        return cast(_T, result)
    finally:
        del result, code


def build_rerank_request(model: str, kind: str, query: str, candidates: Sequence[Candidate]) -> dict:
    state = {
        "task_kind": kind,
        "query": query,
        "candidates": [{"name": item.name, "description": item.description[:DESCRIPTION_LIMIT]}
                       for item in candidates],
    }
    questions = {
        f"c{index}": {
            "type": "noul",
            "instructions": f"Is `candidates[{index}]` relevant to `query` for a `task_kind` task?",
            "criteria": {
                "true": "The candidate directly helps answer or carry out the query.",
                "false": "The candidate is unrelated to the query, or only loosely related.",
            },
        }
        for index in range(len(candidates))
    }
    return {"model": model, "state": state, "questions": questions}


def _number(value: object) -> float | None:
    number = None
    try:
        if isinstance(value, bool) or not isinstance(value, (int, float)):
            return None
        try:
            number = float(value)
        except (BaseExceptionGroup, ProviderError):
            raise  # Let the shared classifier handle these before ordinary parse errors.
        except BaseException as exc:
            _raise_if_interrupted(exc)
            if not isinstance(exc, (OverflowError, TypeError, ValueError)):
                raise
            return None
        return number if math.isfinite(number) else None
    finally:
        del value, number


def _answers(body: object) -> Mapping | None:
    answers = None
    try:
        answers = body.get("answers") if isinstance(body, Mapping) else None
        return answers if isinstance(answers, Mapping) else None
    finally:
        del body, answers


def parse_rerank_response(body: object, count: int) -> list[float]:
    result = code = None
    try:
        try:
            result, code = _outcome(_parse_rerank_response, body, count)
        finally:
            del body, count
        return _finish(result, code)
    finally:
        del result, code


def _parse_rerank_response(body: object, count: int) -> tuple[list[float] | None, str | None]:
    answers = answer = None
    try:
        answers = _answers(body)
        if answers is None:
            return None, BAD_RESPONSE
        scores = []
        for index in range(count):
            answer = answers.get(f"c{index}")
            if not isinstance(answer, Mapping) or answer.get("type") != "noul":
                return None, BAD_RESPONSE
            noul = _number(answer.get("noul"))
            if noul is None or not 0.0 <= noul <= 1.0:
                return None, BAD_RESPONSE
            scores.append(noul)
        return scores, None
    finally:
        del body, count, answers, answer


def build_advice_request(model: str, axes: Mapping[str, str], work: str) -> dict:
    state = {
        "work": work[:WORK_LIMIT],  # a cut by characters, so a multi-byte character is never split
        "axes": {name: axes[name] for name in ("kind", "intensity", "reasoning", "risk") if name in axes},
    }
    questions = {
        "tier": {
            "type": "choice",
            "instructions": ("Which effort tier does the task described in `work` need, given its difficulty `axes`? "
                             "`work` holds the task's intent or request and the file paths it may change."),
            "criteria": dict(TIER_CRITERIA),
        }
    }
    return {"model": model, "state": state, "questions": questions}


def parse_advice_response(body: object) -> tuple[str, float | None]:
    result = code = None
    try:
        try:
            result, code = _outcome(_parse_advice_response, body)
        finally:
            del body
        return _finish(result, code)
    finally:
        del result, code


def _parse_advice_response(body: object) -> tuple[tuple[str, float | None] | None, str | None]:
    answers = answer = None
    try:
        answers = _answers(body)
        answer = answers.get("tier") if answers is not None else None
        if not isinstance(answer, Mapping) or answer.get("type") != "choice" or answer.get("choice") not in TIERS:
            return None, BAD_RESPONSE
        return (answer["choice"], _number(answer.get("confidence"))), None
    finally:
        del body, answers, answer


def build_model_request(model: str, request: Mapping[str, object], candidates: Sequence[tuple[str, str]]) -> dict:
    axes = request.get("axes") if isinstance(request.get("axes"), Mapping) else {}
    state = {
        "stage": request.get("stage"),
        "tier": request.get("tier"),
        "axes": {name: axes[name] for name in ("kind", "intensity", "reasoning", "risk") if name in axes},
        "candidates": [{"model": name, "effort": effort} for name, effort in candidates],
    }
    questions = {
        "pair": {
            "type": "choice",
            "instructions": ("Which candidate model and reasoning effort fits a `stage` call at difficulty `tier` "
                             "with these `axes`? Match capability to difficulty: lighter for routine work, "
                             "stronger for hard or risky work."),
            "criteria": {f"c{index}": f"`candidates[{index}]`: model {name} at effort {effort}."
                         for index, (name, effort) in enumerate(candidates)},
        }
    }
    return {"model": model, "state": state, "questions": questions}


def parse_model_response(body: object, count: int) -> int:
    return parse_model_answer(body, count)[0]


def parse_model_answer(body: object, count: int) -> tuple[int, float | None]:
    """The chosen candidate's index and the answer's confidence (None when the answer carries none)."""
    result = code = None
    try:
        try:
            result, code = _outcome(_parse_model_response, body, count)
        finally:
            del body, count
        return _finish(result, code)
    finally:
        del result, code


def _parse_model_response(body: object, count: int) -> tuple[tuple[int, float | None] | None, str | None]:
    answers = answer = probabilities = confidence = None
    try:
        answers = _answers(body)
        answer = answers.get("pair") if answers is not None else None
        keys = [f"c{index}" for index in range(count)]
        if not isinstance(answer, Mapping) or answer.get("type") != "choice" or answer.get("choice") not in keys:
            return None, BAD_RESPONSE
        probabilities = answer.get("probabilities")
        if not isinstance(probabilities, Mapping) or set(probabilities) != set(keys):
            return None, BAD_RESPONSE
        scores = []
        for key in keys:
            score = _number(probabilities[key])
            if score is None or not 0.0 <= score <= 1.0:
                return None, BAD_RESPONSE
            scores.append(score)
        if not 1.0 - PROBABILITY_SUM_TOLERANCE <= math.fsum(scores) <= 1.0 + PROBABILITY_SUM_TOLERANCE:
            return None, BAD_RESPONSE
        if scores[keys.index(answer["choice"])] != max(scores):
            return None, BAD_RESPONSE
        if "confidence" in answer:
            confidence = _number(answer["confidence"])
            if confidence is None or not 0.0 <= confidence <= 1.0:
                return None, BAD_RESPONSE
        return (keys.index(answer["choice"]), confidence), None
    finally:
        del body, count, answers, answer, probabilities, confidence


def build_judgement_request(model: str, state: Mapping[str, object], questions: Mapping[str, Mapping]) -> dict:
    """A closed-purpose question set: the state holds only tagged field texts; every question is oah's rubric text,
    a Choice with its companion Noul on whether any option fits, or one Noul per label."""
    return {"model": model, "state": dict(state),
            "questions": {name: dict(question) for name, question in questions.items()}}


def parse_judgement_response(body: object, questions: Mapping[str, Mapping]) -> JudgeReply:
    result = code = None
    try:
        try:
            result, code = _outcome(_parse_judgement_response, body, questions)
        finally:
            del body, questions
        return _finish(result, code)
    finally:
        del result, code


def _parse_judgement_response(body: object, questions: Mapping[str, Mapping]) -> tuple[JudgeReply | None,
                                                                                       str | None]:
    """Exactly the asked question ids, each answered in its own type; a missing, extra or malformed answer fails."""
    answers = answer = probabilities = confidence = None
    try:
        answers = _answers(body)
        if answers is None or set(answers) != set(questions):
            return None, BAD_RESPONSE
        parsed = {}
        for name, question in questions.items():
            answer = answers[name]
            if not isinstance(answer, Mapping) or answer.get("type") != question["type"]:
                return None, BAD_RESPONSE
            if question["type"] == "noul":
                noul = _number(answer.get("noul"))
                if set(answer) != {"type", "noul"} or noul is None or not 0.0 <= noul <= 1.0:
                    return None, BAD_RESPONSE
                parsed[name] = {"type": "noul", "noul": noul}
                continue
            if question["type"] == "score":
                levels = question["criteria"]
                keys = tuple(str(index) for index in range(len(levels)))
                legend = {str(index): text for index, text in enumerate(levels)}
                probabilities = answer.get("probabilities")
                score, confidence = _number(answer.get("score")), _number(answer.get("confidence"))
                if set(answer) != {"type", "score", "confidence", "legend", "probabilities"} or \
                        answer.get("legend") != legend or not isinstance(probabilities, Mapping) or \
                        set(probabilities) != set(keys) or score is None or confidence is None or \
                        not 0 <= confidence <= 1 or not 0 <= score <= len(levels) - 1:
                    return None, BAD_RESPONSE
                scores = {key: _number(probabilities[key]) for key in keys}
                if any(value is None or not 0 <= value <= 1 for value in scores.values()) or \
                        abs(math.fsum(scores.values()) - 1) > PROBABILITY_SUM_TOLERANCE or \
                        abs(math.fsum(int(key) * value for key, value in scores.items()) - score) > SCORE_TOLERANCE:
                    return None, BAD_RESPONSE
                parsed[name] = {"type": "score", "score": score, "confidence": confidence,
                                "legend": legend, "probabilities": scores}
                continue
            if question["type"] != "choice":
                return None, BAD_RESPONSE
            keys = tuple(question["criteria"])
            probabilities = answer.get("probabilities")
            if set(answer) != {"type", "choice", "confidence", "probabilities"} or \
                    answer.get("choice") not in keys or not isinstance(probabilities, Mapping) \
                    or set(probabilities) != set(keys):
                return None, BAD_RESPONSE
            scores = {}
            for key in keys:
                score = _number(probabilities[key])
                if score is None or not 0.0 <= score <= 1.0:
                    return None, BAD_RESPONSE
                scores[key] = score
            if not 1.0 - PROBABILITY_SUM_TOLERANCE <= math.fsum(scores.values()) <= 1.0 + PROBABILITY_SUM_TOLERANCE \
                    or scores[answer["choice"]] != max(scores.values()):
                return None, BAD_RESPONSE
            confidence = None
            if "confidence" in answer:
                confidence = _number(answer["confidence"])
                if confidence is None or not 0.0 <= confidence <= 1.0:
                    return None, BAD_RESPONSE
            parsed[name] = {"type": "choice", "choice": answer["choice"], "probabilities": scores,
                            "confidence": confidence}
        model = body.get("model") if isinstance(body, Mapping) else None
        if model is not None and (not isinstance(model, str) or not re.fullmatch(r"[A-Za-z0-9._-]{1,64}", model)):
            return None, BAD_RESPONSE
        return JudgeReply(parsed, model), None
    finally:
        del body, questions, answers, answer, probabilities, confidence


def unique_json_object(pairs: list[tuple[str, object]]) -> dict[str, object]:
    """A JSON object that repeats a key is refused: the last copy would otherwise win silently."""
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError("repeated key")
    return result


def _no_constant(name: str) -> object:
    raise ValueError("non-finite number")


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    """Never follow a redirect: it would carry the Authorization header to another address."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):  # noqa: D401 - urllib signature
        try:
            return None
        finally:
            del self, req, fp, code, msg, headers, newurl


def _check_url(url: str) -> str | None:
    parts = host = None
    try:
        try:
            parts = urllib.parse.urlsplit(url)
            host = parts.hostname
        except (BaseExceptionGroup, ProviderError):
            raise
        except BaseException as exc:
            _raise_if_interrupted(exc)
            if not isinstance(exc, ValueError):
                raise
            parts = None
        if parts is None:
            return INSECURE_URL
        if parts.scheme == "https" and host:
            return
        if parts.scheme == "http" and host in LOOPBACK_HOSTS:
            return
        return INSECURE_URL
    finally:
        del url, parts, host


def destination(config: Mapping, key_name: str) -> tuple[str, str, str]:
    """(kind, url, model) a `[rerank]` table names, read from its text alone: no lookup and no request.

    - official: exactly `OFFICIAL_URL` with the key name `DEFAULT_KEY_NAME`, the only pair a device key may use;
    - loopback: this machine, where tests and local stand-ins listen;
    - custom: any other address, or the official address with another key name;
    - refused: an address `post_json` would not open, or another host's address that carries a user name, a
      password, a query or a fragment."""
    settings = url = model = parts = None
    try:
        settings = config.get("typesafe") if isinstance(config, Mapping) else None
        settings = settings if isinstance(settings, Mapping) else {}
        url = str(settings.get("url") or DEFAULT_URL)
        model = str(settings.get("model") or DEFAULT_MODEL)
        if _check_url(url) is not None:
            return REFUSED, url, model
        if url == OFFICIAL_URL and key_name == DEFAULT_KEY_NAME:
            return OFFICIAL, url, model
        parts = urllib.parse.urlsplit(url)
        if parts.hostname in LOOPBACK_HOSTS:
            return LOOPBACK, url, model
        if "@" in parts.netloc or "?" in url or "#" in url:
            return REFUSED, url, model
        return CUSTOM, url, model
    finally:
        del config, key_name, settings, parts


def build_probe_request() -> dict:
    """The fixed connection check: nothing about the user, the project or the machine."""
    return {"model": DEFAULT_MODEL,
            "state": "oah connection check. This text is fixed and carries no project data.",
            "questions": {PROBE_QUESTION: {"type": "noul", "instructions": "Is `state` a connection check?"}}}


def validate_probe_response(body: object) -> None:
    try:
        _, code = _outcome(_validate_probe_response, body)
    finally:
        del body
    _finish(None, code)


def _validate_probe_response(body: object) -> tuple[None, str | None]:
    answers = answer = None
    try:
        answers = _answers(body)
        if answers is None or len(answers) != 1:
            return None, BAD_RESPONSE
        answer = answers.get(PROBE_QUESTION)
        if not isinstance(answer, Mapping) or answer.get("type") != "noul":
            return None, BAD_RESPONSE
        noul = _number(answer.get("noul"))
        if noul is None or not 0.0 <= noul <= 1.0:
            return None, BAD_RESPONSE
        return None, None
    finally:
        del body, answers, answer


def post_json(url: str, payload: Mapping, *, key: Secret, timeout: float) -> object:
    """POST payload as JSON and return the parsed reply; any failure raises ProviderError(code)."""
    result = code = None
    try:
        try:
            result, code = _outcome(_post_json, url, payload, key=key, timeout=timeout)
        finally:
            del url, payload, key, timeout
        return _finish(result, code)
    finally:
        del result, code


def post_official(payload: Mapping, *, key: Secret, timeout: float = PROBE_TIMEOUT) -> object:
    """POST to `OFFICIAL_URL` alone and read the reply strictly; no `[rerank]` table reaches this call."""
    result = code = None
    try:
        try:
            result, code = _outcome(_post_json, OFFICIAL_URL, payload, key=key,
                                    timeout=min(float(timeout), PROBE_TIMEOUT), strict=True)
        finally:
            del payload, key, timeout
        return _finish(result, code)
    finally:
        del result, code


def _post_json(url: str, payload: Mapping, *, key: Secret, timeout: float,
               strict: bool = False) -> tuple[object, str | None]:
    credential = data = raw = request = opener = response = None
    try:
        code = _check_url(url)
        if code is not None:
            return None, code
        # Bearer credentials must be visible ASCII, with no whitespace or control characters.
        # Reject them before http.client can include a rejected header value in an exception.
        if not isinstance(key, Secret):
            return None, INVALID_HEADER
        credential = key.reveal()
        if not credential or any(not 0x21 <= ord(char) <= 0x7e for char in credential):
            return None, INVALID_HEADER
        data = None
        try:
            data = json.dumps(payload, ensure_ascii=False, allow_nan=False).encode("utf-8")
        except (BaseExceptionGroup, ProviderError):
            raise
        except BaseException as exc:
            _raise_if_interrupted(exc)
            if not isinstance(exc, (TypeError, ValueError)):
                raise
        if data is None:
            return None, BAD_REQUEST
        from oah import __version__

        code: str | None = None
        raw = b""
        try:
            request = urllib.request.Request(url, data=data, method="POST", headers={
                "Content-Type": "application/json",
                "Accept": "application/json",
                "Authorization": f"Bearer {credential}",
                "User-Agent": f"open-agent-harness/{__version__}",
            })
            handlers: list[urllib.request.BaseHandler] = [urllib.request.ProxyHandler({}), _NoRedirect()]
            if sys.platform == "darwin" and getattr(sys, "frozen", False) and url.startswith("https://"):
                # The frozen Python's build-time OpenSSL paths may not exist on the user's Mac.
                try:
                    context = ssl.create_default_context(cafile=_MACOS_CA_FILE)
                except (OSError, ValueError):
                    return None, TLS_TRUST
                handlers.append(urllib.request.HTTPSHandler(context=context))
            opener = urllib.request.build_opener(*handlers)
            with opener.open(request, timeout=timeout) as response:
                raw = response.read(RESPONSE_LIMIT + 1)
        except (BaseExceptionGroup, ProviderError):
            raise
        except BaseException as exc:
            _raise_if_interrupted(exc)
            if isinstance(exc, urllib.error.HTTPError):
                code = STATUS_CODES.get(exc.code, f"{HTTP_ERROR_PREFIX}{exc.code}")
                exc.close()
            elif isinstance(exc, urllib.error.URLError):
                if isinstance(exc.reason, ssl.SSLCertVerificationError):
                    code = TLS_CERTIFICATE
                elif isinstance(exc.reason, ssl.SSLError):
                    code = TLS_HANDSHAKE
                else:
                    code = TIMEOUT if isinstance(exc.reason, (socket.timeout, TimeoutError)) else NETWORK
            elif isinstance(exc, ssl.SSLCertVerificationError):
                code = TLS_CERTIFICATE
            elif isinstance(exc, ssl.SSLError):
                code = TLS_HANDSHAKE
            elif isinstance(exc, (socket.timeout, TimeoutError)):
                code = TIMEOUT
            elif isinstance(exc, (OSError, http.client.HTTPException, ValueError, OverflowError)):
                code = NETWORK
            else:
                raise
        if code is not None:
            return None, code
        if len(raw) > RESPONSE_LIMIT:
            return None, BAD_RESPONSE
        try:
            if strict:
                return json.loads(raw.decode("utf-8"), object_pairs_hook=unique_json_object,
                                  parse_constant=_no_constant), None
            return json.loads(raw.decode("utf-8")), None
        except (BaseExceptionGroup, ProviderError):
            raise
        except BaseException as exc:
            _raise_if_interrupted(exc)
            # Includes UnicodeDecodeError, JSONDecodeError and oversized JSON integers.
            if not isinstance(exc, ValueError):
                raise
        return None, BAD_RESPONSE
    finally:
        del url, payload, key, timeout, credential, data, raw, request, opener, response


class TypeSafeProvider:
    name = "typesafe"

    @staticmethod
    def _settings(config: Mapping) -> Mapping:
        settings = None
        try:
            settings = config.get("typesafe")
            return settings if isinstance(settings, Mapping) else {}
        finally:
            del config, settings

    def key_name(self, config: Mapping) -> str:
        try:
            return str(self._settings(config).get("key_name") or DEFAULT_KEY_NAME)
        finally:
            del self, config

    def _post(self, payload: dict, key: Secret, config: Mapping) -> object:
        result = code = None
        try:
            try:
                result, code = _outcome(self._post_result, payload, key, config)
            finally:
                del self, payload, key, config
            return _finish(result, code)
        finally:
            del result, code

    def _post_result(self, payload: dict, key: Secret, config: Mapping, *,
                     strict: bool = False) -> tuple[object, str | None]:
        settings = timeout = None
        try:
            settings = self._settings(config)
            timeout = _number(config.get("timeout_seconds")) or 10.0
            return _post_json(str(settings.get("url") or DEFAULT_URL), payload, key=key, timeout=timeout,
                              strict=strict)
        finally:
            del self, payload, key, config, settings, timeout

    def score(self, kind: str, query: str, candidates: Sequence[Candidate], *, key: Secret,
              config: Mapping) -> list[float]:
        result = code = None
        try:
            try:
                result, code = _outcome(self._score, kind, query, candidates, key=key, config=config)
            finally:
                del self, kind, query, candidates, key, config
            return _finish(result, code)
        finally:
            del result, code

    def _score(self, kind: str, query: str, candidates: Sequence[Candidate], *, key: Secret,
               config: Mapping) -> tuple[list[float] | None, str | None]:
        model = body = None
        try:
            model = str(self._settings(config).get("model") or DEFAULT_MODEL)
            body, code = self._post_result(build_rerank_request(model, kind, query, candidates), key, config)
            if code is not None:
                return None, code
            return _parse_rerank_response(body, len(candidates))
        finally:
            del self, kind, query, candidates, key, config, model, body

    def advise(self, axes: Mapping[str, str], work: str, *, key: Secret,
               config: Mapping) -> tuple[str, float | None]:
        result = code = None
        try:
            try:
                result, code = _outcome(self._advise, axes, work, key=key, config=config)
            finally:
                del self, axes, work, key, config
            return _finish(result, code)
        finally:
            del result, code

    def _advise(self, axes: Mapping[str, str], work: str, *, key: Secret,
                config: Mapping) -> tuple[tuple[str, float | None] | None, str | None]:
        model = body = None
        try:
            model = str(self._settings(config).get("model") or DEFAULT_MODEL)
            body, code = self._post_result(build_advice_request(model, axes, work), key, config)
            if code is not None:
                return None, code
            return _parse_advice_response(body)
        finally:
            del self, axes, work, key, config, model, body

    def choose_model(self, request: Mapping[str, object], candidates: Sequence[tuple[str, str]], *, key: Secret,
                     config: Mapping) -> tuple[str, str, float | None]:
        result = code = None
        try:
            try:
                result, code = _outcome(self._choose_model, request, candidates, key=key, config=config)
            finally:
                del self, request, candidates, key, config
            return _finish(result, code)
        finally:
            del result, code

    def _choose_model(self, request: Mapping[str, object], candidates: Sequence[tuple[str, str]], *, key: Secret,
                      config: Mapping) -> tuple[tuple[str, str, float | None] | None, str | None]:
        model = body = index = answer = None
        try:
            pairs = tuple(candidates)
            model = str(self._settings(config).get("model") or DEFAULT_MODEL)
            body, code = self._post_result(build_model_request(model, request, pairs), key, config)
            if code is not None:
                return None, code
            answer, code = _parse_model_response(body, len(pairs))
            if code is not None:
                return None, code
            index = answer[0]
            return (*pairs[index], answer[1]), None
        finally:
            del self, request, candidates, key, config, model, body, index, answer

    def judge(self, state: Mapping[str, object], questions: Mapping[str, Mapping], *, key: Secret,
              config: Mapping) -> JudgeReply:
        result = code = None
        try:
            try:
                result, code = _outcome(self._judge, state, questions, key=key, config=config)
            finally:
                del self, state, questions, key, config
            return _finish(result, code)
        finally:
            del result, code

    def _judge(self, state: Mapping[str, object], questions: Mapping[str, Mapping], *, key: Secret,
               config: Mapping) -> tuple[JudgeReply | None, str | None]:
        model = body = None
        try:
            model = str(self._settings(config).get("model") or DEFAULT_MODEL)
            body, code = self._post_result(build_judgement_request(model, state, questions), key, config, strict=True)
            if code is not None:
                return None, code
            return _parse_judgement_response(body, questions)
        finally:
            del self, state, questions, key, config, model, body

    def __repr__(self) -> str:
        return "TypeSafeProvider()"
