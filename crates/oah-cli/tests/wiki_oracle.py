import argparse
import base64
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


def replay(folder, source_repo, native, *, new_only=False):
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
    if new_only:
        cases = replay_new(folder, git, native, reference, env, reference_env)
        print(f"v1.7.14 {RELEASE}: {len(cases)} wiki new checks")
        for case in cases:
            print(f"PASS {case}")
        return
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
        with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
            pairs = [(pool.submit(run, [*reference, "wiki", *args], repo, reference_env),
                      pool.submit(run, [native, "wiki", *args], repo, env))
                     for args in (["hygiene"], ["log", "title"], ["rollover", "--apply"], ["recover", "--resolved"])]
            for expected, actual in pairs:
                assert expected.result() == actual.result(), (expected.result(), actual.result())
                assert actual.result()[0] == 1 and b"OAH_WIKI_BUSY" in actual.result()[2]
        cases.append("Python and native use the same lock and refusal")
    finally:
        held.communicate(timeout=10)
    assert held.returncode == 0
    assert before == inventory(state)

    cases.extend(replay_log(folder, git, native, reference, env, reference_env))
    print(f"v1.7.14 {RELEASE}: {len(cases)} exact CLI comparisons")
    for case in cases:
        print(f"PASS {case}")


def replay_new(folder, git, native, reference, env, reference_env):
    repo = folder / "new work tree"
    repo.mkdir()
    checked([git, "init", "-q"], repo, env)
    state_root = folder / "new wiki state"
    state = state_root / "wiki"
    native_env = dict(env, OAH_STATE_DIR=str(state_root), TZ="UTC",
                      OPEN_AGENT_HARNESS_PYTHON="invalid-python-path")
    reference_env = dict(reference_env, OAH_STATE_DIR=str(state_root), TZ="UTC")
    index = Path("docs/wiki/index.md")
    cases = []

    def compare(name, args, code, *, created=None):
        before = inventory(repo)
        old_state = inventory(state)
        allowed = {index, Path(created)} if created is not None else set()
        source = run([*reference, "wiki", "new", *args], repo, reference_env)
        after_source = inventory(repo)
        source_state = inventory(state)
        assert (source_state == old_state or source_state == {**old_state, Path(".lock"): b""}), name
        assert {path for path in before.keys() | after_source.keys()
                if before.get(path) != after_source.get(path)} == allowed, name
        for path in allowed:
            if path in before:
                write(repo, path, before[path])
            else:
                (repo / path).unlink()
        if created is not None:
            parent = (repo / created).parent
            if not any(parent.iterdir()):
                parent.rmdir()
        result = run([native, "wiki", "new", *args], repo, native_env)
        assert source == result and result[0] == code, (name, source, result)
        actual = inventory(repo)
        assert after_source == actual, (name, [str(path) for path in after_source.keys() | actual.keys()
                                              if after_source.get(path) != actual.get(path)])
        assert inventory(state) == source_state, name
        cases.append(name)

    compare("new help", ["--help"], 0)
    compare("new missing title", ["--tag=a"], 2)
    compare("new invalid kind", ["test", "--kind=Design"], 2)
    compare("new missing option value", ["test", "--source", "--tag=other"], 2)
    compare("new unexpected arguments", ["test", "--unknown", "extra"], 2)
    assert not state.exists()
    compare("new missing wiki", ["test"], 69)
    write(repo, "docs/wiki/log.md", "# Log\n")
    compare("new missing index", ["test"], 69)
    design = (b"<!-- OAH:DESIGN_INDEX:BEGIN -->\r\nDesigns:\r\n"
              b"- [[designs/shop-a|Shop]]\r\n<!-- OAH:DESIGN_INDEX:END -->\r\n")
    initial = (b"# Wiki\r\n\r\n```md\r\nNotes:\r\n- [[example]]\r\n```\r\n"
               b"\r\nNotes:  \r\n- [[first]]\n   +\t[[next]]\r\n\r\nNotes:\r\n\r\n") + design
    write(repo, index, initial)
    compare("new embedded Unicode note uses the first unfenced marker and preserves Design bytes",
            [' [CAFE\u0301] -- 한글 | "Guide" '], 0, created="docs/wiki/café-한글-guide.md")
    assert (repo / index).read_bytes() == initial.replace(
        b"\r\n\r\nNotes:\r\n",
        '\r\n- [[café-한글-guide|CAFE\u0301 -- 한글  "Guide"]]\r\n\r\nNotes:\r\n'.encode(),
    )
    compare("new rejects a duplicate slug across note kinds", ["café 한글 guide", "--kind=decision"], 1)
    assert not (repo / "docs/wiki/decisions").exists()
    write(repo, index, b"Notes:\r\n- \xff\r\n")
    compare("new malformed index leaves no note or decision folder", ["Bad index", "--kind=decision"], 1)
    assert not (repo / "docs/wiki/decisions").exists()
    journal = state / "rollover-journal.json"
    write(state, journal.name, '{"phase":"archive-written","reason":"fixture"}')
    compare("new refuses pending recovery before parsing the index", ["Bad index"], 69)
    journal.unlink()
    write(repo, index, initial)
    write(repo, "docs/wiki/nested/Straße.MD", "some contents\n")
    compare("new finds casefolded uppercase extensions in subdirectories", ["STRASSE"], 1)
    compare("new numeric title and abbreviated repeatable options",
            ["--t=ref", "-8", "--s=", "--s=-10"], 0, created="docs/wiki/8.md")
    compare("new empty title", ["\u3000 \t"], 1)
    compare("new control in title", ["line\nbreak"], 1)
    compare("new slug needs a word", ["--- [|] ..."], 1)
    compare("new enforces the title limit", ["한" * 201], 1)
    compare("new caps Unicode slug by character count", ["é" * 85], 0,
            created=f"docs/wiki/{'é' * 80}.md")
    compare("new portable reserved basename", ["CON", "--kind", "decision"], 0,
            created="docs/wiki/decisions/con-note.md")
    write(repo, index, b"Notes:\r\nDecisions:")
    write(repo, "docs/wiki/templates/decision.md",
          '\ufeff---\r\ntitle: \'{{title}}\'\r\ndate: {{date}}\r\nsources:\r\n'
          '  - previous\r\ntags: [decision, seed, seed]\r\n...\r\n# {{title}}\r\n')
    compare("new custom CRLF decision merges tags and replaces its source block",
            ['Custom "decision"', "--k=decision", "--tag", "seed", "--tag=ใหม่", "--tag=ใหม่",
             "--source=one", "--source", "https://example.invalid/a?b=c", "--source=one"], 0,
            created="docs/wiki/decisions/custom-decision.md")
    assert (repo / index).read_bytes() == b'Notes:\r\nDecisions:\r\n- [[custom-decision|Custom "decision"]]\r\n'
    assert b'tags: ["decision", "seed", "' in (repo / "docs/wiki/decisions/custom-decision.md").read_bytes()
    write(repo, "docs/wiki/templates/note.md", "---\nmissing the close\n# {{title}} {{date}}")
    compare("new preserves malformed custom frontmatter and body endings",
            ["--source=ignored", "--tag=ignored", "--", "-custom"], 0,
            created="docs/wiki/custom.md")
    write(repo, ".oah/config.toml", '[wiki]\ndir="placeholder/../other wiki"\n')
    index = Path("other wiki/index.md")
    write(repo, index, b"# Custom index")
    (repo / "other wiki/.hidden").mkdir()
    write(repo, "other wiki/.hidden/configured.md", "hidden\n")
    compare("new normalized settings, hidden duplicates and missing category marker", ["configured"], 0,
            created="other wiki/configured.md")
    assert (repo / index).read_bytes() == b"# Custom index\n\nNotes:\n- [[configured]]\n"
    (repo / "other wiki/taken.md").mkdir()
    compare("new leaves an occupied destination alone", ["Taken"], 1)

    with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
        argv = [native, "wiki", "new", "Concurrent note", "--source=fixture"]
        attempts = [pool.submit(run, argv, repo, native_env) for _ in range(2)]
        created, duplicate = sorted(attempt.result() for attempt in attempts)
    assert created[0] == 0 and duplicate[0] == 1 and b"OAH_WIKI_NOTE_EXISTS" in duplicate[2]
    assert (repo / index).read_bytes().count(b"[[concurrent-note|Concurrent note]]") == 1
    assert (repo / "other wiki/concurrent-note.md").is_file()
    cases.append("new serializes concurrent duplicate creation")

    def native_refuses(name, args, code, diagnostic, extra=None):
        folders = [repo, state] if extra is None else [repo, state, extra]
        before = [inventory(root) for root in folders]
        result = run([native, "wiki", "new", *args], repo, native_env)
        assert result[0] == code and diagnostic in result[2], (name, result)
        assert [inventory(root) for root in folders] == before, name
        cases.append(name)

    write(repo, "other wiki/templates/note.md", b"invalid template \xff\n")
    before = inventory(repo), inventory(state)
    legacy = run([*reference, "wiki", "new", "Bad template"], repo, reference_env)
    assert legacy[0] == 1 and not legacy[1] and b"UnicodeDecodeError:" in legacy[2]
    assert (inventory(repo), inventory(state)) == before
    native_refuses("new rejects a non-UTF-8 custom template before writes", ["Bad template"],
                   1, b"OAH_WIKI_TEMPLATE_INVALID")
    if os.name != "nt":
        target = folder / "untouched"
        target.mkdir()
        write(target, "index.md", "Notes:\n")
        (repo / "other wiki/decisions").symlink_to(target, target_is_directory=True)
        native_refuses("new refuses a linked decision directory", ["Linked directory", "--kind=decision"],
                       69, b"OAH_STATE_IO", target)
        (repo / "other wiki/decisions").unlink()
        (repo / index).unlink()
        (repo / index).symlink_to(target / "index.md")
        native_refuses("new refuses a linked index", ["Linked index"], 69, b"OAH_STATE_IO", target)
    return cases


