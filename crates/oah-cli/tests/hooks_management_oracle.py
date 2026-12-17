from __future__ import annotations

import argparse
from dataclasses import dataclass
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
LOCAL = "project/.claude/settings.local.json"
SHARED = "project/.claude/settings.json"
POST = "project/.git/hooks/post-commit"
MERGE = "project/.git/hooks/post-merge"
PRE = "project/.git/hooks/pre-commit"
PUSH = "project/.git/hooks/pre-push"
BACKUP = ".oah.bak"
FOREIGN = b"#!/bin/sh\r\n# user's hook, without a final newline"
POST_AVAILABLE = sys.platform in {"darwin", "win32"}


@dataclass(frozen=True)
class Step:
    args: tuple[str, ...]
    code: int = 0
    changed: tuple[str, ...] = ()
    executable: tuple[str, ...] = ()
    unavailable: str = ""
    outside: bool = False
    without_git: bool = False


def snapshot(root: Path) -> dict[str, tuple[int, int, int, bytes]]:
    entries = {}
    for path in (root, *root.rglob("*")):
        info = path.lstat()
        data = path.read_bytes() if stat.S_ISREG(info.st_mode) else b""
        entries[path.relative_to(root).as_posix()] = (info.st_mode, info.st_ino, info.st_mtime_ns, data)
    return entries


def contents(entries: dict[str, tuple[int, int, int, bytes]]) -> dict[str, tuple[int, bytes]]:
    return {name: (mode, data) for name, (mode, _, _, data) in entries.items() if stat.S_ISREG(mode)}


def managed(kind: str) -> bytes:
    return (f"#!/bin/sh\n# oah-managed hook: runs `oah hook {kind}`. Remove it with "
            f'`oah hooks uninstall {kind}`.\nexec oah hook {kind} "$@"\n').encode()


