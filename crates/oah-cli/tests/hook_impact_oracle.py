from importlib import import_module
import os
from pathlib import Path
import shutil
import sys
import tempfile

oracle = import_module("impact_actions_oracle" if not __package__ else f"{__package__}.impact_actions_oracle")


def replay(root, source_repo, native):
    git_exe = shutil.which("git")
    assert git_exe, "Git is required"
    git = Path(git_exe).resolve()
    home = root / "home"
    home.mkdir()
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR", "PATHEXT") if key in os.environ}
    env.update(
        PATH=str(git.parent), HOME=str(home), USERPROFILE=str(home), XDG_CONFIG_HOME=str(home),
        OAH_HOME=str(home / "oah"), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
        GIT_CONFIG_SYSTEM=os.devnull, GIT_ALLOW_PROTOCOL="", GIT_CEILING_DIRECTORIES=str(source_repo),
        GIT_AUTHOR_DATE="2020-01-02T01:00:00+00:00", GIT_COMMITTER_DATE="2020-01-02T01:00:00+00:00",
        PYTHONUTF8="1", PYTHONIOENCODING="utf-8", PYTHONNOUSERSITE="1", COLUMNS="80",
        NO_COLOR="1", LC_ALL="C",
    )
    reference, ref_env = oracle.pinned_reference(root, source_repo, git, env)
    ref_state, native_state = root / "released state", root / "native state"
    ref_env["OAH_STATE_DIR"] = str(ref_state)
    native_env = dict(env, OAH_STATE_DIR=str(native_state),
                      OPEN_AGENT_HARNESS_PYTHON=str(home / "missing-python"))
    repo = root / "work tree"
    repo.mkdir()
    oracle.checked([git, "init", "-q", "--template=", "--object-format=sha1"], repo, env)
    index = repo / ".git" / "index"
    cases = 0

    def compare(label, args, code=0, *, cwd=repo, changes_map=False, without_git=False,
                known_syntax_gap=False):
        nonlocal cases
        watched = [ref_state, native_state, index]
        before = [oracle.inventory(path) for path in watched]
        vars_ref, vars_native = ref_env, native_env
        if without_git:
            vars_ref = dict(ref_env, PATH=str(root / "no-git"))
            vars_native = dict(native_env, PATH=str(root / "no-git"))
        expected = oracle.run([*reference, *args], cwd, vars_ref)
        actual = oracle.run([native, *args], cwd, vars_native)
        if known_syntax_gap and actual != expected:
            translated = b"Invalid value (at line 2, column 17)"
            fallback = os.linesep.join(('line 2, column 17: invalid string', """expected `"`, `'`""")).encode()
            assert translated in expected[2], expected
            assert actual == (code, expected[1], expected[2].replace(translated, fallback)), (expected, actual)
        else:
            assert actual == expected and actual[0] == code, (label, expected, actual)
        after = [oracle.inventory(path) for path in watched]
        assert after[-1] == before[-1], label
        if changes_map:
            [released] = (ref_state / "impact" / "maps").glob("*.json")
            [candidate] = (native_state / "impact" / "maps").glob("*.json")
            assert released.name == candidate.name and oracle.payload(released) == oracle.payload(candidate), label
            assert after[0] != before[0] and after[1] != before[1], label
        else:
            assert after == before, label
        cases += actual == expected
        verdict = "PASS" if actual == expected else "PARITY GAP"
        print(f"{verdict} {label}", flush=True)
        return actual

    for label, args, code in (
        ("hook help", ["hook", "--help"], 0),
        ("abbreviated help", ["hook", "--he"], 0),
        ("root separator before hook help", ["--", "hook", "--help"], 0),
        ("short help followed by arguments", ["hook", "-h", "post-merge"], 0),
        ("missing hook name", ["hook"], 2),
        ("separator without a name", ["hook", "--"], 2),
        ("help with an explicit value", ["hook", "--help=value"], 2),
        ("option without a name", ["hook", "--unexpected"], 2),
        ("option before a name", ["hook", "--unexpected", "post-commit"], 2),
        ("unknown hook with trailing help", ["hook", "bogus", "--help"], 2),
        ("malformed hook name with a quote", ["hook", "don't"], 2),
        ("negative name is positional", ["hook", "-.2"], 2),
        ("separator makes help a hook name", ["hook", "--", "--help"], 2),
    ):
        compare(label, args, code)
    compare("not in a repository", ["hook", "post-commit"], 69, cwd=root)
    compare("Git missing", ["hook", "post-merge"], 69, without_git=True)
    compare("unborn HEAD", ["hook", "post-commit"], 69)
    compare("hooks status routing", ["hooks", "status"])

    root_commands = {line.split()[0] for line in oracle.checked([native, "--help"], repo, env).splitlines()
                     if line.startswith(b"  ") and line.strip()}
    assert b"hooks" in root_commands and b"hook" not in root_commands
    for name in ("pre-commit", "pre-push", "session-start", "stop"):
        args = [native, "hook", name, "--sentinel"]
        assert oracle.run(args, repo, env) == (
            0, b"", f'oah: the 0.4 hook "{name}" did not run; OAH 1.0 does not run 0.4 hooks\n'.encode(),
        )
        refusal = oracle.run(args, repo, native_env)
        assert refusal[0] == 69 and refusal[2].startswith(b"OAH_SOURCE_PYTHON_INVALID:")
    print("PASS root help and existing routing for the four other known hooks", flush=True)

    config_bytes = b"[impact]\nsql_dialect = 'mysql'\ndb_globs = ['schema/*.ddl']\n"
    config = oracle.write(repo, ".oah/config.toml", config_bytes)
    app = oracle.write(repo, "src/app.py", b"account = 'accounts'\n")
    oracle.write(repo, "schema/01.ddl", b"CREATE TABLE accounts (id int);\n"
                 b"/*!50001 CREATE VIEW one AS SELECT * FROM accounts */;\n")
    oracle.write(repo, "schema/02.ddl", b"/*!50001 CREATE VIEW two AS SELECT * FROM accounts */;\n")

    def commit(message):
        oracle.checked([git, "add", "."], repo, env)
        oracle.checked([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                        "-c", "commit.gpgsign=false", "commit", "-qm", message], repo, env)

    commit("initial")
    if os.name != "nt":
        (repo / "app-link").symlink_to(Path("src", "app.py"))
    first_head = oracle.checked([git, "rev-parse", "HEAD"], repo, env)[:12]
    _, out, warn = compare("post-commit builds from a subdirectory",
                           ["hook", "post-commit"], cwd=app.parent, changes_map=True)
    assert b"map built at " + first_head in out and b"2 regions" in warn
    if os.name != "nt":
        assert b"excluded symlink inputs: app-link" in warn
    _, out, _ = compare("post-merge reuses the map with opaque extra arguments",
                        ["hook", "post-merge", "1", "--help", "--", "unused"])
    assert b"map fresh at " + first_head + b" (0 changed files)" in out
    app.write_bytes(b"account = 'updated'\n")
    commit("update")
    next_head = oracle.checked([git, "rev-parse", "HEAD"], repo, env)[:12]
    _, out, _ = compare("post-commit refreshes after HEAD changes",
                        ["hook", "--", "post-commit", "--help"], changes_map=True)
    assert next_head != first_head and b"map refreshed at " + next_head + b" (1 changed files)" in out
    app.write_bytes(b"account = 'working tree only'\n")
    compare("post-merge refreshes dirty inputs", ["hook", "post-merge", "0"], changes_map=True)

    for path in (ref_state, native_state):
        [stored] = (path / "impact" / "maps").glob("*.json")
        stored.write_bytes(b"malformed JSON\n")
    rebuilt = compare("post-merge rebuilds a malformed map", ["hook", "post-merge"], changes_map=True)
    assert b"map built at " + next_head in rebuilt[1]

    ref_default, native_default = ref_env.copy(), native_env.copy()
    del ref_default["OAH_STATE_DIR"], native_default["OAH_STATE_DIR"]
    args = ["hook", "post-merge"]
    assert oracle.run([native, *args], app.parent, native_default) == rebuilt
    default_state = repo / ".git" / "oah"
    before = [oracle.inventory(default_state), oracle.inventory(index)]
    expected = oracle.run([*reference, *args], app.parent, ref_default)
    assert expected[0] == 0 and b"map fresh at " + next_head in expected[1]
    assert oracle.run([native, *args], app.parent, native_default) == expected
    assert before == [oracle.inventory(default_state), oracle.inventory(index)]
    cases += 1
    print("PASS pinned and native hooks reuse the native map in the default Git state", flush=True)

    for label, contents in (
        ("unknown key", b"[impact]\nunknown = 1\n"),
        ("invalid value", b"[impact]\nhistory_limit = -1\n"),
        ("missing TOML value", b"[impact]\nhistory_limit =\n"),
        ("invalid UTF-8", b"[impact]\n\xff\n"),
    ):
        config.write_bytes(contents)
        compare(f"invalid config: {label}", ["hook", "post-merge"], 69, cwd=app.parent)
    config.write_bytes(b"[impact]\nhistory_limit = @\n")
    compare("shared TOML parser fallback wording for '@'", ["hook", "post-merge"], 69,
            cwd=app.parent, known_syntax_gap=True)
    config.write_bytes(config_bytes)
    assert not (repo / ".git" / "hooks").exists()
    print(f"{cases} byte-exact hook comparisons passed against v1.7.14 ({oracle.RELEASE})")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="oah-hook-oracle-", dir=Path.cwd()) as tmp:
        replay(Path(tmp).resolve(), Path.cwd(), Path(sys.argv[1]).resolve())
