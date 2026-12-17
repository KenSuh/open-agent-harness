import argparse
import dataclasses
import datetime
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath, PureWindowsPath
import plistlib
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import time
from contextlib import contextmanager
from types import SimpleNamespace
from unittest.mock import patch

PIN = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
START = "2026-11-01T10:00:00"


def extract_pinned_source(git: str, repo: Path, source: Path) -> None:
    tree = subprocess.check_output([git, "rev-parse", f"{PIN}:src/oah"], cwd=repo)
    assert tree.decode().strip() == SOURCE_TREE
    source.mkdir()
    archive = subprocess.check_output([git, "archive", PIN, "src/oah"], cwd=repo)
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(source, filter="data")


def vectors(schedule):
    plans = []
    for platform, path, prefix, program in (
        ("darwin", PurePosixPath, "/work", '/opt/Tools & More/oah"漢字'),
        ("win32", PureWindowsPath, "C:/work", r"C:\Program Files & Tools\oah.exe"),
    ):
        def entry_id(project):
            return hashlib.sha256(str(project).encode()).hexdigest()[:10]

        for purpose in ("skills", "sources"):
            with patch.object(schedule, "pathlib", SimpleNamespace(Path=path)), patch.object(
                schedule, "entry_id", entry_id
            ):
                legacy = schedule.plan_entry(
                    project_root=path(prefix) / "my & project 한",
                    home=path(prefix) / "home & user",
                    state_dir=path(prefix) / "state & logs",
                    platform=platform,
                    python="/usr/bin/python3",
                    purpose=purpose,
                )
            entry = dataclasses.replace(legacy, argv=(program, *legacy.argv[3:]))
            definition = (
                schedule.launchd_plist(entry)
                if platform == "darwin"
                else schedule.task_xml(entry, start=datetime.datetime.fromisoformat(START)).encode()
            )
            plans.append(dict(
                platform=platform, purpose=purpose, name=entry.name,
                plist=str(entry.path) if entry.path else None, argv=list(entry.argv),
                project_root=str(entry.project_root), log_path=str(entry.log_path),
                describe="\n".join(entry.describe()) + "\n",
                sha256=hashlib.sha256(definition).hexdigest(),
            ))
    return plans


def windows_calls(schedule, root):
    entry = schedule.plan_entry(project_root=root, home=root, state_dir=root / "windows-state",
                                platform="win32")
    calls = []
    registered = False

    def runner(argv, timeout):
        nonlocal registered
        assert timeout == 60
        call = list(argv)
        if argv[1] == "/Create":
            xml = Path(argv[5])
            assert xml.read_bytes().startswith(b"\xff\xfe")
            call[5] = "$XML"
            registered = True
        present = registered
        if argv[1] == "/Delete":
            registered = False
        calls.append([arg if arg != entry.name else "$NAME" for arg in call])
        return schedule.RunResult(0 if present else 1, "", "", False)

    with (
        patch.object(schedule, "_tool", lambda name, _: (name,)),
        patch.object(schedule.oah_scratch, "directory",
                     lambda prefix: tempfile.TemporaryDirectory(prefix=prefix, dir=root)),
    ):
        assert not schedule.entry_installed(entry, runner=runner)
        assert not schedule.remove_entry(entry, runner=runner)
        schedule.install_entry(entry, runner=runner)
        schedule.install_entry(entry, runner=runner)
        assert schedule.entry_installed(entry, runner=runner)
        assert schedule.remove_entry(entry, runner=runner)
        assert not schedule.entry_installed(entry, runner=runner)
    return calls


