from __future__ import annotations

import argparse
import ast
from contextlib import nullcontext
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile


STAMP = "2020-01-01T12:00:00Z"
FRESH_STAMP = re.compile(rb'20\d\d-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{6})?Z')
RUN_ID = "r20260101T010101Z-0123abcd"
WINDOWS = os.name == "nt"
EXE = ".exe" if WINDOWS else ""


def source_fixtures(reference: Path) -> dict[str, object]:
    path = reference / "tests" / "test_toolupdate.py"
    wanted = {"FAKE_TOOL", "CLAUDE_HELP", "CODEX_HELP", "CLAUDE_CURRENT", "CODEX_CURRENT"}
    values = {}
    for node in ast.parse(path.read_text(encoding="utf-8")).body:
        if isinstance(node, ast.Assign):
            for target in node.targets:
                if isinstance(target, ast.Name) and target.id in wanted:
                    values[target.id] = ast.literal_eval(node.value)
    assert wanted == values.keys()
    return values


def existing_records() -> tuple[dict[str, object], list[dict[str, object]]]:
    entry = dict(status="current", before="old", after="old", settled_version="old", next_step="", checked_at=STAMP)
    common = dict(version=1, trigger="manual", outcome="complete", models_refresh=[],
                  components={name: entry for name in ("claude", "codex", "claude-marketplaces", "claude-plugins")})
    runs: list[dict[str, object]] = [dict(common, started=STAMP, finished=STAMP) for _ in range(201)]
    runs[-1]["trigger"] = "after-finish"
    return dict(common, last_started=STAMP, last_finished=STAMP), runs


