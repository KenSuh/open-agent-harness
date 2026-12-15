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
import types
from unittest.mock import patch

RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"


def unexpected(*_args, **_kwargs):
    raise AssertionError("the saved-record oracle must stay local and read-only")


def observe(cli, state, case, run_id, expired, as_json):
    base = time.monotonic() - (60 if expired else 0)
    clock = types.SimpleNamespace(monotonic=iter((base, float("inf"))).__next__, sleep=unexpected)
    args = argparse.Namespace(command="wait", run_id=run_id, timeout_seconds=30, json=as_json)
    stdout, stderr = io.StringIO(), io.StringIO()
    with (
        patch.object(cli, "time", clock),
        patch.object(cli, "_wait_repo_info", return_value=types.SimpleNamespace(root=state)),
        patch.object(cli, "state_dir", return_value=state / case),
        patch.object(cli, "load_call_section", unexpected),
        patch.object(cli.call, "wait", unexpected),
        patch.object(subprocess, "Popen", unexpected),
        contextlib.redirect_stdout(stdout),
        contextlib.redirect_stderr(stderr),
    ):
        code = cli.run(args)
    return {"exit_code": code, "stdout": stdout.getvalue(), "stderr": stderr.getvalue()}


def main():
    cases = json.loads(sys.stdin.buffer.read())
    git_env = dict(os.environ, GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
                   GIT_NO_LAZY_FETCH="1", GIT_ALLOW_PROTOCOL="")
    git = ["git", "-C", sys.argv[1], "-c", "core.autocrlf=false", "-c", "core.eol=lf"]
    tree = subprocess.check_output([*git, "rev-parse", f"{RELEASE}:src/oah"], env=git_env, timeout=30)
    assert tree.decode("ascii").strip() == SOURCE_TREE
    archive = subprocess.check_output([*git, "archive", RELEASE, "src/oah"], env=git_env, timeout=30)
    with tempfile.TemporaryDirectory(prefix="pinned-wait-", dir=Path.cwd()) as folder:
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(folder, filter="data")
        sys.path.insert(0, str(Path(folder) / "src"))
        from oah import call_cli

        state = Path.cwd() / "fixtures"
        rows = [observe(call_cli, state, *case) for case in cases]
        sys.stdout.buffer.write(json.dumps(rows, ensure_ascii=True).encode("ascii"))


if __name__ == "__main__":
    main()
