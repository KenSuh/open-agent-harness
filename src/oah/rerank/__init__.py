# 선택적 AI 재순위 인터페이스 — 사용자 동의와 키가 모두 있을 때만 제공자를 부르고, 순서만 바꾸며 결과마다 used/unused(사유)를 남긴다.
"""Optional AI re-ranking (A2, A9, A10).

    section = load_config(root).section("rerank", rerank.DEFAULTS)
    result = rerank.rerank("skills", candidates, config=section, query=question)
    result.status   # "used" or "unused(<reason>)"

Impact rows go through `oah.project_tools_jev.order_impact`, which builds the candidates from fixed fields and
asks under the `impact` scope.

A provider runs only when every gate passes, checked in this order:
1. `unused(disabled-by-brief)`: the caller passed `brief_disabled=True` (`--no-rerank`, or the packet);
2. `unused(not-enabled)`: `[rerank] enabled` is not `true` (the default is off);
3. `unused(not-configured)`: `[rerank] provider` is empty; `unused(unknown-provider)` names none known;
4. `unused(no key)`: no key may be used. For another provider, `oah.secrets.get(<the provider's key name>)` found
   nothing. For TypeSafe, `admit` first settles from the configuration text and this device's state alone where
   the request would go and which credential may go there, and only then looks a key up:
   - the key stored on this device goes only to the official address under the name `TYPESAFE_API_KEY`, and only
     for a project and use the user approved on this device (`oah.project_tools_jev`);
   - an environment variable keeps its documented precedence for that pair and for an address on this machine;
   - any other address or key name needs that device approval for the exact pair and reads the environment only;
     using the shared key name with a custom address reports `unused(destination)`;
   - Impact ordering needs the device approval whatever the key source, and a project the user switched off on
     this device sends nothing;
   - the approval belongs to the project a caller names with `root`, never to the current folder. A caller that
     names none gets no device decision: nothing on this device is read, an environment key keeps its
     behaviour, and a use that needs the approval is refused (`no-consent`);
   - a use the approval admitted keeps the approval's bounds (`bounded`), whatever the configuration says.
   `Admission.reported_status` distinguishes project approval and device key store refusals from an absent key;
5. `unused(circuit-open)` or `unused(daily-limit)`: given a state folder (`state_dir`), the breaker in
   `oah.rerank.circuit` is open after repeated timeout, network, 429 or 529 failures, or this UTC day's
   `[rerank] max_requests_per_day` is used up. Every use that sends a request records its outcome there.
A key alone never enables a provider. A provider failure reports `unused(error:<code>)`. A bad breaker key
(`circuit_failures`, `circuit_open_seconds`, `max_requests_per_day`) refuses with `OAH_CONFIG_INVALID` before
the gate, as does `min_confidence`.

A provider only scores or advises. `rerank` builds the order itself, so the result is always a
permutation of the input: no row is dropped, added or duplicated. Rows beyond `max_candidates` are
not sent and keep their place after the re-ordered ones.

Difficulty: `advise_difficulty(axes, work, ...)` asks the provider which tier a task needs, from the four axes
and a `Work` text: the five parts of the task's accepted Intent (`intent_work`) or the user's request before an
Intent exists (`request_work`), then the Scope paths, cut to `WORK_LIMIT` characters from the end. Never source
code, diffs, file contents or stored values. After the gate, empty text reports `unused(no-text)`, and text a
privacy-scanner content rule flags reports `unused(secret)` with `Advice.note` naming the part in plain words,
never the match; either way nothing is sent. The first request of a project prints `SCOPE_NOTICE` once, through
a marker file in the state folder. `Advice` holds the answer as given (`Advice.tier` is still the rule tier it
was asked about); `decide(advice, floor_tier=..., threshold=...)` turns it into the tier to run: Jev's tier at or
above `[rerank] difficulty_min_confidence` (`min_confidence`), raised to the floor tier when lower, else the rule
tier with the reason.
For `oah call`, `advise_difficulty(axes, work, root=root)` accepts `routing.Axes` and loads the launch
target's re-ranker config; a disabled re-ranker reports `unused(not-configured)` at this seam.

`judge_model(request, candidates, config=...)` asks the provider for one (model, effort) pair from a
closed candidate list (amendment 6). The provider receives only the stage, the tier, the four axes and
the candidate pairs. After the same gate it reports `unused(no-candidates)`, `unused(one-candidate)` or
`unused(too-many-candidates)` (more than `max_candidates`) without a request. The answer must be a
tuple of two strings, else `unused(error:bad-response)`; whether it is one of the candidates is
`oah.models`' rule, which the caller applies.
"""
from __future__ import annotations

