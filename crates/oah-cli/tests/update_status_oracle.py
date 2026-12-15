"""Compare status with pinned v1.7.14 in a synthetic home and Git repository."""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile

RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
ROOT = Path(__file__).resolve().parents[3]
NOW = "2026-12-14T05:28:00Z"


def snapshot(*roots: Path) -> dict[Path, tuple[int, int, int, bytes | str]]:
    entries = {}
    for root in roots:
        for path in (root, *root.rglob("*")):
            info = path.lstat()
            content = b""
            if stat.S_ISREG(info.st_mode):
                content = hashlib.sha256(path.read_bytes()).digest()
            elif stat.S_ISLNK(info.st_mode):
                content = os.readlink(path)
            entries[path] = (info.st_mode, info.st_ino, info.st_mtime_ns, content)
    return entries


def entry(status: str, before: str | None = None, after: str | None = None, step: str = "") -> dict[str, str | None]:
    return dict(status=status, before=before, after=after, next_step=step, checked_at=NOW,
                settled_version=after if status in ("updated", "current") else None)


def encode(value: object) -> bytes:
    return json.dumps(value).encode("utf-8")


def run_cases(temp: Path, git: str, native: Path) -> int:
    home, repo, empty_path = (temp / name for name in ("home", "repo", "empty-bin"))
    for directory in (home, repo, empty_path):
        directory.mkdir()
    settings = {
        key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR") if key in os.environ
    }
    settings.update(
        PATH=str(empty_path), HOME=str(home), USERPROFILE=str(home),
        XDG_CONFIG_HOME=str(home / "xdg"), OAH_HOME=str(home / "other-oah"),
        OAH_STATE_DIR=str(home / "other-state"), GIT_CONFIG_GLOBAL=os.devnull,
        GIT_CONFIG_NOSYSTEM="1", TMP=str(home), TEMP=str(home), TMPDIR=str(home),
        NO_COLOR="1", COLUMNS="80", LC_ALL="C", LANGUAGE="C",
    )
    archive = subprocess.run([git, "archive", RELEASE, "src"], cwd=ROOT, env=settings,
                             capture_output=True, check=True, timeout=30)
    with tarfile.open(fileobj=io.BytesIO(archive.stdout)) as source:
        source.extractall(temp, filter="data")
    subprocess.run([git, "init", "-q", "--template="], cwd=repo, env=settings, check=True, timeout=30)
    python_env = dict(settings, PYTHONPATH=str(temp / "src"), PYTHONIOENCODING="utf-8", PYTHONUTF8="1")
    missing_python = home / "missing-python"
    native_env = dict(settings, OPEN_AGENT_HARNESS_PYTHON=str(missing_python))
    python = [sys.executable, "-P", "-S", "-B", "-m", "oah"]

    def output(command: list[str], cwd: Path, env: dict[str, str]) -> tuple[int, bytes, bytes]:
        result = subprocess.run(command, cwd=cwd, env=env, capture_output=True, timeout=30)
        return result.returncode, result.stdout, result.stderr

    assert output([*python, "--version"], home, python_env) == (0, f"oah 1.7.14{os.linesep}".encode(), b"")
    count = 0

    def compare(label: str, *args: str, cwd: Path = repo, overlay: dict[str, str] | None = None) -> None:
        nonlocal count
        before = snapshot(home, repo, empty_path)
        expected = output([*python, "update", *args], cwd, python_env | (overlay or {}))
        assert snapshot(home, repo, empty_path) == before, f"Python wrote files in {label}"
        actual = output([str(native), "update", *args], cwd, native_env | (overlay or {}))
        assert snapshot(home, repo, empty_path) == before, f"native wrote files in {label}"
        assert actual == expected, f"{label} {args}:\nexpected {expected!r}\nactual   {actual!r}"
        count += 1

    compare("absent records outside Git", "status", cwd=home)
    compare("absent records inside Git", "status")
    for args in (("--help",), ("-h",), ("status", "--help"), ("--hel", "status"),
                 ("status", "-help"), ("--", "status"), ("status", "--"),
                 ("--repo", "path with spaces", "--after-finish", "status"),
                 ("--repo=-", "status"), ("--repo=status", "status"),
                 ("wrong",), ("wrong", "--help"), ("status", "extra"), ("status", "--json"),
                 ("--unknown", "status", "extra"), ("status", "--repo"),
                 ("--after-finish=yes", "status"), ("status", "--help=x"),
                 ("status", "--", "--help"), ("status", "--bogus", "--", "extra"),
                 ("status", "extra", "--"), ("--repo", "-1e2", "status"),
                 ("--repo", "--help=value with spaces", "status"), ("status", "--=value")):
        compare("help, status syntax or usage", *args)

    before = snapshot(home, repo, empty_path)
    native_help = output([str(native), "--help"], repo, settings)
    assert native_help[0] == 0 and b"\n  update " not in native_help[1], native_help
    for args in ((), ("--repo", "status"), ("--after-finish", "--repo", str(repo))):
        code, stdout, stderr = output([str(native), "update", *args], repo, native_env)
        assert (code, stdout) == (69, b"") and stderr.startswith(b"OAH_SOURCE_PYTHON_INVALID:"), (args, code, stdout, stderr)
    assert snapshot(home, repo, empty_path) == before
    assert output([str(native), "update", "status"], repo, settings) == output(
        [*python, "update", "status"], repo, python_env)
    assert snapshot(home, repo, empty_path) == before

    config = home / ".codex" / "config.toml"
    config.parent.mkdir()
    for label, content in (
        ("no plugins", b"\xef\xbb\xbfmodel = 'test'\n"),
        ("installed plugins", b"[plugins.'one@local']\nenabled = false\n"),
        ("invalid plugin ID", b"[plugins.invalid]\nenabled = true\n"),
        ("malformed config", b"[plugins"),
    ):
        config.write_bytes(content)
        compare(label, "status")
    override = repo / "custom-codex"
    override.mkdir()
    (override / "config.toml").write_text("plugins = {}\n", encoding="utf-8")
    compare("relative CODEX_HOME", "status", overlay={"CODEX_HOME": "custom-codex"})
    compare("empty CODEX_HOME", "status", overlay={"CODEX_HOME": ""})

    updates = home / ".oah" / "updates"
    updates.mkdir(parents=True)
    state_path, runs_path = updates / "state.json", updates / "runs.jsonl"
    components = {
        "claude-plugin:z@local": entry("needs-confirmation", "old", step="review first"),
        "claude-plugins": entry("failed", "partial", "new", "retry\nsecond line"),
        "codex": entry("current", "v2", "v2"),
        "claude": entry("updated", "v1", "v2"),
        "claude-plugin:Z@local": entry("unsupported"),
        "claude-marketplaces": entry("updated", "sha256:" + "α" * 64, "sha256:" + "β" * 64),
        "claude-plugin:a@local": entry("unverified", "old", "sha256:"),
    }
    state = dict(version=1, last_started=NOW, last_finished="2026-12-14T05:29:00Z", trigger="manual",
                 outcome="needs-attention", components=components, models_refresh=["codex", "claude"])
    run = {key: value for key, value in state.items() if not key.startswith("last_")}
    run.update(started=NOW, finished=state["last_finished"], trigger="after-finish")
    good_runs = [encode(dict(run, finished=f"2026-12-{day:02}T05:29:00Z")) for day in (8, 9, 6, 4, 5, 7, 1)]
    runs_path.write_bytes(b"\r\n".join([b"\t\x0b", *good_runs, b"wrong", b"\xff", encode(dict(run, version=2)),
                                      encode(dict(run, components={})), b""]))
    compare("history without state, latest by file order and skipped malformed lines", "status")
    state_path.write_bytes(encode(state))
    compare("component order, all statuses, versions, notes and five latest runs", "status")
    variants: dict[str, object] = {
        "in progress": dict(state, last_finished=None, outcome=None, components={}),
        "seconds offset finished earlier": dict(state, last_finished="20261214T112800+060001"),
        "same instant at another offset": dict(state, last_finished="2026-12-14T06:28:00+01:00"),
        "wrong version": dict(state, version=2),
        "Python numeric version equality": dict(state, version=1.0),
        "Python bool version equality": dict(state, version=True),
        "wrong shape": dict(state, extra=1),
        "invalid start": dict(state, last_started="2026-12-14T05:28:00"),
        "invalid finish": dict(state, last_finished="bad"),
        "invalid trigger": dict(state, trigger="other"),
        "finish without outcome": dict(state, outcome=None),
        "invalid components table": dict(state, components=[]),
        "bad component wins in insertion order": dict(state, components={"codex": {}, "claude": []}),
        "unknown component": dict(state, components={"bogus": {}}),
        "duplicate engine": dict(state, models_refresh=["claude", "claude"]),
        "nonfinite engine value": dict(state, models_refresh=[float("nan")]),
        "nonfinite version": dict(state, version=float("-inf")),
        "nonfinite components table": dict(state, components=float("inf")),
        "missing fixed component": dict(state, components={"codex": components["codex"]}),
        "contradictory outcome": dict(state, outcome="complete"),
    }
    for name, changes in (
        ("unknown status", {"status": []}), ("null next step", {"next_step": None}),
        ("overlong text", {"next_step": "β" * 601}), ("escaped surrogate", {"next_step": "\ud800"}),
        ("invalid check timestamp", {"checked_at": "no"}), ("no settled version", {"settled_version": None}),
        ("unreadable before", {"before": "\ufffd"}), ("contradictory versions", {"before": "v2"}),
        ("unsettled with settled version", {"status": "failed"}),
    ):
        variants[name] = dict(state, components=components | {"claude": components["claude"] | changes})
    for label, variant in variants.items():
        state_path.write_bytes(encode(variant))
        compare(label, "status")
    for label, raw in (("non-object", b"[]"), ("invalid syntax", b'{"a": [1,]}'),
                       ("invalid UTF-8", b'"\xff"'), ("unexpected BOM", b"\xef\xbb\xbf{}"),
                       ("illegal nonfinite suffix", b'{"version": 1NaN}'),
                       ("duplicate keys keep last value", b'{"version": 9,' + encode(state)[1:])):
        state_path.write_bytes(raw)
        compare(label, "status")
    state_path.unlink()
    state_path.mkdir()
    compare("unreadable state directory", "status")
    runs_path.unlink()
    runs_path.mkdir()
    compare("unreadable state and history directories", "status")
    state_path.rmdir()
    runs_path.rmdir()
    if os.name != "nt":
        state_path.symlink_to("missing-state")
        runs_path.symlink_to("missing-history")
        compare("dangling record links", "status")
    return count


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--native", type=Path, required=True)
    args = parser.parse_args()
    native = args.native.resolve(strict=True)
    git = shutil.which("git")
    if git is None:
        raise SystemExit("git is required to read the pinned oracle")
    with tempfile.TemporaryDirectory(prefix="oah-update-status-") as directory:
        cases = run_cases(Path(directory), git, native)
    print(f"{cases} exact status, usage and help comparisons passed, plus native routing and no writes")
