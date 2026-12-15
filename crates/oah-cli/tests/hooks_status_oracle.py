# /// script
# requires-python = ">=3.13"
# dependencies = []
# ///
"""Run with python -B crates/oah-cli/tests/hooks_status_oracle.py --native target/debug/oah.

Use CPython 3.13 or 3.14 for the JSON error wording. On Windows, use py -3.14 and
pass target/debug/oah.exe. The script needs the pinned Git object and Git on PATH.
"""

from __future__ import annotations

import argparse
import hashlib
import io
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile

RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
ROOT = Path(__file__).resolve().parents[3]


def snapshot(root: Path) -> dict[Path, tuple[int, int, int, bytes]]:
    entries = {}
    for path in (root, *root.rglob("*")):
        info = path.lstat()
        digest = b""
        if stat.S_ISREG(info.st_mode):
            digest = hashlib.sha256(path.read_bytes()).digest()
        elif stat.S_ISLNK(info.st_mode):
            digest = os.fsencode(os.readlink(path))
        entries[path.relative_to(root)] = (info.st_mode, info.st_ino, info.st_mtime_ns, digest)
    return entries


def put(root: Path, name: str, data: bytes) -> None:
    path = root / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def run_cases(root: Path, native: Path | None, git: str) -> None:
    home = root / "home"
    home.mkdir()
    env = {
        key: os.environ[key]
        for key in ("SYSTEMROOT", "WINDIR")
        if key in os.environ
    }
    env.update(
        PATH=str(Path(git).parent),
        HOME=str(home),
        USERPROFILE=str(home),
        XDG_CONFIG_HOME=str(home / "config"),
        OAH_HOME=str(home / "oah"),
        OAH_STATE_DIR=str(home / "state"),
        TEMP=str(home),
        TMP=str(home),
        TMPDIR=str(home),
        GIT_CONFIG_GLOBAL=os.devnull,
        GIT_CONFIG_NOSYSTEM="1",
        PYTHONPATH=str(root / "src"),
        PYTHONIOENCODING="utf-8",
        PYTHONUTF8="1",
        LC_ALL="C",
        LANGUAGE="C",
        NO_COLOR="1",
        COLUMNS="80",
    )

    archive = subprocess.run(
        [git, "-c", "core.autocrlf=false", "-c", "core.eol=lf", "archive", RELEASE, "src"],
        cwd=ROOT, env=env, check=True, capture_output=True, timeout=30,
    )
    with tarfile.open(fileobj=io.BytesIO(archive.stdout)) as source:
        source.extractall(root, filter="data")

    python = [sys.executable, "-P", "-S", "-B", "-m", "oah"]
    version = subprocess.run([*python, "--version"], cwd=home, env=env,
                             check=True, capture_output=True, timeout=30)
    if version.stdout != f"oah 1.7.14{os.linesep}".encode():
        raise AssertionError(version.stdout)
    native_env = {key: value for key, value in env.items() if not key.startswith("PYTHON")}
    native_env["OPEN_AGENT_HARNESS_PYTHON"] = str(home / "missing-python")

    def git_run(cwd: Path, *args: str) -> None:
        subprocess.run([git, *args], cwd=cwd, env=env, check=True, timeout=30,
                       capture_output=True)

    count = 0
    failures: list[str] = []

    def compare(label: str, cwd: Path, *args: str, git_available: bool = True) -> None:
        nonlocal count
        before = snapshot(root)

        def capture(name: str, command: list[str], command_env: dict[str, str]) -> tuple[int, bytes, bytes]:
            if not git_available:
                command_env = {**command_env, "PATH": str(home)}
            out = subprocess.run([*command, *args], cwd=cwd, env=command_env,
                                 capture_output=True, timeout=30)
            after = snapshot(root)
            if after != before:
                changed = before.keys() ^ after.keys()
                changed.update(path for path in before.keys() & after.keys() if before[path] != after[path])
                raise AssertionError(f"{name} wrote files in {label}: {sorted(changed)}")
            return out.returncode, out.stdout, out.stderr

        expected = capture("1.7.14", python, env)
        if native is None:
            print(f"{label}: {expected!r}")
        else:
            result = capture("native", [str(native)], native_env)
            if result != expected:
                failures.append(f"{label}\n  1.7.14 {expected!r}\n  native {result!r}")
        count += 1

    repo = root / "project"
    repo.mkdir()
    git_run(repo, "init", "-q", "-b", "main", "--template=")
    git_run(repo, "-c", f"core.hooksPath={home / 'no-hooks'}", "-c", "user.name=Fixture",
            "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgsign=false",
            "commit", "--allow-empty", "-qm", "fixture")
    linked = root / "linked worktree"
    git_run(repo, "-c", f"core.hooksPath={home / 'no-hooks'}", "worktree", "add", "-qd", str(linked))
    child = repo / "nested"
    linked_child = linked / "nested"
    child.mkdir()
    linked_child.mkdir()

    status = ("hooks", "status")
    for args in (("hooks", "--help"), ("hooks", "-h"), (*status, "--help"), (*status, "-h"),
                 ("hooks",), (*status, "--shared=1"), (*status, "--"), (*status, "--bogus")):
        compare(" ".join(args), home, *args)
    compare("outside repository", home, *status)
    compare("git missing", child, *status, git_available=False)
    compare("absent in subdirectory", child, *status)
    compare("absent shared", child, *status, "--shared")
    compare("absent in linked worktree", linked_child, *status)

    put(repo, ".claude/settings.local.json", b"""
    {"hooks": {
        "Stop": [{"hooks":[null, {"type":"command","command":"oah hook stop"}]}],
        "SessionStart": [{"hooks":[{"type":"command","command":"echo fixture"}]}],
        "PreToolUse": [{"hooks":"ignored"}, {"hooks":[{"type":"command","command":"oah hook impact-hint"}]}]
    }, "other": NaN}
    """)
    put(repo, ".claude/settings.json",
        b'{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"oah hook session-start"}]}]}}')
    put(linked, ".claude/settings.local.json", b'{"hooks":{}}')
    managed = (
        b'#!/bin/sh\n# oah-managed hook: runs `oah hook pre-commit`. '
        b'Remove it with `oah hooks uninstall pre-commit`.\nexec oah hook pre-commit "$@"\n'
    )
    put(repo, ".git/hooks/pre-commit", managed)
    put(repo, ".git/hooks/post-merge", b"foreign fixture\n")
    compare("local managed and foreign", child, *status)
    compare("shared, abbreviation and repeat", child, *status, "--sh", "--shared")
    compare("linked worktree shares Git hooks", linked_child, *status)
    put(repo, ".git/hooks/pre-commit", managed.replace(b"\n", b"\r\n"))
    compare("CRLF hook bytes are foreign on both platforms", child, *status)
    put(repo, ".git/hooks/pre-commit", b"\xff")
    compare("non-UTF-8 hook refuses before printing rows", child, *status)

    git_run(repo, "config", "core.hooksPath", "custom hooks")
    put(repo, "custom hooks/pre-commit", managed)
    put(linked, "custom hooks/pre-push", b"linked foreign fixture\n")
    compare("root-relative config from nested directory", child, *status)
    compare("linked worktree relative config", linked_child, *status)
    git_run(repo, "config", "core.hooksPath", str((repo / "custom hooks").absolute()))
    compare("absolute config inside repository displays relative", child, *status)
    git_run(repo, "config", "core.hooksPath", str(root / "external hooks"))
    put(root, "external hooks/pre-commit", managed)
    compare("absolute config outside repository", child, *status)
    git_run(repo, "config", "core.hooksPath", "../external hooks")
    compare("relative config outside repository", child, *status)

    for value in (b"{broken", b'{"not-a-hook":', b'{"hooks":[]}', b'{"hooks":{"Stop":[42]}}',
                  b'{"caf\xc3\xa9":1,}', b'{"hooks":{"Stop":[}', b"\xef\xbb\xbf{}", b"\xe2"):
        put(repo, ".claude/settings.local.json", value)
        compare(f"settings refusal {value!r}", child, *status)
    compare("broken local ignored with --shared", child, *status, "--shared")

    if failures:
        raise SystemExit("\n".join(failures))
    print(f"HOOKS_STATUS_ORACLE cases={count} pinned={RELEASE} platform={sys.platform}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument("--native", type=Path)
    target.add_argument("--reference-only", action="store_true")
    args = parser.parse_args()
    git = shutil.which("git")
    if git is None:
        parser.error("Git is required on PATH")
    native = args.native.resolve(strict=True) if args.native else None
    with tempfile.TemporaryDirectory(prefix="oah-hooks-oracle-") as temp:
        run_cases(Path(temp).resolve(), native, str(Path(git).absolute()))


if __name__ == "__main__":
    main()
