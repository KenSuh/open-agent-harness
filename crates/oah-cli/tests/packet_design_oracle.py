import argparse
from collections.abc import Callable
from contextlib import AbstractContextManager, contextmanager, nullcontext
import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import unicodedata

from .packet_check_oracle import ACCEPT, DESIGNS, PACKET, RELEASE, SOURCE_TREE, capture, checked, inventory

MARKER = b"<!-- The product design this task implements; oah packet design <task> rewrites this section. -->"


def run(root, source, native):
    fixture = root / "fixture"
    repo = fixture / "ordinary repo"
    home = fixture / "home"
    state = repo / ".git/oah"
    for folder in (home, repo / "src"):
        folder.mkdir(parents=True)
    env = {k: os.environ[k] for k in ("PATH", "SYSTEMROOT", "WINDIR") if k in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1",
               PYTHONPATH=str(source / "src"), PYTHONIOENCODING="utf-8", PYTHONUTF8="1",
               OAH_STATE_DIR=str(state))
    python = [sys.executable, "-S", "-B"]
    oracle = [*python, "-m", "oah"]
    assert checked([*oracle, "--version"], cwd=home, env=env).strip() == "oah 1.7.14"
    native_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(home / "missing-python"))
    native_env.pop("PYTHONPATH")
    cases = []

    def git(*args):
        return checked(["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf",
                        "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", *args],
                       cwd=repo, env=env)

    def packet_path(task):
        return repo / ".oah/tasks" / task / "PACKET.md"

    def packet(task, ending=b"\n"):
        path = packet_path(task)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(PACKET.format(task=task, status="accepted").encode().replace(b"\n", ending))
        return path

    def compare(name, args, code, marker, *, cwd=repo, worker=False,
                hold: Callable[[], AbstractContextManager[None]] = nullcontext):
        before = inventory(fixture)
        oracle_env = dict(env, OAH_WORKER="1") if worker else env
        rust_env = dict(native_env, OAH_WORKER="1") if worker else native_env
        with hold():
            expected = capture([*oracle, "packet", *args], cwd=cwd, env=oracle_env)
        assert inventory(fixture) == before, (name, "release changed fixture")
        with hold():
            actual = capture([str(native), "packet", *args], cwd=cwd, env=rust_env)
        assert inventory(fixture) == before, (name, "native changed fixture")
        assert actual == expected and actual["code"] == code, (name, expected, actual)
        assert marker in actual["stdout"] + actual["stderr"], (name, actual)
        cases.append(dict(name=name, result=actual, side_effects="none"))

    lease = state / "leases.json"
    events = state / "events.jsonl"
    lock = state / ".lock"
    project = repo / ".oah/designs/sample"
    common = unicodedata.normalize("NFC", (repo / ".git").resolve().as_posix())
    repo_identity = "sha256:" + hashlib.sha256(common.encode()).hexdigest()

    def rewrite(name, task, args, expected_packet, *, instance=None, cwd=repo):
        target = packet_path(task)
        touched = (target, events, lease, lock)
        saved = {path: path.read_bytes() if path.exists() else None for path in touched}
        mutable = {path.relative_to(fixture) for path in touched + (target.parent, state)}
        results = []
        for command, child_env in ((oracle, env), ([str(native)], native_env)):
            before = inventory(fixture)
            output = capture([*command, "packet", "design", task, *args], cwd=cwd, env=child_env)
            assert output["code"] == 0 and "OAH_DESIGN_PACKET_REWRITTEN" in output["stdout"], (name, output)
            after = inventory(fixture)
            assert {k: v for k, v in after.items() if k not in mutable} == {
                k: v for k, v in before.items() if k not in mutable
            }, (name, "unrelated files changed", set(before) ^ set(after))
            contents = target.read_bytes()
            assert contents == expected_packet, (name, expected_packet, contents)
            assert lease.read_bytes() == (saved[lease] or b'{\n  "leases": [],\n  "version": 1\n}\n'), name
            assert lock.read_bytes() == (saved[lock] or b""), name
            old_events = saved[events] or b""
            new_events = events.read_bytes()
            assert new_events.startswith(old_events), name
            pending, linked = [json.loads(line) for line in new_events[len(old_events):].splitlines()]
            assert pending["origin"]["status"] == "pending" and linked["origin"]["status"] == "linked", name
            assert pending["task_identity"] == linked["task_identity"], name
            operation = pending["origin"]["operation_id"]
            assert re.fullmatch(r"[0-9a-f]{16}", operation) and operation == linked["origin"]["operation_id"], name
            assert pending["transaction_id"] != linked["transaction_id"], name
            identity = linked["task_identity"]
            assert identity["repo_common_identity"] == repo_identity and identity["task_id"] == task, (name, identity)
            actual_instance = identity["task_instance_id"]
            assert re.fullmatch(r"[0-9a-f]{32}", actual_instance), (name, identity)
            if instance is not None:
                assert actual_instance == instance, (name, identity)
            for event in (pending, linked):
                assert event["event"] == "design_origin" and event["design_schema"] == 2, (name, event)
                assert event["agent"] == "oah" and event["lease_id"] is None, (name, event)
                assert event["origin"]["packet_source"] == target.relative_to(repo).as_posix(), (name, event)
                assert event["origin"]["problem_code"] is None, (name, event)
                assert event["ts"].endswith("Z") and re.fullmatch(r"[0-9a-f]{32}", event["transaction_id"]), event
                event["task_identity"] = dict(identity, task_instance_id="<instance>")
                event["origin"]["operation_id"] = "<operation>"
                event["transaction_id"] = "<transaction>"
                event["ts"] = "<timestamp>"
            results.append(dict(result=output, events=[pending, linked], packet_sha256=hashlib.sha256(contents).hexdigest()))
            if command == oracle:
                for path, data in saved.items():
                    if data is None:
                        path.unlink(missing_ok=True)
                    elif path.read_bytes() != data:
                        path.write_bytes(data)
        assert results[0] == results[1], (name, results)
        cases.append(dict(name=name, **results[1], side_effects="only packet and two origin events, lease bytes preserved"))
        return actual_instance

    def section(revision, *, design="search", uid=None, digest=None, ending=b"\n"):
        uid = uid or json.loads((project / "project.json").read_bytes())["uid"]
        digest = digest or json.loads((project / design / f"revisions/r{revision}/revision.json").read_bytes())["digest"]
        return ending.join((b"## Design", MARKER, f"- design: sample/{design}".encode(), f"- project uid: {uid}".encode(),
                            f"- revision: {revision}".encode(), f"- digest: {digest}".encode(), b""))

    git("init", "-qb", "main")
    git("commit", "--allow-empty", "-qm", "initial")
    compare("group-help-long", ["--help"], 0, "rewrite a packet's ## Design section", cwd=home)
    compare("group-help-short", ["-h"], 0, "scaffold a draft packet", cwd=home)
    compare("no-repository", ["design", "outside"], 69, "OAH_NOT_A_REPO", cwd=home)
    compare("absent-source", ["design", "absent"], 1, "create the packet with oah packet new absent")
    compare("invalid-task", ["design", "bad task"], 1, "OAH_TASK_INVALID")
    for name in ("accepted", "draft", "invalid", "behind", "latest", "unaccepted"):
        packet("design-" + name)
    checked([*python, "-c", DESIGNS], cwd=repo, env=env)

    plain = packet("link", b"\r\n")
    original = plain.read_bytes() + b"\r\n## Notes\nKeep this exact byte sequence. \t\r\n"
    plain.write_bytes(original)
    spec = ["--design", "sample/search"]
    compare("unlinked-without-design", ["design", "link"], 1, "OAH_USAGE")
    compare("bad-design-id", ["design", "link", "--design", "sample/Bad"], 1, "OAH_DESIGN_ID_INVALID")
    compare("bad-design-spec", ["design", "link", "--design", "sample"], 1, "OAH_DESIGN_INPUT_INVALID")
    compare("missing-design-revision", ["design", "link", *spec, "--revision", "999"], 1, "OAH_DESIGN_NOT_FOUND")
    compare("invalid-revision", ["design", "link", *spec, "--revision", "-1"], 1, "OAH_DESIGN_ID_INVALID")
    compare("worker-refused-link", ["design", "link", *spec], 1, "OAH_WORKER_LEASE_REFUSED", worker=True)
    instance = rewrite("default-accepted-on-link", "link", spec, original + b"\r\n" + section(1, ending=b"\r\n"),
                       cwd=repo / "src")
    compare("unchanged", ["design", "link"], 0, "OAH_DESIGN_UNCHANGED", worker=True)
    rewrite("explicit-newer-draft", "link", ["--revision", "2"], original + b"\r\n" + section(2, ending=b"\r\n"),
            instance=instance)
    compare("stale-default", ["design", "link"], 1, "OAH_DESIGN_PACKET_STALE")
    compare("mismatched-design", ["design", "link", "--design", "sample/archive"], 1, "OAH_DESIGN_SOURCE_MISMATCH")
    compare("mismatched-project-uid", ["design", "design-invalid"], 1, "OAH_DESIGN_SOURCE_MISMATCH")
    wrong_digest = packet("wrong-digest")
    wrong_prefix = wrong_digest.read_bytes() + b"\n"
    wrong_digest.write_bytes(wrong_prefix + section(1, digest="sha256:" + "0" * 64))
    rewrite("same-revision-stale-digest", "wrong-digest", [], wrong_prefix + section(1))
    draft = packet("draft-link")
    rewrite("default-current-without-acceptance", "draft-link", ["--design", "sample/archive"],
            draft.read_bytes() + b"\n" + section(1, design="archive"))

    broken = packet("malformed")
    broken.write_bytes(broken.read_bytes() + b"\n## Design\n" + MARKER + b"\n- design: sample/search\n")
    compare("malformed-design-section", ["design", "malformed", *spec], 1, "OAH_DESIGN_SECTION_INVALID")
    broken.write_bytes(b"\xff")
    compare("malformed-source", ["design", "malformed", *spec], 1, "OAH_INTENT_SOURCE_INVALID")
    page = repo / "docs/wiki/designs/sample/sample--search.md"
    page_bytes = page.read_bytes()
    page.write_bytes(page_bytes + b"\nAn unregistered edit.\n")
    compare("edited-wiki-page", ["design", "link", "--revision", "2"], 1, "OAH_DESIGN_UNREGISTERED_EDIT")
    page.write_bytes(page_bytes)

    active = packet("active")
    head = active.read_bytes().replace(b"## Scope", "## Notes\nKeep café. \t\n\n## Scope".encode())
    cut = head.index(b"## Scope")
    prefix, suffix = head[:cut], b"\n \t\n" + head[cut:]
    active.write_bytes(prefix + section(1) + suffix)
    git("add", ".")
    git("commit", "-qm", "packets and design records")
    draft_digest = json.loads((project / "search/revisions/r2/revision.json").read_bytes())["digest"]
    checked([*oracle, "start", "--task", "active", "--agent", "codex", "--packet", active.relative_to(repo),
             "--draft-revision", "2", "--draft-digest", draft_digest, "--draft-reason", "Reviewed draft"],
            cwd=repo, env=env)
    active_record, = json.loads(lease.read_bytes())["leases"]
    active_identity = active_record["design"]["task_identity"]["task_instance_id"]
    checked([*python, "-c", ACCEPT], cwd=repo, env=env)
    lock_script = ("import sys; from pathlib import Path; from oah.lockfile import StateLock; "
                   "exec('with StateLock(Path(sys.argv[1])):\\n print(1, flush=True)\\n sys.stdin.read()')")
    @contextmanager
    def hold_fixture_lock():
        with subprocess.Popen([*python, "-c", lock_script, lock], cwd=repo, env=env,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as holder:
            try:
                assert holder.stdout is not None
                assert holder.stdout.readline().strip() == b"1", "could not hold fixture lease lock"
                yield
            finally:
                holder.communicate(timeout=10)
            assert holder.returncode == 0, "could not release fixture lease lock"

    compare("active-state-lock-conflict", ["design", "active"], 69, "OAH_STATE_LOCK_TIMEOUT",
            hold=hold_fixture_lock)
    rewrite("forward-accepted-with-active-bound-lease", "active", [], prefix + section(2) + suffix,
            instance=active_identity)
    compare("explicit-stale-revision", ["design", "active", "--revision", "1"], 1, "OAH_DESIGN_PACKET_STALE")
    compare("rebound-packet-check", ["check", "active"], 0, "working r2: accepted")
    return cases


def main():
    parser = argparse.ArgumentParser(description="Compare packet design with pinned public v1.7.14")
    parser.add_argument("--native", type=Path, required=True)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    git = ["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf", "-C", str(Path(__file__).resolve().parents[3])]
    assert checked([*git, "rev-parse", f"{RELEASE}:src/oah"]).strip() == SOURCE_TREE
    archive = subprocess.check_output([*git, "archive", "--format=tar", RELEASE, "src/oah"])
    with tempfile.TemporaryDirectory(prefix="oah-packet-design-") as temp:
        root = Path(temp).resolve()
        source = root / "source"
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(source, filter="data")
        cases = run(root, source, args.native.resolve())
    if args.output:
        artifact = dict(release=RELEASE, source_tree=SOURCE_TREE, cases=cases)
        args.output.write_text(json.dumps(artifact, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"{len(cases)} packet calls matched pinned v1.7.14, including packet bytes and origin events")


if __name__ == "__main__":
    main()
