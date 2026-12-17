import argparse
import shutil
import signal
import subprocess
import sys
import tempfile
from pathlib import Path

from .skills_schedule_oracle import correction_fixture, correction_run, extract_pinned_source


def vanished_path(binary: Path, root: Path, git: str) -> None:
    env, project, folder = correction_fixture(root, git)
    correction_run(binary, env, project, "install", "--yes", message=b"OAH_SCHEDULE_INSTALLED")
    [plist] = folder.glob("*.plist")
    moved = binary.with_suffix(".moved")
    inode = binary.stat().st_ino
    project_discovery_git = Path(env["PATH"]) / "git"
    project_discovery_git.unlink()
    project_discovery_git.write_text(
        '#!/bin/sh\nset -eu\n'
        'if [ -f "$SCHEDULE_LAUNCH_PATH" ]; then\n'
        '  /bin/mv "$SCHEDULE_LAUNCH_PATH" "$SCHEDULE_MOVED_PATH"\n'
        'fi\n'
        'exec "$SCHEDULE_REAL_GIT" "$@"\n',
        encoding="utf-8",
    )
    project_discovery_git.chmod(0o700)
    env |= {
        "SCHEDULE_LAUNCH_PATH": str(binary), "SCHEDULE_MOVED_PATH": str(moved),
        "SCHEDULE_REAL_GIT": git,
    }

    results = []
    for args in (("status",), ("remove", "--yes")):
        result = subprocess.run(
            [binary, "skills", "schedule", *args], env=env, cwd=project,
            capture_output=True, timeout=10,
        )
        assert not binary.exists() and moved.stat().st_ino == inode
        moved.replace(binary)
        results.append(result)
    status, remove = results
    assert (status.returncode, remove.returncode) == (0, 0), results
    assert status.stdout == f"OAH_SCHEDULE installed {plist.stem}\n".encode(), status
    assert remove.stdout.endswith(f"OAH_SCHEDULE_REMOVED {plist.stem}\n".encode()), remove
    assert not plist.exists() and not Path(env["SCHEDULE_REGISTERED"]).exists()
    assert Path(env["SCHEDULE_CALLS"]).read_text().splitlines() == ["bootstrap", "bootout"]
    print("scheduler status and remove passed after the launch path vanished")


def shell_install(binary: Path, root: Path, git: str, *, ignored: bool) -> None:
    source = root / "source"
    repo = Path(__file__).resolve().parents[3]
    extract_pinned_source(git, repo, source)
    shell = (
        'trap "" INT; exec "$@"' if ignored else
        'export SCHEDULE_FOREGROUND_GROUP=$$; "$@"; printf "%s\\n" continued'
    )
    mode = "exit-after-signal" if ignored else "interrupt-foreground"
    for name, command in (("release", [sys.executable, "-m", "oah"]), ("native", [str(binary)])):
        case = root / name
        case.mkdir()
        env, project, folder = correction_fixture(case, git)
        result = subprocess.run(
            ["/bin/bash", "-c", shell, "fixture", *command, "skills", "schedule", "install", "--yes"],
            env=env | {"SCHEDULE_MODE": mode, "SCHEDULE_PYTHON": sys.executable,
                       "PYTHONPATH": str(source / "src"), "PYTHONUTF8": "1", "PYTHONDONTWRITEBYTECODE": "1"},
            cwd=project, capture_output=True, start_new_session=True, timeout=10,
        )
        registered = Path(env["SCHEDULE_REGISTERED"]).exists()
        calls = Path(env["SCHEDULE_CALLS"]).read_text().splitlines()
        if ignored:
            assert result.returncode == 0 and result.stderr == b"", (name, result)
            assert b"OAH_SCHEDULE_INSTALLED " in result.stdout, (name, result)
            assert len(list(folder.glob("*.plist"))) == 1 and registered and calls == ["bootstrap"]
        else:
            assert result.returncode == -signal.SIGINT, (name, result)
            assert b"continued\n" not in result.stdout, (name, result)
            assert b"OAH_SCHEDULE_INSTALLED " not in result.stdout, (name, result)
            assert not any(folder.iterdir()), (name, result)
            if name == "release":
                assert result.stderr.rstrip().endswith(b"KeyboardInterrupt"), result
                assert registered and calls == ["bootstrap"]
                print("v1.7.14 Bash wait status: SIGINT; stderr ends with KeyboardInterrupt")
            else:
                assert result.stderr == b"OAH_SCHEDULE_INTERRUPTED: scheduler install cancelled\n", result
                assert not registered and calls == ["bootstrap", "bootout"]
    print(
        "scheduler install passed with inherited SIGINT ignore" if ignored
        else "scheduler rollback and Bash SIGINT termination passed"
    )


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("guard", choices=("vanished-path", "ignored-sigint", "bash-sigint"))
    parser.add_argument("binary", type=Path)
    options = parser.parse_args()
    git = shutil.which("git")
    assert git and sys.platform == "darwin"
    with tempfile.TemporaryDirectory(prefix="skills-schedule-r2-") as directory:
        root = Path(directory).resolve()
        binary = root / "native oah"
        shutil.copy2(options.binary.resolve(strict=True), binary)
        match options.guard:
            case "vanished-path":
                vanished_path(binary, root, git)
            case "ignored-sigint":
                shell_install(binary, root, git, ignored=True)
            case "bash-sigint":
                shell_install(binary, root, git, ignored=False)


if __name__ == "__main__":
    main()
