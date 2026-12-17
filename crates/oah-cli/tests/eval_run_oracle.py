from __future__ import annotations

import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile


ROOT = Path(__file__).resolve().parents[3]
RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
MAIN = '[[case]]\npath = "cases/alpha"\n'
VARIANT = '[[variant]]\nname = "{}"\ncommand = {}\nfake = true\n'
PLATFORM = ("PATH", "PATHEXT", "SYSTEMROOT", "WINDIR", "COMSPEC", "SYSTEMDRIVE")
EXE = "fixture.exe" if os.name == "nt" else "fixture"


def invoke(argv, cwd, env, timeout=60):
    process = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, timeout=timeout)
    return process.returncode, process.stdout.decode("utf-8"), process.stderr.decode("utf-8")


def checked(argv, cwd, env):
    result = invoke(argv, cwd, env)
    assert result[0] == 0, (argv, result)
    return result[1]


def write(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(value.encode("utf-8") if isinstance(value, str) else value)


def git(cwd, env, *args):
    return subprocess.run(
        ["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf", *args],
        cwd=cwd, env=env, capture_output=True, check=True, timeout=30,
    ).stdout


def load(path):
    return json.loads(path.read_bytes())


def normalize(data, *ignored):
    if isinstance(data, dict):
        return {key: normalize(value, *ignored) for key, value in data.items() if key not in ignored}
    if isinstance(data, list):
        return [normalize(item, *ignored) for item in data]
    return data


def check():
    binary = str(Path(sys.argv[1]).resolve())
    compiler = shutil.which("rustc")
    assert compiler, "rustc must be available to compile the local variant fixture"
    with tempfile.TemporaryDirectory(prefix="oah-eval-run-oracle-") as tmp:
        root = Path(tmp).resolve()
        home = root / "home"
        home.mkdir(mode=0o700)
        env = {key: os.environ[key] for key in PLATFORM if key in os.environ}
        env.update(HOME=str(home), USERPROFILE=str(home), APPDATA=str(home),
                   LOCALAPPDATA=str(home), XDG_CACHE_HOME=str(home), LANG="C.UTF-8",
                   GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_SYSTEM=os.devnull,
                   OPEN_AGENT_HARNESS_PYTHON=str(root / "missing-python.exe"),
                   OAH_FIXTURE_SECRET="fixture-secret-do-not-pass")
        assert not Path(env["OPEN_AGENT_HARNESS_PYTHON"]).exists()
        assert git(ROOT, env, "rev-parse", f"{RELEASE}:src/oah").decode().strip() == SOURCE_TREE
        source = root / "python-release"
        source.mkdir()
        with tarfile.open(fileobj=io.BytesIO(git(ROOT, env, "archive", RELEASE, "src/oah"))) as tar:
            tar.extractall(source, filter="data")
        py_env = dict(env, PYTHONPATH=str(source / "src"), PYTHONUTF8="1")
        reference = [sys.executable, "-X", "utf8", "-B", "-m", "oah", "eval"]
        native = [binary, "eval"]
        rust_env = dict(env)
        rust_env.update({key: os.environ[key] for key in ("RUSTUP_HOME", "CARGO_HOME", "LIB", "INCLUDE",
                         "LIBPATH", "SDKROOT", "TMPDIR", "TEMP", "TMP") if key in os.environ})
        if "RUSTUP_HOME" not in rust_env and shutil.which("rustup"):
            compiler = subprocess.check_output(["rustup", "which", "rustc"], text=True, timeout=15).strip()
        checked([compiler, str(Path(__file__).parent / "fixtures/eval_run_variant.rs"),
                 "-C", "opt-level=1", "-C", "strip=debuginfo", "-o", str(root / EXE)], root, rust_env)

        case = root / "cases" / "alpha"
        write(case / "inputs/input.txt", "synthetic input")
        write(case / "prompt.txt", "\ufeffReplay prompt 한글\r\n")
        write(case / "requirement.txt", "synthetic requirement")
        write(root / "config.toml", 'style = "short"\n')
        repository = root / "repo-fixture"
        repository.mkdir()
        git(repository, env, "init", "-q", "--template=", "--initial-branch=main")
        write(repository / "story.txt", "history-only content\n")
        commit_args = ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                       "-c", "commit.gpgSign=false", "commit", "-qm"]
        git(repository, env, "add", "story.txt")
        git(repository, env, *commit_args, "fixture history")
        old = git(repository, env, "rev-parse", "HEAD").decode().strip()
        write(repository / "story.txt", "starting content 한글\n")
        git(repository, env, "add", "story.txt")
        git(repository, env, *commit_args, "fixture starting snapshot")
        commit = git(repository, env, "rev-parse", "HEAD").decode().strip()
        git(repository, env, "bundle", "create", str(case / "snapshot.bundle"), "main")
        write(case / "snapshot.tar", git(repository, env, "archive", "--format=tar", "HEAD"))
        write(case / "snapshot.zip", git(repository, env, "archive", "--format=zip", "HEAD"))
        case_text = (
            'id = "alpha"\nsplit = "dev"\nprovenance = "synthetic"\n'
            'requirement = "requirement.txt"\nprompt = "prompt.txt"\n'
            'forbidden = ["forbidden*.txt"]\n[snapshot]\n'
            f'file = "snapshot.bundle"\nformat = "bundle"\ncommit = "{commit}"\n'
        )
        write(case / "case.toml", case_text)
        program = "{plan_dir}/" + EXE
        oracle = (
            'case = "alpha"\n[[defect]]\nid = "synthetic"\nfiles = ["story.txt"]\n'
            'keywords = ["synthetic fixture match"]\n[[test]]\nid = "becomes-fixed"\n'
            f'command = [{json.dumps(str(root / EXE))}, "--oracle-test"]\n'
        )
        oracle_name = str(Path("grader") / "oracle.toml")
        write(root / oracle_name, oracle)
        plan = MAIN + VARIANT.format("first", json.dumps([program, "story.txt", "../inputs/input.txt"]))
        plan += VARIANT.format("configured", json.dumps([program, "--configured"]))
        plan += 'config = "config.toml"\n'
        write(root / "plan.toml", plan)

        def compare(args, code, prefix="", exact=True, reference_env=None, native_env=None):
            expected = invoke([*reference, *args], root, reference_env or py_env)
            actual = invoke([*native, *args], root, native_env or env)
            assert actual[0] == expected[0] == code, (args, expected, actual)
            assert expected[2].startswith(prefix) and actual[2].startswith(prefix), (args, expected, actual)
            if exact:
                assert actual == expected, (args, expected, actual)

        for args, code in [(["--help"], 0), ([], 2), (["--runs-dir"], 2),
                           (["plan.toml", "--timeout-seconds", "bad"], 2),
                           (["plan.toml", "--bogus"], 2)]:
            compare(["run", *args], code)

        def evaluate(frontend, environment, source_file, runs, extra):
            text = checked([*frontend, "run", source_file, "--runs-dir", runs, *extra], root, environment)
            line = next(line for line in text.splitlines() if line.startswith("OAH_EVAL_RUN_DONE"))
            out = Path(line.split(" folder=", 1)[1])
            assert out.parent == root / runs and re.fullmatch(r"\d{8}T\d{6}Z-[a-f0-9]{6}", out.name), text
            assert sorted((root / runs).iterdir()) == [out], text
            return out, text

        def compare_runs(expected, actual, frozen):
            ref_path, ref_text = expected
            path, text = actual
            def pretty(output):
                output = output.replace("\r\n", "\n")
                output = re.sub(r" in [\d.]+ s", " in <time> s", output)
                return output.split("OAH_EVAL_RUN_DONE", 1)[0]
            assert pretty(ref_text) == pretty(text), (ref_text, text)
            run = load(path / "run.json")
            omit = ("run_id", "started_at", "finished_at")
            assert normalize(run, *omit) == normalize(load(ref_path / "run.json"), *omit)
            for entry in run["results"]:
                result = path / entry["path"]
                record = load(result)
                expected_record = load(ref_path / entry["path"])
                assert record["isolation"]["oracle"] == ("checked" if frozen else "not-checked")
                assert normalize(record, "wall_seconds", "command") == normalize(
                    expected_record, "wall_seconds", "command"), (record, expected_record)
                assert Path(record["command"][0]).resolve() == root / EXE, record
                assert record["command"][1:] == expected_record["command"][1:]
                out = result.parent
                for artifact in ("stdout.txt", "stderr.txt", "output/result.json", "workspace/fixed.txt"):
                    assert (out / artifact).read_bytes() == (ref_path / entry["path"]).parent.joinpath(artifact).read_bytes()
                history = git(out / "workspace", env, "rev-list", "--all")
                assert history.splitlines() == [record["workspace_commit"].encode()]
                assert old.encode() not in git(out / "workspace", env, "cat-file", "--batch-all-objects", "--batch-check")
            for frontend, environment, out in ((reference, py_env, ref_path), (native, env, path)):
                checked([*frontend, "grade", str(out), "--oracle", oracle_name], root, environment)
            omit = ("wall_seconds", "graded_at", "run_id")
            assert normalize(load(path / "grade.json"), *omit) == normalize(load(ref_path / "grade.json"), *omit)
            ref_report = checked([*reference, "report", str(ref_path), "--json"], root, py_env)
            report = checked([*native, "report", str(path), "--json"], root, env)
            assert normalize(json.loads(ref_report), *omit) == normalize(json.loads(report), *omit)
            assert all(item["tests"] == [{"id": "becomes-fixed", "result": "fixed"}]
                       for item in load(path / "grade.json")["cases"]["alpha"]["variants"].values())

        compare_runs(evaluate(reference, py_env, "plan.toml", "py-plan", []),
                     evaluate(native, env, "plan.toml", "rs-plan", []), False)
        for kind in ("tar", "zip"):
            write(case / "case.toml", case_text.replace("snapshot.bundle", "snapshot." + kind)
                  .replace('format = "bundle"', f'format = "{kind}"'))
            compare_runs(evaluate(reference, py_env, "plan.toml", "py-" + kind, []),
                         evaluate(native, env, "plan.toml", "rs-" + kind, []), False)
        write(case / "case.toml", case_text.replace('"dev"', '"holdout"'))
        compare(["run", "plan.toml", "--runs-dir", "refused"], 1, "OAH_EVAL_PREREG_REQUIRED:")
        checked([*native, "prereg", "plan.toml", "--oracle", oracle_name, "--out", "frozen.json"], root, env)
        pin = hashlib.sha256((root / "frozen.json").read_bytes()).hexdigest()
        compare_runs(evaluate(reference, py_env, "frozen.json", "py-frozen", ["--expect-sha256", pin]),
                     evaluate(native, env, "frozen.json", "rs-frozen", []), True)

        checked([*reference, "prereg", "plan.toml", "--oracle", oracle_name, "--out", "python.json"], root, py_env)
        compare_runs(evaluate(reference, py_env, "python.json", "py-pinned", []),
                     evaluate(native, env, "python.json", "rs-pinned", []), True)
        compare(["run", "frozen.json", "--runs-dir", "refused", "--expect-sha256", "0" * 64], 1,
                "OAH_EVAL_PREREG_HASH:")
        for name, raw, diagnostic in (
            ("invalid", b"{broken", "OAH_EVAL_PLAN_INVALID:"),
            ("legacy", json.dumps({key: value for key, value in load(root / "frozen.json").items()
                                    if key != "oracle_normalization"}).encode(), "OAH_EVAL_CHANNEL_UNCHECKED:"),
        ):
            write(root / (name + ".json"), raw)
            compare(["run", name + ".json", "--runs-dir", "refused",
                     "--expect-sha256", hashlib.sha256(raw).hexdigest()], 1, diagnostic)
        compare(["run", "frozen.json", "--runs-dir", "grader"], 1, "OAH_EVAL_ORACLE_FOLDER:")
        write(case / "prompt.txt", "case source changed")
        compare(["run", "frozen.json", "--runs-dir", "refused"], 1, "OAH_EVAL_PREREG_MISMATCH:")
        write(case / "prompt.txt", "\ufeffReplay prompt 한글\r\n")
        fixture = root / EXE
        original = fixture.read_bytes()
        with fixture.open("ab") as handle:
            handle.write(b"mutation")
        compare(["run", "frozen.json", "--runs-dir", "refused"], 1, "OAH_EVAL_PREREG_MISMATCH:")
        fixture.write_bytes(original)
        leak = dict(env, LANG="synthetic prefix\n" + oracle + "\nsynthetic suffix")
        compare(["run", "frozen.json", "--runs-dir", "refused"], 1, "OAH_EVAL_ISOLATION:",
                reference_env=dict(py_env, LANG=leak["LANG"]), native_env=leak)
        assert not (root / "refused").exists()

        write(case / "case.toml", case_text)
        marker = root / "launch-marker"
        two = MAIN + VARIANT.format("first", json.dumps([program, "--marker", str(marker)]))
        write(root / "unsafe.toml", two + VARIANT.format("second", json.dumps(["missing-local-program"])))
        compare(["run", "unsafe.toml", "--runs-dir", "refused"], 69, "OAH_EVAL_COMMAND_MISSING:")
        assert not marker.exists() and not (root / "refused").exists()
        write(root / "unsafe.toml", two + VARIANT.format("second", json.dumps([program, "--eval", "text"])))
        compare(["run", "unsafe.toml", "--runs-dir", "refused"], 1, "OAH_EVAL_CHANNEL_UNCHECKED:")
        assert not marker.exists() and not (root / "refused").exists()
        write(root / "unsafe.toml", two)
        write(case / "inputs/forbidden-example.txt", "synthetic fixture")
        compare(["run", "unsafe.toml", "--runs-dir", "refused"], 1, "OAH_EVAL_ISOLATION:", exact=False)
        assert not marker.exists() and not (root / "refused").exists()
        (case / "inputs/forbidden-example.txt").unlink()

        write(root / "broken.toml", MAIN + VARIANT.format("broken", json.dumps([program, "--broken-output"])))
        result = invoke([*native, "run", "broken.toml", "--runs-dir", "failed-output"], root, env)
        assert result[0] == 69 and result[2].startswith("OAH_EVAL_IO:") and not result[1], result
        assert not list((root / "failed-output").iterdir()), result

        write(root / "timeout.toml", MAIN + VARIANT.format("slow", json.dumps([program, "--timeout"])))
        for frontend, environment, runs in ((reference, py_env, "py-timeout"), (native, env, "rs-timeout")):
            out, text = evaluate(frontend, environment, "timeout.toml", runs, ["--timeout-seconds", "0.5"])
            record = load(out / "cases/alpha/slow/result.json")
            assert record["timed_out"] and record["exit_code"] is None and "timed out" in text, record
            assert (out / "cases/alpha/slow/stdout.txt").read_bytes() == b"started waiting\n"
        cache = home / "Library" / "Caches" if sys.platform == "darwin" else home
        assert not list((cache / "oah/scratch").glob("oah-eval-*"))
        print("Pinned Python and native eval run agree on archive and bundle replay, reports, timeouts, and no-launch refusals.")


if __name__ == "__main__":
    check()
