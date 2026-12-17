import argparse
from importlib import import_module
import io
import json
import os
from pathlib import Path
import shutil
import sys
import tarfile
import tempfile

oracle = import_module("impact_actions_oracle", __package__)
RELEASE, TREE = oracle.RELEASE, oracle.TREE
checked, inventory, payload, run, write = oracle.checked, oracle.inventory, oracle.payload, oracle.run, oracle.write

PACKET = (b"<!-- OAH_INTENT:BEGIN -->\n## Intent\nIntent-ID: fixture\nRevision: 1\nStatus: accepted\n"
          b"### Problem\n### Desired outcome\n### Success conditions\n- AC1: the report lists every file\n"
          b"### Constraints\n### Non-goals\n### Open questions\n<!-- OAH_INTENT:END -->\n"
          b"## Scope\n- src/a.py\n## Plan\n## Acceptance\n## Return\n")

LEDGER = (b"# Gates\n\n- [ ] G1: Pin the first file\n  CHECK: shasum src/a.py\n  EXPECT: succeeds\n"
          b"  EVIDENCE: pending\n- [ ] G2: Run the second file\n  CHECK: python src/b.py\n"
          b"  EXPECT: succeeds\n  EVIDENCE: pending\n")

CHECK = (b"import os, pathlib, sys, time\nassert pathlib.Path.cwd().name == 'work tree'\nmode = sys.argv[1]\n"
         b"with pathlib.Path(os.environ['PREFLIGHT_FIXTURE_LOG']).open('ab') as log:\n"
         b"    log.write((mode + '\\n').encode())\nif mode == 'fail':\n"
         b"    print('discard 1\\ndiscard 2\\nkeep 1\\nkeep 2')\n"
         b"    print('keep 3\\nkeep 4\\nkeep 5', file=sys.stderr)\n    sys.exit(7)\n"
         b"if mode == 'timeout':\n    time.sleep(20)\n")