import math
import os
import pathlib
import sys
from dataclasses import dataclass
from typing import Callable, Mapping, NamedTuple, Protocol, Sequence

from oah import routing, secrets
from oah.config import ConfigError, load_config
from oah.intent import END as INTENT_END
from oah.rerank import circuit
from oah.rerank.judgement_policy import DEFAULTS as JUDGEMENT_DEFAULTS
from oah.rerank.base import (BAD_RESPONSE, INSECURE_URL, KEY_NAME, TIERS, Candidate, Provider, ProviderError,
                             _INTERRUPTIONS, _classify_failure, _raise_if_interrupted)
from oah.rerank.typesafe import (CUSTOM, DEFAULT_KEY_NAME, DEFAULT_MODEL, DEFAULT_URL, OFFICIAL, REFUSED, WORK_LIMIT,
                                 TypeSafeProvider, destination)
from oah.toolkit.checks import CONTENT_RULES

__all__ = ["CANDIDATE_LIMIT", "DEFAULTS", "PROVIDERS", "SCOPES", "TIERS", "WORK_LIMIT", "Admission", "Advice",
           "Approval", "Candidate", "Decision", "ModelJudgement", "Provider", "ProviderError", "RerankResult", "Work",
           "admit", "advise_difficulty", "bounded", "decide", "intent_work", "judge_model", "min_confidence",
           "request_work", "rerank", "scope_work"]

DEFAULTS = {
    "enabled": False,
    "provider": "",
    "timeout_seconds": 10.0,
    "max_candidates": 50,
    "difficulty_min_confidence": 0.6,
    **circuit.DEFAULTS,  # circuit_failures 5, circuit_open_seconds 600, max_requests_per_day 0 (off)
    "typesafe": {
        "url": DEFAULT_URL,
        "model": DEFAULT_MODEL,
        "key_name": DEFAULT_KEY_NAME,
    },
    # Source and material judgements (oah.rerank.judge): off by default and needed in addition to `enabled`; design
    # text is sent only with send_design_text = true.
    "judgement": dict(JUDGEMENT_DEFAULTS),
}

PROVIDERS: dict[str, Provider] = {"typesafe": TypeSafeProvider()}

USED = "used"
TYPESAFE = "typesafe"  # the provider name whose destination and credential `admit` settles before any lookup
# What a Jev use sends is one of these scopes; a device approval covers the scopes the user confirmed.
SCOPES = ("impact", "skills", "difficulty", "model", "judgement", "judgement-design-text", "judgement-task-text")
CONSENT_ALWAYS = frozenset({"impact"})  # scopes that need the device approval whatever the key source
CANDIDATE_LIMIT = 50  # the most candidates an approved request carries; [rerank] max_candidates can only lower it
TIMEOUT_LIMIT = 10.0  # seconds, the longest an approved request waits; [rerank] timeout_seconds can only lower it
# A device approval's answer for (scopes, destination), and the other exact refusals in `Admission.reason`.
GRANTED, NO_CONSENT, REVOKED, STALE, DEVICE_STATE = ("granted", "no-consent", "consent-revoked", "consent-stale",
                                                     "device-state")
DESTINATION, KEY_LOCKED, KEY_DENIED = "destination", "key-locked", "key-denied"
KEY_STORE_UNAVAILABLE = "key-store-unavailable"
_APPROVAL_REFUSALS = (NO_CONSENT, REVOKED, STALE, DEVICE_STATE, DESTINATION, KEY_LOCKED, KEY_DENIED,
                      KEY_STORE_UNAVAILABLE)
INTENT_PARTS = ("Problem", "Desired outcome", "Success conditions", "Constraints", "Non-goals")
INTENT_TEXT, SCOPE_PATHS, REQUEST_TEXT = "the Intent text", "the Scope paths", "the request text"
SCOPE_WIDENED = "OAH_RERANK_SCOPE_WIDENED"
SCOPE_NOTICE = (f"{SCOPE_WIDENED}: Jev now receives this task's Intent text and Scope paths (up to 16,000 "
                "characters) to judge its difficulty; set enabled = false under [rerank] to stop it.")
NOTICE_MARKER = "rerank-scope-notice"  # in the state folder; present once the notice was shown and a request sent


def unused(reason: str) -> str:
    return f"unused({reason})"


@dataclass(frozen=True)
class Work:
    """The text Jev judges difficulty from: the user's own Intent or request, then Scope paths, nothing else.

    `secret` names, in plain words, the part a privacy-scanner content rule flagged; the match is never kept."""

    text: str
    truncated: bool = False
    secret: str | None = None


