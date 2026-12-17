from __future__ import annotations

import argparse
from importlib import import_module
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

prefix = f"{__package__}." if __package__ else ""
management = import_module(prefix + "hooks_management_oracle")
oracle = import_module(prefix + "impact_actions_oracle")


def lease(task, worktree, stale=False):
    return {
        "id": f"id-{task}", "task": task, "agent": "codex", "scope": ["."],
        "note": "synthetic", "worktree": str(worktree), "created_at": "2000-01-01T00:00:00Z",
        "expires_at": "2001-01-01T00:00:00Z" if stale else "2099-01-01T00:00:00Z",
    }


def replay(root, native, git, rustc):
    sandbox = root / "sandbox"
    home, repo, linked, state = (sandbox / name for name in ("home", "repo with spaces", "linked", "state"))
    home.mkdir(parents=True)
    repo.mkdir()
    tools = root / "tools"
    tools.mkdir()
    git_dir = git.parent
    if os.name != "nt":
        git_dir = root / "git-only"
        git_dir.mkdir()
        (git_dir / "git").symlink_to(git)
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR") if key in os.environ}
    env.update(
        PATH=str(git_dir), HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"),
        XDG_CONFIG_HOME=str(home / "config"), TMPDIR=str(home), TMP=str(home), TEMP=str(home),
        GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_ALLOW_PROTOCOL="",
        GIT_TERMINAL_PROMPT="0", GIT_CEILING_DIRECTORIES=str(root),
        PYTHONUTF8="1", PYTHONIOENCODING="utf-8", LC_ALL="C", LANGUAGE="C",
        PATHEXT=".COM;.EXE;.BAT;.CMD",
    )
    assert shutil.which("gitleaks", path=str(git_dir)) is None
    release, ref_env = oracle.pinned_reference(root, management.ROOT, git, env)
    native_env = {key: value for key, value in env.items() if not key.startswith("PYTHON")}
    native_env["OPEN_AGENT_HARNESS_PYTHON"] = str(home / "missing-python")

    def git_run(*args):
        return subprocess.check_output([git, *args], cwd=repo, env=env, timeout=30).strip().decode()

    git_run("init", "-q", "-b", "main", "--template=")
    commit = ("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
              "commit", "-q", "--allow-empty", "-m")
    git_run(*commit, "initial")
    old = git_run("rev-parse", "HEAD")
    git_run(*commit, "second")
    head = git_run("rev-parse", "HEAD")
    git_run("worktree", "add", "-q", "-b", "linked", str(linked))
    nested = repo / "nested"
    nested.mkdir()
    log = root / "scanner.log"
    tool_env = {"PATH": os.pathsep.join((str(tools), str(git_dir))), "FIXTURE_LOG": str(log)}
    scanner = tools / ("gitleaks.exe" if os.name == "nt" else "gitleaks")
    fixture = Path(__file__).resolve().with_name("fixtures") / "pre_push_scanner.rs"
    subprocess.run([rustc, "--crate-name", "fixture_scanner", fixture, "-o", scanner],
                   check=True, capture_output=True, timeout=60)

    update = f"refs/heads/main {head} refs/heads/main {old}"
    create = f"refs/heads/next\t{head} refs/heads/next {'0' * 64}"
    delete = f"(delete) {'0' * 40} refs/heads/deleted {old}"
    refs = f"malformed\r\n{delete}\r\n{update}\r\n{create}\n{update} extra\n".encode()
    expected_updates = [f"{old}..{head}", f"{head} --not --remotes=remote with spaces"]
    case_count = 0

    def compare(label, *, status=0, marker=b"", remote=("remote with spaces", "https://example.invalid/repo"),
                stdin=refs, scanned=None, ranges=(), cwd=nested, state_dir=None, shim=False):
        nonlocal case_count
        options = dict(tool_env) if scanned is not None or shim else {}
        if scanned is not None:
            options["FIXTURE_EXIT"] = str(scanned)
        if state_dir is not None:
            options["OAH_STATE_DIR"] = str(state_dir)
        before = management.snapshot(sandbox)
        argv = [("detect", "--source", str(repo), "--log-opts", item,
                 "--redact", "--no-banner", "--exit-code", "1") for item in ranges]
        outcomes = []
        for command, command_env in ((release, ref_env), ([native], native_env)):
            log.unlink(missing_ok=True)
            outcome = subprocess.run([*command, "hook", "pre-push", *remote], input=stdin,
                                     cwd=cwd, env=dict(command_env, **options), capture_output=True, timeout=30)
            result = outcome.returncode, outcome.stdout, outcome.stderr
            assert result[:2] == (status, b""), (label, result)
            assert (marker in result[2]) if marker else not result[2], (label, result)
            logged = [tuple(line.split("\0")) for line in log.read_text(encoding="utf-8").splitlines()] if log.exists() else []
            assert logged == argv, (label, logged, argv)
            assert management.snapshot(sandbox) == before, (label, "hook changed the fixture")
            outcomes.append(result)
        assert outcomes[0] == outcomes[1], (label, outcomes)
        case_count += 1

    absent = b"unused(no gitleaks)"
    compare("optional tool absent", marker=absent)
    compare("optional tool absent with empty input", marker=absent, stdin=b"")
    compare("normal update and creation, skipping malformed and deleted refs", scanned=0, ranges=expected_updates)
    compare("creation with default remote", remote=(), stdin=create.encode(), scanned=0,
            ranges=[f"{head} --not --remotes=origin"])
    compare("creation with argument separator", remote=("--", "backup"), stdin=create.encode(),
            scanned=0, ranges=[f"{head} --not --remotes=backup"])
    compare("deletion and malformed input only", stdin=f"{delete}\n{update} extra\n".encode(), scanned=0)
    reported = os.linesep.encode().join([b"fake stdout [redacted]", b"fake stderr [redacted]"])
    compare("finding stops at the first range", status=1, scanned=1, ranges=expected_updates[:1],
            marker=reported + os.linesep.encode() + b"OAH_PUSH_SECRETS")
    compare("scanner error stops at the first range", status=1, scanned=2, ranges=expected_updates[:1],
            marker=reported + os.linesep.encode() + b"OAH_GITLEAKS_FAILED: gitleaks exited 2;")

    def store(path, *leases):
        path.mkdir(parents=True, exist_ok=True)
        (path / "leases.json").write_text(json.dumps({"version": 1, "leases": leases}), encoding="utf-8")

    common = repo / ".git" / "oah"
    store(common, lease("other-tree", linked), lease("active", repo), lease("later", repo, stale=True))
    compare("first same-worktree lease refuses before scanner lookup",
            status=1, marker=b"task active held by codex is still open on this worktree.", scanned=0)
    store(common, lease("expired", "gone/../..", stale=True))
    compare("stale same-worktree lease relative to invocation directory", status=1,
            marker=b"task expired held by codex is still open on this worktree (stale).")
    if os.name == "nt":
        alias = str(repo).swapcase()
    else:
        alias = sandbox / "alias"
        alias.symlink_to(repo, target_is_directory=True)
    store(state, lease("aliased", alias))
    compare("state override and canonical worktree alias", status=1, state_dir=Path("..") / ".." / "state",
            marker=b"task aliased held by codex is still open on this worktree.")
    store(common, lease("other-tree", linked, stale=True), lease("missing-tree", sandbox / "gone"))
    compare("other worktree leases sharing the Git common directory are ignored",
            scanned=0, ranges=expected_updates)
    if os.name == "nt":
        scanner.unlink()
        (tools / "gitleaks.cmd").write_bytes(b"@exit /b 99\r\n")
        compare("unsupported batch file is refused without running it", status=1, shim=True,
                marker=b"OAH_GITLEAKS_FAILED: OAH_UNSUPPORTED_BATCH_SHIM")
    print(f"HOOK_PRE_PUSH_ORACLE exact={case_count} release=1.7.14 platform={os.name}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--native", type=Path, required=True)
    args = parser.parse_args()
    git, rustc = (shutil.which(tool) for tool in ("git", "rustc"))
    assert git and rustc, "git and rustc must be available"
    with tempfile.TemporaryDirectory(prefix="oah-pre-push-") as folder:
        replay(Path(folder).resolve(), args.native.resolve(strict=True), Path(git).resolve(), rustc)


if __name__ == "__main__":
    main()
