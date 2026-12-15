import argparse
import difflib
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile


PIN = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"


def capture(argv, cwd, env):
    result = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, timeout=30)
    return result.returncode, result.stdout, result.stderr


def snapshot(root):
    return {
        path.relative_to(root): (path.stat().st_mtime_ns, hashlib.sha256(path.read_bytes()).digest())
        if path.is_file() else None
        for path in root.rglob("*")
    }


def write(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(value, encoding="utf-8", newline="\n")


def upstream(commit):
    return json.dumps({
        "name": "ponytail", "repository": "https://example.invalid/owner/ponytail",
        "subpath": "", "ref": "main", "commit": commit, "spdx": "MIT",
        "license_path": "LICENSE", "license_file": "LICENSE", "license_sha256": "0" * 64,
        "files": {"LICENSE": "1" * 40}, "fetched": "2026-01-01",
    })


def compare_cases(binary, git, root, source):
    fixture = root / "fixtures"
    fixture.mkdir()
    repo, home, empty_path, kit = (fixture / name for name in ("repo", "홈 test", "no-tools", "kit"))
    for folder in (repo, home, empty_path, kit):
        folder.mkdir()
    git_path = Path(git).parent
    if os.name != "nt":
        git_path = root / "git-only"
        git_path.mkdir()
        (git_path / "git").symlink_to(git)
    for name in ("python", "python3", "uv", "node", "gitleaks", "codex", "claude", "oah-project-tools"):
        assert shutil.which(name, path=str(git_path)) is None, name
    base_env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR", "PATHEXT") if key in os.environ}
    base_env.update(
        HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"),
        CODEX_HOME=str(home / "separate-codex"), CLAUDE_CONFIG_DIR=str(home / "separate-claude"),
        OAH_KIT_DIR=str(kit), PATH=str(git_path), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
        GIT_CEILING_DIRECTORIES=str(fixture), COLUMNS="80", PYTHON_COLORS="0", PYTHONUTF8="1",
        PYTHONIOENCODING="utf-8", NO_COLOR="1",
    )
    native_env = dict(base_env, OPEN_AGENT_HARNESS_PYTHON=str(fixture / "missing-python"))
    reference_env = dict(base_env, PYTHONPATH=str(source / "src"))
    reference = [sys.executable, "-S", "-B", "-m", "oah"]
    assert capture([*reference, "--version"], repo, reference_env)[1].strip() == b"oah 1.7.14"
    result = capture([git, "init", "-q", "--template="], repo, base_env)
    assert result[0] == 0, result
    outcomes = []

    def compare(label, *args, cwd=repo, code=0, env=None, argv=(binary,), native=None, oracle=None) -> list[dict[str, str]]:
        before = snapshot(fixture)
        left = capture([*reference, *args], cwd, reference_env | (env or {}) | (oracle or {}))
        assert snapshot(fixture) == before, f"{label} changed the oracle fixture"
        run_env = {key: value for key, value in (native_env | (env or {}) | (native or {})).items()
                   if value is not None}
        right = capture([*argv, *args], cwd, run_env)
        assert snapshot(fixture) == before, f"{label} changed the native fixture"
        if left != right:
            for stream, expected, actual in zip(("stdout", "stderr"), left[1:], right[1:]):
                sys.stderr.writelines(difflib.unified_diff(
                    expected.decode().splitlines(True), actual.decode().splitlines(True),
                    f"{label} pinned {stream}", f"{label} native {stream}",
                ))
        assert left == right and right[0] == code, (label, left[0], right[0], code)
        outcomes.append(label)
        return json.loads(right[1])["skills"] if "--json" in args and code == 0 else []

    compare("group help without any tools", "skills", "--help", cwd=home, env={"PATH": str(empty_path)})
    compare("list help without any tools", "skills", "list", "-h", cwd=home, env={"PATH": str(empty_path)})
    for tail in [("--unknown",), ("--json=yes",), ("--", "--json")]:
        compare(f"bad list arguments {tail}", "skills", "list", *tail, code=2)
    compare("outside Git", "skills", "list", "--json", cwd=home, code=69)
    compare("missing Git", "skills", "list", "--json", code=69, env={"PATH": str(empty_path)})
    assert capture([binary, "help", "skills"], home, native_env) == capture(
        [*reference, "skills", "--help"], home, reference_env)
    assert capture([binary, "help", "skills", "list"], home, native_env) == capture(
        [*reference, "skills", "list", "--help"], home, reference_env)

    empty = compare("missing explicit kit, empty JSON", "skills", "list", "--json")
    compare("missing explicit kit, empty text", "skills", "list")
    assert {row["status"] for row in empty} == {"bundled", "linked", "mcp template (pinned)"}
    assert all(row["location"] == "(fetched from upstream on install)" for row in empty if row["status"] == "bundled")
    assert any(row["status"] == "linked" and " && " in row["location"] for row in empty)
    assert any(row["status"] == "mcp template (pinned)" and "@" in row["version"] for row in empty)
    compare("empty kit without a Python override", "skills", "list", "--json",
            native={"OPEN_AGENT_HARNESS_PYTHON": None})

    write(kit / "skills/ponytail/UPSTREAM.json", upstream("a" * 40))
    cache = repo / ".git/oah/toolkit/cache"
    write(cache / "ponytail/UPSTREAM.json", upstream("b" * 40))
    write(cache / "computer-use/UPSTREAM.json", "[]")
    write(kit / "skills/orca-cli/UPSTREAM.json", "{oops}")
    write(kit / "skills/orchestration/UPSTREAM.json", "{}")
    write(cache / "unknown/UPSTREAM.json", upstream("c" * 40))
    config = repo / ".oah/config.toml"
    write(config, "malformed config deliberately unused")
    good = ("---\nname: tidy\ndescription: >-\n  문서 정리\n  두 번째 줄\nmetadata:\n"
            "  version: '1.02'\nlicense: 검토 Ω # comment\n---\n")
    write(repo / ".claude/skills/z-local/SKILL.md", good)
    write(repo / ".claude/skills/정리/SKILL.md", good)
    marked = repo / ".agents/skills/a-managed"
    write(marked / "SKILL.md", good)
    write(marked / ".oah-skill.json", json.dumps({
        "kit": "open-agent-harness", "commit": "ü" * 40, "repository": "https://example.invalid/문서",
        "spdx": "MIT",
    }, ensure_ascii=False))
    write(home / ".claude/skills/global/SKILL.md", good)
    write(home / ".claude/skills/UPSTREAM.json", json.dumps({"commit": "d" * 40, "spdx": "BSD-3-Clause"}))
    write(home / ".agents/skills/a-plain/SKILL.md", "# No header\n")
    write(home / ".agents/skills/b-duplicate/SKILL.md", "---\nname: tidy\nname: second\n---\n")
    write(home / ".agents/skills/c-bad-marker/SKILL.md", good)
    write(home / ".agents/skills/c-bad-marker/.oah-skill.json", "{oops}")
    write(home / ".agents/skills/d-name/SKILL.md", "---\nname: '이름'\ndescription: true\n---\n")
    write(home / ".agents/skills/e-numeric/SKILL.md", "---\nname: tidy\ndescription: ok\nversion: 1.0\n---\n")
    for outside in [repo / ".claude/skills/.hidden", home / ".codex/skills/ignored", home / "separate-claude/skills/ignored"]:
        write(outside / "SKILL.md", good)
    rows = compare("bundled, cache, duplicates, malformed, Unicode JSON", "skills", "list", "--json")
    compare("bundled, cache, duplicates, malformed, Unicode text", "skills", "list")
    assert [row["version"] for row in rows if row["name"] == "ponytail"] == ["a" * 12, "b" * 12]
    assert sum("unreadable" in row["status"] for row in rows) == 4
    assert sum("unreadable:" in row["location"] for row in rows) == 3
    assert [row["version"] for row in rows if row["name"] == "tidy"] == ["1.02", "1.02", "ü" * 12, "d" * 12, "1.0"]
    for key in ("OAH_STATE_DIR", "OAH_KIT_DIR"):
        compare(f"relative {key}", "skills", "list", "--json",
                env={key: ".git/oah" if key == "OAH_STATE_DIR" else "../kit"})

    staged = root / "release"
    staged_bin = staged / "bin" / binary.name
    staged_bin.parent.mkdir(parents=True)
    shutil.copy2(binary, staged_bin)
    write(staged / "skills/ponytail/UPSTREAM.json", upstream("e" * 40))
    package = compare("release bin/ with shipped skills/", "skills", "list", "--json",
                      argv=(staged_bin,), native={"OAH_KIT_DIR": ""}, oracle={"OAH_KIT_DIR": str(staged)})
    assert next(row for row in package if row["name"] == "ponytail")["version"] == "e" * 12
    overridden = compare("missing explicit kit suppresses packaged kit", "skills", "list", "--json",
                         argv=(staged_bin,), env={"OAH_KIT_DIR": str(fixture / "absent")})
    assert next(row for row in overridden if row["name"] == "ponytail")["location"] == "(fetched from upstream on install)"
    print(f"PASS {len(outcomes)} pinned skills list/help comparisons plus two native help aliases")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    workspace = Path(__file__).resolve().parents[3]
    git = shutil.which("git")
    assert git is not None
    tree = subprocess.check_output([git, "rev-parse", f"{PIN}:src/oah"], cwd=workspace).decode().strip()
    assert tree == SOURCE_TREE
    with tempfile.TemporaryDirectory(prefix="skills-list-", dir=binary.parent) as temp:
        root = Path(temp).resolve()
        source = root / "source"
        archive = subprocess.check_output([git, "archive", PIN, "src/oah"], cwd=workspace)
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            for member in tar:
                if member.isfile():
                    path = source / member.name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    stream = tar.extractfile(member)
                    assert stream is not None
                    path.write_bytes(stream.read())
        compare_cases(binary, git, root, source)


if __name__ == "__main__":
    main()