def _flagged(text: str) -> bool:
    # The scanner's content rules only: an Intent may quote commit SHAs, so no entropy heuristic.
    return any(pattern.search(text) for _rule, pattern in CONTENT_RULES)


def _work(parts: Sequence[tuple[str, str, Sequence[str]]]) -> Work:
    """(part name, heading, lines) in order; the text is cut from its end, so the last part goes first."""
    if not any(body for _name, _heading, body in parts):
        return Work("")  # headings alone describe no work
    lines: list[str] = []
    secret = None
    for name, heading, body in parts:
        if secret is None and _flagged("\n".join(body)):
            secret = name
        lines.append(f"### {heading}")
        lines.extend(body)
    text = "\n".join(lines)
    return Work(text[:WORK_LIMIT], len(text) > WORK_LIMIT, secret)


def _body(lines: Sequence[str]) -> list[str]:
    body = list(lines)
    while body and not body[0].strip():
        body.pop(0)
    while body and not body[-1].strip():
        body.pop()
    return body


def _scope(scope: Sequence[str]) -> list[tuple[str, str, Sequence[str]]]:
    paths = [str(path) for path in scope if str(path).strip()]
    return [(SCOPE_PATHS, "Scope", paths)] if paths else []


def intent_work(section: str, scope: Sequence[str]) -> Work:
    """The five Intent parts, in order with their headings, then the Scope paths one per line.

    `section` is the accepted Intent section; its fields, Open questions and markers are left out."""
    found: dict[str, list[str]] = {}
    current = None
    for line in section.replace("\r\n", "\n").replace("\r", "\n").split("\n"):
        if line.startswith("### "):
            current = line[4:].strip()
            found.setdefault(current, [])
        elif line.rstrip() == INTENT_END or line.startswith(("# ", "## ")):
            current = None  # a comment inside a part is part of its text; only the END marker ends the section
        elif current is not None:
            found[current].append(line)
    parts = [(INTENT_TEXT, heading, _body(found.get(heading, ()))) for heading in INTENT_PARTS]
    return _work([*parts, *_scope(scope)])


def request_work(text: str, scope: Sequence[str]) -> Work:
    """The user's request as written, before an Intent exists, then the Scope paths one per line."""
    body = _body(text.replace("\r\n", "\n").replace("\r", "\n").split("\n"))
    return _work([(REQUEST_TEXT, "Request", body), *_scope(scope)])


def scope_work(scope: Sequence[str]) -> Work:
    """The Scope paths alone, one per line: what a new packet has before its Intent is written."""
    return _work(_scope(scope))


def _plain(text: str) -> Work:
    """A plain string, sent as written under the same limit and checks."""
    if not text.strip():
        return Work("")
    return Work(text[:WORK_LIMIT], len(text) > WORK_LIMIT, REQUEST_TEXT if _flagged(text) else None)


def _notice_shown(state_dir: pathlib.Path) -> bool:
    """A missing or unreadable marker means "not yet shown", never an error."""
    try:
        return (state_dir / NOTICE_MARKER).read_text(encoding="utf-8").startswith(SCOPE_WIDENED)
    except (OSError, ValueError):
        return False


def _record_notice(state_dir: pathlib.Path) -> None:
    from oah.atomic import write_text_atomic

    try:
        write_text_atomic(state_dir / NOTICE_MARKER, f"{SCOPE_WIDENED} shown\n", retry_seconds=0)
    except OSError:
        pass  # an unwritable state folder never blocks a call; the notice shows again next time


def _print_notice(text: str) -> None:
    try:
        print(text, file=sys.stderr, flush=True)
    except (OSError, ValueError):
        pass


def min_confidence(config: Mapping) -> float:
    """`[rerank] difficulty_min_confidence`: Jev's tier counts only at or above it.

    It checks the breaker keys too, so a caller that reads the threshold before sending refuses a bad `[rerank]`
    table before any request."""
    value = config.get("difficulty_min_confidence", DEFAULTS["difficulty_min_confidence"])
    if type(value) not in (int, float) or not 0 <= value <= 1 or not math.isfinite(value):
        raise ConfigError("OAH_CONFIG_INVALID", f".oah/config.toml: rerank.difficulty_min_confidence = {value!r} must be "
                          "a number from 0 to 1, such as 0.6; change it, or remove it to use the default 0.6")
    circuit.limits(config)
    return float(value)


def _below_threshold(confidence: float | None, config: Mapping) -> bool:
    """Whether `decide` leaves an answer with this confidence unused; an unreadable threshold counts as none."""
    try:
        return confidence is None or confidence < min_confidence(config)
    except ConfigError:
        return confidence is None