def cli_parity(binary, source, root, git):
    import pty

    home, project, tools, empty_tools = [root / name for name in (
        "home & user", "checkout & 한", "test tools", "git only",
    )]
    for folder in (project, tools, empty_tools):
        folder.mkdir()
    for folder in (tools, empty_tools):
        (folder / "git").symlink_to(git)
    launchctl = tools / "launchctl"
    launchctl.write_text(
        '#!/bin/sh\nprintf \'%s\\0\' "$@" >> "$SCHEDULE_CALLS"\n'
        'if [ "$1" = "$SCHEDULE_FAIL" ]; then printf "%s\\n" denied >&2; exit 5; fi\n',
        encoding="utf-8",
    )
    launchctl.chmod(0o700)
    calls = root / "calls"
    override = root / "override & state"
    env = {
        "HOME": str(home), "PATH": str(tools), "SCHEDULE_CALLS": str(calls),
        "LC_ALL": "C", "PYTHONUTF8": "1", "GIT_CONFIG_NOSYSTEM": "1",
    }
    for name in ("python", "python3", "oah", "node"):
        assert not shutil.which(name, path=env["PATH"]), name
    subprocess.run([git, "init", "--quiet", str(project)], env=env, check=True)
    worktree = root / "linked worktree"
    subprocess.run(
        [git, "-C", project, "-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid",
         "commit", "--quiet", "--allow-empty", "-m", "fixture"], env=env, check=True,
    )
    subprocess.run([git, "-C", project, "worktree", "add", "--quiet", "--detach", worktree],
                   env=env, check=True)
    cwd = worktree / "nested"
    cwd.mkdir()
    default = project / ".git" / "oah"
    name = "io.github.open-agent-harness.skills-update." + hashlib.sha256(os.fsencode(worktree)).hexdigest()[:10]
    plist_path = home / "Library" / "LaunchAgents" / f"{name}.plist"
    old_command = subprocess.list2cmdline((sys.executable, "-m", "oah")).encode()
    new_command = subprocess.list2cmdline((str(binary),)).encode()

    def exercise(argv, reference):
        home.mkdir()
        command_env = env | {"PYTHONPATH": str(source / "src"), "PYTHONDONTWRITEBYTECODE": "1"} if reference else env
        rows = []

        def run(*args, code=0, expected=b"", error=b"", interactive=None, **settings):
            if interactive is None:
                result = subprocess.run([*argv, "skills", "schedule", *args], env=command_env | settings,
                                        cwd=cwd, input=b"", capture_output=True, timeout=20)
            else:
                master, slave = pty.openpty()
                try:
                    os.write(master, interactive + b"\n")
                    result = subprocess.run([*argv, "skills", "schedule", *args], env=command_env | settings,
                                            cwd=cwd, stdin=slave, capture_output=True, timeout=20)
                finally:
                    os.close(slave)
                    os.close(master)
            assert result.returncode == code, (args, result)
            if expected:
                assert expected in result.stdout, result
            if error:
                assert result.stderr.startswith(error), result
            output = result.stdout.replace(old_command, new_command) if reference else result.stdout
            plist = plist_path.read_bytes() if plist_path.exists() else None
            if plist is not None and reference:
                data = plistlib.loads(plist)
                assert data["ProgramArguments"][:3] == [sys.executable, "-m", "oah"], data
                data["ProgramArguments"][:3] = [str(binary)]
                plist = plistlib.dumps(data)
            logged = calls.read_bytes().split(b"\0")[:-1] if calls.exists() else []
            rows.append((output, result.stderr, plist, logged))

        run("--help", expected=b"usage: oah skills schedule")
        run("bogus", code=2, error=b"usage: oah skills schedule")
        run("status", expected=f"OAH_SCHEDULE absent {name}\n".encode())
        run("install", "stray", "--yes", code=2, error=b"usage: oah [-h]")
        run("install", code=1, error=b"OAH_SKILLS_CONSENT_REQUIRED:")
        run("remove", code=1, error=b"OAH_SKILLS_CONSENT_REQUIRED:")
        run("install", interactive=b"n", code=1, error=b"OAH_SKILLS_DECLINED:")
        assert not default.exists() and not calls.exists() and not any(home.iterdir())
        run("install", "--yes", code=69, error=b"OAH_SCHEDULE_TOOL_MISSING:", PATH=str(empty_tools))
        assert not plist_path.exists() and not calls.exists()
        run("install", "--yes", code=1, error=b"OAH_SCHEDULE_FAILED:", SCHEDULE_FAIL="bootstrap")
        assert not plist_path.exists()
        run("install", interactive=b"y", expected=b"OAH_SCHEDULE_INSTALLED ")
        assert (default / "toolkit").is_dir()
        first = plist_path.stat()
        run("install", "--yes", expected=b"OAH_SCHEDULE_INSTALLED ")
        assert first.st_mtime_ns == plist_path.stat().st_mtime_ns
        run("status", expected=f"OAH_SCHEDULE installed {name}\n".encode())
        run("remove", "--yes", code=1, error=b"OAH_SCHEDULE_FAILED:", SCHEDULE_FAIL="bootout")
        assert plist_path.exists()
        run("remove", "--yes", expected=b"OAH_SCHEDULE_REMOVED ")
        run("remove", "--yes", expected=b"OAH_SCHEDULE_ABSENT ")
        run("install", "--yes", expected=b"OAH_SCHEDULE_INSTALLED ", OAH_STATE_DIR=str(override))
        assert (override / "toolkit").is_dir()
        run("remove", "--yes", expected=b"OAH_SCHEDULE_REMOVED ", OAH_STATE_DIR=str(override))
        assert not plist_path.exists()
        domain = f"gui/{os.getuid()}".encode()
        expected_calls = [arg for op in ("bootstrap", "bootstrap", "bootout", "bootout", "bootstrap", "bootout")
                          for arg in (op.encode(), domain, os.fsencode(plist_path))]
        assert rows[-1][3] == expected_calls
        for folder in (home, default, override):
            shutil.rmtree(folder)
        calls.unlink()
        return rows

    expected = exercise([sys.executable, "-m", "oah"], True)
    observed = exercise([str(binary)], False)
    for number, (left, right) in enumerate(zip(expected, observed, strict=True), 1):
        assert left == right, (number, left, right)

    home.mkdir()
    plist_path.parent.mkdir(parents=True)
    upgrade_env = env | {"PYTHONPATH": str(source / "src"), "PYTHONDONTWRITEBYTECODE": "1"}
    installed = subprocess.run(
        [sys.executable, "-m", "oah", "skills", "schedule", "install", "--yes"],
        env=upgrade_env, cwd=cwd, input=b"", capture_output=True, timeout=20,
    )
    assert installed.returncode == 0 and plist_path.exists(), installed
    old_bytes, old_calls = plist_path.read_bytes(), calls.read_bytes()
    for args, code, signal in (
        (("status",), 0, "OAH_SCHEDULE installed"),
        (("install", "--yes"), 1, "OAH_SCHEDULE_EXISTS"),
    ):
        result = subprocess.run(
            [binary, "skills", "schedule", *args], env=env, cwd=cwd,
            input=b"", capture_output=True, timeout=20,
        )
        assert result.returncode == code and signal.encode() in result.stdout + result.stderr, result
        assert plist_path.read_bytes() == old_bytes and calls.read_bytes() == old_calls
    removed = subprocess.run([binary, "skills", "schedule", "remove", "--yes"],
                             env=env, cwd=cwd, input=b"", capture_output=True, timeout=20)
    assert removed.returncode == 0 and b"OAH_SCHEDULE_REMOVED " in removed.stdout, removed
    assert not plist_path.exists()


