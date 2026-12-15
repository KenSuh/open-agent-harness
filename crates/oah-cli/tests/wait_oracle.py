import argparse
import contextlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import time
from types import SimpleNamespace
from unittest.mock import patch

RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
RUN = "r20261023T120000Z-1a2b3c4d"
NO_PID = 2147483647


def observe(code, stdout, stderr):
    return (code, stdout, stderr)


class Clock:
    now = 1000.0

    def monotonic(self):
        return self.now

    def sleep(self, seconds):
        assert seconds >= 0
        self.now += seconds


def terminal_reply(case, args, final_path):
    assert args[0] == "terminal" and args[-1] == "--json", args
    action = args[1]
    assert args[2:4] == ["--terminal", "fixture-terminal"], args
    if action == "wait":
        assert args[4:7] == ["--for", "exit", "--timeout-ms"]
        assert 1 <= int(args[7]) <= 30000
        if case.startswith("stale"):
            return 1, {"ok": False, "error": {"code": "terminal_handle_stale", "message": "fixture missing"}}
        if case == "malformed_orca":
            return 0, {"ok": True, "result": {"wait": {"satisfied": True}}}
        return 0, {"ok": True, "result": {"wait": {"status": "exited", "condition": "exit", "satisfied": True}}}
    if action == "read":
        assert args[4:] == ["--cursor", "0", "--limit", "200", "--json"], args
        if case == "race_during_capture":
            commit_final(final_path)
        tail = {"tail": ["synthetic output"], "nextCursor": "7", "latestCursor": "7"}
        return 0, {"ok": True, "result": {"terminal": tail}}
    assert action == "show" and len(args) == 5, args
    if case == "race_during_preview":
        commit_final(final_path)
    return 0, {"ok": True, "result": {"terminal": {"preview": "synthetic preview"}}}


def commit_final(path):
    final = path.with_name("final.json")
    final.replace(path)


def mock_cli():
    mode, folder, *args = sys.argv[2:]
    root = Path(folder)
    case = (root / "mode").read_text()
    assert mode == "orca" and "OAH_WAIT_ORACLE_SECRET" not in os.environ
    if case in ("slow_wait", "slow_read", "slow_show") and args[:2] == ["terminal", case[5:]]:
        time.sleep(3)
    code, reply = terminal_reply(case, args, root / "git-common" / "oah" / "runs" / "sample" / RUN / "result.json")
    print(json.dumps(reply))
    return code


def pinned(cli, folder, case, run, timeout, as_json):
    from oah import call, launchers, lockfile, paths, runs
    from oah.engines import proc
    from oah.launchers import orca

    state = folder / "git-common" / "oah"
    result = state / "runs" / "sample" / RUN / "result.json"
    clock = Clock()
    calls = []

    def command(argv, *, timeout, env=None):
        assert timeout > 0
        if argv[0] == "fixture-git":
            calls.append((argv[-1], timeout))
            if case == "slow_git_first" or case == "slow_git_split" and len(calls) == 2:
                clock.sleep(timeout)
                return SimpleNamespace(returncode=1, timed_out=True, stdout="", stderr="")
            if case == "slow_git_split":
                clock.sleep(0.24)
            out = folder if len(calls) == 1 else state.parent
            return SimpleNamespace(returncode=0, timed_out=False, stdout=str(out), stderr="")
        assert argv[0] == sys.executable and env is not None, argv
        if case in ("slow_wait", "slow_read", "slow_show") and list(argv[5:7]) == ["terminal", case[5:]]:
            clock.sleep(timeout)
            return SimpleNamespace(returncode=1, timed_out=True, stdout="", stderr="")
        code, reply = terminal_reply(case, list(argv[5:]), result)
        return SimpleNamespace(returncode=code, timed_out=False, stdout=json.dumps(reply), stderr="")

    def alive(pid):
        if case == "process_race":
            commit_final(result)
        return pid == os.getpid()

    args = argparse.Namespace(command="wait", run_id=run, timeout_seconds=timeout, json=as_json)
    stdout, stderr = io.StringIO(), io.StringIO()
    old_cwd = Path.cwd()
    try:
        os.chdir(folder)
        with (
            patch.object(cli, "time", clock),
            patch.object(call, "time", clock),
            patch.object(launchers, "time", clock),
            patch.object(runs, "time", clock),
            patch.object(lockfile, "time", clock),
            patch.object(orca, "time", clock),
            patch.object(paths, "git_argv", return_value=("fixture-git",)),
            patch.object(proc, "run_command", command),
            patch.object(orca, "run_command", command),
            patch.object(call, "_alive", alive),
            patch.dict(os.environ, {}, clear=True),
            contextlib.redirect_stdout(stdout),
            contextlib.redirect_stderr(stderr),
        ):
            code = cli.run(args)
    finally:
        os.chdir(old_cwd)
    if case == "slow_git_split":
        assert len(calls) == 2 and 0 < calls[1][1] < calls[0][1], calls
    return observe(code, stdout.getvalue(), stderr.getvalue())