@dataclass(frozen=True)
class Decision:
    """The tier to run after Jev's judgement: `used` when Jev's tier counts (`tier_source=jev`)."""

    tier: str
    used: bool
    status: str  # "used", "unused(<reason>)" or "below-threshold <confidence>"
    raised: bool = False  # Jev's tier was below the floor tier and was raised to it


def decide(advice: "Advice", *, floor_tier: str, threshold: float) -> Decision:
    """Jev's tier at or above the threshold, never below the floor tier; otherwise the rule tier and why."""
    if advice.status != USED or advice.advisory_tier not in TIERS:
        return Decision(advice.rule_tier, False, advice.status)
    if advice.confidence is None or advice.confidence < threshold:
        shown = "none" if advice.confidence is None else format(advice.confidence, ".3g")
        return Decision(advice.rule_tier, False, f"below-threshold {shown}")
    raised = TIERS.index(advice.advisory_tier) < TIERS.index(floor_tier)
    return Decision(floor_tier if raised else advice.advisory_tier, True, USED, raised)


@dataclass(frozen=True)
class RerankResult:
    order: tuple[Candidate, ...]
    status: str
    provider: str | None = None
    scores: tuple[tuple[str, float], ...] = ()
    reason: str | None = None  # `Admission.reason` when the gate refused; never recorded

    @property
    def used(self) -> bool:
        return self.status == USED

    def to_record(self) -> dict:
        return {"rerank": self.status, "provider": self.provider,
                "order": [item.name for item in self.order], "scores": dict(self.scores)}


@dataclass(frozen=True)
class Advice:
    rule_tier: str
    advisory_tier: str | None
    confidence: float | None
    status: str
    provider: str | None = None
    truncated: bool = False  # the work text was cut to WORK_LIMIT characters
    note: str | None = None  # for unused(secret): the part that held it, in plain words

    @property
    def tier(self) -> str:
        """The rule tier this advice was asked about; `decide` turns the advice into the tier to run."""
        return self.rule_tier

    def to_record(self) -> dict:
        return {"tier": self.rule_tier, "tier_source": "rules", "advice": self.status,
                "provider": self.provider, "advisory_tier": self.advisory_tier,
                "advisory_confidence": self.confidence}


@dataclass(frozen=True)
class ModelJudgement:
    status: str
    proposal: tuple[str, str] | None = None
    provider: str | None = None
    confidence: float | None = None  # the judge's confidence in its proposal, when its answer carried one


AXES = ("kind", "intensity", "reasoning", "risk")


class Approval(Protocol):
    """The user's consent on this device for one project: `verdict` answers for the scopes and exact destination."""

    def verdict(self, scopes: Sequence[str], *, url: str, key_name: str, model: str) -> str: ...


class Admission(NamedTuple):
    """What `admit` decided. `provider` and `key` are set only when every gate passed."""

    provider: Provider | None
    key: secrets.Secret | None
    status: str  # "used" or "unused(<reason>)", in the words run records accept
    reason: str | None = None  # the exact refusal behind `unused(no key)` or `unused(error:insecure-url)`
    consented: bool = False  # a device approval admitted this use, so its bounds apply

    @property
    def reported_status(self) -> str:
        if self.reason == INSECURE_URL:
            return unused(f"error:{INSECURE_URL}")
        return unused(self.reason) if self.reason in _APPROVAL_REFUSALS else self.status