def replay(base: Path, executable_argv: list[str], reference: Path, fixture_bin: Path,
           fixtures: dict[str, object], case: str
           ) -> tuple[list[tuple[int, bytes, bytes]], dict[str, bytes | str | None]]:
    home, bin_dir, repo = (base / name for name in ("home", "bin", "repo"))
    updates = home / ".oah" / "updates"
    log, state, history = (updates / name for name in ("pass.log", "state.json", "runs.jsonl"))
    trace, world_path = base / "trace.jsonl", base / "world.json"
    project_state = repo / ".git" / "oah"
    for directory in (home, bin_dir, repo / ".git", repo / "subdir", repo / ".oah"):
        directory.mkdir(parents=True)
    fake_script = base / "fake tools.py"
    fake_script.write_text(str(fixtures["FAKE_TOOL"]), encoding="utf-8")
    env = dict(HOME=str(home), USERPROFILE=str(home), XDG_CONFIG_HOME=str(home / "xdg"),
               OAH_HOME=str(home / "other-oah"), TMPDIR=str(home), PATH=str(bin_dir),
               CODEX_HOME=str(home / "codex fixture"), FIXTURE_REPO=str(repo),
               FIXTURE_PYTHON=sys.executable, FIXTURE_SCRIPT=str(fake_script),
               FAKE_TOOLS_WORLD=str(world_path), PYTHONPATH=str(reference / "src"),
               PYTHONUTF8="1", PYTHONIOENCODING="utf-8", NO_COLOR="1", LC_ALL="C",
               OPEN_AGENT_HARNESS_PYTHON=str(bin_dir / "unavailable-python"))
    if WINDOWS:
        env.update({key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR") if key in os.environ})
        env.update(PATHEXT=".EXE", TEMP=str(home), TMP=str(home),
                   APPDATA=str(home / "appdata"), LOCALAPPDATA=str(home / "localappdata"))
    for tool in ("git", "claude", "codex"):
        shutil.copy2(fixture_bin, bin_dir / f"{tool}{EXE}")

    market_head = base / "market/.git/HEAD"
    market_head.parent.mkdir(parents=True)
    market_head.write_text("a" * 40 + "\n")
    markets = home / ".claude" / "plugins" / "known_marketplaces.json"
    markets.parent.mkdir(parents=True)
    markets.write_text(json.dumps({"fixture": {"installLocation": str(market_head.parents[1])}}))
    codex_toml = Path(env["CODEX_HOME"]) / "config.toml"
    codex_toml.parent.mkdir()
    codex_toml.write_text('[plugins."demo@fixture"]\nenabled = true\n' if case == "changed" else "model = 'fixture'\n")
    claude: dict[str, object] = dict(version="2.1.316", help=fixtures["CLAUDE_HELP"],
                                    plugins=[dict(id="alpha@fixture", scope="user", version="1")],
                                    plugin_update={"alpha@fixture": {"json": {"command": "update", "outcome": "ok",
                                                                               "updateOutcome": "up_to_date"}}},
                                    update=dict(stdout=fixtures["CLAUDE_CURRENT"]))
    codex: dict[str, object] = dict(version="0.166.0", help=fixtures["CODEX_HELP"],
                                  update=dict(stderr=fixtures["CODEX_CURRENT"]))
    settings = "[updates]\nafter_finish = true\ninterval_hours = 24.123456\ntimeout_seconds = 10.0\n"
    cwd, argv = repo / "subdir", []
    expected_codes = [0]
    if case == "off":
        settings = ""
        expected_codes = [1]
    elif case in ("worker", "invalid settings"):
        settings = settings.replace("10.0", "0.0")
        if case == "worker":
            env["OAH_WORKER"] = "1"
        expected_codes = [1]
    elif case in ("outside", "manual ignores repo"):
        cwd = home
        argv = [] if case == "outside" else ["--repo", str(repo)]
        expected_codes = [69]
    elif case == "background invalid repo":
        argv = ["--after-finish", "--repo", str(home)]
    elif case == "changed":
        claude.update(update={"set_version": "2.1.320", "exit": 3},
                      marketplace_update={"set_revision": "b" * 40},
                      plugin_update={"alpha@fixture": {"set_version": "2", "json": {"command": "update", "outcome": "ok"}}})
    elif case == "redacted output":
        env["TRACE_TOKEN"] = "fixturesecret"
        claude["update"] = {"set_version": "2.1.320-fixturesecret"}
    elif case == "failed and confirmation":
        settings = settings.replace("10.0", "2.0")
        codex["update"] = {"sleep": 8}
        claude["plugin_update"] = {
            "alpha@fixture": {"exit": 1, "json": {"command": "update", "outcome": "failed", "shownCommand": "fixture"}}
        }
        expected_codes = [1]
    elif case in ("attention", "background attention"):
        codex["update"] = {"stdout": "indeterminate"}
        if case == "background attention":
            cwd, argv = home, ["--after-finish", f"--repo={repo}"]
        else:
            expected_codes = [1]
    elif case == "background interval":
        cwd, argv = home, ["--after-fin", "--rep", str(repo)]
    elif case == "interval overflow":
        settings = settings.replace("24.123456", "24000000000.0")
        updates.mkdir(parents=True)
        state.write_text(json.dumps(existing_records()[0]))
        cwd, argv = repo, ["--after-finish"]
    elif case in ("deferred", "deferred log", "unreadable run"):
        run = repo / "fixture state" / "runs" / "secretfixture" / RUN_ID
        run.mkdir(parents=True)
        (run / "result.json").write_text('{"status":"running"}' if case != "unreadable run" else "{")
        env.update(OAH_STATE_DIR="fixture state", TRACE_TOKEN="secretfixture")
        cwd = repo
        if case == "deferred log":
            argv = ["--after-finish"]
            updates.mkdir(parents=True)
            state.write_text("{")
            log.write_text("old log")
        else:
            expected_codes = [1]
    elif case == "busy":
        updates.mkdir(parents=True)
        expected_codes = [1]
    elif case in ("history", "with stale state"):
        updates.mkdir(parents=True)
        saved, runs = existing_records()
        state.write_text(json.dumps(saved) if case == "history" else "{")
        history.write_text("\n".join(json.dumps(row) for row in runs) + "\nmalformed\n")
    elif case == "log error":
        log.mkdir(parents=True)
        argv = ["--after-finish"]
    elif case == "history publication blocked":
        history.mkdir(parents=True)
        argv = ["--after-finish"]
    elif case == "state publication blocked":
        state.mkdir(parents=True)
        argv = ["--after-finish"]
    elif case == "missing tools":
        for tool in ("claude", "codex"):
            (bin_dir / f"{tool}{EXE}").unlink()
    elif case == "legacy state":
        run = project_state / "runs" / "busy" / RUN_ID
        run.mkdir(parents=True)
        (run / "result.json").write_text('{"status":"queued"}')
        expected_codes = [1]
    (repo / ".oah" / "config.toml").write_text(settings)
    world_path.write_text(json.dumps(dict(log=str(trace), marketplace_head=str(market_head), claude=claude, codex=codex)))

    def invoke(args: list[str]) -> tuple[int, bytes, bytes]:
        result = subprocess.run([*executable_argv, "update", *args], cwd=cwd, env=env, capture_output=True, timeout=25)
        if WINDOWS:
            for stream in (result.stdout, result.stderr):
                assert b"\n" not in stream.replace(b"\r\n", b""), (case, stream)
        return result.returncode, result.stdout, result.stderr

    with ((updates / "pass.lock").open("w+b") if case == "busy" else nullcontext()) as lock:
        if lock is not None:
            if WINDOWS:
                import msvcrt

                msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
            else:
                import fcntl

                fcntl.flock(lock, fcntl.LOCK_EX)
        results = [invoke(argv)]
    if case == "background interval":
        logged_stdout = results[0][1].replace(b"\r\n", b"\n") if WINDOWS else results[0][1]
        assert log.read_bytes() == logged_stdout
        results.append(invoke(argv))
        assert b"less than 24.1235 hours ago" in results[1][1]
        assert log.read_bytes() == logged_stdout
        assert len(history.read_bytes().splitlines()) == 1
        cwd = repo
        results.append(invoke([]))
        assert log.read_bytes() == logged_stdout
        assert len(history.read_bytes().splitlines()) == 2
        expected_codes.extend([0, 0])
    assert [row[0] for row in results] == expected_codes, (case, results)
    artifacts = {path.name: FRESH_STAMP.sub(b"<stamp>", path.read_bytes()) if path.is_file()
                 else "directory" if path.is_dir() else None for path in (log, state, history, trace)}
    if case == "changed":
        record = json.loads(state.read_bytes())
        assert record["models_refresh"] == ["claude"], record
        assert record["components"]["claude-plugin:alpha@fixture"]["status"] == "updated", record
    if case == "redacted output":
        assert b"2.1.320-[REDACTED]" in results[0][1]
        assert b"fixturesecret" not in state.read_bytes() + history.read_bytes()
    if case == "interval overflow":
        assert b"(OverflowError)" in results[0][1] and not log.exists()
    if case == "busy":
        assert results[0][1].startswith(b"OAH_UPDATE_BUSY:"), results
        assert all(value is None for value in artifacts.values()), artifacts
    if case == "failed and confirmation":
        record = json.loads(state.read_bytes())
        assert record["components"]["claude-plugin:alpha@fixture"]["status"] == "needs-confirmation"
        assert record["components"]["codex"]["status"] == "failed"
    if case in ("history", "with stale state"):
        assert len(history.read_bytes().splitlines()) == 200
    if case in ("off", "worker", "invalid settings", "outside", "manual ignores repo", "background invalid repo"):
        assert not updates.exists()
    if trace.is_file():
        assert all(row["cwd"] == str(updates) for row in map(json.loads, trace.read_text().splitlines()))
    return results, artifacts


def main() -> None:
    parser = argparse.ArgumentParser(description="Replay update passes with the local v1.7.14 oracle and synthetic commands.")
    parser.add_argument("--native", type=Path, required=True)
    parser.add_argument("--reference", type=Path, required=True)
    args = parser.parse_args()
    native, reference = args.native.resolve(strict=True), args.reference.resolve(strict=True)
    fixtures = source_fixtures(reference)
    cases = ("current", "off", "worker", "invalid settings", "outside", "manual ignores repo",
             "background invalid repo", "changed", "redacted output", "attention", "background attention", "background interval",
             "interval overflow", "failed and confirmation",
             "deferred", "deferred log", "unreadable run", "busy", "history", "with stale state",
             "log error", "history publication blocked", "state publication blocked", "missing tools", "legacy state")
    with tempfile.TemporaryDirectory(prefix="oah-pass-oracle-") as temp:
        folder = Path(temp).resolve()
        base = folder / "fixture root"
        fixture_bin = folder / f"update_pass{EXE}"
        fixture_source = Path(__file__).resolve().parent / "fixtures" / "update_pass.rs"
        rustc = os.environ.get("RUSTC", "rustc")
        subprocess.run([rustc, "--edition=2024", str(fixture_source), "-o", str(fixture_bin)],
                       cwd=folder, check=True, timeout=60)
        for case in cases:
            expected = replay(base, [sys.executable, "-P", "-S", "-B", "-m", "oah"],
                              reference, fixture_bin, fixtures, case)
            shutil.rmtree(base)
            actual = replay(base, [str(native)], reference, fixture_bin, fixtures, case)
            shutil.rmtree(base)
            assert actual[0] == expected[0], (case, "CLI output", expected[0], actual[0])
            for name, content in actual[1].items():
                assert content == expected[1][name], (case, name, expected[1][name], content)
    print(f"{len(cases)} update pass scenarios matched stdout, stderr, exit codes, records, logs and command traces")


if __name__ == "__main__":
    main()
