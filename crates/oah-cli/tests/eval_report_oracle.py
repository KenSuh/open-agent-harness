from __future__ import annotations

import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
from typing import Any

RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
ROOT = Path(__file__).resolve().parents[3]


def invoke(argv: list[str], cwd: Path, env: dict[str, str]) -> tuple[int, bytes, bytes]:
    p = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, timeout=30)
    return p.returncode, p.stdout, p.stderr


def write(path: Path, value) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value), encoding="utf-8")


def fixture(root: Path) -> Path:
    run_dir = root / "synthetic run"
    run: dict[str, Any] = {"run_id": "fixture", "prereg_sha256": None, "cases": [
        {"id": "one", "split": "dev"}, {"id": "two", "split": "control"}], "results": []}
    graded: dict[str, Any] = {"cases": {"one": {"expected": ["d1", "d2"], "variants": {}},
                         "two": {"expected": ["d1"], "variants": {}}}}
    reports = [
        ("one", "dev", "base", 0, False, 2.5, 1, 0, {"input_tokens": 8},
         ["d1"], ["d2"], [{"id": "f1", "verdict": "needs-human-judgement"}], [{"result": "fixed"}, {"result": "oracle-invalid"}]),
        ("two", "control", "base", 3, True, 1.25, "unknown", 2, "unknown",
         [], ["d1"], [{"id": "f2", "verdict": "false-positive"}, {"id": "f3", "verdict": "valid"}], [{"result": "failed"}]),
        ("one", "dev", "alt", 0, False, 3.0, 3, 1, {"output_tokens": 5},
         ["d1"], ["d2"], [], [{"result": "fixed"}]),
    ]
    for case, split, variant, code, timed, wall, rounds, corrections, usage, matched, missed, unmatched, tests in reports:
        rel = f"cases/{case}/{variant}/result.json"
        run["results"].append({"case": case, "variant": variant, "path": rel})
        write(run_dir / rel, {"case": case, "split": split, "variant": variant,
                              "label": "control-flow-only" if variant == "base" else "real",
                              "exit_code": code, "timed_out": timed, "wall_seconds": wall,
                              "rounds": rounds, "corrections": corrections, "usage": usage})
        graded["cases"][case]["variants"][variant] = {"matched": matched, "missed": missed,
            "unmatched": unmatched, "tests": tests}
    write(run_dir / "run.json", run)
    write(run_dir / "grade.json", graded)
    return run_dir


def main() -> None:
    native = str(Path(sys.argv[1]).resolve())
    with tempfile.TemporaryDirectory(prefix="oah-eval-report-") as temp:
        root = Path(temp)
        tree = subprocess.run(["git", "rev-parse", f"{RELEASE}:src/oah"], cwd=ROOT,
                              check=True, capture_output=True, text=True).stdout.strip()
        assert tree == SOURCE_TREE, (tree, SOURCE_TREE)
        archive = subprocess.run(["git", "archive", RELEASE, "src/oah"], cwd=ROOT,
                                 check=True, capture_output=True).stdout
        release = root / "release"
        release.mkdir()
        import io
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(release, filter="data")
        run_dir = fixture(root)
        env = dict(os.environ, PYTHONPATH=str(release / "src"), PYTHONUTF8="1")
        native_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(root / "missing-python"))
        ref = [sys.executable, "-B", "-m", "oah", "eval", "report"]
        for args, native_args in ((["--help"], ["eval", "--help"]),
                                  (["report", "--help"], ["eval", "report", "--help"])):
            expected = invoke([sys.executable, "-B", "-m", "oah", "eval", *args], root, env)
            actual = invoke([native, *native_args], root, native_env)
            assert actual == expected, (args, expected, actual)
        for flags in ([], ["--json"]):
            expected = invoke([*ref, *flags, str(run_dir)], root, env)
            actual = invoke([native, "eval", "report", *flags, str(run_dir)], root, native_env)
            assert actual == expected, (flags, expected, actual)
        before = {p.relative_to(root): p.read_bytes() for p in run_dir.rglob("*") if p.is_file()}
        for malformed in ("missing-run", "ungraded", "malformed", "missing-result"):
            case = root / malformed
            case.mkdir()
            if malformed == "missing-run":
                pass
            elif malformed == "ungraded":
                write(case / "run.json", {"run_id": "plain", "cases": [], "results": []})
            elif malformed == "malformed":
                write(case / "run.json", {"run_id": "broken", "cases": [], "results": [{"case": "x", "variant": "v", "path": "bad.json"}]})
                write(case / "grade.json", {"cases": {}})
                write(case / "bad.json", [])
            else:
                write(case / "run.json", {"run_id": "broken", "cases": [], "results": [{"case": "x", "variant": "v", "path": "gone.json"}]})
                write(case / "grade.json", {"cases": {}})
            for flags in ([], ["--json"]):
                expected = invoke([*ref, *flags, str(case)], root, env)
                actual = invoke([native, "eval", "report", *flags, str(case)], root, native_env)
                assert actual == expected, (malformed, flags, expected, actual)
        after = {p.relative_to(root): p.read_bytes() for p in run_dir.rglob("*") if p.is_file()}
        assert before == after, "native report wrote into the run folder"
        print("eval report replay passed: human/json, ungraded, malformed, mixed usage, rework, variants, limits, no writes")


if __name__ == "__main__":
    main()