def correction_fixture(root, git):
    home, tools, project = [root / name for name in ("home", "tools", "project")]
    for folder in (home, tools, project):
        folder.mkdir()
    (tools / "git").symlink_to(git)
    env = {
        "HOME": str(home), "PATH": str(tools), "LC_ALL": "C",
        "GIT_CONFIG_NOSYSTEM": "1", "SCHEDULE_CALLS": str(root / "calls"),
        "SCHEDULE_REGISTERED": str(root / "registered"),
    }
    subprocess.run([git, "init", "--quiet", project], env=env, check=True, timeout=10)
    launchctl = tools / "launchctl"
    launchctl.write_text(
        """#!/bin/sh
set -eu
printf '%s\\n' "$1" >> "$SCHEDULE_CALLS"
test -f "$3"
case "$1" in
  bootstrap)
    test ! -e "$SCHEDULE_REGISTERED"
    if [ "${SCHEDULE_MODE:-}" = fail ]; then
      printf 'denied\\n' >&2
      exit 5
    fi
    : > "$SCHEDULE_REGISTERED"
    case "${SCHEDULE_MODE:-}" in
      interrupt)
        trap '' TERM
        /bin/sleep 8 &
        printf '%s\\n' "$!" > "$SCHEDULE_REGISTERED"
        wait
        ;;
      exit-after-signal) kill -INT "$PPID" ;;
      interrupt-foreground)
        kill -INT "-${SCHEDULE_FOREGROUND_GROUP:?}"
        exec /bin/sleep 8
        ;;
      slow) /bin/sleep 0.3 ;;
    esac
    ;;
  bootout)
    if [ "${SCHEDULE_MODE:-}" = interrupt-foreground ]; then
      "$SCHEDULE_PYTHON" -c '
import fcntl, os, sys
fd = os.open(sys.argv[1], os.O_RDONLY | os.O_DIRECTORY)
try:
    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
except BlockingIOError:
    sys.exit(0)
finally:
    os.close(fd)
sys.exit("scheduler rollback did not hold the LaunchAgents lock")
' "${3%/*}"
    fi
    if [ "${SCHEDULE_MODE:-}" = slow ]; then /bin/sleep 0.3; fi
    /bin/rm "$SCHEDULE_REGISTERED"
    ;;
  *) exit 100 ;;
esac
""",
        encoding="utf-8",
    )
    launchctl.chmod(0o700)
    return env, project, home / "Library" / "LaunchAgents"


