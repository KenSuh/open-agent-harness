import argparse
import base64
from datetime import datetime, timedelta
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
PAGES = "repo/docs/wiki/designs"
ROOT = "repo/.oah/designs"
JOURNAL = "state/wiki/design-journal.json"
ARCHIVE = "state/wiki/resolved-records"
HISTORY = "state/wiki/design-resolutions.jsonl"
RECORD = f"{ROOT}/sample/project.json"
POINTER = f"{ROOT}/sample/plan/design.json"
PAGE = f"{PAGES}/sample/sample--plan.md"
PROJECT_PAGE = f"{PAGES}/sample.md"

SEED = r"""
from datetime import date, datetime, timezone
from pathlib import Path
import sys

from oah.design.store import open_store
from oah.wiki.notes import scaffold_files

operation, phase = sys.argv[1:]
today = date(2026, 1, 1)
for name, content in scaffold_files(today).items():
    path = Path('docs/wiki') / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(content.encode() if isinstance(content, str) else content)

class Interrupted(Exception):
    pass

def fault(point):
    if point == phase:
        raise Interrupted

store = open_store(now=lambda: datetime(2026, 1, 1, tzinfo=timezone.utc))
project, design = 'sample', 'plan'
def add(**extra):
    return store.add_project(project, title='Original project', event='add', today=today, **extra)

def new(**extra):
    return store.new(project, design, title='Design plan', parts={'design': 'Original text\n',
                     'request': 'Retain original request\n'}, event='new', today=today, **extra)

try:
    if operation == 'registered':
        add(fault=fault)
    elif operation != 'nothing':
        add()
        if operation == 'renamed':
            new()
            store.rename_project(project, title='New project title', event='rename', today=today, fault=fault)
        elif operation == 'created':
            new(fault=fault)
        else:
            initial = new()
            if operation == 'accepted':
                store.accept(project, design, revision=initial.revision, digest=initial.digest,
                             reason='approved fixture', event='accept', today=today, fault=fault)
            else:
                from_wiki = operation == 'saved-wiki'
                if from_wiki:
                    page = Path('docs/wiki/designs/sample/sample--plan.md')
                    page.write_bytes(page.read_bytes().replace(b'Original text', b'Reviewed wiki text'))
                store.save(project, design, expect_revision=initial.revision, expect_digest=initial.digest,
                           reason='verified edit', event='save', today=today, fault=fault, from_wiki=from_wiki,
                           parts=None if from_wiki else {'design': 'Updated text\n'})
except Interrupted:
    pass
else:
    assert operation == 'nothing', (operation, phase)
"""


def environments(root, source):
    executable = shutil.which("git")
    assert executable is not None
    git = Path(executable).absolute()
    env = {name: os.environ[name] for name in ("SystemRoot", "WINDIR") if name in os.environ}
    env.update(PATH=str(git.parent), HOME=str(root / "home"), USERPROFILE=str(root / "home"),
               XDG_CONFIG_HOME=str(root / "home"), GIT_CONFIG_GLOBAL=os.devnull,
               GIT_CONFIG_SYSTEM=os.devnull, GIT_CONFIG_NOSYSTEM="1", GIT_CEILING_DIRECTORIES=str(root),
               GIT_ALLOW_PROTOCOL="file", GIT_TERMINAL_PROMPT="0", GIT_CONFIG_COUNT="2",
               GIT_CONFIG_KEY_0="core.autocrlf", GIT_CONFIG_VALUE_0="false",
               GIT_CONFIG_KEY_1="core.hooksPath", GIT_CONFIG_VALUE_1=str(root / "home" / "empty-hooks"),
               OAH_STATE_DIR=str(root / "state"), TZ="UTC")
    oracle = dict(env, PYTHONPATH=str(source / "src"), PYTHONUTF8="1", PYTHONIOENCODING="utf-8")
    native = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(root / "missing-python"))
    return git, oracle, native


def capture(argv, **kwargs):
    result = subprocess.run(argv, capture_output=True, timeout=60, **kwargs)
    return result.returncode, result.stdout.decode("utf-8"), result.stderr.decode("utf-8")


def checked(argv, **kwargs):
    code, stdout, stderr = capture(argv, **kwargs)
    assert code == 0, (argv, code, stderr)
    return stdout


