import argparse
from contextlib import ExitStack
import hashlib
import io
from pathlib import Path
import runpy
import subprocess
import sys
import tarfile
import tempfile

from .design_read_oracle import RELEASE, SOURCE_TREE, inventory
from .design_recovery_oracle import capture, checked, environments

TASK = "sample-task"
PREFIX = ("design", "task", TASK)
PAGE = ('{\r\n  "ledgers": {"src/GATES.md": {"G1": {"title":"예약","kind":"run"}}},\r\n'
        '  "design_history": [{"recorded_at":"2026-01-02T00:00:00Z","title":"검토 🚀","kind":"run"},'
        '{"title":"","id":"G2","kind":"carry"}, {"title":false,"id":42}],\r\n'
        '  "version": 1\r\n}\r\n ').encode("utf-8")
LIMIT = 1024 * 1024


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def replay(root, source, native):
    fixtures = root / "fixtures"
    repo, state, home = (fixtures / name for name in ("repo", "state", "home"))
    for folder in (repo, home):
        folder.mkdir(parents=True)
    git, python_env, native_env = environments(fixtures, source)
    reference = [sys.executable, "-S", "-B", "-m", "oah"]
    checked([git, "init", "-q"], cwd=repo, env=python_env)
    assert checked([*reference, "--version"], cwd=repo, env=python_env).strip() == "oah 1.7.14"
    assert not Path(native_env["OPEN_AGENT_HARNESS_PYTHON"]).exists()
    live = state / "gates" / TASK / "bindings.json"
    archive = live.parent / "design-history"
    count = 0

    def compare(label, flags, code=0, contains="", *, worker=False, task=TASK):
        nonlocal count
        before = inventory(fixtures)
        args = ("design", "task", task, *flags)
        worker_env = {"OAH_WORKER": "1"} if worker else {}
        expect = capture([*reference, *args], cwd=repo, env=python_env | worker_env)
        assert inventory(fixtures) == before, (label, "release changed the fixture")
        actual = capture([native, *args], cwd=repo, env=native_env | worker_env)
        assert inventory(fixtures) == before, (label, "native changed the fixture")
        assert actual == expect and actual[0] == code and contains in actual[1] + actual[2], (label, expect, actual)
        count += 1

    def put(raw):
        digest = sha(raw)
        (archive / f"{digest}.json").write_bytes(raw)
        return digest

    read = ("--gate-history",)
    compare("unprovisioned read", read, contains="page=live entries=0 previous=none")
    compare("unprovisioned worker JSON", (*read, "--json"), contains='"history": []', worker=True)
    compare("unprovisioned restore", (f"--restore-gate-history={sha(PAGE)}", "--expect-current=absent"),
            1, "is missing")
    compare("invalid task", read, 1, "OAH_TASK_INVALID", task="../sample-task")
    assert not state.exists()

    archive.mkdir(parents=True)
    (state / ".lock").touch()
    digest = put(PAGE)
    live.write_bytes((f'{{"design_archive_head":{{"previous_head":null,"bytes":{len(PAGE)},'
                      f'"sha256":"{digest}"}},"design_history":[{{"title":"최근","kind":"attest"}}]}}').encode())
    compare("live text", (*read, "--check", "--expect-current=ignored"), contains=f"previous={digest}")
    compare("live JSON", (*read, "--json"), contains='"title": "최근"')
    compare("archive text", (*read, "--page", digest), contains="None 42 recorded=None")
    compare("archive JSON", ("--gate-h", "--page=ignored", "--pa", digest, "--json"), contains='"ledgers": {')
    older = put(b'{"version":1}')
    compare("missing history and ledgers", (*read, "--page", older, "--json"), contains='"ledgers": null')
    for bad in (digest.upper(), "../bindings", ""):
        compare("invalid digest", (*read, f"--page={bad}"), 1, "64-hex sha256")
    compare("missing archive", (*read, "--page", "0" * 64), 1, "is missing")
    (archive / f"{'1' * 64}.json").write_bytes(PAGE)
    compare("corrupt archive", (*read, "--page", "1" * 64), 1, "does not match its digest")
    too_large = put(b"{}" + b" " * LIMIT)
    compare("oversized archive", (*read, "--page", too_large), 1, "does not match its digest")

    def restore(page, current):
        return ("--restore-gate-history", page, "--expect-current", current)

    for raw, error in ((b'{"version":', "JSONDecodeError"), (b"{\xff}", "UnicodeDecodeError"),
                       (b'{"design_history":null}', "is malformed"),
                       (b'{"design_history":[0]}', "is malformed"),
                       (b'{"design_history":[{"design_history":[]}]}', "is malformed"),
                       (b'{"design_history":[' + b'{},' * 128 + b'{}]}', "is malformed"),
                       (b'{"design_archive_head":{"sha256":"partial"}}', "is malformed")):
        broken = put(raw)
        compare("pinned malformed archive", (*read, "--page", broken, "--json"), 1, error)
        compare("malformed restore", restore(broken, sha(live.read_bytes())), 1, error)
    compare("expect required before digest", ("--restore-gate-history=bad",), 1, "needs --expect-current")
    compare("worker refusal first", ("--restore-gate-history=bad",), 1, "OAH_DESIGN_WORKER_REFUSED", worker=True)
    compare("mismatched current", restore(digest, "0" * 64), 1, "nothing was changed")
    compare("corrupt restore", restore("1" * 64, sha(live.read_bytes())), 1, "does not match its digest")
    compare("missing restore", restore("0" * 64, sha(live.read_bytes())), 1, "is missing")
    live.write_bytes(b'{"design_history":[')
    compare("invalid live JSON", read, 1, "JSONDecodeError")
    live.write_bytes(b'{"design_archive_head":[]}')
    compare("invalid live archive head", (*read, "--json"), 1, "is malformed")

    for initial, page in ((b"corrupt live\r\n", digest), (None, digest), (None, older)):
        raw = (archive / f"{page}.json").read_bytes()
        expected = sha(initial) if initial is not None else "absent"
        flags = (*read, "--page=ignored", "--json", "--restore-gate-history=ignored",
                 "--expect-current=ignored", *restore(page, expected))
        results = []
        for command, env in ((reference, python_env), ([native], native_env)):
            if initial is None:
                live.unlink(missing_ok=True)
            else:
                live.write_bytes(initial)
            before = inventory(fixtures)
            results.append(capture([*command, *PREFIX, *flags], cwd=repo, env=env))
            after = inventory(fixtures)
            for changed in (live, live.parent):
                before.pop(changed.relative_to(fixtures), None)
                after.pop(changed.relative_to(fixtures), None)
            assert before == after and live.read_bytes() == raw, results[-1]
        assert results[0] == results[1] and results[1][0] == 0, results
        assert "OAH_GATE_HISTORY_RESTORED" in results[1][1]
        count += 1

    state_lock = runpy.run_path(str(source / "src/oah/lockfile.py"))["StateLock"]
    initial = live.read_bytes()
    mover = b"a concurrent writer changed the live file"
    args = [native, *PREFIX, *restore(digest, sha(initial))]
    with ExitStack() as process:
        with state_lock(state / ".lock"):
            child = process.enter_context(subprocess.Popen(
                args, cwd=repo, env=native_env, stdout=subprocess.PIPE, stderr=subprocess.PIPE))
            try:
                done = child.communicate(timeout=0.4)
            except subprocess.TimeoutExpired:
                assert live.read_bytes() == initial
                live.write_bytes(mover)
            else:
                raise AssertionError(("restore did not wait for the lease lock", child.returncode, done))
        stdout, stderr = child.communicate(timeout=15)
    assert child.returncode == 1 and not stdout and sha(mover).encode() in stderr, (stdout, stderr)
    assert live.read_bytes() == mover

    def compare_native_refusal(flags, message):
        before = inventory(fixtures)
        actual = capture([native, *PREFIX, *flags], cwd=repo, env=native_env)
        assert actual[0] == 1 and not actual[1] and message in actual[2], actual
        assert inventory(fixtures) == before
        expect = capture([*reference, *PREFIX, *flags], cwd=repo, env=python_env)
        assert expect[0] == 0, expect

    live.write_bytes(b"{}" + b" " * LIMIT)
    compare_native_refusal(read, "OAH_GATES_CURRENT_TOO_LARGE")
    compare_native_refusal(restore(digest, sha(live.read_bytes())), "OAH_GATES_CURRENT_TOO_LARGE")
    assert live.read_bytes() == PAGE
    nonstandard = put(b'{"ignored":NaN}')
    compare_native_refusal((*read, "--page", nonstandard), "JSONDecodeError")
    compare_native_refusal(restore(nonstandard, sha(PAGE)), "JSONDecodeError")

    print(f"{count} pinned Design gate-history cases matched, plus native lease-lock CAS and 4 safety divergences")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--native", type=Path, required=True)
    args = parser.parse_args()
    repo = Path(__file__).resolve().parents[3]
    git = ["git", "-C", str(repo)]
    assert checked([*git, "rev-parse", f"{RELEASE}:src/oah"]).strip() == SOURCE_TREE
    archive = subprocess.check_output([*git, "-c", "core.autocrlf=false", "-c", "core.eol=lf",
                                       "archive", "--format=tar", RELEASE, "src/oah"])
    with tempfile.TemporaryDirectory(prefix="oah-design-gate-history-") as temp:
        root = Path(temp).resolve()
        source = root / "source"
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(source, filter="data")
        replay(root, source, args.native.resolve())


if __name__ == "__main__":
    main()