def correction_run(binary, env, project, *args, code=0, message=b"", **settings):
    result = subprocess.run(
        [binary, "skills", "schedule", *args], env=env | settings, cwd=project,
        capture_output=True, timeout=10,
    )
    assert result.returncode == code and message in result.stdout + result.stderr, result
    return result


@contextmanager
def correction_start(binary, env, project, action, **settings):
    with subprocess.Popen(
        [binary, "skills", "schedule", action, "--yes"], env=env | settings,
        cwd=project, stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True,
    ) as process:
        try:
            yield process
        finally:
            if process.poll() is None:
                process.send_signal(signal.SIGINT)
                try:
                    process.communicate(timeout=4)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.communicate(timeout=2)


def wait_until(predicate):
    deadline = time.monotonic() + 4
    while not predicate():
        assert time.monotonic() < deadline, "timed out waiting for the fake scheduler"
        time.sleep(0.01)


def correction_lifecycle(binary, root, git):
    env, project, folder = correction_fixture(root, git)
    calls, registered = [Path(env[key]) for key in ("SCHEDULE_CALLS", "SCHEDULE_REGISTERED")]

    def expect_absent():
        assert not any(folder.iterdir()) and not registered.exists()
        correction_run(binary, env, project, "status", message=b"OAH_SCHEDULE absent")

    def finish(process, code, message):
        stdout, stderr = process.communicate(timeout=4)
        assert process.returncode == code and message in stdout + stderr, (stdout, stderr, process.returncode)

    launchctl = Path(env["PATH"]) / "launchctl"
    disabled = launchctl.with_suffix(".disabled")
    launchctl.rename(disabled)
    correction_run(binary, env, project, "install", "--yes", code=69, message=b"OAH_SCHEDULE_TOOL_MISSING")
    expect_absent()
    assert not calls.exists()
    disabled.rename(launchctl)

    correction_run(
        binary, env, project, "install", "--yes", code=1,
        message=b"OAH_SCHEDULE_FAILED: launchctl bootstrap failed: denied", SCHEDULE_MODE="fail",
    )
    expect_absent()
    assert calls.read_text().splitlines() == ["bootstrap"]
    calls.unlink()

    for interrupt_group in (False, True):
        with correction_start(binary, env, project, "install", SCHEDULE_MODE="interrupt") as process:
            wait_until(lambda: registered.exists() and registered.read_text().strip().isdigit())
            pid = registered.read_text().strip()
            assert len(list(folder.glob("*.plist"))) == 1
            if interrupt_group:
                os.killpg(process.pid, signal.SIGINT)
            else:
                process.send_signal(signal.SIGINT)
            finish(process, -signal.SIGINT, b"OAH_SCHEDULE_INTERRUPTED")

        def stopped():
            status = subprocess.run(["/bin/ps", "-o", "state=", "-p", pid], capture_output=True, timeout=2)
            return status.returncode == 1 or status.stdout.strip().startswith(b"Z")

        wait_until(stopped)
        expect_absent()
        assert calls.read_text().splitlines() == ["bootstrap", "bootout"]
        calls.unlink()

    correction_run(
        binary, env, project, "install", "--yes", code=-signal.SIGINT,
        message=b"OAH_SCHEDULE_INTERRUPTED", SCHEDULE_MODE="exit-after-signal",
    )
    expect_absent()
    assert calls.read_text().splitlines() == ["bootstrap", "bootout"]
    calls.unlink()

    with (
        correction_start(binary, env, project, "install", SCHEDULE_MODE="slow") as first,
        correction_start(binary, env, project, "install", SCHEDULE_MODE="slow") as second,
        correction_start(binary, env, project, "install", SCHEDULE_MODE="slow") as third,
    ):
        for process in (first, second, third):
            finish(process, 0, b"OAH_SCHEDULE_INSTALLED")
    [installed] = folder.iterdir()
    assert installed.stat().st_mode & 0o777 == 0o600 and registered.exists()
    assert calls.read_text().splitlines() == ["bootstrap"]
    correction_run(binary, env, project, "status", message=b"OAH_SCHEDULE installed")

    with correction_start(binary, env, project, "remove", SCHEDULE_MODE="slow") as remover:
        wait_until(lambda: calls.read_text().endswith("bootout\n"))
        with correction_start(binary, env, project, "install") as installer:
            finish(remover, 0, b"OAH_SCHEDULE_REMOVED")
            finish(installer, 0, b"OAH_SCHEDULE_INSTALLED")
    assert list(folder.iterdir()) == [installed] and registered.exists()
    assert calls.read_text().splitlines() == ["bootstrap", "bootout", "bootstrap"]
    print("scheduler lifecycle passed: missing tool, failure, SIGINT rollback, success and concurrency")


