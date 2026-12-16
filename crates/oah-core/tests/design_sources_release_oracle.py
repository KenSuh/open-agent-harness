import dataclasses
import datetime as dt
import hashlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
from collections.abc import Iterator
from typing import NotRequired, TypedDict, Unpack


REFERENCE = "a02ace8a61a86562eced2d32a093739584f47150"
NOW = dt.datetime(2026, 12, 1, 9, tzinfo=dt.timezone.utc)
REPO = "https://github.com/org/project"
GIT = "https://fixtures.invalid/repo.git"
API = "https://fixtures.invalid/api"
PAGE = "/releases?per_page=100"
OID = "1" * 40
PEELED = "2" * 40
TREE = "3" * 40
MIB = 1 << 20


class Reply(TypedDict, total=False):
    body: str
    code: str
    http: int | None
    retry: float
    elapsed: float
    size: int


class Prior(TypedDict):
    tag: str
    commit: NotRequired[str]
    tag_object: NotRequired[str]


class Options(TypedDict, total=False):
    ads: list[str]
    prefix: str
    order: str
    prerelease: bool
    prior: Prior
    deadline: float
    content_elapsed: float


class Scenario(Options):
    name: str
    responses: list[Reply]


def release(tag, ident: int | float = 10, **fields):
    return dict({"id": ident, "tag_name": tag, "draft": False, "prerelease": False,
                 "created_at": "2026-01-01T00:00:00Z", "published_at": "2026-01-02T00:00:00Z",
                 "html_url": "https://github.com/org/project/releases", "body": None}, **fields)


def refs(tags, *, annotated=(), reverse=False, eol="\n"):
    rows = []
    for tag in tags:
        rows.append(f"{OID}\trefs/tags/{tag}")
        if tag in annotated:
            rows.append(f"{PEELED}\trefs/tags/{tag}^{{}}")
    return "".join(row + eol for row in (reversed(rows) if reverse else rows))


def response(body, *, size: int = 0) -> Reply:
    return {"body": json.dumps(body, separators=(",", ":"), ensure_ascii=True), "size": size}


def error(code: str, http: int | None = None, *, elapsed: float = 0, retry: float | None = None) -> Reply:
    result: Reply = {"code": code, "http": http, "elapsed": elapsed}
    if retry is not None:
        result["retry"] = retry
    return result