def git_run(root, source, *args):
    git, env, _ = environments(root, source)
    return checked([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", *args],
                   cwd=root / "repo", env=env)


def inventory(root):
    return {path.relative_to(root).as_posix(): path.read_bytes()
            for name in ("repo/.oah", "repo/docs", "state", "home", "repo/.git", "caller", "other-clone")
            for path in (root / name).rglob("*") if path.is_file()}


def delta(before, after):
    return {name for name in before.keys() | after.keys() if before.get(name) != after.get(name)}


def replace_text(path, old, new):
    data = path.read_bytes()
    assert old in data, path
    path.write_bytes(data.replace(old, new))


def revision_files(number):
    return {f"{ROOT}/sample/plan/revisions/r{number}/{name}" for name in
            ("revision.json", "design.md", "request.md")}


def custom_setup(root, source, case):
    if case in ("wrong-branch", "wrong-branch-resolved"):
        git_run(root, source, "switch", "-qc", "other")
    elif case in ("missing-worktree", "missing-worktree-resolved"):
        path = root / JOURNAL
        data = json.loads(path.read_bytes())
        data["root"] = str(root / "retired-worktree")
        path.write_bytes(json.dumps(data).encode())
    elif case == "other-clone":
        shutil.copytree(root / "repo", root / "other-clone")
        path = root / JOURNAL
        data = json.loads(path.read_bytes())
        data["root"] = str(root / "other-clone")
        path.write_bytes(json.dumps(data).encode())
    elif case == "linked-caller":
        git_run(root, source, "worktree", "add", "-qb", "observer", str(root / "caller"))
    elif case == "moved-wiki":
        shutil.copytree(root / "repo/docs/wiki", root / "repo/docs/moved")
        (root / "repo/.oah/config.toml").write_bytes(b'[wiki]\ndir = "docs/moved"\n')
    elif case == "pointer-conflict":
        (root / POINTER).write_bytes((root / POINTER).read_bytes() + b"\n")
    elif case == "immutable-conflict":
        path = root / f"{ROOT}/sample/plan/revisions/r2/design.md"
        path.parent.mkdir(parents=True)
        path.write_bytes(b"User's independent revision file\n")
    elif case == "manual-resolution":
        (root / POINTER).write_bytes((root / POINTER).read_bytes() + b"\n")
        history = root / HISTORY
        history.write_bytes(b'{"earlier": "retain these bytes"}\n')
    elif case == "unverified-resolution":
        (root / POINTER).write_bytes(b"invalid pointer\n")
    elif case == "edited-page":
        replace_text(root / PAGE, b"Original text", b"User owns this draft")
        with (root / PROJECT_PAGE).open("ab") as handle:
            handle.write(b"\nPreserve project notes below the list.\n")
    elif case == "foreign-project-page":
        (root / PROJECT_PAGE).write_bytes(b"Project page is user-owned.\n")
    elif case == "changed-since-wiki-save":
        replace_text(root / PAGE, b"Reviewed wiki text", b"Newer independent wiki edit")
    elif case == "invalid-index":
        (root / INDEX).write_bytes(b"<!-- OAH:DESIGN_INDEX:BEGIN -->\n")
    elif case == "missing-log":
        (root / LOG).rename(root / f"{LOG}.saved")
    elif case == "wiki-rollover-pending":
        (root / JOURNAL).with_name("rollover-journal.json").write_bytes(b'{"phase":"prepared"}')
    elif case == "archived-log":
        log = root / LOG
        data = log.read_bytes()
        marker = b"<!-- OAH:LOG_INSERT_BELOW -->\n"
        header, entries = data.split(marker, 1)
        start = entries.index(b"## ")
        end = entries.index(b"\n## ", start) + 1
        log.write_bytes(header + marker + entries[:start] + entries[end:])
        log.with_name("log_archive_01.md").write_bytes(b"# Archive\n\n" + marker + entries[start:end])
    elif case == "corrupt-journal":
        (root / JOURNAL).write_bytes(b"{")
    elif case == "null-journal":
        path = root / JOURNAL
        path.parent.mkdir(parents=True)
        path.write_bytes(b"null\n")
    elif case == "unknown-journal":
        path = root / JOURNAL
        data = json.loads(path.read_bytes())
        data["version"] = 2
        path.write_bytes(json.dumps(data).encode())


def checked_archive(root, before, after, output):
    files = [name for name in delta(before, after) if name.startswith(f"{ARCHIVE}/")]
    assert len(files) == 1 and re.fullmatch(r"design-journal-\d{8}T\d{6}\.\d{6}Z\.json", Path(files[0]).name)
    archived = files[0]
    assert after[archived] == before[JOURNAL]
    assert after[HISTORY].startswith(before.get(HISTORY, b""))
    line = after[HISTORY].splitlines()[-1]
    row = json.loads(line)
    assert line == json.dumps(row, ensure_ascii=False, sort_keys=True).encode()
    journal = json.loads(before[JOURNAL])
    stamp = datetime.fromisoformat(row.pop("at"))
    assert stamp.utcoffset() == timedelta() and stamp.microsecond == 0
    assert row.pop("resolved_journal") == str(root / archived)
    values = {key: journal[key] for key in ("kind", "project", "design", "event")}
    assert row == dict(values, version=1, log_key=journal["log"]["key"],
                       worktree="missing" if not Path(journal["root"]).exists() else "present")
    expected_changes = {archived, JOURNAL, HISTORY}
    assert delta(before, after) == expected_changes, delta(before, after)
    return output.replace(str(root / archived), "<archive>"), {JOURNAL, HISTORY, ARCHIVE}


def run_case(root, source, native, case, operation, phase, code=0, changes=(), resolved=False):
    root.mkdir()
    seed = root / "seed"
    for folder in ("home", "repo", "state"):
        (seed / folder).mkdir(parents=True)
    git_run(seed, source, "init", "-qb", "main")
    git_run(seed, source, "commit", "--allow-empty", "-qm", "Synthetic empty base")
    python = [sys.executable, "-S", "-B"]
    _, oracle_env, _ = environments(seed, source)
    checked([*python, "-c", SEED, operation, phase], cwd=seed / "repo", env=oracle_env)
    expected_changes = set(changes)
    results = []
    for engine, command in (("oracle", [*python, "-m", "oah"]), ("native", [native])):
        fixture = root / engine
        shutil.copytree(seed, fixture)
        journal_path = fixture / JOURNAL
        if journal_path.is_file():
            journal_path.write_bytes(journal_path.read_bytes().replace(
                json.dumps(str(seed))[1:-1].encode(), json.dumps(str(fixture))[1:-1].encode()))
        custom_setup(fixture, source, case)
        _, oracle_env, native_env = environments(fixture, source)
        env = oracle_env if engine == "oracle" else native_env
        if case == "worker":
            env = dict(env, OAH_WORKER="1")
        before = inventory(fixture)
        args = ["design", "recover"] + (["--resolved"] if resolved else [])
        if case == "help":
            args.append("--help")
        cwd = fixture / ("caller" if case == "linked-caller" else "repo")
        run = capture([*command, *args], cwd=cwd, env=env)
        after = inventory(fixture)
        assert run[0] == code, (case, engine, run)
        changed = delta(before, after)
        output = run[1]
        if resolved and code == 0 and JOURNAL in before:
            output, changed = checked_archive(fixture, before, after, output)
            expected_changes = {JOURNAL, HISTORY, ARCHIVE}
            assert checked([*command, *args], cwd=cwd, env=env).strip() == (
                "OAH_DESIGN_RECOVER_NOTHING nothing to recover")
            assert inventory(fixture) == after
        elif code == 0 and JOURNAL in before and case not in ("help", "null-journal"):
            journal = json.loads(before[JOURNAL])
            log = LOG.replace("/wiki/", "/moved/") if case == "moved-wiki" else LOG
            marker = f"<!-- oah-design: {journal['log']['key']} -->".encode()
            archive = after.get(Path(log).with_name("log_archive_01.md").as_posix(), b"")
            assert after[log].count(marker) + archive.count(marker) == 1
            pointer = RECORD if journal["design"] is None else POINTER
            assert after[pointer] == base64.b64decode(journal["pointer"]["after"])
            assert checked([*command, "design", "recover"], cwd=cwd, env=env).strip() == (
                "OAH_DESIGN_RECOVER_NOTHING nothing to recover")
            assert inventory(fixture) == after
        assert changed == expected_changes, (case, engine, changed, expected_changes)
        if code and JOURNAL in before:
            assert after[JOURNAL] == before[JOURNAL]
        results.append((output.replace(str(fixture), "<fixture>"), run[2].replace(str(fixture), "<fixture>"),
                        {name: after[name] for name in changed - {JOURNAL, HISTORY, ARCHIVE}}))
    assert results[0] == results[1], (case, results[0][:2], results[1][:2],
                                      delta(results[0][2], results[1][2]))
    print(f"{case}: exit {code}, exact fixture changes {sorted(expected_changes)}", flush=True)


def main():
    parser = argparse.ArgumentParser(description="Replay pinned design recovery in disposable repositories")
    parser.add_argument("--native", type=Path, required=True)
    parser.add_argument("--case", action="append")
    args = parser.parse_args()
    native = args.native.resolve()
    repo = Path(__file__).resolve().parents[3]
    git = ["git", "-C", str(repo)]
    assert checked([*git, "rev-parse", f"{RELEASE}:src/oah"]).strip() == SOURCE_TREE
    data = subprocess.check_output([*git, "-c", "core.autocrlf=false", "-c", "core.eol=lf",
                                    "archive", "--format=tar", RELEASE, "src/oah"])
    with tempfile.TemporaryDirectory(prefix="oah-design-recovery-") as tmp:
        root = Path(tmp).resolve()
        source = root / "source"
        with tarfile.open(fileobj=io.BytesIO(data)) as archive:
            archive.extractall(source, filter="data")
        assert checked([sys.executable, "-S", "-B", "-m", "oah", "--version"],
                       cwd=source, env=dict(PYTHONPATH=str(source / "src"))).strip() == "oah 1.7.14"
        kwargs = (source, native)
        cases = []

        def run(case, *args, **options):
            cases.append((case, args, options))

        run("help", "nothing", "", changes=())
        run("nothing", "nothing", "", changes={"state/wiki/.lock"})
        run("nothing-resolved", "nothing", "", changes={"state/wiki/.lock"}, resolved=True)
        run("null-journal", "nothing", "", changes={"state/wiki/.lock"})
        run("worker", "saved", "journal-written", code=1)
        wiki_add = {PROJECT_PAGE, INDEX, LOG, JOURNAL}
        run("add-before-pointer", "registered", "journal-written", changes=wiki_add | {f"{ROOT}/README.md", RECORD})
        run("add-after-pointer", "registered", "pointer-written", changes=wiki_add | {f"{ROOT}/README.md"})
        wiki_rename = wiki_add | {PAGE}
        run("rename-before-pointer", "renamed", "journal-written", changes=wiki_rename | {RECORD})
        run("rename-after-pointer", "renamed", "pointer-written", changes=wiki_rename)
        run("linked-caller", "renamed", "pointer-written", changes=wiki_rename)
        run("create-before-pointer", "created", "journal-written", changes=wiki_rename | revision_files(1) | {POINTER})
        run("create-after-pointer", "created", "pointer-written", changes=wiki_rename)
        wiki_revision = {PAGE, PROJECT_PAGE, LOG, JOURNAL}
        run("save-before-pointer", "saved", "journal-written", changes=wiki_revision | revision_files(2) | {POINTER})
        run("save-after-immutable", "saved", "revision-published", changes=wiki_revision | {POINTER})
        run("save-after-pointer", "saved", "pointer-written", changes=wiki_revision)
        run("after-log", "saved", "log-written", changes={JOURNAL})
        run("archived-log", "saved", "log-written", changes={JOURNAL})
        run("accept-before-pointer", "accepted", "journal-written",
            changes={PROJECT_PAGE, LOG, JOURNAL, POINTER, f"{ROOT}/sample/plan/acceptances/a1.json"})
        run("accept-after-pointer", "accepted", "pointer-written", changes={PROJECT_PAGE, LOG, JOURNAL})
        run("edited-page", "saved", "pointer-written", changes={PROJECT_PAGE, LOG, JOURNAL})
        run("foreign-project-page", "saved", "pointer-written", changes={PAGE, LOG, JOURNAL})
        run("wiki-save", "saved-wiki", "pointer-written", changes=wiki_revision)
        run("changed-since-wiki-save", "saved-wiki", "pointer-written", changes={PROJECT_PAGE, LOG, JOURNAL})
        run("moved-wiki", "renamed", "pointer-written", changes={
            name.replace("/wiki/", "/moved/") if name.startswith("repo/") else name for name in wiki_rename})
        for case in ("wrong-branch", "missing-worktree", "other-clone", "pointer-conflict",
                     "immutable-conflict", "missing-log", "wiki-rollover-pending", "unknown-journal", "corrupt-journal"):
            run(case, "saved", "journal-written", code=69)
        run("invalid-index", "saved", "journal-written", code=1)
        run("wrong-branch-resolved", "saved", "journal-written", code=69, resolved=True)
        run("unverified-resolution", "saved", "journal-written", code=69, resolved=True)
        run("missing-worktree-resolved", "saved", "journal-written", resolved=True)
        run("manual-resolution", "saved", "journal-written", resolved=True)
        if args.case:
            assert set(args.case) <= {case for case, _, _ in cases}, args.case
            cases = [item for item in cases if item[0] in args.case]
        for case, positionals, options in cases:
            run_case(root / case, *kwargs, case, *positionals, **options)
    print(f"{len(cases)} design recovery cases matched pinned v1.7.14 ({RELEASE}) on {sys.platform}")


if __name__ == "__main__":
    main()