def correction_identity(binary, root, git):
    env, project, folder = correction_fixture(root, git)
    installed_cli = Path(env["HOME"]) / ".oah" / "bin" / binary.name
    installed_cli.parent.mkdir(parents=True)
    binary = binary.replace(installed_cli)
    alias = Path(env["PATH"]) / "oah"
    alias.symlink_to(binary)
    relative_dir = os.path.relpath(binary.parent, project)
    dotted = f"./{relative_dir}/./{binary.name}"
    correction_run("oah", env, project, "install", "--yes", message=b"OAH_SCHEDULE_INSTALLED")
    [installed] = folder.iterdir()
    definition = installed.read_bytes()
    first = installed.stat()
    program, *args = plistlib.loads(definition)["ProgramArguments"]
    assert program == str(binary) and args == ["skills", "update", "--scheduled"]
    for spelling in (binary, dotted):
        correction_run(spelling, env, project, "install", "--yes", message=b"OAH_SCHEDULE_INSTALLED")
    replacement = binary.with_suffix(".new")
    shutil.copy2(binary, replacement)
    previous_inode = binary.stat().st_ino
    replacement.replace(binary)
    assert previous_inode != binary.stat().st_ino
    subprocess.run([program, "--version"], env=env, cwd=project, check=True, capture_output=True, timeout=10)
    correction_run(alias, env, project, "install", "--yes", message=b"OAH_SCHEDULE_INSTALLED")
    assert installed.stat().st_mtime_ns == first.st_mtime_ns
    assert installed.read_bytes() == definition
    assert Path(env["SCHEDULE_CALLS"]).read_text().splitlines() == ["bootstrap"]
    print("scheduler executable identity passed: symlink, dot components and binary replacement")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path, nargs="?")
    parser.add_argument("--print-fixtures", action="store_true")
    parser.add_argument("--correction", choices=("lifecycle", "identity"))
    options = parser.parse_args()
    repo = Path(__file__).resolve().parents[3]
    git = shutil.which("git")
    assert git
    if options.correction:
        assert options.binary and sys.platform == "darwin"
        with tempfile.TemporaryDirectory(prefix="skills-schedule-correction-") as directory:
            root = Path(directory).resolve()
            binary = root / "native tools & kit" / "oah"
            binary.parent.mkdir()
            shutil.copy2(options.binary.resolve(strict=True), binary)
            guard = correction_lifecycle if options.correction == "lifecycle" else correction_identity
            guard(binary, root, git)
        return
    with tempfile.TemporaryDirectory(prefix="skills-schedule-parity-") as directory:
        root = Path(directory).resolve()
        source = root / "source"
        extract_pinned_source(git, repo, source)
        sys.path.insert(0, str(source / "src"))
        sys.dont_write_bytecode = True
        from oah.toolkit import schedule

        fixture = dict(pin=PIN, source_tree=SOURCE_TREE, start=START,
                       plans=vectors(schedule), windows_calls=windows_calls(schedule, root))
        if options.print_fixtures:
            print(json.dumps(fixture, ensure_ascii=False, indent=2))
            return
        fixtures = repo / "crates/oah-core/src/skills/schedule/fixtures.json"
        assert fixture == json.loads(fixtures.read_text(encoding="utf-8"))
        if options.binary:
            assert sys.platform == "darwin", "Windows CLI QA is separate"
            binary = root / "native tools & kit" / "oah"
            binary.parent.mkdir()
            shutil.copy2(options.binary.resolve(strict=True), binary)
            cli_parity(binary, source, root, git)
    print(f"skills schedule parity passed for pinned {PIN}")


if __name__ == "__main__":
    main()