def scenarios() -> Iterator[Scenario]:
    def case(name: str, tags: list[str] | str, reads=(), **extra: Unpack[Options]) -> Scenario:
        initial = refs(tags) if not isinstance(tags, str) else tags
        return {"name": name, "ads": [initial, initial], "responses": list(reads), **extra}

    winner = "pkg/v5.0.0+aaa"
    tags = ["pkg/v9.0.0-rc.1", "pkg/v8.0.0", "pkg/v7.0.0", "pkg/v6.0.0",
            "pkg/v5.0.0+zzz", winner, "pkg/nightly", "outside"]
    selected = release(winner, body="line\n한글 😀\r\n")
    first = [response(release("pkg/v8.0.0", draft=True)),
             response(release("pkg/v7.0.0", prerelease=True)), error("not-found", 404),
             response(selected), response(selected)]
    same = response(dict(selected, another_field="\ud800", something_else=10**19))
    yield case("stable-semver-annotations-and-prior", tags, first + first[:3] + [same, same],
               ads=[refs(tags, annotated=[winner], eol="\r\n"),
                    refs(tags[:-1] + ["other"], annotated=[winner], reverse=True)],
               prefix="pkg/", order="semver", prior={"tag": "pkg/v1.0.0"})

    tags = ["v1.0.0", "v1.0.0-rc.10.a", "v1.0.0-rc.10.10", "v1.0.0-rc.10",
            "v1.0.0-rc.2", "v1.0.0-alpha", "v1.0.0-alpha.1", "v01.0.0",
            "v1.0.0-rc.1234567890123456789"]
    first = [error("not-found", 404)] * 5 + [
        response(release("v1.0.0-alpha.1", 15, prerelease=True, body=""))] * 2
    yield case("prerelease-order-and-empty-notes", tags, first + first,
               order="semver", prerelease=True)
    tags = ["crates/x@v1.2.3", "crates/x@v1.2.999999999999999999",
            "crates/x@v01.2.0", "crates/x@wrong"]
    yield case("large-semver-core", tags, [response(release(tags[1], 19))] * 4,
               order="semver", prefix="crates/x@")
    first = [response(release("nightly", 8)), response(release("v1.0.0", 8)), error("not-found", 404)]
    yield case("published-byte-tie-break", ["z-tag", "v1.0.0", "nightly"],
               first + first[:1] + first + first[:1], prior={"tag": "nightly", "commit": PEELED})
    first = [response(release("a", 8)), response(release("b", 9))]
    yield case("published-id-tie-break", ["b", "a"], first + first[1:] + first + first[1:])

    builds = [f"build-{n:03d}" for n in range(21)]
    listed = [release("unadvertised", 12, published_at="2026-02-01T00:00:00Z"),
              release(builds[12], 9), release(builds[2], 7, draft=True, published_at=None)]
    by_id = response(listed[1])
    yield case("short-list", builds, [response(listed), by_id, response(listed), by_id])
    yield case("short-list-reordered", builds, [response(listed), by_id, response(listed[::-1])])
    yield case("short-list-full-page", builds, [response([None] * 100)])
    yield case("short-list-duplicate", builds, [response(listed + [listed[1]])])
    yield case("short-list-404", builds, [error("not-found", 404)])
    yield case("short-list-no-match", builds, [response([listed[0]])] * 2)
    yield case("published-time-ambiguous", ["nightly"], [response(release("nightly", published_at=None))])

    tag = "v1.0.0"
    old = response(release(tag))
    original = old.get("body", "")
    changed = response(release(tag, body="new notes"))
    yield case("by-id-mismatch", [tag], [old, changed])
    yield case("by-id-disappeared", [tag], [old, error("not-found", 404)])
    yield case("confirmation-metadata-changed", [tag], [old, old, changed])
    yield case("confirmation-id-changed", [tag], [old, old, old, changed])
    yield case("confirmation-ref-changed", [tag], [old] * 4,
               ads=[refs([tag], annotated=[tag]), refs([tag])])
    yield case("same-commit-tag-object-moved", [tag], [old] * 4,
               ads=[refs([tag], annotated=[tag])] * 2,
               prior={"tag": tag, "commit": PEELED, "tag_object": TREE})
    yield case("tag-disappeared-with-no-match", [], prior={"tag": tag})
    yield case("previous-tag-outside-prefix", [], prefix="pkg/", prior={"tag": tag})
    yield case("notes-too-large", [tag], [response(release(tag, body="한" * 21846))] * 2)
    yield case("wrong-normalized-tag", [tag], [response(release("v1.0.1"))])
    yield case("duplicate-metadata-key", [tag], [{"body": original[:-1] + ',"id":12}'}])
    yield case("invalid-release-id", [tag], [response(release(tag, 10.0))])
    yield case("invalid-release-body", [tag], [response(release(tag, body="\ud800"))])
    yield case("over-depth-metadata", [tag], [{"body": original[:-1] + ',"extra":'
                                             + "[" * 31 + "1" + "]" * 31 + "}"}])
    yield case("nonfinite-metadata", [tag], [{"body": original[:-1] + ',"extra":1e400}'}])
    yield case("moved-http", [tag], [error("moved", 301)])
    yield case("rate-limited-http", [tag], [error("rate-limited", 403, retry=NOW.timestamp() + 60)])
    yield case("bad-advertisement", refs([tag], annotated=[tag]).splitlines()[1] + "\n")
    yield case("candidate-limit", [f"v1.{n}.0" for n in range(21)], [error("not-found", 404)] * 20)
    published = [response(release(tag, n + 1)) for n, tag in enumerate(builds[:20])]
    yield case("request-limit-boundary", builds[:20], (published + published[-1:]) * 2)
    yield case("deadline-before-request", [tag], deadline=0)
    yield case("deadline-after-response", [tag], [{**old, "elapsed": 2}], deadline=2)
    yield case("deadline-timeout-response", [tag], [error("timeout", elapsed=2)], deadline=2)
    yield case("timeout-before-deadline", [tag], [error("timeout", elapsed=1)], deadline=2)
    yield case("confirmation-deadline", [tag], [old, old], deadline=2, content_elapsed=2)
    yield case("response-byte-limit", [tag], [{**old, "size": 8 * MIB + 1}])
    yield case("budget-smaller-than-response-cap", builds[:5],
               [response(release(item), size=size) for item, size in zip(builds, [8 * MIB] * 3 + [1])]
               + [error("oversize")])
    yield case("total-byte-limit", builds[:5], [response(release(item), size=8 * MIB) for item in builds[:4]])


