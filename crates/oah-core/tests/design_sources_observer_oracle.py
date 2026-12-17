import dataclasses
import datetime as dt
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
from collections.abc import Iterator
from typing import NotRequired, TypedDict
from unittest.mock import patch


REFERENCE = "a02ace8a61a86562eced2d32a093739584f47150"
LOCATOR = "https://github.com/org/project"
START = dt.datetime(2026, 1, 1, tzinfo=dt.timezone.utc)
REF = "refs/heads/main"
REFUSAL = "transport refused synthetic observation"


class Failure(TypedDict):
    failure: str
    http: NotRequired[int]


class Turn(TypedDict, total=False):
    ads: list[str | Failure]
    replies: list[str | Failure]
    fetch: str | Failure | None
    deadline: int
    fetch_elapsed: int


def inventory(root):
    return {path.relative_to(root).as_posix(): path.read_bytes().hex()
            for path in sorted(root.rglob("*")) if path.is_file()}


def fixture(root):
    root.mkdir()
    env = {"PATH": os.environ["PATH"], "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1",
           "GIT_AUTHOR_DATE": START.isoformat(), "GIT_COMMITTER_DATE": START.isoformat()}

    def git(*args):
        return subprocess.check_output(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                                        "-c", "core.autocrlf=false", *args], cwd=root, env=env).decode().strip()

    git("init", "-q", "--template=", "-b", "main")
    (root / "src").mkdir()
    (root / "src" / "binary").write_bytes(b"line\r\n\x00\xff")
    (root / "LICENSE").write_bytes(b"synthetic license text\r\n")
    (root / "NOTICE").write_bytes(b"synthetic notice\r\n")
    (root / "Cargo.toml").write_bytes(b'[package]\r\nname = "example"\r\nlicense = "MIT"\r\n')
    git("add", ".")
    git("commit", "-qm", "initial content")
    git("tag", "-a", "v1.0.0", "-m", "annotated release")
    git("branch", "fixture-a")
    a = git("rev-parse", "HEAD")
    annotated = git("rev-parse", "refs/tags/v1.0.0")
    (root / "unrelated").write_bytes(b"outside the specified path")
    git("add", "unrelated")
    git("commit", "-qm", "unrelated change")
    git("branch", "fixture-b")
    b = git("rev-parse", "HEAD")
    (root / "src" / "binary").write_bytes(b"updated\r\n\x00\xf0")
    git("add", "src")
    git("commit", "-qm", "selected path changed")
    git("branch", "fixture-c")
    c = git("rev-parse", "HEAD")
    return a, b, c, annotated


def scenarios(repo) -> Iterator[tuple[str, str, list[str], list[Turn]]]:
    a, b, c, annotated = fixture(repo)

    def commit(oid, fetch_ref: str | Failure | None = None, *, deadline=600) -> Turn:
        return {"ads": [f"{oid}\t{REF}\r\n"], "fetch": fetch_ref, "deadline": deadline}

    def release(tag, ident, body, *, extra=None):
        metadata = dict(id=ident, tag_name=tag, draft=False, prerelease=False,
                        created_at="2025-12-10T00:00:00Z", published_at="2025-12-11T00:00:00Z",
                        updated_at="2025-12-12T00:00:00Z", html_url=f"{LOCATOR}/releases/tag/{tag}", body=body)
        if extra:
            metadata["ignored"] = extra
        return json.dumps(metadata, ensure_ascii=False, indent=2) + "\r\n"

    def tagged(ad, meta, fetch_ref: str | Failure | None = None, *, confirm=None, deadline=600,
               fetch_elapsed=0) -> Turn:
        return {"ads": [ad, ad if confirm is None else confirm], "replies": [meta] * 4, "fetch": fetch_ref,
                "deadline": deadline, "fetch_elapsed": fetch_elapsed}

    tag1, tag2 = "v1.0.0", "v1.1.0"
    old = f"{annotated}\trefs/tags/{tag1}\r\n{a}\trefs/tags/{tag1}^{{}}\r\n"
    new = old + f"{c}\trefs/tags/{tag2}\r\n"
    moved = old + f"{b}\trefs/tags/{tag2}\r\n"
    first = release(tag1, 7, "notes é\r\n")
    edits = release(tag1, 7, "updated notes\r\n")
    second = release(tag2, 9, "second release\n")

    yield "commit-path", "commit", ["src"], [
        commit(a, "refs/heads/fixture-a"), commit(a), commit(b, "refs/heads/fixture-b"),
        commit(c, "refs/heads/fixture-c"), commit(a, "refs/heads/fixture-b"),
        {"ads": [""]}, {"ads": ["malformed\n"]}, {"ads": [{"failure": "timeout"}]},
        commit(b, {"failure": "fetch"}), commit(b, deadline=0), {"ads": [{"failure": "refused"}]}, commit(c),
    ]
    yield "commit-missing", "commit", ["absent"], [commit(a, "refs/heads/fixture-a")] * 2
    yield "commit-whole", "commit", [], [commit(a, "refs/heads/fixture-a"), commit(b, "refs/heads/fixture-b")]
    yield "release", "release", ["src"], [
        tagged(old, first, "refs/tags/v1.0.0"),
        tagged(old, release(tag1, 7, "notes é\r\n", extra="different raw response")),
        tagged(old, edits), tagged(new, second, "refs/heads/fixture-c"),
        tagged(moved, second, "refs/heads/fixture-b"), tagged(new, second, confirm=moved),
        tagged(moved, second, "refs/heads/fixture-c"),
        {"ads": [old], "replies": [{"failure": "rate-limited", "http": 403}]},
        {"ads": [old], "replies": [{"failure": "refused"}]},
        tagged(moved, second, {"failure": "fetch"}),
        tagged(moved, second, "refs/heads/fixture-b", deadline=2, fetch_elapsed=2),
        {"ads": ["", ""]}, tagged(new, second),
    ]
    yield "release-missing", "release", ["absent"], [tagged(old, first, "refs/tags/v1.0.0")]