def replay(root, source_repo, native, windows):
    executable = shutil.which("git")
    assert executable
    git_exe = Path(executable).resolve()
    git_path = git_exe.parent
    if not windows:
        git_path = root / "git-only"
        git_path.mkdir()
        (git_path / "git").symlink_to(git_exe)
    home = root / "home"
    home.mkdir()
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR", "PATHEXT", "TEMP", "TMP")
           if key in os.environ}
    env.update(PATH=str(git_path), HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_SYSTEM=os.devnull,
               GIT_ALLOW_PROTOCOL="file", GIT_OPTIONAL_LOCKS="0", LC_ALL="C", LANGUAGE="C", COLUMNS="80",
               GIT_CEILING_DIRECTORIES=str(source_repo),
               PYTHONUTF8="1", PYTHONIOENCODING="utf-8",
               GIT_AUTHOR_NAME="Fixture", GIT_AUTHOR_EMAIL="fixture@example.test",
               GIT_COMMITTER_NAME="Fixture", GIT_COMMITTER_EMAIL="fixture@example.test",
               GIT_AUTHOR_DATE="2020-01-02T01:00:00+00:00", GIT_COMMITTER_DATE="2020-01-02T01:00:00+00:00")
    assert checked([git_exe, "rev-parse", f"{RELEASE}:src/oah"], source_repo, env).decode().strip() == TREE
    archive = checked([git_exe, "archive", RELEASE, "src/oah"], source_repo, env)
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(root / "release", filter="data")
    reference = [sys.executable, "-B", "-m", "oah"]
    ref_env = dict(env, PYTHONPATH=str(root / "release/src"))
    assert checked([*reference, "--version"], root, ref_env).strip() == b"oah 1.7.14"
    native_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(root / "absent-python"))
    assert all(shutil.which(name, path=env["PATH"]) is None for name in ("python", "python3", "uv"))

    repo = root / "work tree"
    repo.mkdir()
    ref_state, native_state = root / "release state", root / "native state"
    ref_log, native_log = root / "release.log", root / "native.log"
    vars_list = [ref_env, native_env]
    states = [ref_state, native_state]
    logs = [ref_log, native_log]
    commands = [reference, [native]]
    tracking_ref = "refs/remotes/origin/main"
    cases = []

    def git(*args, cwd=repo):
        return checked([git_exe, *args], cwd, env).decode("utf-8").strip()

    def comparable_state(state):
        return {str(relative): (None if data is None else payload(state / relative)
                                if relative.match("impact/maps/*.json") else data)
                for relative, (_, _, data) in inventory(state).items()}

    def repo_effects():
        return {name: (repo / name).read_bytes() if (repo / name).exists() else None
                for name in (".git/HEAD", ".git/refs/heads/main", ".git/index", ".git/config",
                             ".git/FETCH_HEAD", f".git/{tracking_ref}")}

    def compare(name, args, code=0, *, cwd=repo, readonly=False, reset_tracking=False,
                executable_path=None, relative_state=False, marker=()):
        before = [inventory(state) for state in states]
        before_repo = repo_effects()
        observed = []
        for command, variables, state, log in zip(commands, vars_list, states, logs, strict=True):
            assert not log.exists()
            environ = dict(variables, OAH_STATE_DIR=os.path.relpath(state, cwd) if relative_state else str(state),
                           PREFLIGHT_FIXTURE_LOG=str(log))
            if "--offline" in args:
                environ["GIT_ALLOW_PROTOCOL"] = ""
            if executable_path is not None:
                environ["PATH"] = executable_path
            observed.append((run([*command, "preflight", *args], cwd, environ), repo_effects()))
            assert (log.read_bytes().decode().splitlines() if log.exists() else []) == list(marker), name
            if log.exists():
                log.unlink()
            if reset_tracking:
                git("update-ref", "-d", tracking_ref)
                (repo / ".git/FETCH_HEAD").unlink(missing_ok=True)
        expected, actual = observed
        assert expected == actual and actual[0][0] == code, (name, expected[0], actual[0], expected[1] == actual[1])
        assert before_repo[".git/HEAD"] == actual[1][".git/HEAD"], name
        assert before_repo[".git/refs/heads/main"] == actual[1][".git/refs/heads/main"], name
        assert before_repo[".git/index"] == actual[1][".git/index"], name
        assert before_repo[".git/config"] == actual[1][".git/config"], name
        if "--offline" in args:
            assert actual[1] == before_repo, name
        if readonly:
            assert before == [inventory(state) for state in states], name
        assert comparable_state(ref_state) == comparable_state(native_state), name
        cases.append(name)
        print(f"PASS {name}", flush=True)
        return actual[0][1]

    compare("outside a repository", [], 69, cwd=root, readonly=True)
    compare("missing Git", [], 69, cwd=root, readonly=True, executable_path=str(root / "no-git"))
    assert b"--touch" in checked([native, "help", "preflight"], root, native_env)
    git("init", "-qb", "main", "--object-format=sha1", "--template=")
    git("config", "core.autocrlf", "false")
    assert b"impact=unavailable(no commits yet)" in compare("unborn and local-only", [], readonly=True)
    a = write(repo, "src/a.py", b"a = 1\n")
    write(repo, "src/b.py", b"b = 2\n")
    write(repo, ".github/workflows/fixture.yml", b"- run: shasum src/a.py\n- run: python src/b.py\n")
    gate = write(repo, ".oah/tasks/fixture/GATES.md", LEDGER)
    write(repo, ".oah/tasks/fixture/PACKET.md", PACKET)
    write(repo, "fixtures/check.py", CHECK)
    git("add", ".")
    git("commit", "-qm", "initial")
    head = git("rev-parse", "HEAD")
    assert b"map built at " in compare("build without touch from subdirectory", [], cwd=a.parent, relative_state=True)
    touched = ["--touch", "src/a.py", "src/b.py"]
    report = compare("touch shows ranked gate and lexical rows", touched, readonly=True)
    for row in [b"pin .oah/tasks/fixture/GATES.md#G1", b"exec .oah/tasks/fixture/GATES.md#G2",
                b"pin .github/workflows/fixture.yml:1", b"exec .github/workflows/fixture.yml:2"]:
        assert row in report, report
    assert report == compare("repeated touch extends and deduplicates", ["--touch", "src/a.py", "--touch", "src/b.py", "src/a.py"], readonly=True)
    compare("attached and negative-numeric touch values", ["--touch=src/a.py", "--touch", "-2"], readonly=True)
    compare("touch an unknown path and a file", ["--touch", "src/not-yet.py", "src/a.py"], readonly=True)
    compare("invalid touch", ["--touch", "../elsewhere"], 2, readonly=True)
    compare("invalid task leaves state alone", ["--task", "../invalid"], 2, readonly=True)
    compare("missing packet", ["--task", "absent", *touched], 2, readonly=True)
    compare("accepted packet supplies scope", ["--task", "fixture"], readonly=True)

    a.write_bytes(b"a = 3\n")
    dirty = compare("dirty tree refreshes the existing map", touched)
    assert b"map refreshed at " in dirty and b"1 uncommitted change" in dirty
    gate.write_bytes(b"- [ ] G1. Broken\n")
    stale = compare("malformed gate fails closed after refresh", touched, 2)
    assert b"impact=stale" in stale and b"OAH_GATES_INVALID" in stale
    gate.write_bytes(LEDGER)

    remote = root / "local bare.git"
    git("clone", "-q", "--bare", "--", str(repo), str(remote), cwd=root)
    git("remote", "add", "origin", str(remote))
    compare("offline before fetching refuses", [*touched, "--offline"], 2)
    online = compare("local bare remote discovery and fetch", touched, readonly=True, reset_tracking=True)
    assert b"OAH_PREFLIGHT verdict=PROCEED_WITH_WARNINGS" in online and b"up to date with origin/main" in online
    other = root / "other"
    git("clone", "-q", "--", str(remote), str(other), cwd=root)
    write(other, "src/a.py", b"a = 4\n")
    git("commit", "-qam", "remote touches packet scope", cwd=other)
    git("fetch", "-q", str(other), "main:main", cwd=remote)
    behind = compare("local bare remote behind plus recent scoped commit", ["--task", "fixture", *touched],
                     2, readonly=True, reset_tracking=True)
    assert b"1 commit behind origin/main" in behind and b"remote touches packet scope" in behind
    git("update-ref", tracking_ref, head)
    git("remote", "set-url", "origin", str(root / "missing local remote.git"))
    compare("offline uses a tracking ref despite missing local remote", [*touched, "--offline"], readonly=True)
    compare("online missing local remote reports discovery failure", touched, 2, readonly=True)

    lease = {"id": "held", "task": "held", "agent": "codex", "note": "fixture lease", "scope": ["src/a.py"],
             "branch": "main", "head_at_start": head, "worktree": str(repo),
             "created_at": "2000-01-01T00:00:00Z", "expires_at": "2099-01-01T00:00:00Z"}
    for state in states:
        write(state, "leases.json", json.dumps({"version": 1, "leases": [lease]}).encode())
    compare("active lease overlaps packet scope", ["--task", "fixture", "--offline"], 2, readonly=True)

    config = repo / ".oah/config.toml"
    def checks(entries, extra=""):
        config.write_bytes((f"[preflight]\n{extra}checks = {json.dumps(entries)}\n").encode())

    python_check = [sys.executable, "-B", "fixtures/check.py"]
    checks([python_check + ["pass"], python_check + ["again"]], "check_timeout = 5\n")
    assert b"2 project check(s) passed" in compare("project checks inherit argv and use root cwd", ["--offline"], cwd=a.parent, marker=("pass", "again"))
    checks([python_check + ["fail"], python_check + ["unreached"]])
    failure = compare("project failure shows combined tail and stops", ["--offline"], 2, marker=("fail",))
    assert b"keep 1" in failure and b"keep 5" in failure and b"discard" not in failure
    checks([python_check + ["timeout"]], "check_timeout = 0.5\n")
    assert b"did not finish within 0.5 s" in compare("project timeout stops the check", ["--offline"], 2, marker=("timeout",))
    checks([["fixture-missing-executable", "argument"]])
    compare("project program absent from PATH", ["--offline"], 2)
    checks([["./fixtures/missing-program"]])
    compare("project explicit program fails to start", ["--offline"], 2)
    checks([["./fixtures/unsupported.cmd"]])
    compare("direct batch check is refused", ["--offline"], 2)
    checks([[]])
    compare("invalid project argv fails before Impact", [], 69, readonly=True)
    config.write_bytes(b"[preflight]\nfetch_timeout = 'wrong'\n")
    compare("invalid timeout type fails before Impact", [], 69, readonly=True)
    config.write_bytes(b"[impact]\nunknown_preflight_fixture = true\n")
    compare("Impact configuration refuses without touching saved map", ["--offline"], 2, readonly=True)

    config.write_bytes(b"[impact]\nlock_timeout = 0.03\n")
    before = inventory(ref_state)
    with (ref_state / "impact/.lock").open("rb+") as lock:
        if windows:
            import msvcrt
            msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(lock.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        lock_reports = [run([*command, "preflight", "--offline", *touched], repo,
                            dict(variables, OAH_STATE_DIR=str(ref_state), GIT_ALLOW_PROTOCOL=""))
                        for command, variables in zip(commands, vars_list, strict=True)]
    assert lock_reports[0] == lock_reports[1] and lock_reports[0][0] == 2, lock_reports
    assert b"impact=stale" in lock_reports[0][1] and b"waited 0.03s" in lock_reports[0][1], lock_reports
    assert inventory(ref_state) == before
    cases.append("Impact writer contention refuses and leaves state untouched")
    print(f"PASS {cases[-1]}", flush=True)

    if windows:
        shim = write(root, "batch path/fixture-check.cmd", b"@exit /b 42\r\n")
        checks([["fixture-check"]])
        compare("Windows PATH batch shim is refused", ["--offline"], 2,
                executable_path=os.pathsep.join([str(git_exe.parent), str(shim.parent)]))

    print(f"{len(cases)} exact preflight comparisons against {RELEASE} ({sys.platform})")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("source_repo", type=Path)
    parser.add_argument("native", type=Path)
    parser.add_argument("--windows", action="store_true", help="run the dedicated Windows replay")
    options = parser.parse_args()
    if options.windows != (os.name == "nt"):
        parser.error("use --windows on Windows and omit it on other hosts")
    with tempfile.TemporaryDirectory(prefix="oah-preflight-oracle-", dir=Path.cwd()) as folder:
        replay(Path(folder).resolve(), options.source_repo.resolve(), options.native.resolve(), options.windows)
