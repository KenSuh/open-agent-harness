import argparse
from contextlib import contextmanager
import errno
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile


RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
PACKET = ".oah/tasks/follow/PACKET.md"
INTENT = """<!-- OAH_INTENT:BEGIN -->
## Intent
Intent-ID: follow
Revision: 1
Status: accepted
### Problem
The task needs an accepted design.
### Desired outcome
Show the design followed by this task.
### Success conditions
- AC1: show the design revision.
### Constraints
### Non-goals
### Open questions
<!-- OAH_INTENT:END -->
"""


def capture(argv, **kwargs):
    run = subprocess.run(argv, capture_output=True, timeout=60, **kwargs)
    return dict(code=run.returncode, stdout=run.stdout.decode("utf-8"), stderr=run.stderr.decode("utf-8"))


def checked(argv, **kwargs):
    result = capture(argv, **kwargs)
    assert result["code"] == 0, (argv, result)
    return result["stdout"]


def inventory(root, unreadable=None):
    def entry(path):
        found = path.lstat()
        digest = None
        if stat.S_ISREG(found.st_mode) and path != unreadable:
            digest = hashlib.sha256(path.read_bytes()).hexdigest()
        if stat.S_ISLNK(found.st_mode):
            digest = os.readlink(path)
        return found.st_mode, found.st_ino, found.st_mtime_ns, digest

    return {path.relative_to(root): entry(path) for path in (root, *root.rglob("*"))}


@contextmanager
def refuse_read(path):
    if os.name != "nt":
        mode = stat.S_IMODE(path.stat().st_mode)
        path.chmod(0)
        try:
            yield
        finally:
            path.chmod(mode)
        return

    import ctypes
    from ctypes import wintypes

    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    open_file = kernel.CreateFileW
    open_file.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, wintypes.LPVOID,
                          wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
    open_file.restype = wintypes.HANDLE
    close = kernel.CloseHandle
    close.argtypes = [wintypes.HANDLE]
    handle = open_file(str(path), 0x80000000, 0, None, 3, 0, None)
    if handle == wintypes.HANDLE(-1).value:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        yield
    finally:
        assert close(handle)


