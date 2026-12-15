import argparse
import io
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile

from .design_recovery_oracle import (
    INDEX, JOURNAL, LOG, PAGES, RELEASE, ROOT, SEED as RECOVERY_SEED, SOURCE_TREE,
    capture, checked, delta, environments, git_run, replace_text,
)
from .packet_new_oracle import remove_fixture_tree

PYTHON = [sys.executable, "-S", "-B"]
LOCK = "state/wiki/.lock"
ALPHA = f"{PAGES}/alpha.md"
BETA = f"{PAGES}/beta.md"
PLAN = f"{PAGES}/alpha/alpha--plan.md"
EXTRA = f"{PAGES}/alpha/alpha--extra.md"
OTHER = f"{PAGES}/beta/beta--plan.md"
BEGIN = b"<!-- OAH:DESIGN_INDEX:BEGIN -->"
END = b"<!-- OAH:DESIGN_INDEX:END -->"
SEED = r"""
from datetime import date, datetime, timezone
from pathlib import Path
import sys

from oah.design.store import open_store
from oah.wiki.notes import scaffold_files

today = date(2026, 1, 1)
for name, content in scaffold_files(today).items():
    path = Path("docs/wiki") / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(content.encode() if isinstance(content, str) else content)

if sys.argv[1] == "empty":
    sys.exit(0)

store = open_store(now=lambda: datetime(2026, 1, 1, tzinfo=timezone.utc))
for name, title in (("beta", "Other project"), ("alpha", "프로젝트")):
    store.add_project(name, title=title, event=f"add-{name}", today=today)
    store.new(name, "plan", title="Plan", parts={"design": "Original text\n"},
              event=f"new-{name}", today=today)
store.new("alpha", "extra", title="Extra", parts={"design": "Extra text\n"}, event="extra", today=today)
page = Path("docs/wiki/designs/alpha/alpha--plan.md")
before = page.read_bytes()
ref = store.context("alpha", "plan").current
store.save("alpha", "plan", expect_revision=ref.revision, expect_digest=ref.digest,
           reason="update", parts={"design": "Updated text\n"}, event="save", today=today)
if sys.argv[1] == "stale":
    page.write_bytes(before)
"""

LOCK_HOLDER = """
from pathlib import Path
import sys
from oah.lockfile import StateLock

with StateLock(Path(sys.argv[1])):
    print("locked", flush=True)
    sys.stdin.buffer.read(1)
"""


def inventory(root):
    return {path.relative_to(root).as_posix(): path.read_bytes()
            for path in root.rglob("*") if path.is_file()}


def prepare(root, case):
    if case == "empty-block":
        (root / INDEX).write_bytes(b"# Keep\r\n\r\n" + BEGIN + b"\r\nDesigns:\r\n"
                                   b"- [[designs/old|Old]]\r\n" + END + b"\r\n\r\nKeep this.\r\n")
    elif case in ("multi", "project", "design"):
        (root / EXTRA).unlink()
        (root / OTHER).unlink()
        (root / BETA).unlink()
        (root / INDEX).write_bytes(b"# Human index\r\n\r\nKeep this.\r\n")
        page = root / ALPHA
        page.write_bytes(page.read_bytes().replace(b"\n", b"\r\n") + b"\r\nMy project notes.\r\n")
        replace_text(page, b"|Extra]]", b"|Older title]]")
    elif case == "preserve-pages":
        replace_text(root / PLAN, b"Updated text", b"Human edits")
        (root / EXTRA).write_bytes(b"# Foreign design page\r\n\r\nKeep this.\r\n")
        (root / ALPHA).write_bytes(b"# Foreign project page\r\n")
        (root / OTHER).unlink()
    elif case == "corrupt-design":
        (root / f"{ROOT}/alpha/plan/revisions/r2/design.md").write_bytes(b"Damaged part\n")
        (root / EXTRA).unlink()
        (root / BETA).unlink()
    elif case == "corrupt-project":
        (root / f"{ROOT}/alpha/project.json").write_bytes(b'{}\n')
        (root / OTHER).unlink()
    elif case == "index-markers":
        (root / INDEX).write_bytes(BEGIN + b"\n")
        (root / EXTRA).unlink()
    elif case == "project-markers":
        replace_text(root / ALPHA, b"<!-- OAH:DESIGN_LIST:END -->", b"<!-- not the end -->")
        (root / EXTRA).unlink()
    elif case == "missing-index":
        (root / INDEX).unlink()
    elif case == "missing-log":
        (root / LOG).unlink()
    elif case == "moved-wiki":
        wiki = root / "repo/docs/moved"
        wiki.mkdir()
        (wiki / "index.md").write_bytes(b"Human index\r\n")
        shutil.copyfile(root / LOG, wiki / "log.md")
        (root / "repo/.oah/config.toml").write_bytes(b'[wiki]\ndir = "docs/moved"\n')
    elif case in ("rollover", "corrupt-journal", "null-journal"):
        journal = root / JOURNAL
        if case == "rollover":
            journal = journal.with_name("rollover-journal.json")
        journal.write_bytes({"rollover": b'{"phase":"prepared"}', "corrupt-journal": b"{",
                             "null-journal": b"null\n"}[case])


