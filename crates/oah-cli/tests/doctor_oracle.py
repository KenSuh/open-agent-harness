import argparse
import io
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import tarfile
import tempfile

RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
RELEASE_TREE = "89878691b8ad537a55aadfacd137c7436c783d9e"
ROOT = Path(__file__).resolve().parents[3]
SOURCE = "import runpy,sys; sys.path.insert(0, sys.argv.pop(1)); runpy.run_module('oah', run_name='__main__')"
SENTINEL = "private-sign-in-fixture"
STAMP = "2026-01-02T14:03:00Z"
MODEL_UNAVAILABLE = "native model selection is unavailable"


def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(data, encoding="utf-8")


def record(path, data):
    write(path, json.dumps(data) + "\n")


def shell_stub(path, commands):
    write(path, "#!/bin/sh\n" + commands)
    path.chmod(0o755)


def snapshot(root):
    evidence = {}
    for path in sorted(root.rglob("*")):
        metadata = path.lstat()
        content = os.readlink(path) if path.is_symlink() else path.read_bytes() if path.is_file() else None
        evidence[path.relative_to(root)] = (metadata.st_mode, metadata.st_mtime_ns, content)
    return evidence


def invoke(argv, cwd, env):
    run = subprocess.run(argv, env=env, cwd=cwd, capture_output=True, timeout=30, encoding="utf-8")
    assert not run.stderr, (argv, run.stderr)
    assert SENTINEL not in run.stdout, argv
    return run.returncode, run.stdout


def text_parts(stdout):
    lines = stdout.splitlines()
    title = next(i for i, line in enumerate(lines) if line.startswith("oah doctor ("))
    end = next(i for i in range(title + 1, len(lines)) if not lines[i])
    rows = [re.split(r" {2,}", line.lstrip(), maxsplit=3) for line in lines[title + 1:end]]
    return lines[:title + 1], [row for row in rows if row[0] != "python"], lines[end:]


def without_block(lines, heading):
    start = next(i for i, line in enumerate(lines) if line.startswith(heading))
    assert lines[start - 1] == ""
    end = lines.index("", start + 1)
    return lines[:start - 1] + lines[end:]


class Fixture:
    def __init__(self, root, git, source, native):
        self.root = root
        self.native = native
        self.source = [sys.executable, "-I", "-S", "-B", "-c", SOURCE, str(source)]
        self.bin = root / "bin"
        self.home = root / "home"
        self.cwd = root / "work"
        self.state = self.cwd / ".git/oah"
        self.home.mkdir(parents=True)
        self.cwd.mkdir()
        self.bin.mkdir()
        self.env = dict(PATH=str(self.bin), HOME=str(self.home), OAH_HOME=str(self.home / "Desktop CLI"),
                        GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1", GIT_CEILING_DIRECTORIES=str(root),
                        LC_ALL="C", OPEN_AGENT_HARNESS_PYTHON=str(root / "invalid-source-python"))
        self.git = git

    def tools(self, *, node=False, signed_out=False):
        shell_stub(self.bin / "git", "if [ \"$*\" = --version ]; then echo 'git version 2.42.0'; exit 0; fi\n"
                   f"exec {shlex.quote(str(self.git))} \"$@\"\n")
        shell_stub(self.bin / "claude", "case \"$*\" in\n"
                   "  --version) echo '2.1.318 (Claude Code)' ;;\n"
                   f"  'auth status') echo '{{\"loggedIn\": true, \"account\": \"{SENTINEL}\"}}' ;;\n"
                   "  *) exit 77 ;;\nesac\n")
        shell_stub(self.bin / "codex", "case \"$*\" in\n"
                   "  --version) echo 'codex-cli 0.163.0' ;;\n"
                   f"  'login status') echo '{SENTINEL}'; exit {int(signed_out)} ;;\n"
                   "  *) exit 77 ;;\nesac\n")
        if node:
            shell_stub(self.bin / "node", "[ \"$*\" = --version ] || exit 77\necho v24.6.0\n")

    def project(self, config):
        subprocess.run([self.git, "init", "-q", "-b", "main", self.cwd], env=self.env, check=True)
        write(self.cwd / ".oah/config.toml", config)

    def compare(self, name, exit_code, *, cwd=None, native=None, model_gap=False, tier_file_gap=False):
        cwd = self.cwd if cwd is None else cwd
        native = self.native if native is None else native
        before = snapshot(self.root)
        source_code, source_json = invoke([*self.source, "doctor", "--json"], cwd, self.env)
        native_code, native_json = invoke([native, "doctor", "--json"], cwd, self.env)
        release, actual = json.loads(source_json), json.loads(native_json)
        assert [row["name"] for row in release["tools"]].count("python") == 1
        release["tools"] = [row for row in release["tools"] if row["name"] != "python"]
        assert len(actual["tools"]) == 13, actual
        assert actual["ok"] is (exit_code == 0), (name, actual["tools"])
        if model_gap:
            assert release["model_choices"] and not actual["model_choices"]
            assert "model_notices_error" not in release
            assert actual.pop("model_notices_error") == MODEL_UNAVAILABLE
            release["model_choices"] = []
        if tier_file_gap:
            assert [row["code"] for row in release.pop("agent_notices")] == [
                "OAH_AGENT_FILE_STALE", "OAH_AGENT_FILE_EDITED",
            ]
            assert actual.pop("agent_notices_error") == MODEL_UNAVAILABLE
        assert actual == release, (name, release, actual)
        source_text_code, source_text = invoke([*self.source, "doctor"], cwd, self.env)
        native_text_code, native_text = invoke([native, "doctor"], cwd, self.env)
        assert source_code == native_code == source_text_code == native_text_code == exit_code, name
        source_parts, native_parts = text_parts(source_text), text_parts(native_text)
        assert source_parts[:2] == native_parts[:2], (name, source_text, native_text)
        source_tail, native_tail = source_parts[2], native_parts[2]
        if model_gap:
            source_tail = without_block(source_tail, "Model choice (")
            native_tail.remove(f"Model choices were not computed ({MODEL_UNAVAILABLE}).")
        if tier_file_gap:
            assert f"The subagent files could not be checked ({MODEL_UNAVAILABLE})" in native_text
            source_tail = without_block(source_tail, "Subagent files (")
            native_tail = without_block(native_tail, "Subagent files (")
        assert source_tail == native_tail, (name, source_text, native_text)
        assert snapshot(self.root) == before, name
        print(f"{name}: exit {exit_code}, JSON and text checked against {RELEASE[:8]}, no file changes")
        return actual, native_text