def replay_log(folder, git, native, reference, base_env, base_reference_env):
    repo = folder / "log worktree"
    repo.mkdir()
    wiki = repo / "docs/wiki"
    state = repo / ".git/oah"
    env = dict(base_env, OAH_STATE_DIR="", TZ="UTC", OPEN_AGENT_HARNESS_PYTHON="invalid-python")
    reference_env = dict(base_reference_env, OAH_STATE_DIR="", TZ="UTC")
    checked([git, "init", "-q"], repo, env)
    checked([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
             "-c", "commit.gpgsign=false", "commit", "--allow-empty", "-qm", "fixture"], repo, env)
    cases = []

    def restore(root, prior):
        for path in inventory(root).keys() - prior.keys():
            (root / path).unlink()
        for path, content in prior.items():
            if not (root / path).is_file() or (root / path).read_bytes() != content:
                write(root, path, content)

    def normalize(value):
        value = re.sub(rb"rollover-journal-\d{8}T\d{6}\.\d{6}Z\.json", b"rollover-journal-TIME.json", value)
        return re.sub(STAMP.pattern.encode(), b"TIME", value)

    def normalized_state(entries):
        return {normalize(str(path).encode()): normalize(content) if path.name in
                {"recovery-resolutions.jsonl", "maintenance.jsonl"} else content
                for path, content in entries.items()}

    def compare(name, args, code, *, cwd=repo, affected=None, changes=(), state_changes=()):
        affected = affected or cwd
        old_wiki, old_state = inventory(affected), inventory(state)
        expected = run([*reference, "wiki", *args], cwd, reference_env)
        expected_wiki, expected_state = inventory(affected), inventory(state)
        restore(affected, old_wiki)
        restore(state, old_state)
        actual = run([native, "wiki", *args], cwd, env)
        assert (expected[0], *map(normalize, expected[1:])) == (actual[0], *map(normalize, actual[1:])), (name, expected, actual)
        assert actual[0] == code, (name, actual)
        assert expected_wiki == inventory(affected), name
        native_state = inventory(state)
        assert normalized_state(expected_state) == normalized_state(native_state), (name, expected_state.keys(), native_state.keys())
        changed = {path for path in old_wiki.keys() | expected_wiki.keys() if old_wiki.get(path) != expected_wiki.get(path)}
        assert changed == {Path(path) for path in changes}, (name, changed)
        changed = {path for path in old_state.keys() | expected_state.keys() if old_state.get(path) != expected_state.get(path)}
        assert all(path == Path("wiki/.lock") or any(str(path.as_posix()).startswith(prefix) for prefix in state_changes)
                   for path in changed), (name, changed)
        cases.append(name)
        return actual[1]

    marker = b"<!-- OAH:LOG_INSERT_BELOW -->"
    header = b"# Log\r\n\r\n" + marker + b"\r\n\r\n"
    newest = b"## 2026-09-08 Retain\r\n\r\n~~~md\r\n## 2020-01-01 literal heading\r\n~~~\r\n\r\n"
    middle = b"## 2026-06-05 Move first\r\n\r\nmixed LF stays\n\r\n"
    oldest = b"## 2026-01-02 Move second\r\n\r\nlast line without a newline"
    original = header + newest + middle + oldest
    archive_older = b"# Prior\r\n\r\n" + marker + b"\r\n## 2019-01-01 Frozen\r\n"
    journal_path = state / "wiki/rollover-journal.json"
    log_path = wiki / "log.md"
    archive_path = wiki / "log_archive_01.md"
    config = '.oah/config.toml'
    log_rel = 'docs/wiki/log.md'

    def settings(trigger=1, target=len(newest), *, cwd=repo):
        write(cwd, config, f"[wiki]\nrollover_trigger_bytes={trigger}\nrollover_target_bytes={target}\n")

    def lease(scope, *, cwd=repo):
        checked([*reference, "start", "--task", "rollover-fixture", "--agent", "codex", "--scope", scope], cwd, reference_env)

    def release(*, cwd=repo):
        checked([*reference, "release", "--task", "rollover-fixture", "--agent", "codex", "--reason", "fixture reset"], cwd, reference_env)

    for action in ("log", "rollover", "recover", "maintain"):
        compare(f"{action} help", [action, "--help"], 0)
    compare("maintain help exits before a later ambiguous option", ["maintain", "--help", "--t=x"], 0)
    for name, args in [
        ("log missing title", ["log"]), ("log bad day", ["log", "title", "--date=2025-02-29"]),
        ("log missing body argument", ["log", "title", "--body", "--date=2026-01-01"]),
        ("log unknown arguments", ["log", "title", "--missing"]),
        ("rollover does not accept flag values", ["rollover", "--apply=true"]),
        ("recover does not accept a positional", ["recover", "unexpected"]),
        ("maintain requires a task even with unknown arguments", ["maintain", "--unknown"]),
        ("maintain task value is required", ["maintain", "--task", "--title=x"]),
        ("maintain title value is required", ["maintain", "--task=x", "--ti"]),
        ("maintain does not accept a date", ["maintain", "--task=x", "--date=2026-01-01"]),
        ("maintain rejects an ambiguous option before help", ["maintain", "--t=x", "--help"]),
        ("maintain rejects a positional after option termination", ["maintain", "--task=x", "--", "extra"]),
        ("maintain rejects an explicit help value", ["maintain", "--help=x"]),
    ]:
        compare(name, args, 2)
    assert not state.exists()
    compare("recover without wiki or journal", ["recover"], 0)
    compare("log missing wiki", ["log", "title"], 69)
    wiki.mkdir(parents=True)
    compare("rollover missing log", ["rollover"], 69)
    compare("maintain rejects an invalid task", ["maintain", "--task=../x"], 1)
    compare("maintain accepts a negative decimal during parsing", ["maintain", "--task", "-１２"], 1)
    compare("maintain rejects a malformed title", ["maintain", "--task=x", "--title=one\ntwo"], 1)
    compare("maintain requires log and index", ["maintain", "--task=x"], 69)
    index_rel = "docs/wiki/index.md"
    record_rel = "wiki/maintenance.jsonl"
    record_path = state / record_rel
    task = ["maintain", "--task=first.1"]
    task_marker = b"<!-- oah-task: first.1 -->"
    ignored = b"## 2026-01-01 Fenced sample\r\n\r\n~~~md\r\n" + task_marker + b"\r\n~~~\r\n"
    index = b"~~~md\r\nTasks:\r\n- task first.1: Fenced sample\r\n~~~\r\n\r\nTasks:  \r\n  * existing\r\nOther:"
    write(wiki, "log.md", header + ignored)
    write(wiki, "index.md", index)
    write(repo, config, "[wiki]\nindex_line_limit=12\n")
    compare("maintain refuses an index limit before writing the log", task, 1)
    write(repo, config, "[wiki]\nindex_line_limit=28\n")
    compare("maintain refuses conflicting log structure", task + ["--body=## 2026-01-01 Duplicate heading"], 1)
    compare("maintain adds a CRLF entry and index line with code fences excluded", [
        "maintain", "--task=unused", "--ta=first.1", "--ti=[[한글 | título]] longer than the index limit", "--bo=Body\nnext",
    ], 0, changes=[log_rel, index_rel], state_changes=[record_rel])
    first = record_path.read_bytes()
    row = json.loads(first)
    assert STAMP.fullmatch(row["at"]) and row["worktree"] == str(repo.resolve())
    assert row["steps"] == {"index": "added", "log": "added", "rollover": "noop"}
    assert set(row["outputs"]) == {log_rel, index_rel}
    compare("maintain repeats with a fresh record and preserves log and index", task + ["--title=Ignored"], 0,
            state_changes=[record_rel])
    assert record_path.read_bytes().startswith(first)
    assert log_path.read_bytes().count(task_marker) == 2

    old_log = log_path.read_bytes()
    write(wiki, "log.md", header + b"## 2026-01-02 Newer\r\n\r\n" + b"x" * 200 + b"\r\n\r\n"
          + old_log.removeprefix(header))
    write(wiki, "log_archive_99.md", archive_older)
    settings(target=50)
    assert b"rollover=log_archive_100.md" in compare("maintain rolls over without a lease and records the archive", task, 0,
            changes=[log_rel, "docs/wiki/log_archive_100.md"], state_changes=[record_rel])
    rollover_row = json.loads(record_path.read_bytes().splitlines()[-1])
    assert set(rollover_row["outputs"]) == {log_rel, index_rel, "docs/wiki/log_archive_100.md"}
    assert task_marker in (wiki / "log_archive_100.md").read_bytes()
    compare("maintain finds a task in an archive and records its refreshed digest", task, 0, state_changes=[record_rel])
    write(wiki, "log_archive_099.md", archive_older)
    compare("maintain refuses duplicate archive numbers", task, 1)
    (wiki / "log_archive_099.md").unlink()
    write(state, record_rel, b"{\"torn\": true}")
    compare("maintain refuses a torn JSONL record without rewriting history", task, 69)
    (wiki / "log_archive_100.md").unlink()
    (wiki / "log_archive_99.md").unlink()
    (repo / index_rel).unlink()
    (repo / config).unlink()
    record_path.unlink()

    write(wiki, "log.md", marker)
    compare("log missing terminal newline and ISO week date", ["log", "  Unicode café  ", "--d=2026-W02", "--bo=alpha\r\nbeta\rgamma"], 0,
            changes=[log_rel])
    for name, data in [
        ("invalid UTF-8", header + b"\xff"), ("invalid first date", header + b"## 2025-02-29 Invalid\r\n"),
        ("duplicated marker", header + marker), ("open fence", header + newest + b"``` incomplete\r\n"),
        ("misplaced archive index", header + b"<!-- OAH:ARCHIVE_INDEX:BEGIN -->\r\n"),
    ]:
        write(wiki, "log.md", data)
        compare(f"log refuses {name}", ["log", "New", "--date=2026-01-01"], 1)
        compare(f"plan refuses {name}", ["rollover"], 1)
    write(wiki, "log.md", original)
    compare("log refuses a multiline title", ["log", "one\ntwo"], 1)
    compare("log refuses a second entry in its body", ["log", "one", "--body=## 2026-01-01 two"], 1)
    compare("log inserts with original CRLF and entry bytes", ["log", "--date=20260910", "First", "--body=one\ntwo"], 0, changes=[log_rel])
    assert log_path.read_bytes().endswith(newest + middle + oldest)
    write(wiki, "log.md", original)
    settings(len(original))
    assert b"not over" in compare("trigger equality is a no-op even with --apply", ["rollover", "--apply"], 0)
    settings(len(original) - 1, len(newest + middle + oldest))
    assert b"excess is headers" in compare("entry target equality is a no-op", ["rollover"], 0)
    settings(target=1)
    write(wiki, "log.md", header + newest)
    assert b"the only entry" in compare("a single oversized newest entry survives", ["rollover", "--apply"], 0)
    settings()
    write(wiki, "log.md", original)
    write(wiki, "log_archive_00.md", marker)
    compare("invalid archive numbering", ["rollover"], 1)
    (wiki / "log_archive_00.md").unlink()
    write(wiki, "log_archive_99.md", archive_older)
    write(wiki, "log_archive_099.md", archive_older)
    compare("duplicate archive numbers including zero padding", ["rollover"], 1)
    (wiki / "log_archive_099.md").unlink()
    assert b"archive=log_archive_100.md moved=2 kept=1" in compare("dry run preserves bytes and plans archive 100", ["rollover"], 0)
    compare("manual apply needs a lease", ["rollover", "--apply"], 1)
    lease("docs/wiki/log.md")
    compare("a log-only lease cannot cover the archive", ["rollover", "--apply"], 1)
    release()

    lease("docs/wiki")
    stored_leases = state / "leases.json"
    healthy = stored_leases.read_bytes()
    expired = re.sub(rb'("expires_at"\s*:\s*")[^"]+', rb"\g<1>2000-01-01T00:00:00+00:00", healthy)
    assert expired != healthy
    stored_leases.write_bytes(expired)
    compare("an expired covering lease cannot publish", ["rollover", "--apply"], 1)
    stored_leases.write_bytes(healthy)

    linked = folder / "linked log worktree"
    checked([git, "worktree", "add", "--detach", "-q", str(linked)], repo, env)
    settings(cwd=linked)
    write(linked, log_rel, original)
    compare("linked worktree shares state but cannot use the main lease", ["rollover", "--apply"], 1, cwd=linked)
    assert b"archive=log_archive_100.md" in compare("covered manual apply publishes log and archive", ["rollover", "--app"], 0,
                                                   changes=[log_rel, "docs/wiki/log_archive_100.md"])
    assert (wiki / "log_archive_100.md").read_bytes().endswith(middle + oldest)
    assert (wiki / "log_archive_99.md").read_bytes() == archive_older
    assert b"| [[log_archive_100]] | 2 | 2026-06-05 | 2026-01-02 |\r\n| [[log_archive_99]]" in log_path.read_bytes()
    assert not journal_path.exists()
    release()
    (wiki / "log_archive_100.md").unlink()
    (wiki / "log_archive_99.md").unlink()

    crash = ("import datetime, os, pathlib, sys; from oah.wiki.store import Wiki; "
             "from oah.wiki_cli import _settings; from oah.paths import repo_info, state_dir; "
             "repo = repo_info(pathlib.Path.cwd()); w = Wiki(repo.root, _settings(repo.root), state_dir(repo, os.environ)); "
             "(w.recover if sys.argv[1] == 'recover' else "
             "lambda **kw: w.rollover(today=datetime.date(2026, 9, 10), **kw))"
             "(fault=lambda step: sys.exit(0) if step == sys.argv[2] else None)")

    def interrupted(point, *, cwd=repo):
        assert not journal_path.exists()
        write(cwd, log_rel, original)
        (cwd / "docs/wiki/log_archive_01.md").unlink(missing_ok=True)
        checked([sys.executable, "-B", "-c", crash, "rollover", point], cwd, reference_env)
        return json.loads(journal_path.read_bytes())

    journal_changes = ["wiki/rollover-journal.json"]
    for point in ("journal-written", "validated", "archive-published", "phase-recorded", "log-replaced"):
        fields = interrupted(point)
        compare(f"pending journal at {point} blocks dry run", ["rollover"], 69)
        compare(f"pending journal at {point} blocks task maintenance", ["maintain", "--task=blocked"], 69)
        changes = ([] if point == "log-replaced" else [log_rel]) + (["docs/wiki/log_archive_01.md"] if point in ("journal-written", "validated") else [])
        compare(f"replay rollover interrupted at {point}", ["recover"], 0, changes=changes, state_changes=journal_changes)
        assert log_path.read_bytes() == base64.b64decode(fields["replacement_log"])
        assert archive_path.read_bytes() == base64.b64decode(fields["archive_bytes"])
        compare(f"retry after {point} has no journal", ["recover"], 0)

    fields = interrupted("archive-published", cwd=linked)
    compare("recover linked-worktree journal from its owner", ["recover"], 0, cwd=linked, changes=[log_rel], state_changes=journal_changes)
    assert (linked / log_rel).read_bytes() == base64.b64decode(fields["replacement_log"])
    fields = interrupted("archive-published", cwd=linked)
    main_before = inventory(repo)
    compare("recover shared journal from the main worktree", ["recover"], 0, affected=linked, changes=[log_rel], state_changes=journal_changes)
    assert inventory(repo) == main_before and (linked / log_rel).read_bytes() == base64.b64decode(fields["replacement_log"])
    interrupted("journal-written")
    checked([sys.executable, "-B", "-c", crash, "recover", "archive-published"], repo, reference_env)
    compare("replay a previously interrupted recovery", ["recover"], 0, changes=[log_rel], state_changes=journal_changes)

    fields = interrupted("archive-published")
    write(wiki, "log.md", original + b"\r\nEdited by hand\r\n")
    compare("ordinary recover preserves unexpected live bytes", ["recover"], 69)
    write(wiki, "log.md", original.replace(b"\r\n", b"\n"))
    compare("resolved refuses duplicate entries across LF and CRLF", ["recover", "--resolved"], 69)
    write(wiki, "log.md", b"unparsable")
    compare("resolved refuses an invalid reconciled log", ["recover", "--resolved"], 69)
    write(wiki, "log.md", base64.b64decode(fields["replacement_log"]))
    write(wiki, archive_path.name, base64.b64decode(fields["archive_bytes"]).replace(oldest, b""))
    journal_raw = journal_path.read_bytes()
    result = compare("resolved keeps exact journal bytes and reports a dropped entry", ["recover", "--res"], 0,
                     state_changes=[*journal_changes, "wiki/resolved-records/", "wiki/recovery-resolutions.jsonl"])
    assert b"OAH_WIKI_RECOVERY_DROPPED 1" in result and b"Move second" in result, result
    [kept] = (state / "wiki/resolved-records").glob("*.json")
    assert kept.read_bytes() == journal_raw
    assert json.loads((state / "wiki/recovery-resolutions.jsonl").read_bytes())["files"].keys() == {"log.md", archive_path.name}
    compare("resolved is idempotent after dropping the journal", ["recover", "--resolved"], 0)
    write(journal_path.parent, journal_path.name, b"{\"version\":1}")
    compare("invalid journal schema is kept", ["recover"], 69)
    write(journal_path.parent, journal_path.name, b"{not json")
    compare("invalid JSON is kept", ["recover"], 69)
    return cases


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--native", type=Path, required=True)
    parser.add_argument("--new-only", action="store_true", help="replay just wiki new")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="oah-wiki-oracle-") as folder:
        replay(Path(folder).resolve(), Path(__file__).resolve().parents[3], args.native.resolve(),
               new_only=args.new_only)
