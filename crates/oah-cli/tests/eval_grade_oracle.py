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
from typing import Any

ROOT = Path(__file__).resolve().parents[3]
RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
GIT = ["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf"]
COMMIT = "1" * 40
PROGRAM = (
    "from pathlib import Path\n"
    "import os, sys, time\n"
    "mode = sys.argv[1]\n"
    "inputs = Path(os.environ['OAH_EVAL_INPUTS'])\n"
    "requirement = Path(os.environ['OAH_EVAL_REQUIREMENT'])\n"
    "output = Path(os.environ['OAH_EVAL_OUTPUT'])\n"
    "assert (inputs / 'fixture.txt').read_text() == 'pristine'\n"
    "assert requirement.read_text() == 'synthetic requirement'\n"
    "assert not tuple(output.iterdir())\n"
    "assert not Path('scratch marker').exists()\n"
    "content = Path('payload.txt').read_text()\n"
    "if content == 'bad':\n"
    "    assert Path('.git/HEAD').read_text().strip() == 'ref: refs/heads/main'\n"
    "(inputs / 'fixture.txt').write_text('changed in scratch')\n"
    "(output / 'fixture.txt').write_text('scratch output')\n"
    "Path('scratch marker').write_text('temporary')\n"
    "if mode == 'always-slow' or (mode == 'change' and content == 'slow'):\n"
    "    time.sleep(2)\n"
    "sys.exit(0 if mode == 'always-pass' or content == 'fixed' else 1)\n"
)


def git(cwd: Path, *args: str) -> bytes:
    env = {key: value for key, value in os.environ.items() if not key.upper().startswith("GIT_")}
    env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_SYSTEM=os.devnull)
    return subprocess.run([*GIT, *args], cwd=cwd, env=env, capture_output=True, check=True, timeout=30).stdout


def invoke(argv: list[str], cwd: Path, env: dict[str, str]) -> tuple[int, bytes, bytes]:
    result = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, timeout=30)
    return result.returncode, result.stdout, result.stderr


