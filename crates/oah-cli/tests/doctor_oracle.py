import argparse
import io
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile

from doctor_selection_cases import STAMP, record, selection_cases, write

RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
RELEASE_TREE = "89878691b8ad537a55aadfacd137c7436c783d9e"
ROOT = Path(__file__).resolve().parents[3]
SOURCE = "import runpy,sys; sys.path.insert(0, sys.argv.pop(1)); runpy.run_module('oah', run_name='__main__')"
SENTINEL = "private-sign-in-fixture"
WINDOWS = os.name == "nt"
EXE = ".exe" if WINDOWS else ""
SCENARIOS = 33
PYTHON = [sys.executable, "-I", "-S", "-B", "-X", "utf8"]


def snapshot(root):
    evidence = {}
    for path in sorted(root.rglob("*")):
        metadata = path.lstat()
        junction = WINDOWS and metadata.st_reparse_tag == stat.IO_REPARSE_TAG_MOUNT_POINT
        if stat.S_ISLNK(metadata.st_mode) or junction:
            content = os.readlink(path)
        else:
            content = path.read_bytes() if path.is_file() else None
        evidence[path.relative_to(root)] = (metadata.st_mode, metadata.st_mtime_ns, content)
    return evidence


def invoke(argv, cwd, env):
    run = subprocess.run(argv, env=env, cwd=cwd, capture_output=True, timeout=30)
    assert not run.stderr, (argv, run.stderr)
    assert SENTINEL.encode("utf-8") not in run.stdout, argv
    return run.returncode, run.stdout


def invoke_doctor(argv, cwd, env):
    status, stdout = invoke(argv, cwd, env)
    ending = b"\r\n" if WINDOWS else b"\n"
    content = stdout.replace(ending, b"")
    assert stdout.endswith(ending) and b"\r" not in content and b"\n" not in content, (
        f"Expected {ending!r} throughout Doctor stdout, including its final newline", cwd, argv)
    return status, stdout.decode("utf-8").replace("\r\n", "\n")


def text_parts(stdout):
    lines = stdout.splitlines()
    title = next(i for i, line in enumerate(lines) if line.startswith("oah doctor ("))
    end = next(i for i in range(title + 1, len(lines)) if not lines[i])
    rows = [re.split(r" {2,}", line.lstrip(), maxsplit=3) for line in lines[title + 1:end]]
    return lines[:title + 1], [row for row in rows if row[0] != "python"], lines[end:]


