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
from pathlib import Path

RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
BEGIN = "<!-- OAH:RULES:BEGIN v1 -->"
END = "<!-- OAH:RULES:END -->"
HINT = b"Run `oah rules sync` to update AGENTS.md and CLAUDE.md."


def invoke(argv, cwd, env):
    result = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, timeout=30, check=False)
    return result.returncode, result.stdout, result.stderr


def checked(argv, cwd, env):
    code, out, err = invoke(argv, cwd, env)
    assert code == 0, (argv, code, err)
    return out


def snapshot(root):
    return {
        path.relative_to(root).as_posix(): (path.read_bytes(), path.stat().st_mtime_ns)
        if path.is_file() else (None, None)
        for path in root.rglob("*")
    }


def replay(work: Path, native: Path):
    git = shutil.which("git")
    assert git is not None, "Git is required"
    checkout = Path(__file__).resolve().parents[3]
    home, source, outside, empty = (work / key for key in ("home", "source", "outside", "empty"))
    for path in (home, source, outside, empty):
        path.mkdir()
    git_path = Path(git).parent
    if os.name != "nt":
        git_path = work / "git only"
        git_path.mkdir()
        (git_path / "git").symlink_to(Path(git).resolve())
    env = {
        key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR", "TEMP", "TMP") if key in os.environ
    }
    env.update(
        HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"),
        XDG_CONFIG_HOME=str(home / "xdg"), GIT_CONFIG_GLOBAL=str(home / "gitconfig"),
        GIT_CONFIG_NOSYSTEM="1", GIT_CEILING_DIRECTORIES=str(work), GIT_TEMPLATE_DIR=str(empty),
        PATH=str(git_path), PATHEXT=".COM;.EXE;.BAT;.CMD", LC_ALL="C", COLUMNS="80", NO_COLOR="1",
        PYTHONUTF8="1", PYTHONIOENCODING="utf-8",
    )
    commit_tree = checked([git, "rev-parse", f"{RELEASE}:src/oah"], checkout, env)
    assert commit_tree.decode().strip() == SOURCE_TREE, commit_tree
    archive = checked([git, "archive", RELEASE, "src/oah"], checkout, env)
    with tarfile.open(fileobj=io.BytesIO(archive)) as release:
        release.extractall(source, filter="data")
    reference = [sys.executable, "-B", "-m", "oah"]
    reference_env = dict(env, PYTHONPATH=str(source / "src"))
    native_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(home / "missing-python.exe"))
    assert checked([*reference, "--version"], outside, reference_env).strip() == b"oah 1.7.14"
    with (checkout / "Cargo.toml").open("rb") as manifest:
        version = tomllib.load(manifest)["workspace"]["package"]["version"]
    expected_version = f"oah {version}".encode("ascii")
    actual_version = checked([native, "--version"], outside, env).strip()
    assert actual_version == expected_version, ("native --version", expected_version, actual_version)
    comparisons = 0

    def observe(label, prefix, args, cwd, expected_status, *, disposable=False, path=None):
        nonlocal comparisons
        before = snapshot(cwd.parent if disposable else cwd)
        source_vars = dict(reference_env, PATH=path) if path is not None else reference_env
        native_vars = dict(native_env, PATH=path) if path is not None else native_env
        expected = invoke([*reference, *prefix, *args], cwd, source_vars)
        after = snapshot(cwd.parent if disposable else cwd)
        assert before == after, (label, "reference wrote files")
        actual = invoke([native, *prefix, *args], cwd, native_vars)
        assert actual == expected and actual[0] == expected_status, (label, expected, actual)
        assert before == snapshot(cwd.parent if disposable else cwd), (label, "native wrote files")
        comparisons += 1
        return actual

    for args, status in (
        (["--help"], 0), (["-h"], 0), (["sync", "--help"], 0), (["check", "--he"], 0),
        ([], 2), (["wrong"], 2), (["--bogus", "check"], 2),
        (["check", "--lang", "fr"], 2), (["sync", "--lang"], 2),
        (["sync", "--lang", "--help"], 2), (["sync", "--lang="], 2),
        (["check", "--help=no"], 2), (["check", "--", "non-option"], 2),
        (["sync", "--l", "ko"], 69), (["check", "--lang=en", "--lang=ko"], 69),
        (["sync"], 69), (["check"], 69),
    ):
        observe(args, ["rules"], args, outside, status)
    for verb in ("check", "sync"):
        observe(f"missing Git {verb}", ["rules"], [verb], outside, 69, path=str(empty))
    for args in (["rules", "--help"], ["rules", "sync", "--help"], ["rules", "check", "--help"]):
        result = invoke([native, "help", *args[:-1]], outside, native_env)
        assert result == invoke([*reference, *args], outside, reference_env), args
        comparisons += 1

    repo = work / "project 한글"
    owner = b"# owner heading\r\nKeep this text\t \r\n"
    tail = "\r\nOwner tail with 한글, no final newline\t ".encode()
    claude = b"# Claude owner text\r\nKeep this text\t "
    local = "보존할 로컬 지침\r\n".encode()
    workflow = (
        f"{BEGIN}\r\n<!-- oah rules lang=ko; seed -->\r\n"
        f"## 팀 작업 흐름 (OAH 관리)\r\n{END}"
    ).encode()
    custom = (
        "[sections]\norder = ['plan', 'verify', 'build', 'docs']\n"
        "[sections.plan]\nskills = ['packet writer']\n"
        "[sections.verify]\nlabel = '검증 | review'\nindependent_of = ['build', 'docs']\n"
        "[stages]\nplan = 'codex'\nverify = 'gemini'\n"
        "[models]\nprofile = 99\n"
    ).encode()

    def reset(contents):
        if repo.exists():
            shutil.rmtree(repo)
        repo.mkdir()
        checked([git, "init", "-q"], repo, env)
        (repo / "nested").mkdir()
        for name, data in contents.items():
            path = repo / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        return repo / "nested"

    def verify_writes(label, contents, options, owner_suffix=b"", expected_row=None):
        nonlocal comparisons
        expected_runs = []
        for launcher, environ in ((reference, reference_env), ([native], native_env)):
            cwd = reset(contents)
            before = snapshot(repo)
            drift = invoke([*launcher, "rules", "check", *options], cwd, environ)
            assert drift[0] == 1 and HINT in drift[1] and not drift[2], (label, drift)
            assert snapshot(repo) == before, (label, "check wrote files")
            updated = invoke([*launcher, "rules", "sync", *options], cwd, environ)
            assert updated[0] == 0 and not updated[2], (label, updated)
            written = snapshot(repo)
            clean = invoke([*launcher, "--", "rules", "check"], cwd, environ)
            repeat = invoke([*launcher, "rules", "sync"], cwd, environ)
            assert clean[0] == repeat[0] == 0 and b"changed=nothing" in repeat[1], (label, clean, repeat)
            assert snapshot(repo) == written, (label, "clean check or repeat rewrote files")
            for name, data in contents.items():
                if name not in {"AGENTS.md", "CLAUDE.md"}:
                    assert written[name][0] == data, (label, name)
            agents = (repo / "AGENTS.md").read_bytes()
            assert agents.startswith(contents.get("AGENTS.md", b"").split(BEGIN.encode())[0])
            assert agents.endswith(owner_suffix)
            assert (repo / "CLAUDE.md").read_bytes().startswith(contents.get("CLAUDE.md", b""))
            if expected_row:
                assert expected_row in agents, (label, agents)
            delta = {name: value[0] for name, value in written.items() if before.get(name) != value}
            assert delta.keys() == {"AGENTS.md", "CLAUDE.md"}, (label, delta.keys())
            expected_runs.append((drift, updated, clean, repeat, delta))
        assert expected_runs[0] == expected_runs[1], (label, expected_runs)
        comparisons += 4

    verify_writes("English defaults", {}, [])
    verify_writes("Korean append", {
        "AGENTS.md": owner, "CLAUDE.md": claude, ".oah/rules.local.md": local,
        ".oah/config.toml": b"broken config ignored until a workflow block exists",
        "GEMINI.md": b"unmanaged Gemini bytes", ".cursor/rules/oah.mdc": b"unmanaged Cursor bytes",
    }, ["--lang=ko"])
    for lang in ("en", "ko"):
        verify_writes(f"{lang} custom workflow", {
            "AGENTS.md": owner + workflow + tail, "CLAUDE.md": claude,
            ".oah/rules.local.md": local, ".oah/config.toml": custom,
        }, ["--lang", lang], tail, "| 검증 \\| review | Gemini CLI |".encode())
    verify_writes("legacy assignments read without upgrading config", {
        "AGENTS.md": owner + workflow + tail,
        ".oah/config.toml": b"[stages]\ninitial = 'gemini'\ncorrection = 'claude'\n",
    }, ["--lang", "en"], tail, b"| Plan & Clarify | Gemini CLI |")

    for label, files in (
        ("missing end marker", {"AGENTS.md": f"{BEGIN}\n".encode()}),
        ("future marker", {"AGENTS.md": f"{BEGIN.replace('v1', 'v2')}\n{END}\n".encode()}),
        ("double import", {"CLAUDE.md": b"@AGENTS.md\r\n @AGENTS.md\n"}),
        ("invalid AGENTS encoding", {"AGENTS.md": b"# owner\xff\n"}),
        ("invalid CLAUDE encoding", {"CLAUDE.md": b"# owner\xe2\x82"}),
        ("invalid local encoding", {".oah/rules.local.md": b"\xff"}),
        ("reserved local marker", {".oah/rules.local.md": f"{BEGIN}\n".encode()}),
        ("block limit", {".oah/rules.local.md": b"a" * 6144}),
        ("project doc limit", {"AGENTS.md": b"a" * 32768}),
        ("malformed section", {"AGENTS.md": workflow, ".oah/config.toml": b"[sections]\norder = 42"}),
        ("malformed TOML", {"AGENTS.md": workflow, ".oah/config.toml": b"[sections\n"}),
    ):
        cwd = reset(files)
        observe(label, ["rules"], ["check"], cwd, 1, disposable=True)
        observe(label, ["rules"], ["sync", "--lang", "ko"], cwd, 1, disposable=True)

    assert not list(home.iterdir()), "A fixture command wrote to its home"
    print(f"v1.7.14 {RELEASE}: {comparisons} exact rules CLI comparisons ({sys.platform})")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Replay rules against v1.7.14 in disposable repositories")
    parser.add_argument("--native", required=True, type=Path)
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="oah-rules-") as name:
        replay(Path(name).resolve(), options.native.resolve(strict=True))
