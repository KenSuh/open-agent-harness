import argparse
from datetime import datetime
import difflib
from importlib import import_module
import io
import json
import os
from pathlib import Path
import re
import shutil
import sys
import tarfile
import tempfile

ORACLE = import_module("models_records_oracle")
RELEASE, SOURCE_TREE = ORACLE.RELEASE, ORACLE.SOURCE_TREE
capture, checked, link, snapshot = ORACLE.capture, ORACLE.checked, ORACLE.link, ORACLE.snapshot
FIXED = "2099-01-02T03:04:05Z"
OLD = "2001-01-02T03:04:05Z"
DYNAMIC_STAMP = re.compile(rb"20[0-9]{2}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]+)?Z")
TOOLS = (
    "import pathlib, sys\n"
    "from json import loads\n"
    "file, engine, *args = sys.argv\n"
    'row = loads(pathlib.Path(file).with_suffix(".json").read_text())[engine]\n'
    'if args == ["--version"]:\n'
    '    print(row["version"])\n'
    'elif args == ["--help"] and engine == "claude":\n'
    '    print(row["help"])\n'
    "else:\n"
    '    pathlib.Path(file).with_suffix(".unexpected").touch()\n'
    "    sys.exit(77)\n"
)
HELP = "--model <model> Use 'haiku', 'sonnet', 'opus', 'fable' or 'synthetic-new'\n--effort <effort> Effort (low, medium, high, xhigh, max)"
LEVELS = ["low", "medium", "high", "xhigh", "max", "ultra"]