def replay(root, fixture_repo):
    from oah.design.sources import adapters, gitref, web
    from oah.design.sources.check import Sources
    from oah.design.sources.model import build_spec
    from oah.toolkit.fetch import FetchError, fetch

    selector = adapters.release.Selector
    for name, track, paths, turns in scenarios(fixture_repo):
        def advertise(locator, patterns=(), *, tags=False, timeout):
            calls.append(dict(kind="advertise", locator=locator, tags=tags, ref=patterns[0] if patterns else None,
                              timeout=timeout))
            item = next(ads)
            if isinstance(item, dict):
                if item["failure"] == "refused":
                    raise adapters.TransportRefused(REFUSAL)
                raise gitref.RefError("ls-remote-timeout")
            raw = item.encode()
            refs = gitref.parse(raw, tags_only=tags)
            return gitref.Advertisement(raw, len(refs), now.isoformat(), now.isoformat(), refs)

        def get(url, *, policy, headers):
            calls.append(dict(kind="get", url=url, timeout=policy.timeout, bytes=policy.max_bytes, headers=headers))
            item = next(replies)
            if isinstance(item, dict):
                if item["failure"] == "refused":
                    raise adapters.TransportRefused(REFUSAL)
                raise web.WebFailure(item["failure"], item.get("http"), now.timestamp() + 60)
            return web.WebResult(200, url, {}, item.encode())

        def fetch_local(locator, reference, scratch, *, timeout, follow_redirects, remaining):
            nonlocal tick
            calls.append(dict(kind="fetch", locator=locator, ref=reference, timeout=timeout,
                              follow_redirects=follow_redirects))
            target = turn.get("fetch")
            assert target is not None, (name, turn)
            if isinstance(target, dict):
                raise FetchError("synthetic fetch failure")
            tree = fetch(str(fixture_repo), target, scratch, timeout=timeout, follow_redirects=follow_redirects,
                         remaining=remaining)
            tick += turn.get("fetch_elapsed", 0)
            return tree

        transport = adapters.Transport(ls_remote=advertise, fetch=fetch_local, getter=get)
        sources = Sources(root / name, now=lambda: now, clock=lambda: tick, transport=transport,
                          settings={"timeout_seconds": 7.5})
        spec = build_spec(url=LOCATOR, track=track, paths=paths, manifest_path="Cargo.toml",
                          source_id="fixture", ref="main" if track == "commit" else None)
        spec = dataclasses.replace(spec, registration="1" * 32, registered_at=START.isoformat())
        sources.state.write_json("registry.json", {"version": 1, "kind": "oah-sources-registry",
                                                    "sources": {spec.id: spec.to_json()}})
        state = root / name / "sources"
        initial = inventory(state)
        results = []
        for index, turn in enumerate(turns):
            now, tick = START + dt.timedelta(hours=index), 0.0
            calls = []
            ads, replies = iter(turn.get("ads", [])), iter(turn.get("replies", []))
            deadline = turn.get("deadline", 600)
            with patch.object(adapters.release, "Selector", side_effect=lambda *args, **kwargs:
                              selector(*args, **kwargs, wall=now.isoformat)):
                try:
                    result = sources.check_one(spec, deadline=deadline).to_json()
                except adapters.TransportRefused as error:
                    result = {"refused": str(error)}
            results.append(dict(script=turn, calls=calls, result=result, state=inventory(state)))
        print(json.dumps(dict(name=name, initial=initial, turns=results)))


if __name__ == "__main__":
    repo = Path(__file__).resolve().parents[3]
    archive = subprocess.check_output(
        ["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf", "archive", REFERENCE, "src/oah"], cwd=repo,
    )
    with tempfile.TemporaryDirectory(prefix="oah-source-observer-reference-") as root:
        with tarfile.open(fileobj=io.BytesIO(archive)) as files:
            files.extractall(root, filter="data")
        sys.path.insert(0, str(Path(root) / "src"))
        replay(Path(root), Path(sys.argv[1]))