def write(path: Path, value: str | bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(value.encode("utf-8") if isinstance(value, str) else value)


def write_json(path: Path, value: Any) -> None:
    write(path, json.dumps(value, ensure_ascii=False))


def digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def case_digest(path: Path) -> str:
    records = [f"{file.relative_to(path).as_posix()}\0{digest(file)}\n"
               for file in sorted(path.rglob("*")) if file.is_file()]
    return hashlib.sha256("".join(records).encode()).hexdigest()


def fixture(root: Path) -> tuple[dict[str, Any], Path, Path, Path]:
    fixture_program = root / "benign fixture.py"
    write(fixture_program, PROGRAM)
    write(root / ".oah" / "config.toml", "[eval]\ntest_timeout_seconds = 0.5\n")
    write(root / "untouched.txt", "unrelated")
    run: dict[str, Any] = {"run_id": "synthetic", "prereg_sha256": None, "cases": [], "results": []}
    oracles = root / "grader"
    run_dir = root / "synthetic run"
    for case, split in (("zeta", "dev"), ("alpha", "control")):
        folder = root / "cases" / case
        write(folder / "case.toml",
              f'id = "{case}"\nsplit = "{split}"\nprovenance = "synthetic"\n'
              'requirement = "requirement.md"\nprompt = "task.md"\n[snapshot]\n'
              f'file = "snapshot.tar"\nformat = "tar"\ncommit = "{COMMIT}"\n')
        write(folder / "requirement.md", "synthetic requirement")
        write(folder / "task.md", "Synthetic task")
        write(folder / "inputs" / "fixture.txt", "pristine")
        with tarfile.open(folder / "snapshot.tar", "w") as archive:
            member = tarfile.TarInfo("payload.txt")
            member.size = 3
            archive.addfile(member, io.BytesIO(b"bad"))
        oracle = oracles / f"{case}.toml"
        write(oracle, f'case = "{case}"\n'
              '[[defect]]\nid = "Z-first"\nfiles = ["./sub/payload.txt"]\nkeywords = ["evidence", "한글"]\n'
              '[[defect]]\nid = "A-second"\nkeywords = ["evidence"]\n'
              '[[defect]]\nid = "M-missed"\nfiles = ["unmentioned.txt"]\n')
        if case == "zeta":
            with oracle.open("a", encoding="utf-8", newline="\n") as handle:
                for identifier, mode, timeout in (
                    ("Z-change", "change", None),
                    ("A-pass", "always-pass", 5),
                    ("M-timeout", "always-slow", 0.5),
                ):
                    command = json.dumps([sys.executable, "-I", "-S", str(fixture_program), mode], ensure_ascii=False)
                    handle.write(f"[[test]]\nid = \"{identifier}\"\ncommand = {command}\n")
                    if timeout is not None:
                        handle.write(f"timeout_seconds = {timeout}\n")
        run["cases"].append({"id": case, "split": split, "path": str(folder),
                             "case_sha256": case_digest(folder), "oracle_sha256": digest(oracle)})
    for case, split, name, workspace in (
        ("alpha", "control", "only", None), ("zeta", "dev", "z-last", "fixed"),
        ("zeta", "dev", "a-first", None), ("zeta", "dev", "slow", "slow"), ("zeta", "dev", "bad", "bad"),
    ):
        path = Path("cases") / case / name / "result.json"
        run["results"].append({"case": case, "variant": name, "path": path.as_posix()})
        findings = [{"file": ".\\sub\\payload.txt", "title": "EVIDENCE", "summary": "한글"},
                    {"id": 21, "files": ["other.txt"], "text": "evidence anywhere"},
                    {"id": "human", "title": "독립 판단"}, {"id": "left", "detail": "pending"}]
        write_json(run_dir / path, dict(case=case, variant=name, split=split, label="real",
                                       findings=findings, timed_out=False, exit_code=0,
                                       wall_seconds=1.5, rounds=1, corrections=0, usage="unknown"))
        if workspace is not None:
            write(run_dir / path.parent / "workspace" / "payload.txt", workspace)
            if workspace == "bad":
                git(run_dir / path.parent / "workspace", "init", "-q", "--template=", "--initial-branch=main")
    write_json(run_dir / "run.json", run)
    verdicts = oracles / "human.toml"
    write(verdicts, '[[verdict]]\ncase = "zeta"\nvariant = "z-last"\nfinding = "human"\n'
          'verdict = "false-positive"\nnote = "확인"\n')
    return run, run_dir, oracles, verdicts


def inventory(root: Path) -> dict[Path, str]:
    return {p.relative_to(root): digest(p) for p in root.rglob("*") if p.is_file() and p.name != "grade.json"}


def main() -> None:
    binary = str(Path(sys.argv[1]).resolve())
    assert git(ROOT, "rev-parse", f"{RELEASE}:src/oah").decode().strip() == SOURCE_TREE
    with tempfile.TemporaryDirectory(prefix="oah-eval-grade-oracle-") as temp:
        temp = Path(temp).resolve()
        release, root, home = (temp / part for part in ("release", "project", "fixture-home"))
        for folder in release, root, home:
            folder.mkdir(mode=0o700)
        with tarfile.open(fileobj=io.BytesIO(git(ROOT, "archive", RELEASE, "src/oah"))) as tar:
            tar.extractall(release, filter="data")
        git(root, "init", "-q", "--template=", "--initial-branch=main")
        env = {key: value for key, value in os.environ.items() if key.upper() in {
            "PATH", "PATHEXT", "SYSTEMROOT", "WINDIR", "COMSPEC", "TMP", "TEMP", "TMPDIR"
        }}
        env.update(HOME=str(home), USERPROFILE=str(home), LOCALAPPDATA=str(home), APPDATA=str(home),
                   XDG_CACHE_HOME=str(home), PYTHONUTF8="1", PYTHONNOUSERSITE="1", COLUMNS="80", NO_COLOR="1",
                   GIT_CONFIG_SYSTEM=os.devnull, GIT_CONFIG_GLOBAL=os.devnull, GIT_TERMINAL_PROMPT="0")
        legacy_env = dict(env, PYTHONPATH=str(release / "src"))
        legacy = [sys.executable, "-B", "-m", "oah", "eval", "grade"]
        native = [binary, "eval", "grade"]
        run, run_dir, oracles, verdicts = fixture(root)
        paths = [str((oracles / f"{case}.toml").relative_to(root)) for case in ("alpha", "zeta")]
        options = ["--oracle", paths[0], "--oracle=" + paths[1], "--verdicts", str(verdicts.relative_to(root))]
        args = [run_dir.name, *options]
        grade = run_dir / "grade.json"

        def compare(arguments: list[str], rc: int, prefix: bytes | None = None) -> tuple[int, bytes, bytes]:
            expected = invoke(legacy + arguments, root, legacy_env)
            actual = invoke(native + arguments, root, env)
            assert expected[0] == actual[0] == rc, (arguments, expected, actual)
            if prefix is None:
                assert expected == actual, (arguments, expected, actual)
            else:
                assert expected[1] == actual[1] == b"", (arguments, expected, actual)
                assert expected[2].startswith(prefix) and actual[2].startswith(prefix), (arguments, expected, actual)
            return actual

        help_ = compare(["--help"], 0)
        assert invoke([binary, "help", "eval", "grade"], root, env) == help_
        assert invoke([binary, "--", *native[1:], "-h"], root, env) == help_
        invalid_override = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(temp / "absent.exe"))
        assert invoke(native + ["--help"], root, invalid_override) == help_
        run_help = invoke([sys.executable, "-X", "utf8", "-B", "-m", "oah", "eval", "run", "--help"],
                          root, legacy_env)
        assert invoke([binary, "eval", "run", "--help"], root, invalid_override) == run_help
        for invalid in ([], ["missing"], ["--oracle"], ["missing", "--oracle", paths[0], "--typo"]):
            compare(invalid, 2)
        compare(["missing", *options], 1)

        untouched = inventory(root)
        expected = invoke(legacy + args, root, legacy_env)
        assert expected[0] == 0, expected
        expected_bytes = grade.read_bytes()
        grade.unlink()
        actual = invoke(native + args, root, env)
        assert actual == expected, (expected, actual)
        assert grade.read_bytes() == expected_bytes
        assert inventory(root) == untouched
        assert not list(home.rglob("oah-eval-grade-*"))
        view = json.loads(expected_bytes)["cases"]["zeta"]
        assert [t["snapshot"] for t in view["tests"]] == ["fails", "passes (oracle-invalid)", "timed out (oracle-invalid)"]
        for name, status in (("z-last", "fixed"), ("a-first", "unknown"), ("slow", "timed-out"), ("bad", "not-fixed")):
            assert [t["result"] for t in view["variants"][name]["tests"]] == [status, "oracle-invalid", "oracle-invalid"]
        graded = view["variants"]["z-last"]
        assert graded["matched"] == [{"defect": "Z-first", "findings": ["F1"]},
                                     {"defect": "A-second", "findings": ["F1", "21"]}]
        assert graded["unmatched"][0]["note"] == "확인" and graded["unmatched"][0]["verdict"] == "false-positive"
        assert graded["unmatched"][1]["verdict"] == "needs-human-judgement"
        assert actual[1].index(b"case zeta") < actual[1].index(b"case alpha")
        assert actual[1].index(b"  z-last") < actual[1].index(b"  a-first")
        report_args = ["eval", "report", run_dir.name]
        assert invoke([binary, *report_args], root, env) == invoke(
            [*legacy[:4], *report_args], root, legacy_env
        )

        zeta, alpha = run["cases"]
        run["cases"] = [alpha]
        write_json(run_dir / "run.json", run)
        first = run_dir / run["results"][0]["path"]
        first_data = first.read_bytes()
        errors = [
            ([run_dir.name, "--oracle", paths[1]], b"OAH_EVAL_ORACLE_MISSING:"),
            ([run_dir.name, "--oracle", paths[0], "--oracle", paths[0]], b"OAH_EVAL_ORACLE_INVALID:"),
            ([run_dir.name, "--oracle", "missing.toml"], b"OAH_EVAL_ORACLE_INVALID:"),
        ]
        for arguments, category in errors:
            assert compare(arguments, 1)[2].startswith(category)
        first.unlink()
        assert compare(args, 1)[2].startswith(b"OAH_EVAL_RUN_INVALID:")
        write(first, b"{invalid")
        compare(args, 1, b"OAH_EVAL_RUN_INVALID: OAH_STATE_CORRUPT:")
        write_json(first, {"findings": [{"id": "F2"}, {"file": "other"}]})
        assert compare(args, 1)[2].startswith(b"OAH_EVAL_FINDING_DUPLICATE:")
        write(first, first_data)
        for finding, kind in (("F1", "valid"), ("missing", "duplicate"), ("human", "bad"),
                              ("human", "valid"), ("human", "duplicate"), ("human", "out-of-scope")):
            write(verdicts, f'[[verdict]]\ncase="alpha"\nvariant="only"\nfinding="{finding}"\nverdict="{kind}"\n')
            if finding == "human" and kind in ("valid", "duplicate", "out-of-scope"):
                compare(args, 0)
                item = json.loads(grade.read_bytes())["cases"]["alpha"]["variants"]["only"]["unmatched"][0]
                assert item["verdict"] == kind and "note" not in item
            else:
                assert compare(args, 1)[2].startswith(b"OAH_EVAL_VERDICT_INVALID:")
                assert grade.read_bytes() == expected_bytes
        write(grade, expected_bytes)
        write(verdicts, '[[verdict]]\ncase="alpha"\nvariant="only"\nfinding="human"\nverdict="valid"\n' * 2)
        assert compare(args, 1)[2].startswith(b"OAH_EVAL_VERDICT_INVALID:")
        write(verdicts, "".join(f'[[verdict]]\ncase="alpha"\nvariant="only"\nfinding="{finding}"\nverdict="valid"\n'
                               for finding in ("F1", "21")))
        assert compare(args, 1)[2].startswith(b"OAH_EVAL_VERDICT_INVALID: F1 of only")
        plain = [run_dir.name, "--oracle", paths[0]]
        write_json(first, {"label": "partial finding data"})
        expected_partial = invoke(legacy + plain, root, legacy_env)
        partial_bytes = grade.read_bytes()
        grade.unlink()
        assert invoke(native + plain, root, invalid_override) == expected_partial
        assert expected_partial[0] == 0 and grade.read_bytes() == partial_bytes
        partial = json.loads(partial_bytes)["cases"]["alpha"]["variants"]["only"]
        assert partial["unmatched"] == [] and partial["missed"] == ["Z-first", "A-second", "M-missed"]
        write(first, first_data)
        write(grade, expected_bytes)

        entry = run["results"][0]
        relative = entry["path"]
        entry["path"] = "../untouched.txt"
        write_json(run_dir / "run.json", run)
        rejected = invoke(native + plain, root, env)
        assert rejected[0] == 1 and rejected[2].startswith(b"OAH_EVAL_RUN_INVALID:")
        assert grade.read_bytes() == expected_bytes
        entry["path"] = relative
        write_json(run_dir / "run.json", run)

        run["cases"] = [{key: value for key, value in zeta.items() if key != "oracle_sha256"}]
        write_json(run_dir / "run.json", run)
        missing_program = oracles / "unavailable.toml"
        write(missing_program, 'case="zeta"\n[[test]]\nid="missing"\ncommand=["./missing-fixture-test.exe"]\n')
        assert compare([run_dir.name, "--oracle", str(missing_program)], 69)[2].startswith(b"OAH_EVAL_COMMAND_MISSING:")
        assert grade.read_bytes() == expected_bytes
        run["cases"] = [alpha]
        write_json(run_dir / "run.json", run)

        write(Path(alpha["path"]) / "task.md", "changed")
        assert compare(plain, 1)[2].startswith(b"OAH_EVAL_CASE_CHANGED:")
        local_oracle = Path(alpha["path"]) / "oracle.toml"
        write(local_oracle, (root / paths[0]).read_bytes())
        assert compare([run_dir.name, "--oracle", str(local_oracle)], 1)[2].startswith(b"OAH_EVAL_ORACLE_IN_CASE:")
        oracle_file = root / paths[0]
        write(oracle_file, oracle_file.read_bytes() + b"\n# changed\n")
        assert compare(plain, 1)[2].startswith(b"OAH_EVAL_ORACLE_CHANGED:")
        for bad in ('[[defect]]\nid="x"\nfiles=[]', '[[test]]\nid="x"\ncommand=[]',
                    '[[test]]\nid="x"\ncommand=["unused"]\ntimeout_seconds=true',
                    '[[defect]]\nid="x"\nfiles=["a"]\n[[test]]\nid="x"\ncommand=["unused"]'):
            write(oracle_file, f'case="alpha"\n{bad}\n')
            assert compare(plain, 1)[2].startswith(b"OAH_EVAL_ORACLE_INVALID:")
        assert grade.read_bytes() == expected_bytes
        write(run_dir / "run.json", b"{invalid")
        compare(plain, 1, b"OAH_EVAL_RUN_INVALID: OAH_STATE_CORRUPT:")
        assert (root / "untouched.txt").read_text() == "unrelated"
        print("eval grade replay passed: routing, byte-identical grade and stdout, report limits, verdicts, failure preservation and isolated tests")


if __name__ == "__main__":
    main()