def write_json(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes((json.dumps(value, ensure_ascii=False) + "\n").encode("utf-8"))


def record(task, root, *, stale=False, **fields):
    return dict(id=f"lease-{task}", task=task, agent="codex", scope=["src", "docs"], note="café 🐈",
                worktree=str(root), created_at="2000-01-01T00:00:00Z",
                expires_at="2001-01-01T00:00:00Z" if stale else "2099-01-01T00:00:00Z", **fields)


def run_fixtures(root, source, native, argv_only=False):
    fixtures = root / "fixtures"
    home = fixtures / "home"
    home.mkdir(parents=True)
    env = {key: os.environ[key] for key in ("PATH", "SYSTEMROOT", "WINDIR") if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1",
               PYTHONPATH=str(source / "src"), PYTHONIOENCODING="utf-8", PYTHONUTF8="1")
    python = [sys.executable, "-S", "-B"]
    oah = [*python, "-m", "oah"]
    assert checked([*oah, "--version"], cwd=home, env=env).strip() == "oah 1.7.14"
    native_path = home
    if native:
        git_exe = shutil.which("git")
        assert git_exe is not None
        if os.name == "nt":
            native_path = Path(git_exe).parent
        else:
            native_path = root / "git-only"
            native_path.mkdir()
            (native_path / "git").symlink_to(Path(git_exe).resolve())

    def git(repo, *args):
        return checked(["git", "-C", str(repo), *args], env=env)

    def git_repo(name):
        repo = fixtures / name
        repo.mkdir()
        git(repo, "init", "-q", "-b", "main")
        git(repo, "config", "user.name", "Lease Status Fixture")
        git(repo, "config", "user.email", "fixture@example.invalid")
        git(repo, "commit", "-qm", "initial", "--allow-empty")
        return repo

    def leases(state, *records):
        write_json(state / "leases.json", dict(version=1, leases=records))

    cases = []
    mismatches = []

    def native_env(capture_env):
        found = {key: value for key, value in capture_env.items() if not key.startswith("PYTHON")}
        if found["PATH"] != str(home):
            found["PATH"] = str(native_path)
        for executable in ("python", "python3", "oah-project-tools"):
            assert shutil.which(executable, path=found["PATH"]) is None, (executable, found["PATH"])
        return found

    argv_cases = []
    unsupported = []
    if native is not None:
        argv_repo = git_repo("status argv")
        native_oah = [str(native), "status"]
        released_oah = [*oah, "status"]
        before = inventory(fixtures)
        for args, code, stream, marker, exact in [
            ([], 0, "stdout", "no leases", True),
            (["--json"], 0, "stdout", '"leases"', True),
            (["--j"], 0, "stdout", '"leases"', True),
            (["--js"], 0, "stdout", '"leases"', True),
            (["--jso"], 0, "stdout", '"leases"', True),
            (["--json", "--json"], 0, "stdout", '"leases"', True),
            (["-h"], 0, "stdout", "--json", False),
            (["--help"], 0, "stdout", "--json", False),
            (["--h"], 0, "stdout", "--json", False),
            (["--he"], 0, "stdout", "--json", False),
            (["--hel"], 0, "stdout", "--json", False),
            (["--help", "--"], 0, "stdout", "--json", False),
            (["--invalid-status-option"], 2, "stderr", "--invalid-status-option", False),
            (["--json=1"], 2, "stderr", "--json", False),
            (["extra"], 2, "stderr", "extra", False),
            (["--"], 2, "stderr", "unrecognized arguments: --", True),
            (["--json", "--"], 2, "stderr", "unrecognized arguments: --", True),
        ]:
            released = capture([*released_oah, *args], cwd=argv_repo, env=env)
            assert inventory(fixtures) == before
            actual = capture([*native_oah, *args], cwd=argv_repo, env=native_env(env))
            assert inventory(fixtures) == before
            for result in (released, actual):
                assert result["code"] == code and marker in result[stream], (args, result)
                assert result["stderr" if stream == "stdout" else "stdout"] == "", (args, result)
                assert result[stream].endswith(os.linesep), (args, result)
                if os.name == "nt":
                    assert "\n" not in result[stream].replace("\r\n", ""), (args, result)
            if exact:
                assert actual == released, (args, released, actual)
            argv_cases.append(dict(args=args, comparison="exact" if exact else "exit/stream",
                                   release=released, native=actual))

        if os.name != "nt":
            state = fixtures / "unsupported intent path"
            state.mkdir()
            binding = dict(source="\udc80.md", id="out-of-profile", revision=1,
                           digest="sha256:" + "a" * 64, acs=["AC1"])
            (state / "leases.json").write_bytes(json.dumps(dict(version=1, leases=[
                record("ordinary-first-row", argv_repo),
                record("unsupported-intent", argv_repo, intent=binding),
            ])).encode("ascii"))
            child_env = dict(env, OAH_STATE_DIR=str(state))
            before = inventory(fixtures)
            for args in ([], ["--json"]):
                released = capture([*released_oah, *args], cwd=argv_repo, env=child_env)
                assert inventory(fixtures) == before
                assert released["code"] == 0 and not released["stderr"], released
                assert "ordinary-first-row" in released["stdout"] and "unsupported-intent" in released["stdout"]
                actual = capture([*native_oah, *args], cwd=argv_repo, env=native_env(child_env))
                assert inventory(fixtures) == before
                assert actual == dict(code=69, stdout="", stderr=(
                    "OAH_STATE_UNSUPPORTED: lease status cannot represent this state" + os.linesep
                )), actual
                unsupported.append(dict(args=args, release=released, native=actual))

    if argv_only:
        return fixtures, cases, None, argv_cases, unsupported

    def observe(name, cwd, override, state, *, rows=(), code=0, diagnostic=None, no_git=False, unreadable=None):
        child_env = dict(env)
        if override is not None:
            child_env["OAH_STATE_DIR"] = override
        if no_git:
            child_env["PATH"] = str(home)
        modes = {}
        native_modes = {}
        before = inventory(fixtures, unreadable)
        for mode, args in (("text", []), ("json", ["--json"])):
            result = capture([*oah, "status", *args], cwd=cwd, env=child_env)
            assert inventory(fixtures, unreadable) == before, (name, mode, "status changed fixture paths, metadata or bytes")
            assert result["code"] == code, (name, mode, result)
            if diagnostic is None:
                assert result["stderr"] == "", (name, mode, result)
            else:
                assert result["stdout"] == "" and result["stderr"] == diagnostic + os.linesep, (name, mode, result)
            if native is not None:
                actual = capture([str(native), "status", *args], cwd=cwd, env=native_env(child_env))
                assert inventory(fixtures, unreadable) == before, (name, mode, "native entry point changed fixture state")
                if actual != result:
                    mismatches.append((name, mode, result, actual))
                native_modes[mode] = actual
            modes[mode] = result
        designs = []
        if code == 0:
            records = json.loads(modes["json"]["stdout"])["leases"]
            fields = ("task", "stale", "intent_state", "design_state")
            assert [tuple(row[key] for key in fields) for row in records] == list(rows), (name, modes)
            designs = [(row["design_state"], row["design_reason"]) for row in records]
        case: dict[str, object] = dict(name=name, cwd=str(cwd), home=str(home), override=override, no_git=no_git,
                                      state=None if state is None else str(state), designs=designs, **modes)
        if native is not None:
            case["native"] = native_modes
        cases.append(case)

    absent = git_repo("absent repo")
    (absent / "nested").mkdir()
    observe("absent", absent / "nested", None, absent / ".git/oah")
    assert not (absent / ".git/oah").exists()
    versioned = git_repo("versioned repo")
    leases(versioned / ".git/oah/v1", record("versioned-decoy", versioned))
    observe("ignores-versioned-dir", versioned, None, versioned / ".git/oah")
    repo = git_repo("shared repo")
    nested = repo / "nested"
    nested.mkdir()
    common = repo / ".git/oah"
    leases(common, record("z-expired", repo, stale=True, gates=None, extension="drop this"),
           record("current", repo, generation=3, branch="main", head_at_start="old head",
                  gates=["docs/GATES.md"], dirty_at_start={"src/x": "a" * 64}),
           record("a-expired", repo, stale=True))
    mixed = [("z-expired", True, "unbound", "unbound"), ("current", False, "unbound", "unbound"),
             ("a-expired", True, "unbound", "unbound")]
    observe("mixed-legacy", repo, None, common, rows=mixed)
    observe("empty-override", repo, "", common, rows=mixed)
    other = fixtures / "linked worktree"
    git(repo, "worktree", "add", "-qb", "side", str(other))
    observe("linked-worktree", other, None, common, rows=mixed)
    leases(repo / "override", record("root-decoy", repo))
    relative = nested / "override"
    leases(relative, record("relative", repo))
    observe("relative-override", nested, "override", relative, rows=[("relative", False, "unbound", "unbound")])
    absent_override = fixtures / "no state here"
    observe("absent-absolute-override", other, str(absent_override), absent_override)
    empty = fixtures / "empty state directory"
    empty.mkdir()
    observe("missing-input-files", repo, str(empty), empty)
    observe("outside-git-before-override", home, str(common), None, code=69,
            diagnostic=f"OAH_NOT_A_REPO: {home} is not inside a git repository")
    bare = fixtures / "bare.git"
    checked(["git", "init", "-q", "--bare", str(bare)], env=env)
    observe("bare-repository", bare, str(common), None, code=69,
            diagnostic=f"OAH_NOT_A_REPO: {bare} is not inside a git repository")
    observe("git-unavailable", repo, str(common), None, code=69, no_git=True,
            diagnostic="OAH_GIT_MISSING: git was not found on PATH")

    pending = fixtures / "pending"
    transaction_id = "p" * 32
    write_json(pending / "transaction.json", dict(version=1, transaction_id=transaction_id,
               state=dict(version=1, leases=[]), event=dict(event="note", transaction_id=transaction_id)))
    (pending / "leases.json").write_bytes(b"invalid document")
    (pending / "events.jsonl").write_bytes(b"")
    observe("pending-before-corrupt-lease", repo, str(pending), pending, code=69,
            diagnostic=f"OAH_STATE_PENDING: {pending / 'transaction.json'} needs recovery. "
                       "The next mutating oah command replays it under the state lock.")
    observe("outside-before-pending", home, str(pending), None, code=69,
            diagnostic=f"OAH_NOT_A_REPO: {home} is not inside a git repository")
    broken = fixtures / "broken journal"
    write_json(broken / "transaction.json", {})
    leases(broken, {})
    observe("malformed-journal-before-record", repo, str(broken), broken, code=69,
            diagnostic=f"OAH_STATE_CORRUPT: {broken / 'transaction.json'} is a malformed lease transaction")

    def storage_io(path, number):
        return (f"OAH_STATE_IO: cannot access {path}: [Errno {number}] {os.strerror(number)}: {str(path)!r}. "
                "Check permissions and free disk space, then retry.")

    directory_errno = errno.EACCES if os.name == "nt" else errno.EISDIR
    bad_io = nested / "owner's café state"
    bad_io.mkdir()
    (bad_io / "leases.json").mkdir()
    spelling = f"./{bad_io.name}/./"
    observe("directory-in-place-of-lease", nested, spelling, bad_io, code=69,
            diagnostic=storage_io(Path(spelling) / "leases.json", directory_errno))
    journal_io = fixtures / "journal directory before invalid lease"
    (journal_io / "transaction.json").mkdir(parents=True)
    (journal_io / "leases.json").write_bytes(b"{")
    observe("directory-in-place-of-journal", repo, str(journal_io), journal_io, code=69,
            diagnostic=storage_io(journal_io / "transaction.json", directory_errno))
    file_override = nested / "state file"
    file_override.write_bytes(b"")
    if os.name == "nt":
        observe("file-in-place-of-state-dir", nested, file_override.name, file_override)
    else:
        observe("file-in-place-of-state-dir", nested, file_override.name, file_override, code=69,
                diagnostic=storage_io(Path(file_override.name) / "transaction.json", errno.ENOTDIR))
    denied = fixtures / "unreadable state"
    leases(denied)
    denied_file = denied / "leases.json"
    before = inventory(fixtures)
    with refuse_read(denied_file):
        observe("unreadable-file", repo, str(denied), denied, code=69,
                diagnostic=storage_io(denied_file, errno.EACCES), unreadable=denied_file)
    assert inventory(fixtures) == before, "unreadable-file fixture changed after restoring access"

    def malformed(path):
        return (f"OAH_STATE_CORRUPT: {path / 'leases.json'} holds a malformed lease record; "
                "repair the record before running the command again")

    corrupt = fixtures / "corrupt"
    leases(corrupt, dict(task="missing-required-fields"))
    observe("corrupt-lease", repo, str(corrupt), corrupt, code=69, diagnostic=malformed(corrupt))
    bad = nested / "bad state"
    leases(bad, record("first", repo), dict(record("second", repo), scope=[]))
    observe("malformed-second-relative", nested, "bad state", bad, code=69, diagnostic=malformed(Path("bad state")))
    if os.name != "nt":
        for name, override, state in (
            ("override-double-slash", f"//{bad.as_posix().lstrip('/')}", bad),
            ("override-triple-slash", f"///{bad.as_posix().lstrip('/')}", bad),
            ("override-absolute-trailing", f"{bad}//./", bad),
            ("override-relative-trailing", "./bad state/../bad state/./", nested / "bad state/../bad state"),
        ):
            observe(name, nested, override, state, code=69, diagnostic=malformed(Path(override)))
    duplicate = record("same", repo)
    duplicate_key = '{"version":1,"leases":[' + json.dumps(duplicate)[:-1] + ',"n\\u006fte":""}]}'
    nested_syntax = '{"version":1,\n"leases":[{"design":{"masked":"longer data"}, "café":[0,]}]}'
    masked_syntax = nested_syntax.replace('"design":{"masked":"longer data"}', '"design#0": null')

    def decode_error(raw):
        try:
            json.loads(raw)
        except ValueError as error:
            return str(error)
        raise AssertionError("malformed fixture unexpectedly decoded")

    bad_key = r'"\uX123"'
    excess_digits = '{"version":1,"leases":[],"x":' + ('1' * 4301) + '}'
    for name, raw, reason in (
        ("duplicate-tasks", json.dumps(dict(version=1, leases=[duplicate, duplicate])).encode(),
         "two leases name the same task"),
        ("wrong-version-before-record", b'{"version":2,"leases":[{}]}', "not a version-1 lease list"),
        ("invalid-utf8", b"\xff", "not UTF-8"),
        ("trailing-object-comma", b'{"version":1,"leases":[],}', "an object key was expected"),
        ("lease-record-trailing-comma", b'{"version":1,"leases":[{"note":"x",}]}', "an object key was expected"),
        ("trailing-array-comma", b'{"version":1,"leases":[{},]}', "unbalanced brackets"),
        ("missing-colon", b'{"version" 1,"leases":[]}', "a ':' was expected"),
        ("missing-leases", b'{"version":1}', "there must be exactly one leases member"),
        ("duplicate-leases", b'{"version":1,"leases":[],"leas\\u0065s":[]}', "there must be exactly one leases member"),
        ("non-array-leases", b'{"version":1,"leases":{}}', "an array was expected"),
        ("non-object-entry", b'{"version":1,"leases":[true]}', "an object was expected"),
        ("array-error-before-record", b'{"version":1,"leases":[true,]}', "unbalanced brackets"),
        ("unreadable-key", ('{"version":1,"leases":[{' + bad_key + ':0}]}').encode(),
         f"an unreadable key ({decode_error(bad_key)})"),
        ("unexpected-character", '{"café":?,"leases":[]}'.encode(), "an unexpected character at offset 8"),
        ("duplicate-core-note", duplicate_key.encode(), "its core does not decode: duplicate key 'note'"),
        ("nested-before-outer-duplicate", b'{"version":1,"version":1,"leases":[{"x":{"y":0,"y":1}}]}',
         "its core does not decode: duplicate key 'y'"),
        ("surrogate-duplicate", br'{"version":1,"leases":[{"\ud800":1,"\uD800":2}]}',
         r"its core does not decode: duplicate key '\ud800'"),
        ("masked-core-syntax", nested_syntax.encode(), f"its core does not decode: {decode_error(masked_syntax)}"),
        ("core-integer-limit", excess_digits.encode(), f"its core does not decode: {decode_error(excess_digits)[:120]}"),
    ):
        state = fixtures / name
        state.mkdir()
        (state / "leases.json").write_bytes(raw)
        observe(name, repo, str(state), state, code=69,
                diagnostic=f"OAH_STATE_CORRUPT: {state / 'leases.json'} is not a readable version-1 lease file "
                           f"({reason}); oah never resets it. Repair it by hand, then run the command again")

    saved = fixtures / "escaped nested values"
    saved.mkdir()
    # The binding accepts extra members. Their order and values survive, but their spelling does not.
    intent = {"source": "missing.md", "id": "nested", "revision": 10**23, "digest": "sha256:" + "a" * 64,
              "acs": ["AC2", "AC1"], "z": [{"\ud800": "\udfff", "a": ["\\udfff", {}, None, True, False]}],
              "a": [-0.0, 0.0, 2**-24, -(2**-24), 2**-25, 2**-791, 1e-4, 1e-5, 1e-6, 1.25e-5,
                    -1.25e-5, 1125899906842624.25, -1125899906842624.25, 1e15,
                    9999999999999998.0, 1e16, 1e23, 1e100, 5e-324,
                    1.7976931348623157e308, 2.5]}
    item = dict(record("nested", repo), branch="\ud801", note="café 🐈\x7f\n\r\t\b\f\x00\"\\/\udc80",
                gates=["z", "a\ud800", "\\ud800"], intent=intent)
    raw = json.dumps({"version": 1, "leases": [item]}, separators=(",", ":"))
    raw = raw.replace("caf\\u00e9", r"\u0063af\u00E9").replace("2.5]", "2.5000,-0]").replace("/", r"\/")
    (saved / "leases.json").write_bytes(raw.encode("ascii"))
    observe("escaped-nested", repo, str(saved), saved, rows=[("nested", False, "missing", "unbound")])

    design_repo = git_repo("designed repo")
    designed = fixtures / "designed state"
    design_env = dict(env, OAH_STATE_DIR=str(designed))
    packet = design_repo / PACKET
    packet.parent.mkdir(parents=True)
    packet.write_text(INTENT + "## Scope\n- src\n## Plan\n- initial → codex → high\n## Acceptance\n## Return\n",
                      encoding="utf-8")
    checked([*python, "-c", DESIGN_SETUP], cwd=design_repo, env=design_env)
    git(design_repo, "add", ".")
    git(design_repo, "commit", "-qm", "accepted design packet")
    checked([*oah, "start", "--task", "follow", "--agent", "codex", "--packet", PACKET],
            cwd=design_repo, env=design_env)
    linked = fixtures / "designed linked"
    git(design_repo, "worktree", "add", "-qb", "design-side", str(linked))
    (linked / PACKET).unlink()
    observe("current-intent-and-design", linked, str(designed), designed,
            rows=[("follow", False, "current", "current")])

    bound = json.loads((designed / "leases.json").read_bytes())["leases"][0]
    expired = fixtures / "expired design"
    leases(expired, dict(bound, expires_at="2001-01-01T00:00:00Z"))
    observe("expired-design", design_repo, str(expired), expired, rows=[("follow", True, "current", "required")])
    origin = fixtures / "event-only design origin"
    leases(origin, {key: value for key, value in bound.items() if key != "design"})
    (origin / "events.jsonl").write_bytes((designed / "events.jsonl").read_bytes())
    observe("design-origin-from-events", design_repo, str(origin), origin,
            rows=[("follow", False, "current", "required")])
    unknown = fixtures / "unreadable history"
    leases(unknown, bound)
    (unknown / "events.jsonl").write_bytes(b"unreadable event\n")
    observe("unknown-design-history", design_repo, str(unknown), unknown,
            rows=[("follow", False, "current", "unknown")])
    missing = fixtures / "missing intent"
    leases(missing, dict(bound, worktree=str(linked)))
    observe("missing-recorded-intent", design_repo, str(missing), missing,
            rows=[("follow", False, "missing", "stale")])
    invalid = fixtures / "invalid design"
    leases(invalid, dict(bound, design=None))
    observe("invalid-design", design_repo, str(invalid), invalid, rows=[("follow", False, "current", "invalid")])
    assert not mismatches, mismatches
    return fixtures, cases, denied_file, argv_cases, unsupported


DESIGN_SETUP = """
import datetime as dt
from pathlib import Path
from oah.design.binding import PacketDesign, replace_section
from oah.design.store import open_store
from oah.wiki.notes import scaffold_files

today = dt.date(2026, 1, 1)
for name, body in scaffold_files(today).items():
    path = Path('docs/wiki') / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(body.encode('utf-8') if isinstance(body, str) else body)
store = open_store()
store.add_project('acme', title='Acme', event='status-project', today=today)
revision = store.new('acme', 'booking', title='Booking', parts={'design': 'People book a lesson.\\n'},
                     event='status-design', today=today)
store.accept('acme', 'booking', revision=1, digest=revision.digest, reason='approved', today=today)
path = Path('.oah/tasks/follow/PACKET.md')
design = PacketDesign.of(store.context('acme', 'booking').binding('accepted'))
path.write_text(replace_section(path.read_text(encoding='utf-8'), design), encoding='utf-8')
"""


def main():
    assert sys.implementation.name == "cpython" and sys.version_info[:2] == (3, 14), sys.version
    parser = argparse.ArgumentParser(description="Capture public v1.7.14 status in disposable Git repositories")
    parser.add_argument("--probe", type=Path, help="compiled lease_status Rust integration test binary")
    parser.add_argument("--native", type=Path, help="Rust CLI binary to compare without a configured interpreter")
    parser.add_argument("--argv-only", action="store_true", help="compare public argv and boundary streams only")
    parser.add_argument("--output", type=Path, help="save stdout, stderr and exit statuses")
    args = parser.parse_args()
    if args.argv_only and (not args.native or args.probe):
        parser.error("--argv-only requires --native and cannot be used with --probe")
    # Keep the archive byte-identical to the pinned blobs on Git for Windows.
    git = ["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf", "-C", str(Path(__file__).resolve().parents[3])]
    assert checked([*git, "rev-parse", f"{RELEASE}:src/oah"]).strip() == SOURCE_TREE
    archive = subprocess.check_output([*git, "archive", "--format=tar", RELEASE, "src/oah"])
    with tempfile.TemporaryDirectory(prefix="oah-status-") as temp:
        root = Path(temp).resolve()
        source = root / "source"
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(source, filter="data")
        assert hashlib.sha256((source / "src/oah/lease_cli.py").read_bytes()).digest() == hashlib.sha256(
            subprocess.check_output([*git, "show", f"{RELEASE}:src/oah/lease_cli.py"])).digest()
        fixtures, cases, denied_file, argv_cases, unsupported = run_fixtures(
            root, source, args.native.resolve() if args.native else None, args.argv_only)
        artifact = dict(release=RELEASE, source_tree=SOURCE_TREE, version="oah 1.7.14",
                        file_effects="no paths, bytes, modes, inodes or mtimes changed during status",
                        cases=cases, argv_cases=argv_cases, unsupported=unsupported)
        if args.output:
            write_json(args.output, artifact)
        if args.argv_only:
            exact = sum(case["comparison"] == "exact" for case in argv_cases)
            print(f"{len(argv_cases)} public argv comparisons passed ({exact} exact), "
                  f"{len(unsupported)} unsupported calls refused without partial output, "
                  "file inventories unchanged", flush=True)
            return
        print(f"{len(cases)} fixtures, {len(cases) * 2} baseline CLI calls, file inventories unchanged", flush=True)
        if args.native:
            print(f"{len(cases) * 2} native invocations matched release stdout, stderr and exit code, "
                  f"{len(argv_cases)} argv cases matched exit code and stream, "
                  f"{len(unsupported)} unsupported calls refused without partial output",
                  flush=True)
        if args.probe:
            before = inventory(fixtures)
            cases_path = root / "cases.json"
            write_json(cases_path, artifact)
            with refuse_read(denied_file):
                restricted = inventory(fixtures, denied_file)
                subprocess.run([str(args.probe.resolve()), "--exact", "compare_pinned_status_projection", "--ignored",
                                "--nocapture"], check=True, env=dict(os.environ, OAH_STATUS_CASES=str(cases_path)))
                assert inventory(fixtures, denied_file) == restricted, "the native read changed restricted state"
            assert inventory(fixtures) == before, "the Rust projection changed fixture paths, metadata or bytes"
            print("native status projection left fixture inventory unchanged", flush=True)


if __name__ == "__main__":
    main()