def run(root: Path, git: str, native: Path) -> None:
    sandbox = root / "sandbox"
    repo, home = sandbox / "project", sandbox / "home"
    python = [sys.executable, "-P", "-S", "-B", "-m", "oah"]
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR") if key in os.environ}
    env.update(
        PATH=str(Path(git).parent), HOME=str(home), USERPROFILE=str(home),
        XDG_CONFIG_HOME=str(home / "config"), OAH_HOME=str(home / "oah"),
        OAH_STATE_DIR=str(home / "state"), TEMP=str(home), TMP=str(home), TMPDIR=str(home),
        GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1",
        PYTHONPATH=str(root / "src"), PYTHONIOENCODING="utf-8", PYTHONUTF8="1",
        LC_ALL="C", LANGUAGE="C", NO_COLOR="1", COLUMNS="80",
    )
    home.mkdir(parents=True)
    archive = subprocess.run(
        [git, "-c", "core.autocrlf=false", "-c", "core.eol=lf", "archive", RELEASE, "src"],
        cwd=ROOT, env=env, check=True, capture_output=True, timeout=30,
    )
    with tarfile.open(fileobj=io.BytesIO(archive.stdout)) as source:
        source.extractall(root, filter="data")
    version = subprocess.run([*python, "--version"], cwd=home, env=env,
                             check=True, capture_output=True, timeout=30)
    assert version.stdout == f"oah 1.7.14{os.linesep}".encode(), version.stdout
    native_env = {key: value for key, value in env.items() if not key.startswith("PYTHON")}
    native_env["OPEN_AGENT_HARNESS_PYTHON"] = str(home / "missing-python")

    def git_run(*args: str) -> None:
        subprocess.run([git, *args], cwd=repo, env=env, check=True, capture_output=True, timeout=30)

    def replay(command: list[str], command_env: dict[str, str], steps: tuple[Step, ...],
               files: dict[str, bytes], hooks_path: str | None, is_native: bool):
        shutil.rmtree(sandbox)
        (repo / "nested").mkdir(parents=True)
        home.mkdir()
        git_run("init", "-q", "-b", "main", "--template=")
        if hooks_path:
            git_run("config", "core.hooksPath", hooks_path)
        for path, data in files.items():
            target = sandbox / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(data)
        results = []
        for step in steps:
            before = snapshot(sandbox)
            step_env = dict(command_env, PATH=str(home)) if step.without_git else command_env
            output = subprocess.run([*command, "hooks", *step.args], cwd=home if step.outside else repo / "nested",
                                    env=step_env, capture_output=True, timeout=30)
            result = output.returncode, output.stdout, output.stderr
            after = snapshot(sandbox)
            if is_native and step.unavailable:
                message = (f"OAH_HOOK_UNAVAILABLE: this oah does not provide `oah hook {step.unavailable}` yet, "
                           f"so the hook would fail; update oah and try again{os.linesep}")
                assert result == (1, b"", message.encode()), (step, result)
                assert before == after, step
                results.append(None)
                continue
            assert result[0] == step.code, (step, result)
            assert not step.code or not result[1], (step, result)
            if not step.changed:
                assert before == after, (step, "read-only command changed the fixture")
            left, right = contents(before), contents(after)
            changed = {name for name in left.keys() | right.keys() if left.get(name) != right.get(name)}
            assert changed == set(step.changed), (step, sorted(changed))
            if os.name != "nt":
                for path in step.executable:
                    assert stat.S_IMODE(right[path][0]) == 0o755, (step, path, right[path][0])
            results.append((result, {path: right.get(path) for path in changed}))
        return results

    cases = exact = differences = 0

    def compare(label: str, *steps: Step, files: dict[str, bytes] | None = None, hooks_path: str | None = None):
        nonlocal cases, exact, differences
        reference = replay(python, env, steps, files or {}, hooks_path, False)
        actual = replay([str(native)], native_env, steps, files or {}, hooks_path, True)
        for step, expected, result in zip(steps, reference, actual, strict=True):
            if step.unavailable:
                assert expected is not None and expected[0][0] == 0 and result is None, (label, step)
                differences += 1
            else:
                assert expected == result, (label, step, expected, result)
                exact += 1
        cases += 1

    compare("argument handling and repository errors",
            Step(("install", "--help"), outside=True), Step(("uninstall", "-h"), outside=True),
            Step(("install",), code=2), Step(("uninstall", "--"), code=2),
            Step(("install", "--bad"), code=2), Step(("install", "--bad", "post-commit"), code=2),
            Step(("install", "post-commit", "--force=no"), code=2),
            Step(("install", "--dry-run='", "post-commit"), code=2),
            Step(("install", "--dry-run=a b", "post-commit"), code=2),
            Step(("uninstall", "--force", "post-commit"), code=2),
            Step(("install", "post-commit", "--dry-run", "post-merge"), code=2),
            Step(("install", "post-commit", "Unknown", "bad-kind"), code=2),
            Step(("install", "--", "--force"), code=2),
            Step(("install", "-1", "-.2e3", "-١"), code=2),
            Step(("install", "Unknown"), code=69, outside=True),
            Step(("uninstall", "post-commit"), code=69, outside=True),
            Step(("install", "post-commit"), code=69, without_git=True),
            Step(("uninstall", "--dr", "--sh", "--", "post-commit")))

    kinds = () if POST_AVAILABLE else ("post-commit", "post-merge")
    compare("runtime availability",
            *(Step(("install", "--dry-run", kind), unavailable=kind) for kind in kinds),
            Step(("install", "--dry-run", "impact-hint"), code=1),
            Step(("install", "impact-hint"), code=1),
            Step(("install", "--shared", "stop"), changed=(SHARED,)))

    compare("pre-push lifecycle",
            Step(("status",)), Step(("install", "--dry-run", "pre-push")), Step(("status",)),
            Step(("install", "pre-push"), changed=(PUSH,), executable=(PUSH,)), Step(("status",)),
            Step(("install", "pre-push")), Step(("uninstall", "pre-push", "--dry-run")),
            Step(("uninstall", "pre-push"), changed=(PUSH,)), Step(("uninstall", "pre-push")),
            Step(("status",)))

    compare("pre-commit opt-in, dry runs and idempotence",
            Step(("status",)), Step(("install", "--dry-run", "pre-commit")), Step(("status",)),
            Step(("install", "pre-commit"), changed=(PRE,), executable=(PRE,)), Step(("status",)),
            Step(("install", "pre-commit")), Step(("uninstall", "pre-commit", "--dry-run")),
            Step(("uninstall", "pre-commit"), changed=(PRE,)), Step(("uninstall", "pre-commit")),
            Step(("status",)))
    compare("pre-commit force and restore in a configured hooks directory",
            Step(("install", "pre-commit"), code=1),
            Step(("install", "--force", "pre-commit"),
                 changed=("project/custom hooks/pre-commit", "project/custom hooks/pre-commit" + BACKUP)),
            Step(("uninstall", "--dry-run", "pre-commit")),
            Step(("uninstall", "pre-commit"),
                 changed=("project/custom hooks/pre-commit", "project/custom hooks/pre-commit" + BACKUP)),
            files={"project/custom hooks/pre-commit": FOREIGN}, hooks_path="custom hooks")

    compare("stop opt-in, dry run, idempotence and removal",
            Step(("status",)), Step(("install", "--dry-run", "stop")),
            Step(("install", "stop"), changed=(LOCAL,)), Step(("status",)),
            Step(("install", "stop")), Step(("uninstall", "--dry-run", "stop")),
            Step(("uninstall", "stop"), changed=(LOCAL,)), Step(("uninstall", "stop")),
            Step(("status",)))
    compare("stop shared settings and backup",
            Step(("install", "--shared", "--dry-run", "stop")),
            Step(("install", "--shared", "stop"), changed=(SHARED, SHARED + BACKUP)),
            Step(("status", "--shared")),
            Step(("uninstall", "--shared", "stop"), changed=(SHARED, SHARED + BACKUP)),
            files={SHARED: b'{"theme":"dark"}\r\n', LOCAL: b"{ untouched"})

    compare("session-start opt-in, local settings and idempotence",
            Step(("status",)), Step(("install", "--dry-run", "session-start")),
            Step(("install", "session-start"), changed=(LOCAL,)), Step(("status",)),
            Step(("install", "session-start")), Step(("uninstall", "--dry-run", "session-start")),
            Step(("uninstall", "session-start"), changed=(LOCAL,)), Step(("uninstall", "session-start")),
            Step(("status",)))
    previous = ('{"z":"한글", "list":[123456789123456789123456789,NaN,1e-6],\r\n'
                ' "hooks":{"SessionStart":[{"matcher":"user","hooks":[null,'
                '{"type":"command","command":"echo fixture"}]}],"Stop":[]},"a":true}').encode()
    compare("session-start shared CRLF settings, foreign handlers, local sibling and first backup",
            Step(("install", "--shared", "session-start", "--dry-run")),
            Step(("install", "--shared", "session-start"), changed=(SHARED, SHARED + BACKUP)),
            Step(("status", "--shared")), Step(("install", "--shared", "session-start", "--force")),
            Step(("uninstall", "--shared", "session-start", "--dry-run")),
            Step(("uninstall", "--shared", "session-start"), changed=(SHARED, SHARED + BACKUP)),
            files={SHARED: previous, LOCAL: b"{ untouched"})
    compare("session-start keeps an existing backup when installing and uninstalling",
            Step(("install", "session-start", "--dry-run")),
            Step(("install", "session-start"), changed=(LOCAL,)),
            Step(("uninstall", "session-start"), changed=(LOCAL,)),
            files={LOCAL: b'{"hooks":{"Stop":[]}}', LOCAL + BACKUP: b"{ earlier backup"})

    if POST_AVAILABLE:
        compare("multi-kind, dry runs, install and remove idempotence",
                Step(("install", "--dr", "post-commit", "post-merge")),
                Step(("install", "post-commit", "post-merge"), changed=(POST, MERGE), executable=(POST, MERGE)),
                Step(("install", "post-commit", "post-merge")),
                Step(("uninstall", "post-commit", "post-merge", "--dry-run")),
                Step(("uninstall", "post-commit", "post-merge"), changed=(POST, MERGE)),
                Step(("uninstall", "post-commit", "post-merge")))
        compare("foreign hook force, backup, dry-run restoration, and restore",
                Step(("install", "post-commit"), code=1),
                Step(("install", "--f", "--dry-run", "post-commit")),
                Step(("install", "--force", "post-commit"), changed=(POST, POST + BACKUP),
                     executable=(POST, POST + BACKUP)),
                Step(("install", "--force", "post-commit")),
                Step(("uninstall", "--dry-run", "post-commit")),
                Step(("uninstall", "post-commit"), changed=(POST, POST + BACKUP), executable=(POST,)),
                Step(("uninstall", "post-commit")), files={POST: FOREIGN, POST + ".lock": b"user neighbor"})
        compare("force never clobbers a backup",
                Step(("install", "--force", "--dry-run", "post-commit"), code=1),
                Step(("install", "--force", "post-commit"), code=1),
                Step(("uninstall", "post-commit")), files={POST: FOREIGN, POST + BACKUP: b"older backup"})
        for config, name in [("custom hooks", "project/custom hooks/post-merge"),
                             ("../outside hooks", "outside hooks/post-merge"),
                             (str(sandbox / "outside hooks"), "outside hooks/post-merge")]:
            compare(f"core.hooksPath {config}", Step(("install", "--dry-run", "post-merge")),
                    Step(("install", "post-merge"), changed=(name,), executable=(name,)),
                    Step(("uninstall", "post-merge"), changed=(name,)), hooks_path=config)

    compare("pre-push foreign hook refusal, force and restoration",
            Step(("install", "pre-push"), code=1),
            Step(("install", "--force", "--dry-run", "pre-push")),
            Step(("install", "--force", "pre-push"), changed=(PUSH, PUSH + BACKUP),
                 executable=(PUSH, PUSH + BACKUP)),
            Step(("uninstall", "pre-push", "--dry-run")),
            Step(("uninstall", "pre-push"), changed=(PUSH, PUSH + BACKUP), executable=(PUSH,)),
            files={PUSH: FOREIGN})
    compare("modified managed hook is foreign even with its original backup",
            Step(("uninstall", "post-commit")), files={POST: managed("post-commit") + b"# changed", POST + BACKUP: FOREIGN})
    compare("invalid UTF-8 Git hook", Step(("uninstall", "post-commit"), code=1), files={POST: b"\xe2"})
    compare("invalid UTF-8 Git backup", Step(("uninstall", "post-commit", "--dry-run"), code=1),
            Step(("uninstall", "post-commit"), code=1), files={POST: managed("post-commit"), POST + BACKUP: b"\xff"})

    other = ('{"z":"한글", "list":[123456789123456789123456789,NaN,1e-6], '
             '"hooks":{"Stop":[{"matcher":"user", "hooks":[null,{"type":"command","command":"echo fixture"}]}], '
             '"PreToolUse":[{"hooks":[{"type":"command","command":"oah hook impact-hint"}]}]}, "a":true}')
    installed = other.replace('"hooks":[null', '"hooks":[{"type":"command","command":"oah hook stop"},null').encode()
    installed = installed.replace(b' "a":true', b'\r\n "a":true')
    compare("shared CRLF settings preserve order, values, matcher, user hook and local file",
            Step(("uninstall", "--shared", "stop", "--dry-run")),
            Step(("uninstall", "--shared", "stop"), changed=(SHARED, SHARED + BACKUP)),
            Step(("uninstall", "--shared", "stop")),
            Step(("uninstall", "--shared", "impact-hint"), changed=(SHARED,)),
            files={SHARED: installed, SHARED + BACKUP: other.encode(), SHARED + ".lock": b"user neighbor",
                   LOCAL: b"{ untouched"})
    local = b'{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"oah hook session-start"}]}]}}'
    compare("local settings file removed when empty, original backup retained",
            Step(("uninstall", "session-start", "--dry-run")),
            Step(("uninstall", "session-start"), changed=(LOCAL,)), Step(("uninstall", "session-start")),
            files={LOCAL: local, LOCAL + BACKUP: b"{}\n", SHARED: installed})
    compare("invalid settings backup does not affect dry run",
            Step(("uninstall", "session-start", "--dry-run")), Step(("uninstall", "session-start"), code=1),
            files={LOCAL: local, LOCAL + BACKUP: b"\xff"})
    for malformed in (b'{"hooks": [}', b'{"hooks":{"Stop":[42]}}', b'{"caf\xc3\xa9":1,}', b"\xff"):
        compare(f"malformed settings {malformed!r}", Step(("uninstall", "stop", "--dry-run"), code=1),
                Step(("uninstall", "stop"), code=1),
                Step(("install", "session-start", "--dry-run"), code=1),
                Step(("install", "session-start"), code=1), files={LOCAL: malformed})

    print(f"HOOKS_MANAGEMENT_ORACLE cases={cases} exact={exact} availability_differences={differences} "
          f"pinned={RELEASE} platform={sys.platform}")


def main() -> None:
    parser = argparse.ArgumentParser(
        description="Compare native hook management to pinned v1.7.14 in disposable Git repositories.",
        epilog="Use CPython 3.14 and Git on PATH. On Windows, pass target/debug/oah.exe.",
    )
    parser.add_argument("--native", type=Path, required=True)
    args = parser.parse_args()
    git = shutil.which("git")
    if git is None:
        parser.error("Git is required on PATH")
    if os.name != "nt":
        os.umask(0o022)
    with tempfile.TemporaryDirectory(prefix="oah-hooks-management-") as temp:
        run(Path(temp).resolve(), str(Path(git).absolute()), args.native.resolve(strict=True))


if __name__ == "__main__":
    main()