def run_native(binary, env, folder, run, timeout, as_json):
    command = [binary, "wait", run, "--timeout-seconds", str(timeout)]
    if as_json:
        command.append("--json")
    started = time.monotonic()
    result = subprocess.run(command, cwd=folder, env=env, capture_output=True, encoding="utf-8", timeout=8)
    assert time.monotonic() - started < 2, (command, result)
    return observe(result.returncode, result.stdout, result.stderr)


def fixture(folder, case, data):
    folder.joinpath("mode").write_bytes(case.encode("ascii"))
    result = folder / "git-common" / "oah" / "runs" / "sample" / RUN / "result.json"
    for path in (result, result.with_name("final.json"), result.with_name("terminal.log")):
        path.unlink(missing_ok=True)
    for marker in ("git-second-started", "git-second-completed"):
        (folder / marker).unlink(missing_ok=True)
    original = (json.dumps(data, indent=2, ensure_ascii=False) + "\n").encode("utf-8")
    finished = (json.dumps(dict(data, status="finished", error=None, worker_output="fixture won"), indent=2) + "\n").encode("utf-8")
    result.write_bytes(original)
    result.with_name("final.json").write_bytes(finished)
    return result, original, finished


def set_locked(file, acquire):
    if os.name == "nt":
        import msvcrt

        file.seek(0)
        msvcrt.locking(file.fileno(), msvcrt.LK_NBLCK if acquire else msvcrt.LK_UNLCK, 1)
    else:
        import fcntl

        fcntl.flock(file, fcntl.LOCK_EX if acquire else fcntl.LOCK_UN)


