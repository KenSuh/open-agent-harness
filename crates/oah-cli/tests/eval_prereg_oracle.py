from __future__ import annotations

import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import zipfile


ROOT = Path(__file__).resolve().parents[3]
RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
GIT = ["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf"]
COMMIT = "1" * 40
ORACLE = (
    'case = "alpha"\r\n[[defect]]\r\nid = "synthetic"\r\nkeywords = ["구문 검증 fixture keyword"]\r\n'
    '[[test]]\r\nid = "never-launched"\r\ncommand = ["prereg-must-never-launch-this"]\r\n'
)


def git(cwd: Path, *args: str) -> bytes:
    env = {key: value for key, value in os.environ.items() if not key.upper().startswith("GIT_")}
    env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_SYSTEM=os.devnull)
    return subprocess.run(
        [*GIT, *args], cwd=cwd, env=env, capture_output=True, check=True, timeout=30
    ).stdout


def write(path: Path, value: str | bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(value.encode("utf-8") if isinstance(value, str) else value)


def fixture(root: Path) -> tuple[str, str]:
    case = root / "cases" / "사례"
    content = "archive note with unicode 연습\n".encode()
    for name, data in {
        "task.md": "﻿ 평가 prompt\n",
        "requirement.md": "Requirement 한글\n",
        "inputs/입력.txt": "Input file\r\n",
    }.items():
        write(case / name, data)
    with tarfile.open(case / "snapshot.tar", "w", pax_headers={"comment": COMMIT}) as archive:
        info = tarfile.TarInfo("data/설명.txt")
        info.size = len(content)
        archive.addfile(info, io.BytesIO(content))
    with zipfile.ZipFile(case / "snapshot.zip", "w", compression=zipfile.ZIP_DEFLATED) as archive:
        archive.comment = COMMIT.encode()
        archive.writestr("data/설명.txt", content)
    git_root = root / "synthetic-snapshot"
    git_root.mkdir()
    git(git_root, "init", "-q", "--template=", "--initial-branch=main")
    write(git_root / "data" / "설명.txt", content)
    git(git_root, "add", "--", "data")
    git(git_root, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "-c", "commit.gpgsign=false", "commit", "-qm", "Synthetic snapshot")
    bundle_commit = git(git_root, "rev-parse", "HEAD").decode().strip()
    git(git_root, "bundle", "create", str(case / "snapshot.bundle"), "main")

    case_text = (
        'id = "alpha"\nsplit = "dev"\nprovenance = "synthetic"\n'
        'requirement = "requirement.md"\nprompt = "task.md"\nforbidden = ["quarantined*.txt"]\n'
        '[snapshot]\nfile = "snapshot.tar"\nformat = "tar"\n' f'commit = "{COMMIT}"\n'
    )
    write(case / "case.toml", case_text)
    write(root / "grader" / "정답.toml", ORACLE)
    write(root / "grader" / "다른.toml", ORACLE.replace("alpha", "extra"))
    write(root / "synthetic-program.exe", b"synthetic fixture bytes; never executed\n")
    write(root / "settings.json", '{"style": "간결", "options": ["한글", 2]}\r\n')
    write(root / "settings.toml", 'title = "톤 기록"\r\n')
    plan = (
        '[[case]]\npath = "cases/사례"\n'
        '[[variant]]\nname = "json"\n'
        'command = ["{plan_dir}/synthetic-program.exe", "data/설명.txt", "../inputs/입력.txt", "--label=한글"]\n'
        'fake = true\ntimeout_seconds = 1\nconfig = "settings.json"\n'
        '[[variant]]\nname = "toml"\n'
        'command = ["{plan_dir}/synthetic-program.exe", "data/설명.txt"]\n'
        'timeout_seconds = 1e-5\nconfig = "settings.toml"\n'
    )
    write(root / "plan.toml", "\ufeff" + plan.replace("\n", "\r\n"))
    return case_text, bundle_commit


def invoke(argv: list[str], root: Path, env: dict[str, str]) -> tuple[int, bytes, bytes]:
    result = subprocess.run(argv, cwd=root, env=env, capture_output=True, timeout=30)
    return result.returncode, result.stdout, result.stderr


def main() -> None:
    binary = str(Path(sys.argv[1]).resolve())
    assert git(ROOT, "rev-parse", f"{RELEASE}:src/oah").decode().strip() == SOURCE_TREE
    with tempfile.TemporaryDirectory(prefix="oah-eval-prereg-oracle-") as tmp:
        root = Path(tmp).resolve()
        ref_root = root / "release"
        ref_root.mkdir()
        archive = git(ROOT, "archive", RELEASE, "src/oah")
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(ref_root, filter="data")
        ref_env = dict(os.environ, PYTHONPATH=str(ref_root / "src"), PYTHONUTF8="1")
        native_env = dict(os.environ, OPEN_AGENT_HARNESS_PYTHON=str(root / "missing-python.exe"))
        scratch_home = root / "fixture-home"
        scratch_home.mkdir(mode=0o700)
        for env in (ref_env, native_env):
            env.update(HOME=str(scratch_home), XDG_CACHE_HOME=str(scratch_home))
            if os.name == "nt":
                env["LOCALAPPDATA"] = str(scratch_home)
        native_env.pop("PYTHONPATH", None)
        assert not Path(native_env["OPEN_AGENT_HARNESS_PYTHON"]).exists()
        ref = [sys.executable, "-B", "-m", "oah", "eval", "prereg"]
        native = [binary, "eval", "prereg"]
        cases, bundle_commit = fixture(root)
        case_path = root / "cases" / "사례" / "case.toml"
        oracle = str(Path("grader") / "정답.toml")
        args = ["plan.toml", "--oracle", oracle, "--out", "out/등록.json"]
        output = root / args[-1]
        sidecar = output.with_suffix(".json.sha256")

        def compare(arguments: list[str], code: int, prefix: bytes = b"", *, exact: bool = True) -> None:
            expected = invoke([*ref, *arguments], root, ref_env)
            actual = invoke([*native, *arguments], root, native_env)
            assert actual[0] == expected[0] == code, (arguments, expected, actual)
            assert actual[2].startswith(prefix) and expected[2].startswith(prefix), (arguments, expected, actual)
            if exact:
                assert actual == expected, (arguments, expected, actual)

        def success(arguments: list[str], *, replace_sidecar: bool = False) -> bytes:
            def run(argv: list[str], env: dict[str, str]) -> tuple[tuple[int, bytes, bytes], bytes, bytes]:
                if replace_sidecar:
                    write(sidecar, b"old sidecar without a preregistration")
                result = invoke([*argv, *arguments], root, env)
                assert result[0] == 0 and not result[2], (arguments, result)
                data, checksum = output.read_bytes(), sidecar.read_bytes()
                assert data.endswith(b"\n") and b"\r\n" not in data
                digest = hashlib.sha256(data).hexdigest()
                assert checksum == f"{digest}  {output.name}\n".encode()
                assert f"sha256={digest}".encode() in result[1]
                output.unlink()
                sidecar.unlink()
                return result, data, checksum

            for _ in range(8):
                expected = run(ref, ref_env)
                actual = run(native, native_env)
                first, second = json.loads(expected[1]), json.loads(actual[1])
                first_time, second_time = first.pop("created_at"), second.pop("created_at")
                mismatches = {key: (first.get(key), second.get(key)) for key in first.keys() | second.keys()
                              if first.get(key) != second.get(key)}
                assert not mismatches, (arguments, mismatches)
                if first_time == second_time:
                    assert actual == expected, (arguments, expected, actual)
                    return actual[1]
            raise AssertionError("oracle and native prereg did not complete in the same UTC second")

        for flags in (["--help"], ["-h"], [], ["plan.toml", "--out", "x"], ["plan.toml", "--oracle"]):
            compare(flags, 0 if flags in (["-h"], ["--help"]) else 2)
        assert invoke([binary, "help", "eval", "prereg"], root, native_env) == invoke([*ref, "--help"], root, ref_env)

        first = success(args)
        for format_, commit in (("zip", COMMIT), ("bundle", bundle_commit), ("tar", COMMIT)):
            write(case_path, cases.replace("snapshot.tar", f"snapshot.{format_}").replace('format = "tar"', f'format = "{format_}"').replace(COMMIT, commit))
            data = success(args)
            assert json.loads(data)["cases"][0]["snapshot_commit"] == commit
        repeated = success(args, replace_sidecar=True)
        for data in (first, repeated):
            frozen = json.loads(data)
            assert frozen["variants"][0]["config_text"].endswith("\r\n")
            assert len(frozen["variants"][0]["channel_files"]["alpha"]) == 3
        frozen_first, frozen_repeated = json.loads(first), json.loads(repeated)
        assert frozen_first.pop("created_at") and frozen_repeated.pop("created_at")
        assert frozen_first == frozen_repeated

        write(output, b"keep")
        write(sidecar, b"keep sidecar")
        compare(args, 1, b"OAH_EVAL_PREREG_EXISTS:")
        assert output.read_bytes() == b"keep" and sidecar.read_bytes() == b"keep sidecar"
        output.unlink()
        sidecar.unlink()
        write(root / "blocked", b"plain file")
        compare([*args[:-1], "blocked/등록.json"], 69, b"OAH_EVAL_IO:", exact=False)
        assert (root / "blocked").read_bytes() == b"plain file"

        compare(["missing.toml", *args[1:]], 1, b"OAH_EVAL_PLAN_INVALID:")
        write(root / "plan.json", '{"case": [], "variant": []}')
        compare(["plan.json", *args[1:]], 1, b"OAH_EVAL_PLAN_INVALID:", exact=False)
        write(root / "bad.toml", 'extra = "invalid"\n')
        compare(["bad.toml", *args[1:]], 1, b"OAH_EVAL_PLAN_INVALID:")
        write(root / "bad.toml", b"\xff")
        compare(["bad.toml", *args[1:]], 1, b"OAH_EVAL_PLAN_INVALID:")
        write(case_path, cases.replace('split = "dev"', 'split = "invalid"'))
        compare(args, 1, b"OAH_EVAL_CASE_INVALID:")
        write(case_path, cases.replace('requirement = "requirement.md"', 'requirement = "missing.md"'))
        compare(args, 1, b"OAH_EVAL_CASE_INVALID:")
        write(case_path, cases.replace(COMMIT, "2" * 40))
        compare(args, 1, b"OAH_EVAL_SNAPSHOT:")
        write(case_path, cases)
        compare([args[0], "--oracle", str(Path("grader") / "다른.toml"), *args[3:]], 1, b"OAH_EVAL_ORACLE_MISSING:")
        compare([*args, "--oracle", oracle], 1, b"OAH_EVAL_ORACLE_INVALID:")
        write(root / "bad-config.json", '{"setting":')
        plan = (root / "plan.toml").read_bytes()
        write(root / "plan.toml", plan.replace(b"settings.json", b"bad-config.json"))
        compare(args, 1, b"OAH_EVAL_CHANNEL_UNCHECKED:")
        write(root / "plan.toml", plan.replace(b"{plan_dir}/synthetic-program.exe", b"nonexistent-fixture-executable"))
        compare(args, 69, b"OAH_EVAL_COMMAND_MISSING:")
        write(case_path, cases.replace('split = "dev"', 'split = "holdout"'))
        write(root / "plan.toml", plan.replace('path = "cases/사례"'.encode(),
                                              'path = "cases/사례"\nused_for_development = true'.encode()))
        compare(args, 1, b"OAH_EVAL_HOLDOUT_USED:")
        write(case_path, cases)
        write(root / "plan.toml", plan)
        assert not output.exists() and not sidecar.exists()
        print("eval prereg replay passed: pinned bytes and digests, tar/zip/bundle, help, Unicode, BOM/CRLF, TOML/JSON configs, errors, output preservation, missing Python override")


if __name__ == "__main__":
    main()
