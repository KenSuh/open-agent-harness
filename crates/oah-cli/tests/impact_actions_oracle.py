import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile


RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"


def run(command, cwd, env):
    output = subprocess.run(command, cwd=cwd, env=env, capture_output=True, timeout=45)
    return output.returncode, output.stdout, output.stderr


def checked(command, cwd, env):
    output = run(command, cwd, env)
    assert output[0] == 0, (command, output)
    return output[1]


def write(root, path, data):
    file = root / path
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_bytes(data)
    return file


def record(path):
    info = path.stat()
    return info.st_ino, info.st_mtime_ns, path.read_bytes() if path.is_file() else None


def inventory(path):
    return {file.relative_to(path): record(file) for file in [path, *path.rglob("*")]
            if file.exists()}


def canonical(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode()


def payload(path):
    stored = json.loads(path.read_bytes())
    assert stored.pop("updated_at")
    return stored


def pinned_reference(root, source_repo, git, env):
    assert checked([git, "rev-parse", f"{RELEASE}:src/oah"], source_repo, env).decode().strip() == TREE
    archive = checked([git, "archive", RELEASE, "src/oah"], source_repo, env)
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(root / "release", filter="data")
    reference = [sys.executable, "-B", "-m", "oah"]
    ref_env = dict(env, PYTHONPATH=str(root / "release" / "src"))
    assert checked([*reference, "--version"], root, ref_env).strip() == b"oah 1.7.14"
    return reference, ref_env


def replay(root, source_repo, native):
    executable = shutil.which("git")
    assert executable
    git = Path(executable).resolve()
    home = root / "home"
    home.mkdir()
    env = {key: os.environ[key] for key in ("PATH", "SYSTEMROOT", "WINDIR") if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_SYSTEM=os.devnull,
               GIT_CEILING_DIRECTORIES=str(source_repo),
               PYTHONUTF8="1", PYTHONIOENCODING="utf-8", COLUMNS="80",
               GIT_AUTHOR_DATE="2020-01-02T01:00:00+00:00", GIT_COMMITTER_DATE="2020-01-02T01:00:00+00:00")
    reference, ref_env = pinned_reference(root, source_repo, git, env)
    bin_dir = root / "git-only"
    bin_dir.mkdir()
    if os.name == "nt":
        native_path = git.parent
    else:
        (bin_dir / "git").symlink_to(git)
        native_path = bin_dir
    native_env = dict(env, PATH=str(native_path))
    assert all(shutil.which(name, path=native_env["PATH"]) is None
               for name in ("python", "python3", "uv"))

    repo = root / "work tree"
    repo.mkdir()
    checked([git, "init", "-q", "--object-format=sha1"], repo, env)
    ref_state = root / "reference state"
    native_state = root / "native state"
    ref_env["OAH_STATE_DIR"] = str(ref_state)
    native_env["OAH_STATE_DIR"] = str(native_state)
    index = repo / ".git" / "index"
    cases = []

    def compare(name, args, code=0, *, cwd=repo, read_only=True, default_state=False,
                poisoned_python=False):
        state = repo / ".git" / "oah" if default_state else native_state
        ref_dir = state if default_state else ref_state
        before = [inventory(ref_dir), inventory(state), inventory(index)] if read_only else None
        python_vars, native_vars = ref_env.copy(), native_env.copy()
        if default_state:
            del python_vars["OAH_STATE_DIR"]
            del native_vars["OAH_STATE_DIR"]
        if poisoned_python:
            native_vars["OPEN_AGENT_HARNESS_PYTHON"] = str(root / "absent-python")
        expected = run([*reference, "impact", *args], cwd, python_vars)
        actual = run([native, "impact", *args], cwd, native_vars)
        assert actual == expected and actual[0] == code, (name, expected, actual)
        if name == "unknown setting":
            native_config = os.fsencode(repo / ".oah" / "config.toml")
            assert b"OAH_CONFIG_UNKNOWN_KEY" in actual[2], actual
            assert native_config in actual[2], (native_config, actual[2])
        if read_only:
            assert before == [inventory(ref_dir), inventory(state), inventory(index)], name
        cases.append(name)
        print(f"PASS {name}", flush=True)
        return actual[1]

    compare("public help without a Python runtime", ["--help"], cwd=root, poisoned_python=True)
    assert b"list what to re-check when files or DB objects change" in checked(
        [native, "--help"], root, native_env)
    compare("abbreviated help after action", ["status", "--h"])
    compare("unknown option uses root usage", ["status", "--unknown"], 2)
    compare("ambiguous option uses impact usage", ["status", "--no"], 2)
    compare("missing option value", ["status", "--ref"], 2)
    compare("invalid flag value", ["status", "--json=no"], 2)
    compare("call-sites companion needs call-sites", ["status", "--top", "2"], 1, cwd=root)
    compare("non-repository with JSON flag", ["status", "--json"], 69, cwd=root)
    expected = run([*reference, "impact", "status"], repo, dict(ref_env, PATH=str(root / "no-git")))
    actual = run([native, "impact", "status"], repo, dict(native_env, PATH=str(root / "no-git")))
    assert actual == expected and actual[0] == 69 and b"OAH_GIT_MISSING" in actual[2]
    cases.append("missing Git environment code")
    print(f"PASS {cases[-1]}", flush=True)
    compare("unborn status", ["status"], 69)
    compare("unborn build leaves no map or lock", ["build"], 69)
    for args in (["src/app.py"], ["build", "status"]):
        forwarded = run([native, "impact", *args], repo, dict(
            native_env, OPEN_AGENT_HARNESS_PYTHON=str(root / "absent-python")))
        assert forwarded[0] == 69 and forwarded[2].startswith(b"OAH_SOURCE_PYTHON_INVALID:"), forwarded
    cases.append("regular queries still reach compatibility routing")
    print(f"PASS {cases[-1]}", flush=True)
    compare("call-sites takes precedence over status without Python",
            ["status", "--call-sites", "fixture"], 1, poisoned_python=True)

    config = (b"[wiki]\ndir = 'notes'\n[impact]\nhistory_limit = 2\nlock_timeout = 0.02\n"
              b"sql_dialect = 'mysql'\ndb_globs = ['schema/*.ddl']\nmin_needle = 4\n")
    write(repo, ".oah/config.toml", config)
    app = write(repo, "src/app.py", b"account = 'accounts'\n")
    write(repo, "notes/guide.md", b"[[src/app.py]]\n")
    write(repo, "schema/01.ddl", b"CREATE TABLE accounts (id int);\n"
          b"/*!50001 CREATE VIEW one AS SELECT * FROM accounts */;\n")
    write(repo, "schema/02.ddl", b"/*!50001 CREATE VIEW two AS SELECT * FROM accounts */;\n")
    checked([git, "add", "."], repo, env)
    checked([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
             "-c", "commit.gpgsign=false", "commit", "-qm", "initial"], repo, env)
    if os.name != "nt":
        (repo / "café-link").symlink_to(Path("src", "app.py"))

    subdir = app.parent
    compare("missing map text from a subdirectory", ["status"], cwd=subdir)
    missing = json.loads(compare("missing map JSON via separator", ["--j", "--", "status"], cwd=subdir))
    assert missing == dict(state="missing", reason="missing", map=None, warnings=[])
    initial = json.loads(compare("refresh builds a missing map and reports coverage", ["--json", "refresh"],
                                 cwd=subdir, read_only=False, poisoned_python=True))
    assert initial["action"] == "built" and initial["reason"] == "missing" and initial["changed"] == 5
    assert sum("executable comment" in region["reason"] for region in initial["sql_unparsed"]) == 2
    if os.name != "nt":
        assert initial["excluded_paths"] == ["café-link"]
    [released] = (ref_state / "impact" / "maps").glob("*.json")
    [candidate] = (native_state / "impact" / "maps").glob("*.json")
    assert candidate.name == released.name and payload(candidate) == payload(released)
    compare("fresh map text and aggregated SQL coverage", ["status", "--ref=-9", "--no-refresh"])
    compare("fresh map JSON and individual SQL coverage", ["status", "--json"])
    compare("unchanged refresh performs no map write", ["refresh"])

    original = candidate.read_bytes()
    for path in (released, candidate):
        stored = json.loads(original)
        stored["data"]["fixture_marker"] = "saved data"
        stored["result"] = hashlib.sha256(canonical(stored["data"])).hexdigest()
        path.write_bytes(canonical(stored) + b"\n")
    reused = json.loads(compare("refresh reuses the persisted result", ["refresh", "--json"]))
    assert reused["result"] != initial["result"] and reused["action"] == "fresh" and reused["changed"] == 0
    replaced = json.loads(compare("build replaces a fresh result", ["build", "--json"], read_only=False))
    assert replaced["result"] == initial["result"] and replaced["reason"] == "forced"
    assert replaced["action"] == "built" and replaced["changed"] == initial["changed"]

    app.write_bytes(b"account = 'changed'\n")
    compare("dirty worktree status text", ["status"])
    updated = json.loads(compare("incremental refresh of one changed file", ["refresh", "--json"], read_only=False))
    assert (updated["action"], updated["changed"], updated["reason"]) == ("refreshed", 1, "working tree changed")
    assert payload(candidate) == payload(released)
    checked([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
             "-c", "commit.gpgsign=false", "commit", "-qam", "second"], repo, env)
    compare("HEAD change includes old and new commit prefixes", ["status", "--json"])
    compare("incremental refresh after commit in text", ["refresh"], read_only=False)

    write(repo, ".oah/config.toml", config.replace(b"history_limit = 2", b"history_limit = 1"))
    compare("settings change affects the tool identity", ["status", "--json"])
    compare("settings change forces complete generation", ["refresh", "--json"], read_only=False)
    assert payload(candidate) == payload(released)
    for path in (released, candidate):
        stored = json.loads(path.read_bytes())
        stored["result"] = "0" * 64
        path.write_bytes(canonical(stored) + b"\n")
    stale = json.loads(compare("valid envelope with corrupt digest stays read-only", ["status", "--json"]))
    assert stale["state"] == "stale" and stale["reason"] == "result digest mismatch"
    compare("refresh replaces digest-corrupt output", ["refresh", "--json"], read_only=False)
    for path in (released, candidate):
        path.write_bytes(b"not a JSON map\n")
    compare("unreadable map status never repairs the file", ["status", "--json"])
    compare("rebuild unreadable map in text", ["build"], read_only=False)
    for path in (released, candidate):
        path.write_bytes(b'{"schema":1,"data":{}}\n')
    compare("older format status never repairs the file", ["status"])
    for name, setting in [
        ("negative numeric setting", b"history_limit = -1\n"),
        ("unsupported SQL dialect", b"sql_dialect = 'other'\n"),
        ("unknown setting", b"unknown = 1\n"),
    ]:
        write(repo, ".oah/config.toml", b"[impact]\n" + setting)
        compare(name, ["refresh", "--json"], 69)
    write(repo, ".oah/config.toml", config)

    worktree = root / "linked worktree"
    checked([git, "worktree", "add", "-q", "--detach", worktree, "HEAD"], repo, env)
    linked_subdir = worktree / "src"
    compare("linked worktree missing in the default store", ["status"], cwd=linked_subdir, default_state=True)
    ref_default = {key: value for key, value in ref_env.items() if key != "OAH_STATE_DIR"}
    native_default = {key: value for key, value in native_env.items() if key != "OAH_STATE_DIR"}
    built = checked([*reference, "impact", "build"], linked_subdir, ref_default)
    [linked_map] = (repo / ".git" / "oah" / "impact" / "maps").glob("*.json")
    assert linked_map.name != candidate.name
    compare("native status reads a released linked-worktree map", ["status", "--json"],
            cwd=linked_subdir, default_state=True)
    compare("native refresh reuses the released linked-worktree map", ["refresh"],
            cwd=linked_subdir, default_state=True)
    lock_path = linked_map.parent.parent / ".lock"
    linked_default_state = repo / ".git" / "oah"
    for name, args, code in [
        ("status stays read-only under writer contention", ["status"], 0),
        ("configured writer timeout under contention", ["refresh", "--json"], 69),
    ]:
        before = [inventory(linked_default_state), inventory(index)]
        with lock_path.open("rb+") as lock:
            if os.name == "nt":
                import msvcrt
                msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
            else:
                import fcntl
                fcntl.flock(lock.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
            compare(name, args, code, cwd=linked_subdir, default_state=True, read_only=False)
        after = [inventory(linked_default_state), inventory(index)]
        assert after == before, (name, before, after)
    assert checked([native, "impact", "build"], linked_subdir, native_default) == built
    compare("released status reads a native linked-worktree map", ["status", "--json"],
            cwd=linked_subdir, default_state=True)
    compare("main worktree does not use the linked map", ["status"], default_state=True)
    relative = dict(native_env, OAH_STATE_DIR=os.path.relpath(native_state, subdir))
    assert run([native, "impact", "status"], subdir, relative) == run(
        [*reference, "impact", "status"], subdir, ref_env)
    cases.append("relative state override from a subdirectory")
    print(f"PASS {cases[-1]}", flush=True)
    print(f"{len(cases)} impact comparisons passed against v1.7.14 ({RELEASE})")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="oah-impact-oracle-", dir=Path.cwd()) as tmp:
        replay(Path(tmp).resolve(), Path.cwd(), Path(sys.argv[1]).resolve())