def compare(cli, binary, folder):
    git = folder / ("git.exe" if os.name == "nt" else "git")
    script = Path(__file__).resolve()
    rustc = os.environ.get("RUSTC", "rustc")
    subprocess.run([rustc, str(script.parent / "fixtures" / "wait_git.rs"), "-o", str(git)],
                   cwd=folder, check=True, timeout=30)
    (folder / ".oah").mkdir()
    config = folder / ".oah" / "config.toml"
    launcher = [sys.executable, str(script), "--mock", "orca", str(folder)]
    config.write_bytes(("[call]\norca_command = " + json.dumps(launcher, ensure_ascii=False) + "\n").encode("utf-8"))
    (folder / "git-common" / "oah" / "runs" / "sample" / RUN).mkdir(parents=True)
    env = {
        **{key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR") if key in os.environ},
        "PATH": str(folder),
        "HOME": str(folder),
        "USERPROFILE": str(folder),
        "OPEN_AGENT_HARNESS_PYTHON": str(folder / "must-not-run"),
        "OAH_WAIT_ORACLE_SECRET": "synthetic-canary",
    }
    common = dict(
        run_id=RUN, engine="codex", stage="initial", tier="medium", tier_source="flag",
        resolved_model="합성", launch_effort="high", model_judge="fixture", header_check="match",
        status="running", error=None,
    )
    process = dict(common, launcher={"name": "process"}, pid=NO_PID)
    orca = dict(common, launcher={"name": "orca", "terminal": "fixture-terminal", "terminal_cursor": "0"})
    native = dict(common, launcher={"name": "native"}, status="finished")
    cases = [
        *[(f"saved_{status}", dict(process, status=status, error="fixture failure" if status != "finished" else None), RUN, 2)
          for status in ("finished", "failed", "timed_out", "refused", "lost")],
        ("native", native, RUN, 2),
        ("invalid", common, "wrong/id", 2),
        ("absent", common, RUN[:-1] + "f", 2),
        ("no_budget", process, RUN, 0),
        ("negative_budget", native, RUN, -1),
        ("slow_git_first", process, RUN, 0.5),
        ("slow_git_split", process, RUN, 0.5),
        ("live_process", dict(process, pid=os.getpid()), RUN, 0.45),
        ("dead_process", process, RUN, 2),
        ("dead_queued_process", dict(process, status="queued"), RUN, 2),
        ("no_pid", dict(process, pid=None), RUN, 0.45),
        ("prepared_process", dict(process, status="prepared"), RUN, 0.45),
        ("slow_wait", orca, RUN, 0.5),
        ("slow_read", orca, RUN, 0.5),
        ("slow_show", orca, RUN, 0.5),
        ("malformed_orca", orca, RUN, 2),
        ("no_orca_terminal", dict(orca, launcher={"name": "orca"}), RUN, 2),
        ("orca_exited", orca, RUN, 2),
        ("stale_orca", orca, RUN, 2),
        ("stale_orca_alive", dict(orca, pid=os.getpid()), RUN, 0.6),
        ("race_during_preview", orca, RUN, 2),
    ]
    for case, data, run, seconds in cases:
        for as_json in (False, True):
            path, _, _ = fixture(folder, case, data)
            expected = pinned(cli, folder, case, run, seconds, as_json)
            expected_result = json.loads(path.read_bytes())
            expected_log = path.with_name("terminal.log")
            expected_log = expected_log.read_bytes() if expected_log.exists() else None
            path, original, final = fixture(folder, case, data)
            actual = run_native(binary, env, folder, run, seconds, as_json)
            assert actual == expected, (case, as_json, expected, actual)
            if case == "slow_git_split":
                assert (folder / "git-second-started").exists()
                assert not (folder / "git-second-completed").exists()
            assert json.loads(path.read_bytes()) == expected_result, case
            log = path.with_name("terminal.log")
            assert (log.read_bytes() if log.exists() else None) == expected_log, case
            if expected_result == data:
                assert path.read_bytes() == original, case
            if case == "race_during_preview":
                assert path.read_bytes() == final, case
    path, _, final = fixture(folder, "race_during_capture", orca)
    actual = run_native(binary, env, folder, RUN, 2, True)
    assert actual[:1] == (0,) and json.loads(actual[1]) == json.loads(final), actual
    assert path.read_bytes() == final

    path, _, final = fixture(folder, "process_race", process)
    expected = pinned(cli, folder, "process_race", RUN, 2, True)
    assert path.read_bytes() == final and expected[0] == 0
    path, original, final = fixture(folder, "locked_process", process)
    lock = path.parents[3] / ".lock"
    with contextlib.ExitStack() as held_lock:
        held = held_lock.enter_context(lock.open("a+b"))
        set_locked(held, True)
        held_lock.callback(set_locked, held, False)
        expect_timeout = pinned(cli, folder, "locked_process", RUN, 0.5, False)
        assert expect_timeout[0] == 75
        assert run_native(binary, env, folder, RUN, 0.5, False) == expect_timeout
        assert path.read_bytes() == original

        with subprocess.Popen([binary, "wait", RUN, "--timeout-seconds", "2", "--json"],
                              cwd=folder, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                              encoding="utf-8") as waiting:
            time.sleep(0.25)
            assert waiting.poll() is None
            commit_final(path)
            held_lock.close()
            stdout, stderr = waiting.communicate(timeout=4)
            assert observe(waiting.returncode, stdout, stderr) == expected
            assert path.read_bytes() == final
    for args in (["wait", "--help"], ["help", "wait"]):
        result = subprocess.run([binary, *args], cwd=folder, env=env, capture_output=True, encoding="utf-8", check=True)
        assert "--timeout-seconds" in result.stdout and "--json" in result.stdout and not result.stderr
    stripped = dict(env)
    stripped.pop("OPEN_AGENT_HARNESS_PYTHON")
    root_help = subprocess.run([binary, "--help"], cwd=folder, env=stripped, capture_output=True,
                               encoding="utf-8", check=True)
    assert any(line.strip().startswith("wait ") for line in root_help.stdout.splitlines())
    print(f"{len(cases) * 2 + 2} pinned observations, final-byte races and native help passed")


def main():
    binary = Path(sys.argv[1]).resolve()
    repo = Path(__file__).resolve().parents[3]
    git_env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
    git_env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
                   GIT_NO_LAZY_FETCH="1", GIT_ALLOW_PROTOCOL="")
    git = ["git", "-C", str(repo), "-c", "core.autocrlf=false", "-c", "core.eol=lf"]
    tree = subprocess.check_output([*git, "rev-parse", f"{RELEASE}:src/oah"], env=git_env, text=True, timeout=20)
    assert tree.strip() == SOURCE_TREE
    archive = subprocess.check_output([*git, "archive", RELEASE, "src/oah"], env=git_env, timeout=20)
    with tempfile.TemporaryDirectory(prefix="oah-wait-") as raw:
        folder = Path(raw).resolve()
        with tarfile.open(fileobj=io.BytesIO(archive)) as source:
            source.extractall(folder, filter="data")
        sys.path.insert(0, str(folder / "src"))
        from oah import call_cli

        compare(call_cli, binary, folder)


if __name__ == "__main__":
    if sys.argv[1] == "--mock":
        sys.exit(mock_cli())
    main()
