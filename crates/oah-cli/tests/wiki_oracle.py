import argparse
import concurrent.futures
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
TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
NOTE = "---\ntitle: {title}\ndate: 2020-01-02\nsources: [{sources}]\n---\n\n{body}\n"
STAMP = re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\+00:00")


def run(argv, cwd, env):
    result = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, timeout=35)
    return result.returncode, result.stdout, result.stderr


def checked(argv, cwd, env):
    result = run(argv, cwd, env)
    assert result[0] == 0, (argv, result)
    return result[1]


def inventory(folder):
    return {path.relative_to(folder): path.read_bytes() for path in folder.rglob("*")
            if ".git" not in path.relative_to(folder).parts and path.is_file()}


def write(folder, name, data):
    path = folder / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data.encode() if isinstance(data, str) else data)


def replay(folder, source_repo, native):
    git = shutil.which("git")
    assert git
    home = folder / "home"
    home.mkdir()
    env = {key: os.environ[key] for key in ("PATH", "SYSTEMROOT", "WINDIR") if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
               PYTHONUTF8="1", PYTHONIOENCODING="utf-8", COLUMNS="80")
    assert checked([git, "rev-parse", f"{RELEASE}:src/oah"], source_repo, env).decode().strip() == TREE
    archive = checked([git, "archive", RELEASE, "src/oah"], source_repo, env)
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(folder / "release", filter="data")
    reference_env = dict(env, PYTHONPATH=str(folder / "release/src"))
    reference = [sys.executable, "-B", "-m", "oah"]
    assert checked([*reference, "--version"], folder, reference_env).strip().split()[-1] == b"1.7.14"
    repo = folder / "work tree"
    repo.mkdir()
    checked([git, "init", "-q"], repo, env)
    state = folder / "wiki state" / "wiki"
    env["OAH_STATE_DIR"] = reference_env["OAH_STATE_DIR"] = str(state.parent)
    cases = []

    def compare(name, args, code, *, cwd=repo, state_folder=state, writes=None, options=None):
        commands = ([*reference, "wiki", *args], [native, "wiki", *args])
        before_wiki = inventory(repo)
        before_state = inventory(state_folder)
        source = run(commands[0], cwd, dict(reference_env, **(options or {})))
        assert inventory(repo) == before_wiki, name
        source_state = inventory(state_folder)
        if writes is not None:
            published = state_folder / writes
            if Path(writes) in before_state:
                published.write_bytes(before_state[Path(writes)])
            elif published.exists():
                published.unlink()
        result = run(commands[1], cwd, dict(env, **(options or {})))
        assert source == result and result[0] == code, (name, source, result)
        native_state = inventory(state_folder)
        if writes is not None:
            changed = Path(writes)
            assert (native_state.keys() - before_state.keys()) <= {changed, Path(".lock")}, name
            source_data = source_state.pop(changed).decode()
            native_data = native_state.pop(changed).decode()
            key = "at" if writes == "hygiene.json" else "generated_at"
            assert STAMP.fullmatch(json.loads(source_data)[key]) and STAMP.fullmatch(json.loads(native_data)[key]), name
            fixed = re.compile(rf'("{key}": ")({STAMP.pattern})(")')
            assert fixed.sub(r"\g<1>STAMP\3", source_data) == fixed.sub(r"\g<1>STAMP\3", native_data), name
        assert source_state == native_state, (name, source_state.keys(), native_state.keys())
        assert all(native_state.get(path) == data for path, data in before_state.items() if str(path) != writes), name
        assert not (native_state.keys() - before_state.keys() - {Path(".lock")}), name
        assert inventory(repo) == before_wiki, name
        cases.append(name)
        return result[1].decode()

    compare("wiki help outside Git", ["--help"], 0, cwd=folder)
    compare("lint help", ["lint", "--help"], 0)
    compare("hygiene help", ["hygiene", "-h"], 0)
    compare("required action", [], 2)
    compare("unknown action", ["unknown"], 2)
    compare("unknown option", ["lint", "--unexpected"], 2)
    compare("explicit flag value rejected", ["lint", "--index=false"], 2)
    compare("explicit short help value rejected", ["lint", "-h=no"], 2)
    compare("not a repository", ["lint"], 69, cwd=folder)
    compare("missing wiki", ["lint", "--json"], 69)
    assert inventory(state) == {Path(".lock"): b""}

    notes = repo / "docs/wiki"
    write(notes, "index.md", "# a banner\n\n[[linked]]\n[[case/deep]]\n[[old]]\n")
    write(notes, "linked.md", NOTE.format(title="Straße", sources="local:refs", body="A broken [[missing|alias]] and ![[image.PNG]].\n\n`[[masked]]` and [[beside]]."))
    write(notes, "case/deep.MD", NOTE.format(title="STRASSE", sources="", body="[[/external/Asset.pdf]]\n[[./linked.md#Heading]]\n[[#Heading]]"))
    write(notes, "old.md", NOTE.format(title="Old", sources="local:refs", body="[[linked]]"))
    write(notes, "indexed-in-archive.md", NOTE.format(title="Indexed", sources="local:refs", body=""))
    write(notes, "index_archive_2019.md", "[[indexed-in-archive]]\n")
    write(notes, "log.md", "<!-- OAH:ARCHIVE_INDEX:BEGIN -->\n| [[from-log-table]] |\n<!-- OAH:ARCHIVE_INDEX:END -->\n[[unindexed]]\n")
    write(notes, "log_archive_00.md", "[[frozen-never-reported]]\n")
    write(notes, "from-log-table.md", NOTE.format(title="Log table", sources="local:refs", body=""))
    write(notes, "unindexed.md", b"---\ninvalid header\n---\n\n[[b\xffd]]\n")
    write(notes, "ambiguous.md", "```rust\n[[hidden]]\n```\n\n> ```\n> [[quote]]\n> ```\n\n  [[indented]]\nText <span>[[html]]\n\n[[after-html]]\n")
    write(notes, "unclosed.md", "~~~\n[[unclosed]]\n")
    write(notes, "windows-lines.md", "````markdown\r\n[[masked]]\r\n```\r\n[[still-masked]]\r\n````\r\n\r\n[[plain-crlf]]\r\n")
    write(notes, ".hidden/hidden.md", "[[hidden-path]]\n")
    write(notes, "raw/raw.md", "[[ignored-raw]]\n")
    write(notes, "templates/template.md", "[[ignored-template]]\n")
    write(notes, "image.png", "")
    write(home, "links/external/Asset.PDF", "")
    write(repo, ".oah/config.toml", '[wiki]\nlink_roots = ["~/links"]\nindex_line_limit = 12\nstale_days = 1\n')
    commit_env = dict(env, GIT_AUTHOR_DATE="2020-01-02T01:00:00+09:00", GIT_COMMITTER_DATE="2020-01-02T01:00:00+09:00")
    checked([git, "add", "docs/wiki/old.md"], repo, commit_env)
    checked([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgsign=false", "commit", "-qm", "old note"], repo, commit_env)
    output = compare("full Markdown and stale report", ["lint", "--json"], 1, cwd=notes / "case")
    report = json.loads(output)
    assert {item["kind"] for item in report["problems"]} >= {
        "unindexed", "missing_frontmatter", "missing_sources", "broken_link", "stale", "duplicate_title"}
    assert report["warnings"]
    assert "plain-crlf" in output and "still-masked" not in output
    assert "last commit 2020-01-01" in output and "frozen-never-reported" not in output
    assert "indexed-in-archive.md" not in {item["path"] for item in report["problems"] if item["kind"] == "unindexed"}
    compare("warning and problem text", ["lint"], 1)
    assert set(inventory(state)) == {Path(".lock")}
    compare("index text and candidate publication", ["lint", "--index"], 1, writes="index-candidates.json")
    compare("index JSON and repeat publication", ["lint", "--i", "--j"], 1, writes="index-candidates.json")
    compare("hygiene initial baseline", ["hygiene"], 0, writes="hygiene.json")
    assert "broken_links=" in compare("hygiene unchanged baseline", ["hygiene"], 0, writes="hygiene.json")
    write(notes, "case/deep.MD", NOTE.format(title="Different", sources="local:refs", body="[[linked]]\n\n[[extra-missing]]"))
    assert "duplicate_titles=0(-2)" in compare("hygiene changed counts", ["hygiene"], 0, writes="hygiene.json")
    write(state, "hygiene.json", b"invalid baseline \xff\n")
    assert "(n/a)" in compare("hygiene malformed baseline restarts", ["hygiene"], 0, writes="hygiene.json")
    write(repo, ".oah/config.toml", '[wiki]\nindex_line_limit = 256\n')
    assert "(n/a)" in compare("hygiene config change resets comparison", ["hygiene"], 0, writes="hygiene.json")

    journal = state / "rollover-journal.json"
    write(state, journal.name, '{"phase":"archive-written","reason":"fixture"}')
    for action in (["lint"], ["lint", "--index"], ["hygiene"]):
        compare(f"pending journal {' '.join(action)}", action, 69)
    write(state, journal.name, b"\xff")
    compare("unreadable journal", ["hygiene"], 69)
    journal.unlink()

    for name, data in [
        ("invalid values", '[wiki]\ndir=" "\nindex_line_limit=0\nstale_days=-1\nnew_broken_links="yes"\nlink_roots=[5]\n'),
        ("invalid type", '[wiki]\nstale_days=false\n'),
        ("unknown config key", '[wiki]\nunknown_name=1\n'),
        ("malformed TOML", '[wiki]\nstale_days='),
        ("malformed config UTF-8", b'[wiki]\n# \xff'),
        ("outside repository path", '[wiki]\ndir="../outside"\n'),
    ]:
        write(repo, ".oah/config.toml", data)
        compare(name, ["lint", "--json"], 69)

    write(repo, ".oah/config.toml", '[wiki]\ndir = "notes/../clean"\n')
    write(repo, "clean/index.md", "[[clean]]\n")
    write(repo, "clean/clean.md", NOTE.format(title="Clean", sources="ref", body="`[[ignored]]`"))
    compare("normalized configurable wiki", ["lint"], 0)
    write(repo, "clean/clean.md", NOTE.format(title="Clean", sources="ref", body="   [[warning-only]]"))
    assert "problems=0 warnings=1" in compare("warnings stay exit zero", ["lint"], 0)
    default = repo / ".git/oah/wiki"
    compare("default Git common state", ["lint", "--index", "--json"], 0, state_folder=default,
            writes="index-candidates.json", options={"OAH_STATE_DIR": ""})
    linked = folder / "linked worktree"
    checked([git, "worktree", "add", "--detach", "-q", str(linked)], repo, env)
    write(linked, "docs/wiki/index.md", "[[old]]\n")
    compare("linked worktree shares the Git common state", ["lint", "--index"], 0, cwd=linked,
            state_folder=default, writes="index-candidates.json", options={"OAH_STATE_DIR": ""})
    compare("relative override state", ["lint", "--index"], 0, state_folder=folder / "relative state/wiki",
            writes="index-candidates.json", options={"OAH_STATE_DIR": "../relative state"})

    if hasattr(os, "symlink") and os.name != "nt":
        outside = folder / "outside"
        outside.mkdir()
        (repo / "outside-alias").symlink_to(outside, target_is_directory=True)
        write(repo, ".oah/config.toml", '[wiki]\ndir="outside-alias"\n')
        compare("symlink directory escapes repository", ["lint"], 69)
        (repo / "inside-alias").symlink_to(repo / "clean", target_is_directory=True)
        write(repo, ".oah/config.toml", '[wiki]\ndir="inside-alias"\n')
        compare("symlink directory resolves inside repository", ["lint"], 0)

    lock_path = state / ".lock"
    lock_path.parent.mkdir(parents=True, exist_ok=True)
    lock_path.touch(exist_ok=True)
    before = inventory(state)
    held = subprocess.Popen([sys.executable, "-B", "-c",
                             ("from oah.lockfile import StateLock; import sys; "
                              "lock = StateLock(sys.argv[1]); lock.__enter__(); print('locked', flush=True); sys.stdin.read()"),
                             str(lock_path)], cwd=repo, env=reference_env,
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    try:
        assert held.stdout is not None
        assert held.stdout.readline().strip() == b"locked"
        with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
            expected = pool.submit(run, [*reference, "wiki", "hygiene"], repo, reference_env)
            actual = pool.submit(run, [native, "wiki", "hygiene"], repo, env)
            assert expected.result() == actual.result(), (expected.result(), actual.result())
        assert actual.result()[0] == 1 and b"OAH_WIKI_BUSY" in actual.result()[2]
        cases.append("Python and native use the same lock and refusal")
    finally:
        held.communicate(timeout=10)
    assert held.returncode == 0
    assert before == inventory(state)

    print(f"v1.7.14 {RELEASE}: {len(cases)} exact CLI comparisons")
    for case in cases:
        print(f"PASS {case}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--native", type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="oah-wiki-oracle-") as folder:
        replay(Path(folder).resolve(), Path(__file__).resolve().parents[3], args.native.resolve())
