import argparse
import datetime as dt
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
TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
SEED = "2000-01-01T00:00:00+00:00"
SECRET = "fixture-secret-never-emit"
UNICODE_SECRET = "é🐈"


def digest(value):
    payload = json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()
    return "sha256:" + hashlib.sha256(payload).hexdigest()


def verify_and_fix_time(raw, start, end):
    value = json.loads(raw)
    assert raw.decode() == json.dumps(value, indent=2, ensure_ascii=False) + "\n"
    observed, expires = value["observed_at"], value["expires_at"]
    at = dt.datetime.fromisoformat(observed)
    assert observed == at.isoformat(timespec="seconds") and observed.endswith("+00:00")
    assert start <= at <= end, (start, at, end)
    assert expires == (at + dt.timedelta(seconds=300)).isoformat(timespec="seconds")
    assert value.pop("digest") == digest(value)
    for entry in value["entries"]:
        assert entry.pop("entry_digest") == digest(entry)
        source = entry["source"]
        assert (source["observed_at"], source["expires_at"]) == (observed, expires)
        source.update(observed_at=SEED, expires_at="2000-01-01T00:05:00+00:00")
        entry["entry_digest"] = digest(entry)
    value.update(observed_at=SEED, expires_at="2000-01-01T00:05:00+00:00")
    value["digest"] = digest(value)
    return value


def write(root, relative, payload):
    path = root / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(payload if isinstance(payload, bytes) else payload.encode())


def document(root, relative, value):
    write(root, relative, json.dumps(value, ensure_ascii=False))


def snapshot(root):
    result = {}
    for path in root.rglob("*"):
        info = path.lstat()
        content = hashlib.sha256(path.read_bytes()).digest() if stat.S_ISREG(info.st_mode) else None
        result[path.relative_to(root)] = (info.st_mode, info.st_mtime_ns, content)
    return result


def run(argv, cwd, env, *, check_newlines=False):
    proc = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, timeout=35)
    if check_newlines and os.name == "nt":
        assert all(b"\n" not in stream.replace(b"\r\n", b"") for stream in (proc.stdout, proc.stderr)), argv
    return proc.returncode, proc.stdout.replace(b"\r\n", b"\n"), proc.stderr.replace(b"\r\n", b"\n")


def checked(argv, cwd, env):
    code, stdout, stderr = run(argv, cwd, env)
    assert code == 0, (argv, code, stdout, stderr)
    return stdout


def clock():
    return dt.datetime.now(dt.timezone.utc).replace(microsecond=0)