def admit(config: Mapping, *, brief_disabled: bool = False, env: Mapping[str, str] | None = None,
          keychain: secrets.Keychain | None = None, providers: Mapping[str, Provider] | None = None,
          scopes: Sequence[str] | None = None, root: pathlib.Path | None = None,
          approval: Approval | None = None) -> Admission:
    """Every gate in order. `scopes` names what the caller would send; a caller that names none needs them all.

    `root` is the project the consent belongs to, and `approval` replaces the device consent store. With
    neither, no device decision is made: no home, project or host is discovered, and a use that needs the
    approval (the key stored on this device, another destination, Impact ordering) is refused. A keychain test
    double with no `approval` is read as before; the device key store itself is never read without the approval."""
    provider = key = key_name = None
    try:
        if brief_disabled:
            return Admission(None, None, unused("disabled-by-brief"))
        name = config.get("provider")
        configured = config.get("enabled") is True
        automatic = False
        if root is not None and name in (None, "", TYPESAFE) and scopes and not (
            configured and name == TYPESAFE
        ):
            from oah import project_tools_jev

            automatic = all(scope in project_tools_jev.POLICIES for scope in scopes) and (
                project_tools_jev.auto_enabled(root, env=env)
            )
        if automatic:
            name = TYPESAFE
        elif not configured:
            return Admission(None, None, unused("not-enabled"))
        if not isinstance(name, str) or not name.strip():
            return Admission(None, None, unused("not-configured"))
        provider = (PROVIDERS if providers is None else providers).get(name.strip())
        if provider is None:
            return Admission(None, None, unused("unknown-provider"))
        key_name, status = _call(lambda: _valid_text(provider.key_name(config)))
        if status != USED:
            return Admission(None, None, status)
        if name.strip() == TYPESAFE:
            return _admit_typesafe(provider, key_name, config, env=env, keychain=keychain, scopes=scopes, root=root,
                                   approval=approval, automatic=automatic)
        if scopes is not None and any(scope in CONSENT_ALWAYS for scope in scopes):
            return Admission(None, None, unused("unknown-provider"))  # no device approval covers another provider
        try:
            key = secrets.get(key_name, env=env, keychain=keychain)
        except BaseException as exc:
            _raise_if_interrupted(exc)
            if not isinstance(exc, ValueError):
                raise
            return Admission(None, None, unused(f"error:{KEY_NAME}"))
        if not key:
            return Admission(None, None, unused("no key"))
        return Admission(provider, key, USED)
    finally:
        del config, brief_disabled, env, keychain, providers, scopes, root, approval, provider, key, key_name


def _admit_typesafe(provider: Provider, key_name: str, config: Mapping, *, env: Mapping[str, str] | None,
                    keychain: secrets.Keychain | None, scopes: Sequence[str] | None, root: pathlib.Path | None,
                    approval: Approval | None, automatic: bool) -> Admission:
    """The TypeSafe gate: destination, key name, scope and device approval are settled before any key lookup."""
    value = key = judge = None
    try:
        try:
            secrets.check_name(key_name)
        except ValueError:
            return Admission(None, None, unused(f"error:{KEY_NAME}"))
        named = () if scopes is None else tuple(scopes)
        required = SCOPES if scopes is None else named
        if not required or any(scope not in SCOPES for scope in required):
            raise ValueError(f"a Jev use names its scopes from: {', '.join(SCOPES)}")
        kind, url, model = destination(config, key_name)
        if automatic and kind != OFFICIAL:
            return Admission(None, None, unused("no key"), DESTINATION)
        if kind == REFUSED or (kind == CUSTOM and key_name.upper() == DEFAULT_KEY_NAME):
            # Settled from the text: an address the transport would not open, or the shared key name with another
            # address. No key goes there, from the environment or from this device, and none is looked up. The
            # Legacy admission status reflects whether a key was held back. The reported status carries the reason.
            value = (os.environ if env is None else env).get(key_name)
            return Admission(None, None, unused(f"error:{INSECURE_URL}") if value else unused("no key"),
                             INSECURE_URL if kind == REFUSED else DESTINATION)
        stored = keychain is None or isinstance(keychain, (secrets.MacKeychain, secrets.WindowsCredentials))
        if approval is not None:
            judge = approval
        elif (stored or automatic) and root is not None:
            from oah import project_tools_jev  # it imports this package, so not at module level

            judge = project_tools_jev.device_approval(root, env=env)
        verdict = None if judge is None else judge.verdict(required, url=url, key_name=key_name, model=model)
        if verdict in (REVOKED, DEVICE_STATE):
            return Admission(None, None, unused("no key"), verdict)  # switched off here: no key source sends
        needed = automatic or kind == CUSTOM or any(scope in CONSENT_ALWAYS for scope in named)
        if needed and verdict != GRANTED:
            return Admission(None, None, unused("no key"), verdict or NO_CONSENT)
        value = (os.environ if env is None else env).get(key_name)
        if value and not automatic:
            return Admission(provider, secrets.Secret(value), USED, None, verdict == GRANTED)
        if kind != OFFICIAL:
            return Admission(None, None, unused("no key"))
        if (stored or judge is not None) and verdict != GRANTED:
            return Admission(None, None, unused("no key"), verdict or NO_CONSENT)
        state, key = secrets.find(key_name, keychain=keychain)
        if key is None:
            reason = {secrets.LOCKED: KEY_LOCKED, secrets.DENIED: KEY_DENIED,
                      secrets.UNSUPPORTED: KEY_STORE_UNAVAILABLE, secrets.FAILED: KEY_STORE_UNAVAILABLE}.get(state)
            return Admission(None, None, unused("no key"), reason)
        return Admission(provider, key, USED, None, verdict == GRANTED)
    finally:
        del provider, key_name, config, env, keychain, scopes, root, approval, value, key, judge