def run():
    from oah.design.sources import gitref, release as selector, web
    from oah.design.sources.model import build_spec
    from oah.design.sources.state import canonical, record_bytes

    for plan in scenarios():
        clock = 0.0
        deadline = plan.get("deadline", 90)
        requests, blobs = [], []
        ads, responses = iter(plan.get("ads", [])), iter(plan["responses"])

        def advertise(url, *, tags, timeout):
            requests.append(dict(git=url, tags=tags, timeout=timeout))
            if timeout <= 0:
                raise gitref.RefError("ls-remote-timeout")
            raw = next(ads).encode()
            parsed = gitref.parse(raw, tags_only=tags)
            return gitref.Advertisement(raw, len(parsed), NOW.isoformat(), NOW.isoformat(), parsed)

        def get(url, *, policy, headers):
            nonlocal clock
            requests.append(dict(url=url, headers=headers, timeout=policy.timeout, max_bytes=policy.max_bytes))
            item = next(responses)
            clock += item.get("elapsed", 0)
            if "code" in item:
                raise web.WebFailure(item.get("code", ""), item.get("http"), item.get("retry"))
            body = item.get("body", "").encode()
            body = body.ljust(item.get("size", 0), b" ")
            return web.WebResult(200, url, {}, body)

        def store(body):
            sha = hashlib.sha256(body).hexdigest()
            blobs.append([len(body), sha])
            return sha

        spec = build_spec(url=REPO, tag_prefix=plan.get("prefix", ""), prerelease=plan.get("prerelease", False),
                          release_order=plan.get("order", "auto"))
        spec = dataclasses.replace(spec, registration="a" * 32, registered_at=NOW.isoformat())
        selection = selector.Selector(spec, api_base=API + "/", git_url=GIT, advertiser=advertise, getter=get,
                                      policy=lambda size, time: web.WebPolicy(max_bytes=size, timeout=max(time, .001)),
                                      deadline=deadline, timeout=30, clock=lambda: clock, wall=NOW.isoformat,
                                      put_blob=store)
        err, observation, chosen_fields, moved = None, None, None, None
        prior = plan.get("prior")
        prior_tag = prior.get("tag") if prior else None
        try:
            selection.observe(prior_tag)
            chosen = selection.selected
            if chosen is None:
                selection.confirm()
                selection.outcome = "no-matching-release"
            else:
                chosen_fields = chosen.fields
                commit = chosen.peeled or chosen.tag_object
                annotated = chosen.tag_object if chosen.peeled else None
                moved = prior is not None and prior_tag == chosen.tag and (prior.get("commit") != commit
                                                                          or prior.get("tag_object") != annotated)
                if chosen.notes is not None and len(chosen.notes) > selector.NOTES_LIMIT:
                    selection.outcome, selection.reason = "unverified", "release-notes-too-large"
                else:
                    selection.content = {"commit": commit, "tree": TREE}
                    clock += plan.get("content_elapsed", 0)
                    selection.confirm()
                    notes_blob = None if chosen.notes is None else store(chosen.notes)
                    observation = selection.release_observation_record(notes_blob)
                    selection.release_observation = "sha256:" + hashlib.sha256(record_bytes(observation)).hexdigest()
                    selection.outcome = "unverified" if moved else "latest-observed"
        except selector.Changed:
            selection.outcome = "changed-during-check"
            err = [selection.outcome]
        except selector.Incomplete as exc:
            selection.outcome, selection.reason = "selection-incomplete", exc.reason
            err = [exc.problem, exc.reason]
        except web.WebFailure as exc:
            selection.outcome = "unavailable"
            err = [exc.code, exc.http, exc.retry_after]
        except gitref.RefError as exc:
            selection.outcome = "unavailable"
            err = [exc.code]
        print(json.dumps(dict(plan=plan, spec=spec.to_json(), requests=requests, error=err, blobs=blobs,
                              fields=chosen_fields, moved=moved,
                              selection=canonical(selection.record()).decode(),
                              observation=canonical(observation).decode()), ensure_ascii=True))


if __name__ == "__main__":
    repo = Path(__file__).resolve().parents[3]
    archive = subprocess.check_output(
        ["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf", "archive", REFERENCE, "src/oah"], cwd=repo,
    )
    with tempfile.TemporaryDirectory(prefix="oah-source-release-reference-") as root:
        with tarfile.open(fileobj=io.BytesIO(archive)) as files:
            files.extractall(root, filter="data")
        sys.path.insert(0, str(Path(root) / "src"))
        run()