def statuses(command, args, root, env, oracle_env, case, observations, expected_changes):
    argv = [*command, "design", "reconcile", *args]
    cwd = root / "repo"
    before = inventory(root)
    results = []
    for attempt, (code, line) in enumerate(observations):
        if case == "lock":
            with subprocess.Popen([*PYTHON, "-c", LOCK_HOLDER, str(root / LOCK)], env=oracle_env,
                                  cwd=cwd, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as lock:
                try:
                    assert lock.stdout is not None
                    assert lock.stdout.readline().strip() == b"locked"
                    output = capture(argv, cwd=cwd, env=env)
                finally:
                    lock.communicate(input=b"x", timeout=20)
                assert lock.returncode == 0
        else:
            output = capture(argv, cwd=cwd, env=env)
        assert output[0] == code, (case, attempt, output)
        if line:
            assert output[1].splitlines()[0] == line and output[2] == "", (case, attempt, output)
        after = inventory(root)
        changes = expected_changes if attempt == 0 else set()
        assert delta(before, after) == changes, (case, attempt, delta(before, after), changes)
        results.append((before, after, tuple(stream.replace(str(root), "<fixture>")
                                             for stream in output[1:])))
        before = after
    return results


def run_case(root, source, native, case, seed, args, observations, changes):
    fixture = root / "f"
    for folder in ("home", "repo", "state"):
        (fixture / folder).mkdir(parents=True)
    git_run(fixture, source, "init", "-qb", "main")
    git_run(fixture, source, "commit", "--allow-empty", "-qm", "Synthetic empty base")
    _, env, _ = environments(fixture, source)
    script, options = ((RECOVERY_SEED, ["saved", "journal-written"]) if seed == "pending"
                       else (SEED, [seed]))
    checked([*PYTHON, "-c", script, *options], cwd=fixture / "repo", env=env)
    if case == "detached":
        git_run(fixture, source, "switch", "--detach", "-q")
        (fixture / PLAN).unlink()
    prepare(fixture, case)
    initial = root / "i"
    shutil.copytree(fixture, initial)
    results = []
    for engine, command in (("oracle", [*PYTHON, "-m", "oah"]), ("native", [native])):
        _, oracle_env, native_env = environments(fixture, source)
        env = oracle_env if engine == "oracle" else native_env
        if case == "worker":
            env = dict(env, OAH_WORKER="1")
        results.append(statuses(command, args, fixture, env, oracle_env, case, observations, changes))
        if engine == "oracle":
            remove_fixture_tree(fixture)
            shutil.copytree(initial, fixture)
    for attempt, (expected, actual) in enumerate(zip(*results, strict=True)):
        assert actual == expected, (case, attempt, delta(expected[0], actual[0]),
                                    delta(expected[1], actual[1]), expected[2], actual[2])
    print(f"{case}: {len(observations)} runs matched exit, stdout, stderr and all fixture bytes", flush=True)


def summary(written=0, unchanged=0, skipped=0):
    return f"OAH_DESIGN_RECONCILED written={written} unchanged={unchanged} skipped={skipped}"


def main():
    parser = argparse.ArgumentParser(description="Compare native reconcile to the pinned release")
    parser.add_argument("--native", type=Path, required=True)
    parser.add_argument("--case", action="append")
    args = parser.parse_args()
    native = args.native.resolve()
    repo = Path(__file__).resolve().parents[3]
    git = ["git", "-C", str(repo)]
    assert checked([*git, "rev-parse", f"{RELEASE}:src/oah"]).strip() == SOURCE_TREE
    data = subprocess.check_output([*git, "-c", "core.autocrlf=false", "-c", "core.eol=lf",
                                    "archive", "--format=tar", RELEASE, "src/oah"])
    cases = [
        ("empty", "empty", [], [(0, summary())] * 2, {LOCK}),
        ("empty-block", "empty", [], [(0, summary(1)), (0, summary())], {INDEX, LOCK}),
        ("multi", "stale", [], [(0, summary(6, 1)), (0, summary(unchanged=7))],
         {EXTRA, PLAN, OTHER, ALPHA, BETA, INDEX}),
        ("project", "stale", ["alpha"], [(0, summary(4)), (0, summary(unchanged=4))],
         {EXTRA, PLAN, ALPHA, INDEX}),
        ("design", "stale", ["alpha", "plan"], [(0, summary(3)), (0, summary(unchanged=3))],
         {PLAN, ALPHA, INDEX}),
        ("preserve-pages", "clean", [], [(1, summary(1, 3, 3)), (1, summary(0, 4, 3))], {OTHER}),
        ("corrupt-design", "clean", [], [(1, summary(2, 4, 3)), (1, summary(0, 6, 3))], {EXTRA, BETA}),
        ("corrupt-project", "clean", [], [(1, summary(1, 2, 1)), (1, summary(0, 3, 1))], {OTHER}),
        ("index-markers", "clean", [], [(0, summary(1, 4)), (0, summary(0, 5))], {EXTRA}),
        ("project-markers", "clean", [], [(0, summary(1, 5)), (0, summary(0, 6))], {EXTRA}),
        ("missing-project", "clean", ["absent"], [(0, summary())] * 2, set()),
        ("missing-design", "clean", ["alpha", "absent"], [(1, None)] * 2, set()),
        ("bad-project", "clean", ["Bad"], [(1, None)] * 2, set()),
        ("bad-design", "clean", ["alpha", "Bad"], [(1, None)] * 2, set()),
        ("missing-index", "clean", [], [(69, None)] * 2, set()),
        ("missing-log", "clean", [], [(69, None)] * 2, set()),
        ("moved-wiki", "clean", [], [(0, summary(6, 1)), (0, summary(unchanged=7))],
         {path.replace("/wiki/", "/moved/") for path in (PLAN, EXTRA, OTHER, ALPHA, BETA, INDEX)}),
        ("detached", "clean", ["alpha", "plan"], [(0, summary(1, 2)), (0, summary(unchanged=3))], {PLAN}),
        ("pending", "pending", [], [(69, None)] * 2, set()),
        ("rollover", "clean", [], [(69, None)] * 2, set()),
        ("corrupt-journal", "clean", [], [(69, None)] * 2, set()),
        ("null-journal", "clean", [], [(69, None)] * 2, set()),
        ("worker", "pending", [], [(1, None)] * 2, set()),
        ("lock", "clean", [], [(1, None)], set()),
        ("help", "empty", ["--help"], [(0, None)], set()),
        ("help-after-unknown", "empty", ["--unknown", "--he"], [(0, None)], set()),
        ("help-value", "empty", ["--help=value"], [(2, None)], set()),
        ("usage", "empty", ["alpha", "plan", "extra", "other"], [(2, None)], set()),
        ("unknown-options", "empty", ["--extra", "alpha", "--other", "plan"], [(2, None)], set()),
        ("negative-id", "empty", ["-2e3"], [(1, None)], set()),
    ]
    if args.case:
        assert set(args.case) <= {case for case, *_ in cases}, args.case
        cases = [case for case in cases if case[0] in args.case]
    with tempfile.TemporaryDirectory(prefix="oah-r-") as tmp:
        root = Path(tmp).resolve()
        source = root / "src"
        with tarfile.open(fileobj=io.BytesIO(data)) as archive:
            archive.extractall(source, filter="data")
        for number, case in enumerate(cases):
            run_case(root / str(number), source, native, *case)
    print(f"{len(cases)} reconcile cases matched pinned {RELEASE} on {sys.platform} ({os.name})")


if __name__ == "__main__":
    main()
