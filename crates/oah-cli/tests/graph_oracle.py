from __future__ import annotations

import argparse
import io
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import Final

RELEASE: Final = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE: Final = "0e531d129f81cfdb063115d017f23a641cbbd966"
TIMEOUT_ENTRY: Final = "cmd::graph::graph_with_test_deadline"
WINDOWS: Final = os.name == "nt"
EXE: Final = ".exe" if WINDOWS else ""


def run(argv: Sequence[str | Path], cwd: Path, env: Mapping[str, str]) -> tuple[int, bytes, bytes]:
    result = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, timeout=25, check=False)
    return result.returncode, result.stdout, result.stderr


def checked(argv: Sequence[str | Path], cwd: Path, env: Mapping[str, str]) -> bytes:
    code, out, err = run(argv, cwd, env)
    assert code == 0, (argv, code, err)
    return out


def console(text: str) -> bytes:
    return (text.replace("\n", "\r\n") if WINDOWS else text).encode()


def expected_process(root: Path, argv: Sequence[str]) -> tuple[bytes, bytes]:
    out = console("\0".join([str(root), *argv, "\noutput: ☃ �\r\n"]))
    return out, console("diagnostic: 노드 �\n")


def replay(folder: Path, source_repo: Path, native: Path, timeout_native: Path) -> None:
    git = shutil.which(f"git{EXE}")
    rustc = shutil.which(f"rustc{EXE}")
    assert git and rustc, "Git and the installed Rust compiler are required"
    inherited = dict(os.environ)
    assert checked([git, "rev-parse", f"{RELEASE}:src/oah"], source_repo, inherited).decode().strip() == SOURCE_TREE
    archive = checked([git, "archive", RELEASE, "src/oah"], source_repo, inherited)
    source = folder / "release"
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(source, filter="data")

    home = folder / "home"
    tools = folder / "fixture tools"
    repo = folder / "repo 한글"
    nested = repo / "child folder"
    outside = folder / "outside"
    empty = folder / "empty path"
    for path in (home, tools, nested, outside, empty):
        path.mkdir(parents=True)
    git_path = Path(git).parent
    if not WINDOWS:
        git_path = folder / "git only"
        git_path.mkdir()
        (git_path / "git").symlink_to(Path(git).resolve())
    assert not any("graphify" in path.name.lower() for path in git_path.iterdir()), git_path

    env = {key: inherited[key] for key in ("SYSTEMROOT", "WINDIR", "TEMP", "TMP") if key in inherited}
    env.update(
        HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"),
        GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, LC_ALL="C",
        PYTHONUTF8="1", PYTHONIOENCODING="utf-8", COLUMNS="80",
        PATH=os.pathsep.join(map(str, (tools, git_path))), PATHEXT=".COM;.EXE;.BAT;.CMD",
    )
    fixture = tools / f"graphify{EXE}"
    compiled_fixture = folder / fixture.name
    fixture_source = Path(__file__).resolve().parent / "fixtures" / "graphify.rs"
    checked([rustc, "--edition=2024", "-C", "debuginfo=0", fixture_source, "-o", compiled_fixture], folder, inherited)
    shutil.copy2(compiled_fixture, fixture)
    checked([git, "init", "-q"], repo, env)
    checked(
        [git, "-c", "user.name=Graph fixture", "-c", "user.email=graph@example.invalid",
         "commit", "-qm", "start", "--allow-empty"], repo, env,
    )
    worktree = folder / "linked 한글"
    checked([git, "worktree", "add", "-q", "--detach", worktree], repo, env)
    (worktree / "deep").mkdir()

    ref_env = dict(env, PYTHONPATH=str(source / "src"))
    native_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(home / f"missing-python{EXE}"))
    reference = [sys.executable, "-B", "-m", "oah"]
    assert checked([*reference, "--version"], outside, ref_env).strip() == b"oah 1.7.14"
    with (source_repo / "Cargo.toml").open("rb") as manifest:
        version = tomllib.load(manifest)["workspace"]["package"]["version"]
    expected_version = f"oah {version}".encode("ascii")
    actual_version = checked([native, "--version"], outside, env).strip()
    assert actual_version == expected_version, ("native --version", expected_version, actual_version)
    fallback = run([native, "oah-unknown-oracle-command"], outside, native_env)
    assert fallback[0] == 69 and fallback[2].startswith(b"OAH_SOURCE_PYTHON_INVALID:"), fallback

    cases: list[str] = []

    def compare(
        name: str,
        args: Sequence[str],
        code: int,
        *,
        cwd: Path = nested,
        path: str = env["PATH"],
        prefix: Sequence[str] = ("graph",),
    ) -> tuple[int, bytes, bytes]:
        expected = run([*reference, *prefix, *args], cwd, dict(ref_env, PATH=path))
        actual = run([native, *prefix, *args], cwd, dict(native_env, PATH=path))
        assert expected == actual and actual[0] == code, (name, expected, actual)
        cases.append(name)
        return actual

    for label, args, code in (
        ("graph help", ["--help"], 0),
        ("abbreviated graph help", ["--he"], 0),
        ("report help", ["report", "-h"], 0),
        ("missing action", [], 2),
        ("unknown action", ["bogus"], 2),
        ("unknown option before action", ["--bogus", "query", "x"], 2),
        ("help value", ["--help=no"], 2),
        ("report option", ["report", "--lines", "4"], 2),
        ("report separator", ["report", "--"], 2),
        ("report extra argument", ["report", "unexpected"], 2),
    ):
        compare(label, args, code, cwd=outside, path=str(empty))

    for args, argv, code in (
        (["update"], ["update", "."], 0),
        (["update", "--no-cluster", "src with spaces"], ["update", "--no-cluster", "src with spaces"], 0),
        (["update", "--"], ["update", "--"], 0),
        (["update", "--help"], ["update", "--help"], 0),
        (["query", "--budget=50", "한글 & \"질문\"", "--", "-값", "", "a\\\"b", "c\\"],
         ["query", "--budget=50", "한글 & \"질문\"", "--", "-값", "", "a\\\"b", "c\\"], 0),
        (["query", "error"], ["query", "error"], 17),
        (["path", "노드 A", "B", "--format=json"], ["path", "노드 A", "B", "--format=json"], 0),
        (["explain", "-h", "X"], ["explain", "-h", "X"], 0),
        (["--", "query", "--"], ["query", "--"], 0),
        (["path"], ["path"], 0),
    ):
        _, out, err = compare(f"child {args!r}", args, code)
        assert (out, err) == expected_process(repo, argv), (args, out, err)
    assert compare("linked worktree", ["update"], 0, cwd=worktree / "deep")[1:] == expected_process(
        worktree, ["update", "."],
    )
    assert compare("root separator", ["update"], 0, prefix=("--", "graph"))[1:] == expected_process(
        repo, ["update", "."],
    )
    compare("outside Git", ["update"], 69, cwd=outside)
    compare("Git unavailable", ["update"], 69, path=str(empty))
    for action in ("update", "query", "path", "explain", "report"):
        compare(f"graphify absent for {action}", [action], 69, path=str(git_path))
    compare("report absent with graphify present", ["report"], 1)
    report = repo / "graphify-out" / "GRAPH_REPORT.md"
    report.parent.mkdir()
    report.write_bytes(b"# \xed\x95\x9c\xea\xb8\x80\r\ninvalid \xff\nno final newline")
    for path in (env["PATH"], str(git_path)):
        assert compare("report with fixture" if path == env["PATH"] else "report without fixture",
                       ["report"], 0, path=path)[1:] == (console("# 한글\r\ninvalid �\nno final newline"), b"")
    report.unlink()
    report.mkdir()
    assert_io_error(
        run([*reference, "graph", "report"], nested, ref_env),
        run([native, "graph", "report"], nested, native_env),
        b"OAH_GRAPH_NO_REPORT:",
    )

    shim = tools / "graphify.cmd"
    if WINDOWS:
        compare("Windows full exit status", ["query", "large-exit"], 301)
        com = tools / "gRaPhIfY.CoM"
        fixture.rename(com)
        fixture.write_bytes(b"not a PE executable")
        compare("mixed-case COM executable takes precedence via PATHEXT", ["update"], 0)
        com.unlink()
        fixture.unlink()
        shim.write_bytes(b"@exit /b 99\r\n")
        compare("unsupported batch launcher", ["update"], 69)
        compare("unsupported batch launcher for missing report", ["report"], 69, cwd=worktree)
        package = tools / "node_modules" / "fake package"
        package.mkdir(parents=True)
        (package / "package.json").write_text('{"bin":{"graphify":"runner.js"}}', encoding="utf-8")
        script = package / "runner.js"
        script.touch()
        compare("npm shim without node", ["explain", "A"], 69)
        shutil.copy2(compiled_fixture, tools / "node.exe")
        result = compare("npm shim uses node argv", ["explain", "A"], 0)
        assert result[1:] == expected_process(repo, [str(script), "explain", "A"])
    else:
        fixture.chmod(0o644)
        compare("nonexecutable graphify", ["update"], 69)
        fixture.write_bytes(b"#!/nonexistent/synthetic-interpreter\n")
        fixture.chmod(0o755)
        assert_io_error(
            run([*reference, "graph", "query"], nested, ref_env),
            run([native, "graph", "query"], nested, native_env),
            b"OAH_GRAPH_EXEC:",
        )

    if WINDOWS:
        shim.unlink()
        (tools / "node.exe").rename(fixture)
    else:
        shutil.copy2(compiled_fixture, fixture)
    timeout_oracle(reference, timeout_native, nested, ref_env, native_env, repo)
    print(f"v1.7.14 {RELEASE}: {len(cases)} exact graph CLI comparisons, plus timeout and I/O error checks")