class Fixture:
    def __init__(self, root, git, source, native, fixture_bin, checked_cases):
        self.root = root
        self.native = native
        self.source = source
        self.fixture_bin = fixture_bin
        self.checked_cases = checked_cases
        self.bin = root / "fixture bin"
        self.home = root / "home"
        self.cwd = root / "work"
        self.state = self.cwd / ".git/oah"
        self.local = self.home / "AppData/Local"
        if WINDOWS:
            self.scratch = self.local / "oah/scratch"
        elif sys.platform == "darwin":
            self.scratch = self.home / "Library/Caches/oah/scratch"
        else:
            self.scratch = self.home / ".cache/oah/scratch"
        self.home.mkdir(parents=True)
        self.cwd.mkdir()
        self.bin.mkdir()
        self.env = dict(PATH=str(self.bin), HOME=str(self.home), OAH_HOME=str(self.home / "Desktop CLI"),
                        XDG_CONFIG_HOME=str(self.home / "xdg"), TMPDIR=str(self.home),
                        GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1", GIT_CEILING_DIRECTORIES=str(root),
                        GIT_ALLOW_PROTOCOL="", GIT_TERMINAL_PROMPT="0", LC_ALL="C",
                        OPEN_AGENT_HARNESS_PYTHON=str(root / f"invalid-source-python{EXE}"),
                        FIXTURE_GIT=str(git), FIXTURE_SENTINEL=SENTINEL,
                        FIXTURE_REVIEWER_MARKER=str(self.cwd / "reviewer-ran"))
        if WINDOWS:
            self.env.update({name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR") if name in os.environ})
            self.env.update(USERPROFILE=str(self.home), APPDATA=str(self.home / "AppData/Roaming"),
                            LOCALAPPDATA=str(self.local), TEMP=str(self.home), TMP=str(self.home),
                            PATHEXT=EXE, NoDefaultCurrentDirectoryInExePath="1")
        self.git = git

    def pinned_python(self, code):
        run = "import sys; sys.path.insert(0, sys.argv[1]); " + code
        status, stdout = invoke([*PYTHON, "-c", run, str(self.source)], self.cwd, self.env)
        assert status == 0
        return stdout.decode("utf-8").replace("\r\n", "\n").replace("\r", "\n")

    def tools(self, *, node=False, signed_out=False):
        for name in ("git", "claude", "codex"):
            shutil.copy2(self.fixture_bin, self.bin / f"{name}{EXE}")
        if node:
            shutil.copy2(self.fixture_bin, self.bin / f"node{EXE}")
        if signed_out:
            self.env["FIXTURE_CODEX_SIGNED_OUT"] = "1"

    def project(self, config):
        subprocess.run([self.git, "init", "-q", "--template=", "-b", "main"],
                       cwd=self.cwd, env=self.env, check=True, timeout=30)
        write(self.cwd / ".oah/config.toml", config)

    def compare(self, name, exit_code, *, cwd=None, native=None):
        cwd = self.cwd if cwd is None else cwd
        native = self.native if native is None else native
        before = snapshot(self.root)
        source_argv = [*PYTHON, "-c", SOURCE, str(self.source), "doctor"]
        source_code, source_json = invoke_doctor([*source_argv, "--json"], cwd, self.env)
        native_code, native_json = invoke_doctor([native, "doctor", "--json"], cwd, self.env)
        source_text_code, source_text = invoke_doctor(source_argv, cwd, self.env)
        native_text_code, native_text = invoke_doctor([native, "doctor"], cwd, self.env)
        release, actual = json.loads(source_json), json.loads(native_json)
        assert [row["name"] for row in release["tools"]].count("python") == 1
        release["tools"] = [row for row in release["tools"] if row["name"] != "python"]
        assert len(actual["tools"]) == 13, actual
        assert actual["ok"] is (exit_code == 0), (name, actual["tools"])
        assert actual == release, (name, release, actual)
        assert source_code == native_code == source_text_code == native_text_code == exit_code, name
        source_parts, native_parts = text_parts(source_text), text_parts(native_text)
        assert source_parts == native_parts, (name, source_text, native_text)
        assert snapshot(self.root) == before, name
        assert name not in self.checked_cases, name
        self.checked_cases.append(name)
        print(f"{name}: exit {exit_code}, JSON, text and line endings checked against {RELEASE[:8]}, no file changes")
        return actual, native_text


def run(root, git, source, native, fixture_bin):
    checked_cases = []

    def fixture(name):
        return Fixture(root / name, git, source, native, fixture_bin, checked_cases)

    empty = fixture("empty")
    empty.compare("empty PATH, no project", 1)

    success = fixture("healthy")
    success.tools()
    scratch = success.scratch
    write(scratch / "stopped" / "entry", "1234")
    outside = success.root / "outside"
    link = scratch / "outside-link"
    if WINDOWS:
        write(outside / "entry", "does not count toward scratch bytes")
        cmd = Path(success.env["SYSTEMROOT"]) / "System32/cmd.exe"
        subprocess.run([cmd, "/d", "/v:off", "/c", "mklink", "/J", link.name, os.path.relpath(outside, scratch)],
                       cwd=scratch, env=success.env, capture_output=True, check=True, timeout=30)
        assert link.lstat().st_reparse_tag == stat.IO_REPARSE_TAG_MOUNT_POINT and link.samefile(outside)
    else:
        write(outside, "does not count toward scratch bytes")
        link.symlink_to(outside)
    report, _ = success.compare("required tools only and read-only scratch count", 0)
    assert report["scratch"]["base"] == str(scratch) and report["scratch"]["unreadable"] == 0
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
    reviewer = configured.cwd / f"reviewer-fixture{EXE}"
    configured.project("[gates]\nenabled = false\n[rerank]\nenabled = true\n"
                       f'[updates]\nafter_finish = false\n[engines.codex]\ncommand = ["./{reviewer.name}"]\n')
    shutil.copy2(fixture_bin, reviewer)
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
    assert "codex entry: " + str(reviewer) in text
    assert not Path(configured.env["FIXTURE_REVIEWER_MARKER"]).exists()
    del update_record["last_finished"]
    record(update_state, update_record)
    report, _ = configured.compare("update record with a missing nullable field", 0)
    assert report["update_notices"][0]["code"] == "OAH_UPDATE_STATE_UNAVAILABLE"

    bridge = fixture("bridge")
    bridge.tools()
    shutil.copy2(fixture_bin, bridge.bin / f"oah{EXE}")
    desktop = Path(bridge.env["OAH_HOME"]) / "bin" / f"oah{EXE}"
    desktop.parent.mkdir(parents=True)
    shutil.copy2(native, desktop)
    report, _ = bridge.compare("Desktop executable retains the Bridge PATH warning", 0, native=desktop)
    assert report["bridge"]["native_cli"] == str(desktop) and "warning" in report["bridge"]

    selection_cases(fixture)
    assert len(checked_cases) == SCENARIOS, checked_cases
    coverage = "Windows junction" if WINDOWS else "POSIX file symlink"
    print(f"Scratch filesystem coverage: {coverage} counted without following its target")
    print(f"{SCENARIOS} general Doctor scenarios matched v1.7.14 JSON, text and exit codes with no file changes")


def main():
    parser = argparse.ArgumentParser(description="Compare the native Doctor with 1.7.14 using isolated fixtures.")
    parser.add_argument("--native", type=Path, default=ROOT / "target/debug" / f"oah{EXE}")
    args = parser.parse_args()
    git_path = shutil.which(f"git{EXE}")
    if git_path is None:
        parser.error("Git is required for project fixtures")
    git = Path(git_path).resolve()
    git_source = [git, "-c", "core.autocrlf=false", "-c", "core.eol=lf"]
    git_env = dict(os.environ, GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1",
                   GIT_ALLOW_PROTOCOL="", GIT_NO_LAZY_FETCH="1", GIT_TERMINAL_PROMPT="0")
    actual_tree = subprocess.check_output([*git_source, "rev-parse", f"{RELEASE}^{{tree}}"],
                                          cwd=ROOT, env=git_env, text=True, timeout=30).strip()
    assert actual_tree == RELEASE_TREE, actual_tree
    archive = subprocess.check_output([*git_source, "archive", "--format=tar", RELEASE, "src/oah"],
                                      cwd=ROOT, env=git_env, timeout=30)
    with tempfile.TemporaryDirectory(prefix="oah-doctor-oracle-") as temporary:
        root = Path(temporary).resolve()
        assert not any((p / ".git").exists() or (p / ".oah").is_dir() for p in root.parents)
        with tarfile.open(fileobj=io.BytesIO(archive)) as source:
            source.extractall(root / "source", filter="data")
        fixture_bin = root / f"doctor_tools{EXE}"
        fixture_source = Path(__file__).resolve().parent / "fixtures" / "doctor_tools.rs"
        rustc = os.environ.get("RUSTC", "rustc")
        subprocess.run([rustc, "--edition=2024", fixture_source, "-o", fixture_bin],
                       cwd=root, check=True, timeout=60)
        run(root, git, root / "source/src", args.native.resolve(strict=True), fixture_bin)


if __name__ == "__main__":
    main()