def dump(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data), encoding="utf-8")


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def fixtures(root, source, native):
    home, repo, outside = (root / name for name in ("home", "repo", "outside"))
    for path in (home, repo, outside):
        path.mkdir()
    git = shutil.which("git")
    assert git is not None
    if os.name == "nt":
        git_path = Path(git).parent
    else:
        git_path = root / "git-only"
        git_path.mkdir()
        link(git_path / "git", Path(git), directory=False)
    assert not any(shutil.which(tool, path=str(git_path)) for tool in ("codex", "claude"))
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR", "PATHEXT") if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"),
               CODEX_HOME=str(home / "codex"), PATH=str(git_path),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_CEILING_DIRECTORIES=str(root),
               NO_COLOR="1", PYTHON_COLORS="0", PYTHONUTF8="1", PYTHONIOENCODING="utf-8", COLUMNS="80")
    reference = [sys.executable, "-S", "-B", "-m", "oah"]
    ref_env = dict(env, PYTHONPATH=str(source / "src"))
    native_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(root / "unusable-python"))
    assert checked([*reference, "--version"], outside, ref_env).strip() == b"oah 1.7.14"
    assert checked([native, "--version"], outside, env).strip() == b"oah 1.7.14"
    checked([git, "init", "-q", str(repo)], outside, env)
    state = repo / ".git/oah"
    config = repo / ".oah/config.toml"
    config.parent.mkdir()
    config.write_text("[models]\nfetch_scores = false\n", encoding="utf-8")
    tools = root / "fake_engine.py"
    tools.write_text(TOOLS, encoding="utf-8")
    model_file = home / "codex/models_cache.json"
    outcomes = []

    def invoke(argv, argv_env, args, cwd=repo):
        return capture([*argv, "models", *args], cwd, argv_env)

    def compare(label, *args, cwd=repo, code=0, dynamic=False, keep_state=True):
        backup = root / "old-state"
        if state.exists():
            shutil.copytree(state, backup)
        before = snapshot(state)
        left = invoke(reference, ref_env, args, cwd)
        after = state_data(state, dynamic)
        if snapshot(state) != before:
            if state.exists():
                shutil.rmtree(state)
            if backup.exists():
                shutil.copytree(backup, state)
        right = invoke([native], native_env, args, cwd)
        if backup.exists():
            shutil.rmtree(backup)
        if keep_state:
            assert state_data(state, dynamic) == after, (label, state_data(state, dynamic), after)
        left, right = normalize(left, dynamic), normalize(right, dynamic)
        if left != right:
            for stream, expected, actual in zip(("stdout", "stderr"), left[1:], right[1:]):
                sys.stderr.writelines(difflib.unified_diff(expected.decode().splitlines(True), actual.decode().splitlines(True),
                                                           f"{label} pinned {stream}", f"{label} native {stream}"))
        assert left == right and right[0] == code, (label, left[0], right[0], code)
        outcomes.append(label)
        return json.loads(right[1])["engines"] if "--json" in args and code == 0 else {}

    compare("outside worktree", "--json", cwd=outside, code=69)
    compare("native catalog help", "--help", cwd=outside)
    compare("invalid subcommand", "bogus", cwd=outside, code=2)
    compare("unknown option", "--unknown", cwd=outside, code=2)
    compare("explicit value rejected", "--refresh=yes", cwd=outside, code=2)
    assert capture([native, "help", "models"], outside, native_env) == invoke([native], native_env, ["--help"], outside)
    missing = compare("missing tools", "--json")
    assert all("OAH_ENGINE_MISSING" in row["error"] for row in missing.values()) and not state.exists()

    def write_config(additions: dict[str, str] | None = None):
        prefix = "[models]\nfetch_scores = false\n"
        for engine in ("claude", "codex"):
            argv = [sys.executable, "-I", "-S", "-B", str(tools), engine]
            prefix += f"[engines.{engine}]\ncommand = {json.dumps(argv, ensure_ascii=False)}\n"
            prefix += additions.get(engine, "") if additions else ""
        config.write_text(prefix, encoding="utf-8")

    def write_tools(codex="0.163.0", claude="2.1.318", listing=HELP):
        dump(tools.with_suffix(".json"), {"claude": {"version": claude, "help": listing}, "codex": {"version": codex}})

    def write_codex(*, omit=()):
        rows = [("gpt-6-luna", True, False), ("gpt-6-sol", False, False), ("gpt-6-astra", False, False),
                ("gpt-99-luna", False, True)]
        dump(model_file, {"models": [{"slug": name, "is_default": default, "visibility": "hide" if hidden else "list",
                                      "supported_reasoning_levels": LEVELS} for name, default, hidden in rows if name not in omit]})

    write_config()
    write_tools()
    write_codex()
    catalog_path = state / "models/catalog.json"
    initial = compare("first catalog and resolutions", "--json", dynamic=True)
    assert initial["codex"]["models"][0]["default"] is True
    assert not initial["codex"]["models"][3]["listed"]
    assert initial["claude"]["tiers"]["max"]["floor"]["tier"] == "max"
    for row in read(catalog_path).values():
        datetime.fromisoformat(row["checked_at"].replace("Z", "+00:00"))

    def set_checked(stamp):
        catalog = read(catalog_path)
        for row in catalog.values():
            row["checked_at"] = stamp
        dump(catalog_path, catalog)

    set_checked(FIXED)
    before = snapshot(state)
    fresh = compare("fresh JSON and packaged provenance", "--json")
    assert all(row["refreshed"] is None and "fetched_at" not in row["scores"] for row in fresh.values())
    compare("fresh text and score credit")
    assert snapshot(state) == before
    set_checked(OLD)
    expired = compare("expired catalog", "--json", dynamic=True)
    assert all(row["refreshed"] == "catalog older than 24 h" for row in expired.values())
    set_checked(FIXED)
    write_tools(codex="0.164.0")
    changed = compare("changed CLI version", "--json", dynamic=True)
    assert changed["codex"]["refreshed"] == "CLI version changed 0.163.0 -> 0.164.0"
    assert changed["claude"]["refreshed"] is None

    write_codex(omit=("gpt-6-luna",))
    changes = compare("a rebuild records eligible model changes", "--refresh", "--json", dynamic=True)
    assert any("OAH_MODEL_CHANGED" in warning for warning in changes["codex"]["warnings"])
    write_codex()

    write_config({
        "claude": 'quality_order = ["opus", "sonnet", "haiku"]\n',
        "codex": 'allowed_models = ["gpt-6-luna", "gpt-6-sol", "gpt-6-astra", "unlisted"]\n'
                 '[engines.codex.effort_caps]\ngpt-6-sol = "high"\ngpt-6-luna = "medium"\n'
                 '[engines.codex.tier_pools]\nmedium = ["gpt-6-sol", "gpt-6-luna", "unlisted"]\n'
                 'low = ["gpt-6-luna", "gpt-6-sol"]\nmax = []\n'
                 '[engines.codex.tiers.high]\nmodel = "gpt-6-sol"\n',
    })
    forced = compare("explicit refresh, floors, caps, pins and pools", "--refresh", "--json", dynamic=True)
    codex = forced["codex"]
    assert codex["refreshed"] == "refresh requested" and codex["tiers"]["low"]["mode"] == "pools"
    assert codex["tiers"]["medium"]["excluded"]["unlisted"] == "outside-candidates"
    assert codex["tiers"]["high"]["note"] == "unused(pinned)" and "gpt-6-astra" in codex["unpooled"]
    assert any("OAH_MODEL_ORDER_IGNORED" in warning for warning in forced["claude"]["warnings"])
    set_checked(FIXED)
    compare("configured text and stable catalog")
    stored = catalog_path.read_bytes()
    write_tools(listing="")
    model_file.write_text("not JSON", encoding="utf-8")
    failed = compare("failed explicit refresh retains the old catalog", "--json", "--refresh")
    assert all(row["refreshed"] is None and "OAH_MODELS_REFRESH_FAILED" in row["warnings"][0] for row in failed.values())
    assert stored == catalog_path.read_bytes()
    assert not tools.with_suffix(".unexpected").exists()

    catalog_path.write_bytes(b"{")
    compare("corrupt catalog is preserved", "--refresh", code=69)
    assert catalog_path.read_bytes() == b"{"
    catalog_path.unlink()
    catalog_path.mkdir()
    code, out, error = invoke([native], native_env, ["--refresh", "--json"])
    assert code == 69 and not out and b"OAH_STATE_IO" in error and catalog_path.is_dir()
    catalog_path.rmdir()
    write_tools()
    write_codex()
    log = state / "models/changes.jsonl"
    log.write_bytes(b'{"torn":')
    (state / "models/resolved.json").unlink()
    code, out, error = invoke([native], native_env, ["--refresh", "--json"])
    assert code == 69 and not out and b"OAH_STATE_CORRUPT" in error and log.read_bytes() == b'{"torn":'
    assert not (state / "models/resolved.json").exists()
    assert not tools.with_suffix(".unexpected").exists()
    return outcomes