def run(root, git, source, native):
    def fixture(name):
        return Fixture(root / name, git, source, native)

    empty = fixture("empty")
    empty.compare("empty PATH, no project", 1)

    success = fixture("healthy")
    success.tools()
    scratch = success.home / ("Library/Caches/oah/scratch" if sys.platform == "darwin" else ".cache/oah/scratch")
    write(scratch / "stopped" / "entry", "1234")
    write(success.root / "outside", "does not count toward scratch bytes")
    (scratch / "outside-link").symlink_to(success.root / "outside")
    report, _ = success.compare("required tools only and read-only scratch count", 0)
    assert (report["scratch"]["count"], report["scratch"]["bytes"]) == (2, 4)

    login = fixture("signed-out")
    login.tools(signed_out=True)
    report, _ = login.compare("Codex signed out", 1)
    assert next(row for row in report["tools"] if row["name"] == "codex")["status"] == "not-signed-in"

    gates = fixture("gates")
    gates.tools()
    gates.project("[gates]\nenabled = true\n")
    nested = gates.cwd / "nested"
    write(nested / ".oah/config.toml", "[gates]\nenabled = false\n")
    report, text = gates.compare("git root takes precedence, gates require Node", 1, cwd=nested)
    node = next(row for row in report["tools"] if row["name"] == "node")
    assert node["requirement"] == "required" and node["status"] == "missing"
    assert "DOCTOR_MISSING required=1" in text

    marker = fixture("marker")
    write(marker.cwd / ".oah/tasks/example/GATES.md", "# Fixture only\n")
    marker.compare("project marker and ledger without Git on PATH", 1)

    configured = fixture("configured")
    configured.tools(node=True)
    configured.project("[gates]\nenabled = false\n[rerank]\nenabled = true\n"
                       '[updates]\nafter_finish = false\n[engines.codex]\ncommand = ["./reviewer-fixture"]\n')
    shell_stub(configured.cwd / "reviewer-fixture", "echo should-not-run > reviewer-ran\nexit 77\n")
    write(configured.cwd / ".oah/tasks/example/GATES.md", "# Fixture only\n")
    write(configured.cwd / ".agents/skills/unlazy/scripts/gate-check.mjs", "// report presence only\n")
    record(configured.cwd / ".agents/skills/unlazy/package.json", {"version": "1.2.3"})
    record(configured.state / "toolkit/updates.jsonl", dict(kind="mcp", status="notice", item="context7",
                                                           new_version="5.0.0", ts=STAMP))
    update_state = configured.home / ".oah/updates/state.json"
    update_record = dict(
        version=1, last_started=STAMP, trigger="manual", last_finished=None, outcome=None, models_refresh=[],
        components={"codex": dict(status="unverified", before="1.0.0", after=None, settled_version=None,
                                  checked_at=STAMP, next_step="Check the saved result")},
    )
    record(update_state, update_record)
    report, text = configured.compare("ledger, unlazy, MCP, update record, reviewer pin and Jev", 0)
    assert next(row for row in report["tools"] if row["name"] == "node")["requirement"] == "required"
    assert report["mcp_notices"][0]["item"] == "context7"
    assert report["update_notices"][0]["code"] == "OAH_UPDATE_UNSETTLED"
    assert "Jev breaker (read from its file; no request): closed" in text
    assert "codex entry: " + str(configured.cwd / "reviewer-fixture") in text
    del update_record["last_finished"]
    record(update_state, update_record)
    report, _ = configured.compare("update record with a missing nullable field", 0)
    assert report["update_notices"][0]["code"] == "OAH_UPDATE_STATE_UNAVAILABLE"

    bridge = fixture("bridge")
    bridge.tools()
    shell_stub(bridge.bin / "oah", "exit 77\n")
    desktop = Path(bridge.env["OAH_HOME"]) / "bin/oah"
    desktop.parent.mkdir(parents=True)
    shutil.copy2(native, desktop)
    report, _ = bridge.compare("Desktop executable retains the Bridge PATH warning", 0, native=desktop)
    assert report["bridge"]["native_cli"] == str(desktop) and "warning" in report["bridge"]

    stored = fixture("stored-model")
    stored.tools()
    stored.project('[engines.codex.tier_pools]\nlow = ["codex-current"]\n')
    record(stored.state / "models/catalog.json", {"codex": dict(
        cli_version="fixture", source="fixture", checked_at=STAMP,
        models=[dict(name="codex-extra", listed=True, efforts=["low"], default=True)],
    )})
    report, _ = stored.compare("stored unpooled model and explicit model-choice difference", 0, model_gap=True)
    assert report["model_notices"][0]["model"] == "codex-extra"

    tier_files = fixture("tier-files")
    tier_files.tools()
    tier_files.project('[engines.claude.tiers.low]\nmodel = "claude-new"\n')
    render = ("import sys; sys.path.insert(0, sys.argv[1]); from oah.init import agent_text; "
              "sys.stdout.buffer.write(agent_text('low', 'claude-old', 'low'))")
    code, previous = invoke([sys.executable, "-I", "-S", "-B", "-c", render, str(source)],
                            tier_files.cwd, tier_files.env)
    assert code == 0
    write(tier_files.cwd / ".claude/agents/oah-low.md", previous)
    write(tier_files.cwd / ".claude/agents/oah-medium.md", "Manually edited fixture\n")
    tier_files.compare("generated tier files and explicit comparison difference", 0, tier_file_gap=True)


def main():
    parser = argparse.ArgumentParser(description="Compare the native Doctor with the 1.7.14 source in POSIX fixtures.")
    parser.add_argument("--native", type=Path, default=ROOT / "target/debug/oah")
    args = parser.parse_args()
    if os.name != "posix":
        parser.error("this oracle uses POSIX stubs")
    git_path = shutil.which("git")
    if git_path is None:
        parser.error("Git is required for project fixtures")
    git = Path(git_path).resolve()
    actual_tree = subprocess.check_output([git, "rev-parse", f"{RELEASE}^{{tree}}"], cwd=ROOT, text=True).strip()
    assert actual_tree == RELEASE_TREE, actual_tree
    archive = subprocess.check_output([git, "archive", RELEASE, "src/oah"], cwd=ROOT)
    with tempfile.TemporaryDirectory(prefix="oah-doctor-oracle-") as temporary:
        root = Path(temporary).resolve()
        assert not any((p / ".git").exists() or (p / ".oah").is_dir() for p in root.parents)
        with tarfile.open(fileobj=io.BytesIO(archive)) as source:
            source.extractall(root / "source", filter="data")
        run(root, git, root / "source/src", args.native.resolve(strict=True))


if __name__ == "__main__":
    main()