def _gate(config: Mapping, *, brief_disabled: bool, env: Mapping[str, str] | None,
          keychain: secrets.Keychain | None, providers: Mapping[str, Provider] | None,
          scopes: Sequence[str] | None = None, root: pathlib.Path | None = None,
          approval: Approval | None = None) -> tuple[Provider | None, secrets.Secret | None, str]:
    """(provider, key, status) of `admit`: provider and key are set only when every gate passed."""
    try:
        return admit(config, brief_disabled=brief_disabled, env=env, keychain=keychain, providers=providers,
                     scopes=scopes, root=root, approval=approval)[:3]
    finally:
        del config, brief_disabled, env, keychain, providers, scopes, root, approval


def bounded(config: Mapping) -> dict:
    """The table with an approved request's bounds: the configuration can lower them and cannot raise them."""
    bounded = dict(config)
    timeout = config.get("timeout_seconds")
    fits = (isinstance(timeout, (int, float)) and not isinstance(timeout, bool) and math.isfinite(timeout)
            and 0 < timeout <= TIMEOUT_LIMIT)
    bounded["timeout_seconds"] = float(timeout) if fits else TIMEOUT_LIMIT
    limit = config.get("max_candidates")
    fits = isinstance(limit, int) and not isinstance(limit, bool) and 0 < limit <= CANDIDATE_LIMIT
    bounded["max_candidates"] = limit if fits else CANDIDATE_LIMIT
    return bounded


def _call(action: Callable[[], object]) -> tuple[object, str]:
    """Run a provider call and validate its result; consume only classified failure codes."""
    from oah.design.sources.adapters import TransportRefused

    failure = None
    try:
        try:
            return action(), USED
        except TransportRefused:
            raise
        except BaseException as exc:
            failure = _classify_failure(exc)
        if type(failure) is str:
            return None, unused(f"error:{failure}")
        raise BaseException.with_traceback(failure, None) from None
    finally:
        del action, failure


def _valid_text(value: object) -> str:
    try:
        if type(value) is not str:
            raise ProviderError(BAD_RESPONSE)
        return value
    finally:
        del value


def _valid_scores(scores: object, count: int) -> list[float]:
    if (type(scores) is not list and type(scores) is not tuple) or len(scores) != count:
        raise ProviderError(BAD_RESPONSE)
    result = []
    for value in scores:
        if type(value) is not int and type(value) is not float:
            raise ProviderError(BAD_RESPONSE)
        number = None
        try:
            number = float(value)
        except OverflowError:
            pass  # Only exact built-in numbers reach conversion; no provider hook can run.
        if number is None or not math.isfinite(number):
            raise ProviderError(BAD_RESPONSE)
        result.append(number)
    return result


def _valid_advice(answer: object) -> tuple[str, float | None]:
    if type(answer) is not tuple or len(answer) != 2:
        raise ProviderError(BAD_RESPONSE)
    tier, confidence = answer
    if type(tier) is not str or tier not in TIERS:
        raise ProviderError(BAD_RESPONSE)
    if confidence is not None:
        confidence = _valid_scores([confidence], 1)[0]
    return tier, confidence


def _valid_pair(answer: object) -> tuple[str, str, float | None]:
    """A (model, effort) proposal, optionally followed by a confidence from 0 to 1 or None."""
    confidence = None
    try:
        if (type(answer) is not tuple or len(answer) not in (2, 3)
                or any(type(item) is not str for item in answer[:2])):
            raise ProviderError(BAD_RESPONSE)
        if len(answer) == 3 and answer[2] is not None:
            confidence = _valid_scores([answer[2]], 1)[0]
            if not 0.0 <= confidence <= 1.0:
                raise ProviderError(BAD_RESPONSE)
        return answer[0], answer[1], confidence
    finally:
        del answer, confidence