def replay(folder, source_repo, native, venv_python):
    executable = shutil.which("git")
    assert executable, "Git is required for the isolated fixture"
    git = Path(executable).absolute()
    home = folder / "home é"
    repo = folder / "work tree ツ"
    outside = folder / "outside"
    temp = folder / "temp"
    path_bin = git.parent if os.name == "nt" else folder / "git-only"
    for path in (home, repo, outside, temp):
        path.mkdir()
    if os.name != "nt":
        path_bin.mkdir()
        (path_bin / "git").symlink_to(git)
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT") if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), XDG_CONFIG_HOME=str(home / "xdg"),
               XDG_DATA_HOME=str(home / "xdg-data"), APPDATA=str(home / "appdata"),
               LOCALAPPDATA=str(home / "local"), TMPDIR=str(temp), TMP=str(temp), TEMP=str(temp),
               OAH_HOME=str(home / "oah"), OAH_STATE_DIR=str(folder / "explicit state"),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_TEMPLATE_DIR=str(home / "git-template"),
               GIT_CEILING_DIRECTORIES=str(folder), PATH=str(path_bin), PYTHONUTF8="1", PYTHONIOENCODING="utf-8",
               COLUMNS="80", NO_COLOR="1", FIXTURE_TOKEN=SECRET, FIXTURE_SECRET=UNICODE_SECRET)
    assert not any(shutil.which(name, path=env["PATH"]) for name in ("python", "python3", "py")), path_bin
    assert "OPEN_AGENT_HARNESS_PYTHON" not in env
    assert checked([git, "rev-parse", f"{RELEASE}:src/oah"], source_repo, env).decode().strip() == TREE
    archive = subprocess.run([git, "archive", RELEASE, "src/oah"], cwd=source_repo, env=env,
                             capture_output=True, check=True, timeout=35).stdout
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(folder / "release", filter="data")
    reference_env = dict(env, PYTHONPATH=str(folder / "release/src"))
    reference = [sys.executable, "-B", "-m", "oah"]
    assert checked([*reference, "--version"], outside, reference_env).strip() == b"oah 1.7.14"
    (home / "git-template").mkdir()
    checked([git, "init", "-q"], repo, env)
    root = Path(checked([git, "rev-parse", "--show-toplevel"], repo, env).decode().strip())
    nested = repo / "nested"
    nested.mkdir()
    count = 0

    def compare(label, args, code=0, *, cwd=repo, extra=None, structured=False, error_prefix=None):
        nonlocal count
        results = []
        before = snapshot(folder)
        for executable, base_env in ((reference, reference_env), ([native], env)):
            start = clock()
            status, out, err = run([*executable, "capabilities", *args], cwd, dict(base_env, **(extra or {})),
                                   check_newlines=True)
            end = clock()
            assert status == code, (label, executable, status, out, err)
            assert SECRET.encode() not in (out + err), (label, executable)
            assert UNICODE_SECRET.encode() not in (out + err), (label, executable)
            assert json.dumps(UNICODE_SECRET)[1:-1].encode() not in (out + err), (label, executable)
            assert snapshot(folder) == before, (label, executable, "fixture changed")
            if error_prefix is not None:
                assert err.startswith(error_prefix), (label, executable, err)
                err = error_prefix
            results.append((verify_and_fix_time(out, start, end) if structured else out, err))
        assert results[0] == results[1], (label, results)
        count += 1
        print(f"PASS {label}")
        return results[1]

    def show(label, engine, *, completeness="complete", cwd=repo, extra=None):
        args = ["show", "--engine", engine]
        inventory, err = compare(label + " JSON", [*args, "--json"], structured=True, cwd=cwd, extra=extra)
        assert inventory["target"] == {"engine": engine, "route": "process"} and not err
        assert inventory["completeness"] == completeness
        compare(label + " text", args, cwd=cwd, extra=extra)
        return inventory["entries"]

    def target(entries, data):
        assert entries and all(row["target_digest"] == digest(data) for row in entries)

    compare("top-level capabilities help", ["--help"], cwd=outside)
    compare("show help", ["show", "--help"], cwd=outside)
    compare("show help with engine", ["show", "--engine=codex", "-h"], cwd=outside)
    compare("show repeated short help", ["show", "-hhh"], cwd=outside)
    compare("missing subcommand", [], 2)
    compare("invalid subcommand", ["unknown"], 2)
    compare("invalid engine", ["show", "--engine=unknown"], 2)
    compare("missing engine", ["show", "--engine", "--json"], 2)
    compare("unknown flag", ["show", "--no-such-flag"], 2)
    compare("explicit boolean argument", ["show", "--json=false"], 2)
    compare("trailing argument separator", ["show", "--"], 2)
    compare("outside repository", ["show", "--json"], 69, cwd=outside)
    if os.name != "nt":
        compare("Git unavailable", ["show"], 69, extra={"PATH": str(home / "empty")})
    compare("default Claude engine", ["show", "--json"], structured=True)
    compare("abbreviated options and repeated engine", ["show", "--eng=codex", "--engine", "claude", "--j"], structured=True)
    assert show("absent Claude config", "claude") == []
    assert show("absent Codex config", "codex") == []
    before = snapshot(folder)
    for prefix in (["help", "capabilities"], ["help", "capabilities", "show"], ["--help"]):
        assert b"capabilities" in checked([native, *prefix], outside, env)
    invalid_override = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(home / "missing" / "python3"))
    assert checked([native, "capabilities", "show", "--help"], outside, invalid_override).startswith(b"usage:")
    assert checked([native, "capabilities", "show"], repo, invalid_override).startswith(b"OAH_CAPABILITIES")
    for remaining in ("plan", "relay"):
        status, out, err = run([native, "capabilities", remaining, "--help"], repo, invalid_override)
        assert status == 69 and not out and err.startswith(b"OAH_SOURCE_PYTHON_INVALID:"), (status, out, err)
    assert snapshot(folder) == before
    print("PASS native help/show without Python and explicit override routing for plan/relay")

    venv = folder / "source venv"
    checked([venv_python, "-s", "-B", "-m", "venv", "--without-pip", venv], outside, env)
    interpreter = venv / ("Scripts/python.exe" if os.name == "nt" else "bin/python3")
    packages = checked([interpreter, "-s", "-B", "-c", "import sysconfig; print(sysconfig.get_path('purelib'))"],
                       outside, env).decode().strip()
    assert Path(packages).is_relative_to(venv), packages
    write(Path(packages), "oah-fixture.pth", str(folder / "release/src") + "\n")
    explicit = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(interpreter))
    pinned_interpreter = [interpreter, "-s", "-B", "-m", "oah"]
    assert checked([*pinned_interpreter, "--version"], outside, env).strip() == b"oah 1.7.14"
    before = snapshot(folder)
    for remaining in ("plan", "relay"):
        args = ["capabilities", remaining, "--help"]
        assert run([native, *args], outside, explicit) == run([*pinned_interpreter, *args], outside, env)
    assert snapshot(folder) == before
    print("PASS plan/relay help through the isolated pinned Python override")

    for content, label in [(b"\xff", "project non-UTF-8"), (b"[capabilities", "project malformed TOML"),
                           ("capabilities = false", "non-table capabilities"),
                           ("[capabilities]\nclasses = false", "non-table classes"),
                           ("[capabilities]\nunknown = true", "unknown policy field"),
                           (f'[capabilities.classes]\n"{SECRET}" = "invalid"', "invalid class and redacted diagnostic"),
                           ('[capabilities.classes]\n' + r"'\u00e9\ud83d\udc08'" + ' = "invalid"', "redacted escaped Unicode diagnostic"),
                           ('[capabilities.requires]\n"plugin:foo" = [42]', "invalid requirement"),
                           ('[capabilities.requires]\n"plugin:foo" = [{name = "other"}]', "invalid requirement object"),
                           ('[capabilities.docs]\n"mcp:doc/*" = "one:../bad"', "invalid docs pointer")]:
        write(repo, ".oah/config.toml", content)
        _, err = compare(label, ["show", "--json"], 69)
        assert err.startswith(b"OAH_CONFIG_")
    write(repo, ".oah/config.toml", '[capabilities.classes]\n"\\ud83d" = "invalid"')
    compare("invalid TOML Unicode scalar diagnostic code", ["show", "--json"], 69,
            error_prefix=b"OAH_CONFIG_INVALID:")

    write(repo, ".oah/config.toml", '\ufeff[capabilities.classes]\ndocs = "library-docs"\n'
          'plugin_same_auth = "database"\n"café" = "file-storage"\n'
          '[capabilities.requires]\n"mcp:docs/*" = ["oah:skills-read"]\n'
          '[capabilities.docs]\n"mcp:docs/*" = "fixtures:README.md"\n')
    claude = repo / "profiles/claude"
    enabled = folder / "installed enabled"
    disabled = folder / "installed disabled"
    disabled.mkdir()
    write(folder, "explicit state/keep", "existing state")
    write(repo, ".git/oah/keep", "existing default state")
    document(claude, ".claude.json", {"mcpServers": {"global": {"command": SECRET}, "dup": True, "🧪": {}},
             "projects": {str(root): {"mcpServers": {"local": {}, "dup": {}}, "disabledMcpServers": ["local"],
                                       "enabledMcpjsonServers": ["docs"], "disabledMcpjsonServers": ["deny"]}}})
    document(claude, "settings.json", {"enabledPlugins": {"same@z": True, "same@a": True, "off@market": True},
                                       "enabledMcpjsonServers": ["also", 5], "disabledMcpjsonServers": ["conflict"]})
    document(repo, ".claude/settings.json", {"enabledPlugins": {"off@market": "not a bool"}, "enabledMcpjsonServers": ["conflict"]})
    document(repo, ".claude/settings.local.json", {"enabledPlugins": {"off@market": False}})
    document(repo, ".mcp.json", {"mcpServers": {name: {"env": {"FIXTURE": SECRET}} for name in
             ("also", "café", "conflict", "deny", "docs", "dup", "pending", "two parts")}})
    document(enabled, ".mcp.json", {"mcpServers": {"auth": {"url": SECRET}}})
    document(enabled, ".claude-plugin/plugin.json", {"mcpServers": {"auth": {}, "manifest": {}}})
    document(disabled, ".mcp.json", {"mcpServers": {"ignored": {"args": [SECRET]}}})
    user = {"scope": "user", "installPath": str(disabled)}
    local = {"scope": "local", "projectPath": str(root), "installPath": str(enabled)}
    document(claude, "plugins/installed_plugins.json", {"plugins": {
        "same@z": [user], "same@a": [user, local], "off@market": [user],
        "ambiguous@market": [user, {**user, "installPath": str(enabled)}],
        "bad/name@market": [user], "out-of-scope": [{**local, "projectPath": str(outside)}],
    }})
    overrides = {"CLAUDE_CONFIG_DIR": "profiles/./claude/"}
    entries = show("mixed Claude with Unicode and relative profile", "claude", cwd=nested, extra=overrides)
    target(entries, {"engine": "claude", "config": str(root / "profiles/claude"), "root": str(root)})
    by_id = {entry["id"]: entry for entry in entries}
    assert list(by_id) == sorted(by_id) and "mcp:café/*" not in by_id and "mcp:🧪/*" not in by_id
    assert by_id["mcp:docs/*"]["class"] == "library-docs"
    assert by_id["mcp:local/*"]["enabled"] == "no" and by_id["mcp:local/*"]["approval"] == "allowed"
    assert by_id["mcp:conflict/*"]["approval"] == "denied" and by_id["mcp:pending/*"]["approval"] == "pending"
    assert by_id["mcp:dup/*"]["source"]["evidence_digest"] == digest(["project", "dup"])
    assert by_id["plugin:same"]["source"]["evidence_digest"] == digest(["plugin", "same@a"])
    assert by_id["mcp:plugin_same_auth/*"]["class"] == "database"
    assert by_id["plugin:off"]["enabled"] == "no" and by_id["plugin:ambiguous"]["installed"] == "unknown"
    document(repo, ".claude/settings.local.json", {"enableAllProjectMcpServers": True})
    write(enabled, ".claude-plugin/plugin.json", b"[broken")
    show("Claude malformed enabled plugin manifest", "claude", completeness="partial", extra=overrides)
    write(repo, ".claude/settings.local.json", b"[broken")
    entries = show("Claude malformed settings flags unknown", "claude", completeness="partial", extra=overrides)
    assert all(entry["enabled"] == "unknown" for entry in entries if entry["kind"] == "plugin")
    document(repo, ".claude/settings.local.json", None)
    document(claude, "plugins/installed_plugins.json", {"plugins": []})
    show("Claude wrong registry shape", "claude", completeness="partial", extra=overrides)
    document(claude, "plugins/installed_plugins.json", None)
    write(claude, "settings.json", b" " * ((1 << 20) + 1))
    show("Claude over-bound engine input", "claude", completeness="partial", extra=overrides)
    document(home, ".claude.json", {"mcpServers": {"default": {}}})
    show("Claude default account location", "claude")

    codex = home / ".codex"
    write(codex, "config.toml", "[mcp_servers]\n"
          '"🧪" = {}\n"invalid id" = {}\nraw = 42\n'
          f'docs = {{enabled = false, disabled_tools = ["zap", "alpha", "alpha", "*", "γ", 2], command = "{SECRET}"}}\n'
          'other = {enabled = "false"}\n'
          '[plugins."zeta@market"]\nenabled = false\n'
          '[plugins."alpha@market"]\nenabled = true\n'
          '[plugins."uninstalled@market"]\nenabled = true\n'
          '[plugins."ambiguous@market"]\nenabled = true\n'
          '[plugins."ignored@market"]\nenabled = "true"\n')
    document(codex, "plugins/cache/market/zeta/v1/.codex-plugin/plugin.json", {"name": "zeta", "metadata": SECRET})
    document(codex, "plugins/cache/market/alpha/v1/.claude-plugin/plugin.json", {"name": "alpha"})
    for version in ("v1", "v2"):
        document(codex, f"plugins/cache/market/ambiguous/{version}/.codex-plugin/plugin.json", {"name": "ambiguous"})
    entries = show("mixed Codex with Unicode, disabled tools and plugin order", "codex")
    target(entries, {"engine": "codex", "home": str(codex)})
    assert [entry["id"] for entry in entries] == ["mcp:docs/*", "mcp:docs/*", "mcp:docs/alpha", "mcp:docs/zap",
        "mcp:other/*", "mcp:raw/*", "plugin:zeta@market", "plugin:alpha@market", "plugin:uninstalled@market", "plugin:ambiguous@market"]
    assert entries[2]["source"]["evidence_digest"] == digest(["codex", "docs", "alpha"])
    assert entries[-4]["installed"] == entries[-3]["installed"] == "yes"
    assert entries[-2]["installed"] == entries[-1]["installed"] == "unknown"
    if os.name != "nt":
        manifest = codex / "plugins/cache/market/alpha/v1/.codex-plugin/plugin.json"
        manifest.parent.mkdir()
        manifest.symlink_to(outside / "missing.json")
        entries = show("Codex manifest link outside the plugin cache", "codex")
        assert next(entry for entry in entries if entry["id"] == "plugin:alpha@market")["installed"] == "unknown"
    profile = repo / "profiles/codex"
    write(profile, "config.toml", '[mcp_servers.relative]\nenabled = false\n')
    overrides = {"CODEX_HOME": "profiles/./codex/"}
    entries = show("Codex relative profile resolves from Git root", "codex", cwd=nested, extra=overrides)
    target(entries, {"engine": "codex", "home": str(root / "profiles/codex")})
    for content, label in [("\ufeff[mcp_servers]", "BOM"), (b"\xff", "non-UTF-8"), ("[broken", "malformed TOML"),
                           (b" " * ((1 << 20) + 1), "over-bound config")]:
        write(profile, "config.toml", content)
        assert show(f"Codex {label}", "codex", completeness="partial", extra=overrides) == []
    print(f"v1.7.14 {RELEASE}: {count} paired process checks passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--repo", type=Path, default=Path.cwd())
    parser.add_argument("--native", type=Path, required=True)
    parser.add_argument("--venv-python", type=Path, default=Path(sys.executable))
    args = parser.parse_args()
    repo = args.repo.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="oah-capabilities-", dir=repo) as scratch:
        replay(Path(scratch).resolve(strict=True), repo, args.native.resolve(strict=True),
               args.venv_python.resolve(strict=True))
