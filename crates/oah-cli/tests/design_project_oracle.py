import argparse
from datetime import datetime, timedelta
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile

RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
INDEX = "repo/docs/wiki/index.md"
LOG = "repo/docs/wiki/log.md"
ROOT = "repo/.oah/designs"
PAGES = "repo/docs/wiki/designs"
JOURNAL = "state/wiki/design-journal.json"
HOLD_LOCK = "\n".join((
    "from pathlib import Path",
    "import os",
    "import sys",
    "from oah.lockfile import StateLock",
    "with StateLock(Path(os.environ['OAH_STATE_DIR']) / 'wiki/.lock'):",
    "    print('locked', flush=True)",
    "    sys.stdin.buffer.read()",
))


def capture(argv, **kwargs):
    result = subprocess.run(argv, capture_output=True, timeout=60, **kwargs)
    return result.returncode, result.stdout.decode("utf-8"), result.stderr.decode("utf-8")


def checked(argv, **kwargs):
    code, stdout, stderr = capture(argv, **kwargs)
    assert code == 0, (argv, code, stderr)
    return stdout


def canonical(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode()


def replay(root, source, native):
    home, repo, state = (root / name for name in ("home", "repo", "state"))
    for folder in home, repo, state:
        folder.mkdir()
    git_command = shutil.which("git")
    assert git_command is not None
    git = Path(git_command).absolute()
    git_path = git.parent
    if os.name != "nt":
        git_path = root / "bin"
        git_path.mkdir()
        (git_path / "git").symlink_to(git)
    env = {name: os.environ[name] for name in ("SystemRoot", "WINDIR") if name in os.environ}
    env.update(PATH=str(git_path), HOME=str(home), USERPROFILE=str(home), XDG_CONFIG_HOME=str(home),
               GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_SYSTEM=os.devnull, GIT_CONFIG_NOSYSTEM="1",
               GIT_CEILING_DIRECTORIES=str(root), GIT_ALLOW_PROTOCOL="file", GIT_TERMINAL_PROMPT="0",
               GIT_CONFIG_COUNT="2",
               GIT_CONFIG_KEY_0="core.autocrlf", GIT_CONFIG_VALUE_0="false",
               GIT_CONFIG_KEY_1="core.hooksPath", GIT_CONFIG_VALUE_1=str(home / "empty-hooks"),
               OAH_STATE_DIR=str(state), TZ="UTC")
    oracle_env = dict(env, PYTHONPATH=str(source / "src"), PYTHONUTF8="1", PYTHONIOENCODING="utf-8")
    python = [sys.executable, "-S", "-B"]
    oracle = [*python, "-m", "oah"]
    assert checked([*oracle, "--version"], cwd=repo, env=oracle_env).strip() == "oah 1.7.14"
    native_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(home / "missing-python"))
    cases = []

    def git_run(*args):
        return checked([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", *args],
                       cwd=repo, env=env)

    def inventory():
        paths = (repo / ".oah", repo / "docs", state, home)
        return {path.relative_to(root).as_posix(): path.read_bytes()
                for folder in paths for path in folder.rglob("*") if path.is_file()}

    def change(before, after):
        return {path for path in before.keys() | after.keys() if before.get(path) != after.get(path)}

    def reset(before, after):
        for name in change(before, after):
            if name in before:
                (root / name).write_bytes(before[name])
            else:
                (root / name).unlink()

    def normalize_registration(data, project, *, auto_event=False):
        record_path = f"{ROOT}/{project}/project.json"
        record = json.loads(data[record_path])
        stamp = datetime.fromisoformat(record["created_at"])
        assert stamp.utcoffset() == timedelta(0) and stamp.microsecond == 0
        assert re.fullmatch("[0-9a-f]{32}", record["uid"])
        if auto_event:
            assert re.fullmatch("[0-9a-f]{16}", record["event"])
        digest = "sha256:" + hashlib.sha256(canonical({"title": record["title"]})).hexdigest()
        key = hashlib.sha256(canonical(dict(kind="registered", uid=record["uid"], project=project,
                                            design="", revision=1, digest=digest))).hexdigest()
        assert data[LOG].count(f"<!-- oah-design: {key} -->".encode()) == 1
        result = dict(data)
        result[LOG] = result[LOG].replace(key.encode(), b"<registration-key>")
        result[record_path] = result[record_path].replace(record["uid"].encode(), b"<uid>").replace(
            record["created_at"].encode(), b"<created-at>")
        if auto_event:
            result[record_path] = result[record_path].replace(record["event"].encode(), b"<event>")
        return result

    def compare(label, *args, changed=(), code=0, registered=None, worker=False, cwd=repo):
        before = inventory()
        expected = capture([*oracle, "design", *args], cwd=cwd,
                           env=dict(oracle_env, **({"OAH_WORKER": "1"} if worker else {})))
        reference = inventory()
        reset(before, reference)
        assert inventory() == before
        actual = capture([native, "design", *args], cwd=cwd,
                         env=dict(native_env, **({"OAH_WORKER": "1"} if worker else {})))
        live = inventory()
        assert expected == actual and actual[0] == code, (label, expected, actual)
        assert change(before, reference) == change(before, live) == set(changed), (
            label, change(before, reference), change(before, live), changed)
        if registered:
            reference = normalize_registration(reference, registered, auto_event="--event" not in args)
            live = normalize_registration(live, registered, auto_event="--event" not in args)
        assert live == reference, (label, change(reference, live))
        cases.append((label, actual[0], sorted(changed)))
        return actual

    def locked_call(argv, child_env):
        with subprocess.Popen([*python, "-c", HOLD_LOCK], cwd=repo, env=oracle_env,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as locker:
            assert locker.stdout is not None and locker.stdin is not None
            assert locker.stdout.readline().strip() == b"locked"
            result = capture(argv, cwd=repo, env=child_env)
            locker.stdin.close()
        assert locker.returncode == 0, "could not release fixture lease lock"
        return result

    git_run("init", "-qb", "main")
    git_run("commit", "--allow-empty", "-qm", "Initial")
    for suffix in (("project",), ("project", "add"), ("project", "rename")):
        report = compare("help " + " ".join(suffix), *suffix, "--help")
        assert capture([native, "help", "design", *suffix], cwd=repo, env=native_env) == report
        assert capture([native, "--", "design", *suffix, "-h"], cwd=repo, env=native_env) == report
    compare("missing command", "project", code=2)
    compare("unknown command", "project", "drop", code=2)
    compare("missing arguments", "project", "add", code=2)
    compare("missing option value", "project", "add", "sample", "--title", code=2)
    compare("outside git", "project", "add", "sample", "--title", "Sample", code=69, cwd=home)
    compare("worker refused", "project", "add", "sample", "--title", "Sample", worker=True, code=1)
    compare("invalid selector", "project", "add", "not_valid", "--title", "Sample", code=1)
    compare("invalid title", "project", "rename", "sample", "--title=", code=1)
    compare("invalid event", "project", "add", "sample", "--title", "Sample", "--event", "?", code=1)
    compare("missing wiki", "project", "add", "sample", "--title", "Sample", code=69,
            changed=("state/wiki/.lock",))
    checked([*python, "-c", """
from datetime import date
from pathlib import Path
from oah.wiki.notes import scaffold_files
for name, data in scaffold_files(date(2026, 1, 1)).items():
    path = Path('docs/wiki') / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data.encode() if isinstance(data, str) else data)
"""], cwd=repo, env=oracle_env)
    sample_record = f"{ROOT}/sample/project.json"
    sample_page = f"{PAGES}/sample.md"
    add = ("project", "add", "sample", "--title", " 예약 Sample ", "--event", "register")
    rename = ("project", "rename", "sample", "--title", "예약 Renamed", "--event", "rename")
    compare("unregistered rename", *rename, code=1)
    compare("register", *add, changed=(f"{ROOT}/README.md", sample_record, sample_page, INDEX, LOG),
            registered="sample")
    compare("repeat add", *add)
    compare("already registered with another title", "project", "add", "sample", "--title", "Other", code=1)
    empty_record = f"{ROOT}/empty/project.json"
    empty_page = f"{PAGES}/empty.md"
    compare("register with generated event", "project", "add", "empty", "--title", "Empty",
            changed=(empty_record, empty_page, INDEX, LOG), registered="empty")
    checked([*python, "-c", r"""
from oah.design.store import open_store
store = open_store()
for design in ('clean', 'edited', 'foreign'):
    store.new('sample', design, title=design.title(), parts={'design': 'Original text\n'}, event=design)
"""], cwd=repo, env=oracle_env)
    clean, edited, foreign = (f"{PAGES}/sample/sample--{name}.md" for name in ("clean", "edited", "foreign"))
    (root / edited).write_bytes((root / edited).read_bytes().replace(b"Original text", b"Human edit"))
    (root / foreign).write_bytes(b"# Human-owned page\n")
    marker = b"\nNotes kept below the generated list.\n"
    (root / sample_page).write_bytes((root / sample_page).read_bytes() + marker)
    git_run("add", ".")
    git_run("commit", "-qm", "Add synthetic designs")
    git_run("switch", "-qc", "side")
    compare("rename on another branch", *rename, code=1)
    compare("repeat add on another branch", *add)
    git_run("switch", "-q", "--detach")
    compare("detached rename", *rename, code=1)
    compare("detached add", "project", "add", "detached", "--title", "Detached", code=1)
    git_run("switch", "-q", "main")

    prior = (root / sample_page).read_bytes()
    (root / sample_page).write_bytes(b"# Handwritten project page\n")
    compare("foreign project page blocks rename", *rename, code=1)
    (root / sample_page).write_bytes(prior)
    prior = (root / INDEX).read_bytes()
    (root / INDEX).write_bytes(prior + b"\n<!-- OAH:DESIGN_INDEX:END -->\n")
    compare("invalid index blocks rename", *rename, code=1)
    (root / INDEX).write_bytes(prior)
    old_log = (root / LOG).read_bytes()
    (root / LOG).unlink()
    compare("missing log blocks rename", *rename, code=69)
    (root / LOG).write_bytes(old_log)
    result = compare("rename with clean, edited, and foreign designs", *rename,
                     changed=(sample_record, sample_page, clean, INDEX, LOG))
    assert "warning OAH_DESIGN_UNREGISTERED_EDIT" in result[1]
    assert "warning OAH_DESIGN_PAGE_FOREIGN" in result[1]
    assert (root / sample_page).read_bytes().endswith(marker)
    compare("unchanged title", *rename)

    label = "Python wiki lock blocks project writes"
    before = inventory()
    expected = locked_call([*oracle, "design", *rename], oracle_env)
    reference = inventory()
    assert change(before, reference) == set() and reference == before, (label, change(before, reference))
    before = inventory()
    actual = locked_call([native, "design", *rename], native_env)
    live = inventory()
    assert expected == actual and actual[0] == 1, (label, expected, actual)
    assert change(before, live) == set(), (label, change(before, live))
    assert live == before
    assert actual[2].startswith("OAH_WIKI_BUSY:")
    cases.append((label, actual[0], []))

    journal = root / JOURNAL
    for payload in (b"{", b"null", b'{"kind":"renamed","project":"sample","design":null}'):
        journal.write_bytes(payload)
        compare(f"pending design journal {payload!r}", *rename, code=69)
        assert journal.read_bytes() == payload
    journal.unlink()
    rollover = journal.with_name("rollover-journal.json")
    rollover.write_bytes(b'{"phase":"prepared","reason":"fixture"}')
    compare("pending wiki rollover", *rename, code=69)
    rollover.unlink()

    pages = root / PAGES
    backup = pages.with_name("designs-backup")
    pages.rename(backup)
    pages.write_bytes(b"Fixture blocks publication after the metadata pointer")
    interrupted = ("project", "rename", "empty", "--title", "Interrupted", "--event", "interrupted")
    pinned = root / "pinned-interruption"
    for name in ("repo", "state"):
        shutil.copytree(root / name, pinned / name)
    pinned_env = dict(oracle_env, OAH_STATE_DIR=str(pinned / "state"))
    prior = inventory()
    expected = capture([*oracle, "design", *interrupted], cwd=pinned / "repo", env=pinned_env)
    actual = capture([native, "design", *interrupted], cwd=repo, env=native_env)
    assert actual == (expected[0], *(text.replace(str(pinned), str(root)) for text in expected[1:]))
    assert actual[0] == 69 and change(prior, inventory()) == {empty_record, JOURNAL}
    cases.append(("pointer published before interrupted page publication", 69, [empty_record, JOURNAL]))
    assert (root / empty_record).read_bytes() == (pinned / empty_record).read_bytes()
    pending = []
    for fixture in (root, pinned):
        data = json.loads((fixture / JOURNAL).read_bytes())
        date = datetime.fromisoformat(data.pop("created_at"))
        assert date.utcoffset() == timedelta(0)
        for key in ("root", "common_dir"):
            data[key] = Path(data[key]).relative_to(fixture).as_posix()
        pending.append(data)
    assert pending[0] == pending[1]
    assert json.loads((root / empty_record).read_bytes())["title"] == "Interrupted"
    journal_before = journal.read_bytes()
    pages.unlink()
    backup.rename(pages)
    compare("retry refuses after pointer publication", *interrupted, code=69)
    assert journal.read_bytes() == journal_before
    prior = inventory()
    recovered = checked([native, "design", "recover"], cwd=repo, env=native_env)
    assert recovered.startswith("OAH_DESIGN_RECOVERED renamed empty/-:"), recovered
    assert change(prior, inventory()) == {empty_page, INDEX, LOG, JOURNAL}
    pinned_pages = pinned / PAGES
    pinned_pages.unlink()
    pinned_pages.with_name("designs-backup").rename(pinned_pages)
    assert recovered == checked([*oracle, "design", "recover"], cwd=pinned / "repo", env=pinned_env)
    assert not (pinned / JOURNAL).exists()
    for name in (empty_page, INDEX, LOG):
        assert (root / name).read_bytes() == (pinned / name).read_bytes(), name
    assert (root / LOG).read_bytes().count(b"Design project empty renamed") == 1
    compare("repeat after native recovery of native project write", *interrupted)
    return cases


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--native", type=Path, required=True)
    args = parser.parse_args()
    repository = Path(__file__).resolve().parents[3]
    git = ["git", "-C", repository]
    assert checked([*git, "rev-parse", f"{RELEASE}:src/oah"]).strip() == SOURCE_TREE
    archive = subprocess.check_output([*git, "-c", "core.autocrlf=false", "-c", "core.eol=lf",
                                       "archive", "--format=tar", RELEASE, "src/oah"])
    with tempfile.TemporaryDirectory(prefix="oah-design-project-") as temp:
        root = Path(temp).resolve()
        source = root / "source"
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(source, filter="data")
        cases = replay(root, source, args.native.resolve())
    for name, code, changed in cases:
        print(json.dumps(dict(case=name, exit_code=code, changed=changed), ensure_ascii=False))
    print(f"{len(cases)} native and pinned CLI cases matched stdout, stderr, exit code and file changes")


if __name__ == "__main__":
    main()
