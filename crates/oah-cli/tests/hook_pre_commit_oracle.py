import argparse
import os
from pathlib import Path
import shutil
import tempfile

from . import impact_actions_oracle as oracle
from .hooks_management_oracle import snapshot
from .packet_new_oracle import remove_fixture_tree


WIKI = "docs/wiki"
LOG = f"{WIKI}/log.md"
ARCHIVE = f"{WIKI}/log_archive_01.md"
NEW_ARCHIVE = f"{WIKI}/log_archive_02.md"
RAW = f"{WIKI}/raw/import.md"
CONFIG = ".oah/config.toml"
BLOCK = b'[wiki]\nnew_broken_links = "block"\n'
MARKER = b"<!-- OAH:LOG_INSERT_BELOW -->\n\n"
HEADER = b"# Log\n\n" + MARKER
LATEST = b"## 2026-01-03 New\n\nLatest entry.\n\n"
OLDER = b"## 2026-01-02 Old\n\nAn older entry.\n\n"
OLDEST = b"## 2026-01-01 Archived\n\nAn archived entry.\n"
REFUSAL = b"The wiki commit check refused this commit. Fix the lines above, stage the fixes and commit again."


def replay(root, native, git):
    home = root / "isolated home"
    home.mkdir()
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR", "PATHEXT") if key in os.environ}
    env.update(PATH=str(git.parent), HOME=str(home), USERPROFILE=str(home),
               XDG_CONFIG_HOME=str(home), OAH_HOME=str(home / "oah"),
               OAH_STATE_DIR=str(home / "state"), TEMP=str(home), TMP=str(home), TMPDIR=str(home),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_SYSTEM=os.devnull,
               GIT_ALLOW_PROTOCOL="", GIT_TERMINAL_PROMPT="0", GIT_CEILING_DIRECTORIES=str(root),
               GIT_AUTHOR_DATE="2026-01-04T12:00:00+00:00", GIT_COMMITTER_DATE="2026-01-04T12:00:00+00:00",
               PYTHONUTF8="1", PYTHONIOENCODING="utf-8", PYTHONNOUSERSITE="1", LC_ALL="C", LANGUAGE="C")
    reference, ref_env = oracle.pinned_reference(root, Path(__file__).resolve().parents[3], git, env)
    native_env = {key: value for key, value in env.items() if not key.startswith("PYTHON")}
    native_env["OPEN_AGENT_HARNESS_PYTHON"] = str(home / "missing-python")
    repo = root / "unborn project"
    cases = 0

    def git_run(*args):
        return oracle.checked([git, "-c", "core.autocrlf=false", "-c", "core.eol=lf",
                               "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                               "-c", "commit.gpgsign=false", *args], repo, env)

    def put(relative, data):
        return oracle.write(repo, relative, data)

    def stage(relative, data):
        if data is None:
            (repo / relative).unlink()
        else:
            put(relative, data)
        git_run("add", "--", relative)

    def compare(label, code=0, *, includes=(), excludes=(), cwd=None, extra=None, args=(), repeat=1):
        nonlocal cases
        cwd = repo if cwd is None else cwd
        before = snapshot(repo), snapshot(home)
        stderr = b""
        for _ in range(repeat):
            argv = ("hook", "pre-commit", *args)
            expected = oracle.run([*reference, *argv], cwd, dict(ref_env, **(extra or {})))
            assert (snapshot(repo), snapshot(home)) == before, (label, "reference wrote to the fixture")
            actual = oracle.run([native, *argv], cwd, dict(native_env, **(extra or {})))
            assert (snapshot(repo), snapshot(home)) == before, (label, "native wrote to the fixture")
            assert actual == expected and actual[:2] == (code, b""), (label, expected, actual)
            stderr = actual[2]
            assert all(message in stderr for message in includes), (label, actual)
            assert all(message not in stderr for message in excludes), (label, actual)
            if code == 1:
                assert stderr.splitlines()[-1:] == [REFUSAL], (label, actual)
            elif code == 0 and not includes:
                assert not stderr, (label, actual)
            else:
                assert REFUSAL not in stderr, (label, actual)
            cases += 1
        print(f"PASS {label}", flush=True)
        return stderr

    repo.mkdir()
    git_run("init", "-q", "--template=", "--object-format=sha1")
    compare("empty unborn repository", args=("--help", "opaque"))
    stage(f"{WIKI}/caf\u00e9.canvas", b"x\xed\xa0\x80\n")
    put(f"{WIKI}/caf\u00e9.canvas", b"unstaged repair\n")
    compare("first commit reads invalid staged text and ignores a working-tree repair", 1,
            includes=("café.canvas has bytes that are not valid UTF-8".encode(),), repeat=2)
    compare("outside a repository", 69, cwd=home, includes=(b"OAH_NOT_A_REPO:",))
    compare("missing Git", 69, extra={"PATH": str(home)}, includes=(b"OAH_GIT_MISSING:",))

    repo = root / "committed project"
    (repo / "nested").mkdir(parents=True)
    git_run("init", "-q", "--template=", "--object-format=sha1")
    for name, data in {
        LOG: HEADER + LATEST + OLDER, ARCHIVE: HEADER + OLDEST, RAW: b"[[ignore imported material]]\n",
        f"{WIKI}/index.md": b"[[Target]]\n[[old broken]]\n",
        f"{WIKI}/Target.md": b"Target.\n", f"{WIKI}/legacy.MARKDOWN": b"legacy \xff\n",
    }.items():
        put(name, data)
    git_run("add", ".")
    git_run("commit", "-qm", "initial fixture")
    compare("tracked wiki with no changes")
    put(RAW, b"unstaged removal of the original contents\n")
    compare("unstaged-only raw edit is ignored")
    stage(RAW, b"staged alteration\n")
    put(RAW, b"[[ignore imported material]]\n")
    compare("staged raw edit remains blocked after working-tree restoration", 1, repeat=2,
            includes=(b"raw/import.md is an imported source under raw/",))
    stage(RAW, None)
    compare("staged raw deletion", 1, includes=(b"raw/import.md is an imported source under raw/",))
    git_run("reset", "--hard", "HEAD")

    stage(ARCHIVE, HEADER + OLDEST + b"edited archive\n")
    compare("existing archive is immutable", 1, includes=(b"log_archive_01.md is an archived log",))
    stage(ARCHIVE, None)
    compare("existing archive deletion is refused", 1, includes=(b"log_archive_01.md is an archived log",))
    git_run("reset", "--hard", "HEAD")
    stage(LOG, None)
    compare("log deletion is refused", 1, includes=(b"log.md got shorter but no new log archive is staged",))
    stage(LOG, HEADER + LATEST)
    compare("shorter log requires a new staged archive", 1,
            includes=(b"log.md got shorter but no new log archive is staged",))
    stage(NEW_ARCHIVE, b"archive without a marker\n")
    compare("malformed archive refuses the staged rollover", 1,
            includes=(b"the staged log or an archive does not parse (OAH_WIKI_LOG_INVALID:",))
    stage(NEW_ARCHIVE, HEADER + OLDER.replace(b"older", b"edited"))
    compare("rollover cannot silently alter moved entries", 1,
            includes=(b"are not in the new archive byte for byte",))
    stage(NEW_ARCHIVE, HEADER + OLDER)
    put(NEW_ARCHIVE, b"unstaged archive corruption\n")
    compare("preserved rollover stream with an unstaged archive edit", repeat=2)
    git_run("reset", "--hard", "HEAD")

    stage(f"{WIKI}/legacy.MARKDOWN", b"still invalid \xfe\n")
    stage(f"{WIKI}/image.png", b"\x89PNG\xff\xfe")
    stage(f"{WIKI}/raw/new.md", b"[[ignored new source]]\n")
    stage(f"{WIKI}/templates/note.md", b"[[ignored template]]\n")
    compare("pre-existing invalid text, binary files and append-only imports")
    stage(f"{WIKI}/Target.md", b"now invalid \xff\n")
    compare("new invalid text on a modified tracked file", 1,
            includes=(b"Target.md has bytes that are not valid UTF-8",))
    git_run("reset", "--hard", "HEAD")

    broken = f"{WIKI}/link page.MD"
    stage(broken, b"[[New missing]]\r\n\r\n> [[Uncertain]]\r\n\r\n```\r\n[[Hidden code]]\r\n```\r\n")
    put(broken, b"[[Target]]\n")
    put(f"{WIKI}/New missing.md", b"unstaged target\n")
    compare("warn on staged certain and uncertain candidates, and ignore fenced code", cwd=repo / "nested",
            includes=(b"OAH_WIKI_NEW_BROKEN_LINKS:", b"OAH_WIKI_UNCERTAIN_LINK:"), excludes=(b"Hidden code",))
    put(CONFIG, BLOCK)
    stderr = compare("working-tree config blocks certain links and keeps uncertain warnings", 1,
                     includes=(b"OAH_WIKI_UNCERTAIN_LINK:", b"OAH_WIKI_COMMIT_BLOCKED: new broken link"), repeat=2)
    assert stderr.index(b"OAH_WIKI_UNCERTAIN_LINK:") < stderr.index(b"OAH_WIKI_COMMIT_BLOCKED:")
    git_run("add", "--", f"{WIKI}/New missing.md")
    stage(f"{WIKI}/Target.md", None)
    compare("staged target deletion breaks an unchanged page", 1,
            includes=(b"index.md: [[Target]] does not resolve",), excludes=(b"[[New missing]]", b"old broken"))
    stage(f"{WIKI}/Target.md", b"Target.\n")
    stage(f"{WIKI}/index.md", b"[[Target]]\n[[old broken]]\n[[old broken]]\n")
    compare("an added occurrence of an existing broken link counts once", 1, includes=(b"[[old broken]]",))
    git_run("reset", "--hard", "HEAD")

    put(CONFIG, b'[wiki]\ndir = "handbook\\\\wiki"\nlink_roots = ["~/links"]\nnew_broken_links = "block"\n')
    oracle.write(home, "links/Reference.md", b"Reference.\n")
    stage("handbook/wiki/page.md", b"[[reference]]\n[[missing]]\n")
    compare("custom slash-normalized prefix and external link root", 1,
            includes=(b"handbook/wiki/page.md: [[missing]]",), excludes=(b"[[reference]]",))
    put(CONFIG, BLOCK)
    compare("changes outside the wiki do not trigger lint")
    put(CONFIG, b"[wiki]\nunknown = 1\n")
    compare("invalid wiki config", 69, includes=(b"OAH_CONFIG_UNKNOWN_KEY:",))
    put(CONFIG, BLOCK)

    journal = oracle.write(home, "state/wiki/rollover-journal.json", b"mock journal\n")
    compare("rollover journal blocks before examining wiki changes", 1,
            includes=(b"OAH_WIKI_RECOVERY_PENDING:",), repeat=2)
    journal.unlink()
    relative_state = oracle.write(repo, "nested/state/wiki/rollover-journal.json", b"mock relative journal\n")
    compare("relative state override follows the invocation directory", 1, cwd=repo / "nested",
            extra={"OAH_STATE_DIR": "state"}, includes=(b"OAH_WIKI_RECOVERY_PENDING:",))
    relative_state.unlink()
    default = put(".git/oah/wiki/rollover-journal.json", b"mock common Git state\n")
    compare("empty state override uses the Git common directory", 1, extra={"OAH_STATE_DIR": ""},
            includes=(b"OAH_WIKI_RECOVERY_PENDING:",))
    default.unlink()
    corrupt_index = oracle.write(home, "mock truncated index", b"broken\n")
    compare("Git index error", 69, extra={"GIT_INDEX_FILE": str(corrupt_index)},
            includes=(b"OAH_GIT_FAILED: git diff failed",))
    assert not (repo / ".git/hooks").exists()
    print(f"{cases} byte-exact pre-commit comparisons passed against v1.7.14 ({oracle.RELEASE})")


def main():
    parser = argparse.ArgumentParser(description="Compare native pre-commit with pinned v1.7.14")
    parser.add_argument("--native", required=True, type=Path)
    args = parser.parse_args()
    git = shutil.which("git")
    assert git, "Git is required"
    root = Path(tempfile.mkdtemp(prefix="oah-hook-pre-commit-")).resolve()
    try:
        replay(root, args.native.resolve(strict=True), Path(git).resolve())
    finally:
        remove_fixture_tree(root)


if __name__ == "__main__":
    main()