def assert_io_error(
    expected: tuple[int, bytes, bytes], actual: tuple[int, bytes, bytes], diagnostic: bytes,
) -> None:
    assert expected[:2] == actual[:2] == (1, b""), (expected, actual)
    assert expected[2].startswith(b"Traceback") and actual[2].startswith(diagnostic), (expected, actual)


def timeout_oracle(
    reference: list[str], native: Path, cwd: Path, ref_env: Mapping[str, str],
    native_env: Mapping[str, str], repo: Path,
) -> None:
    expected = run([
        *reference[:2], "-c",
        "from oah import graph, cli; graph.TIMEOUTS['query'] = 1; raise SystemExit(cli.main())",
        "graph", "query", "timeout",
    ], cwd, ref_env)
    code, out, err = run(
        [native, "--exact", TIMEOUT_ENTRY, "--nocapture", "--format", "terse"],
        cwd, dict(native_env, OAH_GRAPH_ORACLE_TIMEOUT="1"),
    )
    stdout, stderr = expected_process(repo, ["query", "timeout"])
    assert expected[0:2] == (69, stdout) and expected[2].startswith(stderr + b"OAH_GRAPH_TIMEOUT:"), expected
    assert code == 69 and out.endswith(stdout) and err == expected[2], (expected, code, out, err)


def main() -> None:
    parser = argparse.ArgumentParser(description="Compare native graph commands with pinned Python v1.7.14")
    parser.add_argument("--native", type=Path, required=True)
    parser.add_argument("--timeout-native", type=Path, required=True)
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="oah-graph-") as temp:
        replay(Path(temp).resolve(), Path(__file__).resolve().parents[3],
               options.native.resolve(strict=True), options.timeout_native.resolve(strict=True))


if __name__ == "__main__":
    main()