def rerank(kind: str, candidates: Sequence[Candidate], *, config: Mapping, query: str = "",
           brief_disabled: bool = False, env: Mapping[str, str] | None = None,
           keychain: secrets.Keychain | None = None,
           providers: Mapping[str, Provider] | None = None,
           state_dir: pathlib.Path | None = None, scopes: Sequence[str] | None = None,
           root: pathlib.Path | None = None, approval: Approval | None = None) -> RerankResult:
    """Re-order candidates when the user enabled a provider and its key exists; else keep the order.

    With `state_dir`, the breaker there can stop the request and records its outcome. `scopes`, `root` and
    `approval` go to `admit`; a skills re-rank names the `skills` scope itself. A use a device approval admitted
    keeps that approval's bounds (`CANDIDATE_LIMIT`, `TIMEOUT_LIMIT`) whatever the configuration says."""
    provider = key = failure = admission = None
    try:
        items = tuple(candidates)
        if len({item.name for item in items}) != len(items):
            raise ValueError("rerank candidates need unique names")
        breaker = circuit.Breaker(state_dir, circuit.limits(config))
        if scopes is None and kind == "skills":
            scopes = ("skills",)
        admission = admit(config, brief_disabled=brief_disabled, env=env, keychain=keychain, providers=providers,
                          scopes=scopes, root=root, approval=approval)
        provider, key, status = admission[:3]
        env = keychain = providers = approval = None
        if provider is None:
            return RerankResult(items, admission.reported_status, reason=admission.reason)
        if admission.consented:
            config = bounded(config)
        provider_name, status = _call(lambda: _valid_text(provider.name))
        if status != USED:
            return RerankResult(items, status)
        blocked = breaker.refusal()
        if blocked is not None:
            return RerankResult(items, unused(blocked), provider_name)
        if not items:
            return RerankResult(items, unused("no-candidates"), provider_name)
        limit = config.get("max_candidates")
        limit = limit if isinstance(limit, int) and not isinstance(limit, bool) and limit > 0 else len(items)
        sent, rest = items[:limit], items[limit:]
        blocked = breaker.reserve()
        if blocked is not None:
            return RerankResult(items, unused(blocked), provider_name)
        scores, status = _call(lambda: _valid_scores(
            provider.score(kind, query, sent, key=key, config=config), len(sent)))
        breaker.record(circuit.outcome(status))
        if status != USED:
            return RerankResult(items, status, provider_name)
        ranked = sorted(range(len(sent)), key=lambda index: -scores[index])
        order = tuple(sent[index] for index in ranked) + rest
        return RerankResult(order, USED, provider_name,
                            tuple((item.name, score) for item, score in zip(sent, scores)))
    except _INTERRUPTIONS + (BaseExceptionGroup,) as exc:
        failure = _classify_failure(exc)
    finally:
        del kind, candidates, config, query, brief_disabled, env, keychain, providers, provider, key
        del scopes, root, approval, admission
    if type(failure) is str:
        raise ProviderError(failure) from None
    raise BaseException.with_traceback(failure, None) from None


def advise_difficulty(axes: Mapping[str, str] | routing.Axes, work: Work | str, *, config: Mapping | None = None,
                      root: pathlib.Path | None = None, brief_disabled: bool = False,
                      env: Mapping[str, str] | None = None, keychain: secrets.Keychain | None = None,
                      providers: Mapping[str, Provider] | None = None, state_dir: pathlib.Path | None = None,
                      notify: Callable[[str], None] | None = None, record_notice: bool = True,
                      approval: Approval | None = None) -> Advice:
    """Jev's tier for the work, beside the rule tier from routing.Axes or axes["tier"]; `decide` applies it.

    `root` names the project, for its device approval (`admit`) and for an omitted config, which loads root's
    [rerank] section for `oah call`; without root an omitted config is the disabled defaults. A plain
    string is sent as written, under the same limit and checks. With `state_dir`, the first request of the project
    prints `SCOPE_NOTICE` through `notify` (stderr by default) and, unless `record_notice` is false, records that it
    was shown; the breaker there can stop the request and, unless `record_notice` is false, records its outcome
    (an answer below `difficulty_min_confidence` leaves the count alone).
    """
    provider = key = answer = confidence = failure = admission = None
    try:
        if isinstance(axes, routing.Axes):
            axes = dict(axes.to_json(), tier=routing.recommend(axes).tier)
        rule_tier = axes.get("tier")
        if rule_tier not in TIERS:
            raise ValueError(f"advise_difficulty needs axes['tier'] set to one of {', '.join(TIERS)}")
        work = work if isinstance(work, Work) else _plain(str(work))
        implicit_config = config is None
        if implicit_config:
            config = load_config(root).section("rerank", DEFAULTS) if root is not None else DEFAULTS
        breaker = circuit.Breaker(state_dir, circuit.limits(config), write=record_notice)
        admission = admit(config, brief_disabled=brief_disabled, env=env, keychain=keychain, providers=providers,
                          scopes=("difficulty",), root=root, approval=approval)
        provider, key, status = admission[:3]
        env = keychain = providers = approval = None
        if provider is None:
            status = admission.reported_status
            if implicit_config and status == unused("not-enabled"):
                status = unused("not-configured")
            return Advice(rule_tier, None, None, status, truncated=work.truncated)
        if admission.consented:
            config = bounded(config)
        provider_name, status = _call(lambda: _valid_text(provider.name))
        if status != USED:
            return Advice(rule_tier, None, None, status, truncated=work.truncated)
        blocked = breaker.refusal()
        if blocked is not None:
            return Advice(rule_tier, None, None, unused(blocked), provider_name, work.truncated)
        if not work.text.strip():
            return Advice(rule_tier, None, None, unused("no-text"), provider_name)
        if work.secret is not None:
            return Advice(rule_tier, None, None, unused("secret"), provider_name, work.truncated, work.secret)
        blocked = breaker.reserve()
        if blocked is not None:
            return Advice(rule_tier, None, None, unused(blocked), provider_name, work.truncated)
        shown = state_dir is None or _notice_shown(pathlib.Path(state_dir))
        if not shown:
            (notify or _print_notice)(SCOPE_NOTICE)
        try:
            answer, status = _call(lambda: _valid_advice(provider.advise(axes, work.text, key=key, config=config)))
        finally:
            if not shown and record_notice:
                _record_notice(pathlib.Path(state_dir))
        breaker.record(circuit.outcome(status, below_threshold=status == USED and _below_threshold(answer[1], config)))
        if status != USED:
            return Advice(rule_tier, None, None, status, provider_name, work.truncated)
        tier, confidence = answer
        return Advice(rule_tier, tier, confidence, USED, provider_name, work.truncated)
    except _INTERRUPTIONS + (BaseExceptionGroup,) as exc:
        failure = _classify_failure(exc)
    finally:
        del axes, work, config, root, brief_disabled, env, keychain, providers, provider, key, answer, confidence
        del approval, admission
    if type(failure) is str:
        raise ProviderError(failure) from None
    raise BaseException.with_traceback(failure, None) from None