def normalize(result: tuple[int, bytes, bytes], dynamic: bool) -> tuple[int, bytes, bytes]:
    code, stdout, stderr = result
    if dynamic:
        stdout, stderr = (DYNAMIC_STAMP.sub(b"<time>", stream) for stream in (stdout, stderr))
    return code, stdout, stderr


def state_data(state, dynamic):
    data = {}
    for name in ("models/catalog.json", "models/resolved.json", "models/changes.jsonl"):
        path = state / name
        if path.is_file():
            raw = path.read_bytes()
            if name.endswith(".jsonl"):
                data[name] = [json.loads(line) for line in DYNAMIC_STAMP.sub(b"<time>", raw).splitlines()]
            else:
                if dynamic or name.endswith("resolved.json"):
                    raw = DYNAMIC_STAMP.sub(b"<time>", raw)
                try:
                    data[name] = json.loads(raw)
                except ValueError:
                    data[name] = raw
    return data


def main():
    parser = argparse.ArgumentParser(description="Compare native model catalog commands with pinned public v1.7.14")
    parser.add_argument("--native", type=Path, required=True)
    args = parser.parse_args()
    git = ["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf", "-C", str(Path(__file__).resolve().parents[3])]
    assert checked([*git, "rev-parse", f"{RELEASE}:src/oah"]).decode().strip() == SOURCE_TREE
    archive = checked([*git, "archive", "--format=tar", RELEASE, "src/oah"])
    native = args.native.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="model-catalog-", dir=native.parent) as directory:
        root = Path(directory).resolve()
        source = root / "source"
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(source, filter="data")
        outcomes = fixtures(root, source, native)
    print(f"{len(outcomes)} exact public outcomes against {RELEASE}, plus native help and write failure checks")
    for label in outcomes:
        print(label)


if __name__ == "__main__":
    main()