def judge_model(request: Mapping[str, object], candidates: Sequence[tuple[str, str]], *, config: Mapping,
                brief_disabled: bool = False, env: Mapping[str, str] | None = None,
                keychain: secrets.Keychain | None = None,
                providers: Mapping[str, Provider] | None = None,
                state_dir: pathlib.Path | None = None, root: pathlib.Path | None = None,
                approval: Approval | None = None) -> ModelJudgement:
    """One (model, effort) proposal from the provider, for the caller to validate against its rules.

    With `state_dir`, the breaker there can stop the request and records its outcome. `root` names the project
    whose device approval applies (`admit`)."""
    provider = key = answer = failure = admission = None
    try:
        axes = request.get("axes") if isinstance(request.get("axes"), Mapping) else {}
        sent = {"stage": str(request.get("stage", "")), "tier": str(request.get("tier", "")),
                "axes": {name: str(axes[name]) for name in AXES if name in axes}}
        pairs = tuple((str(model), str(effort)) for model, effort in candidates)
        breaker = circuit.Breaker(state_dir, circuit.limits(config))
        admission = admit(config, brief_disabled=brief_disabled, env=env, keychain=keychain, providers=providers,
                          scopes=("model",), root=root, approval=approval)
        provider, key, status = admission[:3]
        env = keychain = providers = approval = None
        if provider is None:
            return ModelJudgement(admission.reported_status)
        if admission.consented:
            config = bounded(config)
        provider_name, status = _call(lambda: _valid_text(provider.name))
        if status != USED:
            return ModelJudgement(status)
        blocked = breaker.refusal()
        if blocked is not None:
            return ModelJudgement(unused(blocked), None, provider_name)
        limit = config.get("max_candidates")
        limit = limit if isinstance(limit, int) and not isinstance(limit, bool) and limit > 0 else len(pairs)
        if not pairs:
            return ModelJudgement(unused("no-candidates"), None, provider_name)
        if len(pairs) == 1:
            return ModelJudgement(unused("one-candidate"), None, provider_name)
        if len(pairs) > limit:
            return ModelJudgement(unused("too-many-candidates"), None, provider_name)
        blocked = breaker.reserve()
        if blocked is not None:
            return ModelJudgement(unused(blocked), None, provider_name)
        answer, status = _call(lambda: _valid_pair(provider.choose_model(sent, pairs, key=key, config=config)))
        breaker.record(circuit.outcome(status))
        if status != USED:
            return ModelJudgement(status, None, provider_name)
        return ModelJudgement(USED, answer[:2], provider_name, answer[2])
    except _INTERRUPTIONS + (BaseExceptionGroup,) as exc:
        failure = _classify_failure(exc)
    finally:
        del request, candidates, config, brief_disabled, env, keychain, providers, provider, key, answer
        del root, approval, admission
    if type(failure) is str:
        raise ProviderError(failure) from None
    raise BaseException.with_traceback(failure, None) from None
