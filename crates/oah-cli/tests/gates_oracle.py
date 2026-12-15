import argparse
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

RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
UNLAZY = "16671491f6679ad9378f52604d3bc2415b4120c7"

RUNNABLE = (
    '- [ ] G1: the marker exists\n'
    '  CHECK: node -e "require(\'node:fs\').writeFileSync(\'executed-check\', \'yes\')"\n'
    '  EXPECT: marker present\n'
    '  EVIDENCE: pending\n'
)
MANUAL = "- [x] G1: the wording is reviewed\n  EVIDENCE: review 42\n"


def run(argv, *, cwd, env=None):
    result = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, timeout=30, text=True, encoding="utf-8")
    return result.returncode, result.stdout, result.stderr


def checked(argv, *, cwd, env=None):
    code, stdout, stderr = run(argv, cwd=cwd, env=env)
    assert code == 0, (argv, code, stdout, stderr)
    return stdout


def fixture_python(root, source):
    prefix = root / "venv"
    checked([sys.executable, "-B", "-m", "venv", "--without-pip", str(prefix)], cwd=root)
    python = prefix / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
    packages = checked([python, "-B", "-c", "import sysconfig; print(sysconfig.get_path('purelib'))"], cwd=root)
    (Path(packages.strip()) / "pinned_oah.pth").write_text(str(source / "src") + "\n", encoding="utf-8")
    return python


def inventory(root):
    return {str(path.relative_to(root)): path.read_bytes() for path in root.rglob("*")
            if ".git" not in path.relative_to(root).parts and path.is_file()}


def replay(root, repo_source, native, unlazy):
    git = shutil.which("git")
    node = shutil.which("node")
    assert git and node
    assert checked([git, "rev-parse", "HEAD"], cwd=unlazy).strip() == UNLAZY
    git_source = [git, "-c", "core.autocrlf=false", "-c", "core.eol=lf"]
    assert checked([*git_source, "rev-parse", f"{RELEASE}:src/oah"], cwd=repo_source).strip() == SOURCE_TREE
    archive = subprocess.check_output([*git_source, "archive", "--format=tar", RELEASE, "src/oah"], cwd=repo_source)
    source = root / "source"
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(source, filter="data")
    python = fixture_python(root, source)
    repo = root / "work tree"
    repo.mkdir()
    checked([git, "init", "-q"], cwd=repo)
    state = root / "state"
    state.mkdir(mode=0o700)
    env = {key: value for key, value in os.environ.items() if key not in {
        "OPEN_AGENT_HARNESS_PYTHON", "_OAH_PYTHON_HANDOFF", "NODE_OPTIONS", "PYTHONPATH",
    }}
    env.update(OAH_HOME=str(root / "home"), OAH_STATE_DIR=str(state), OAH_UNLAZY_DIR=str(unlazy),
               OAH_NODE=json.dumps([node]), PYTHONDONTWRITEBYTECODE="1")
    source_cli = [python, "-B", "-m", "oah"]
    compared = []

    def compare(name, args, *, options=None, code=None):
        before = inventory(repo)
        state_before = inventory(state)
        case_env = dict(env if options is None else options)
        source_result = run([*source_cli, "gates", *args], cwd=repo, env=case_env)
        after_source = inventory(repo)
        if args[0] == "new" and source_result[0] == 0:
            created = set(after_source) - set(before)
            assert len(created) == 1
            for path in created:
                (repo / path).unlink()
        else:
            assert before == after_source, name
        native_result = run([native, "gates", *args], cwd=repo, env=case_env)
        assert source_result == native_result, (name, source_result, native_result)
        if code is not None:
            assert native_result[0] == code, (name, native_result)
        assert inventory(repo) == after_source and inventory(state) == state_before, name
        assert not (repo / "executed-check").exists(), name
        compared.append(name)
        return native_result

    missing_tool = dict(env, OAH_UNLAZY_DIR=str(root / "missing"))
    compare("missing-ledger", ["status", "trial"], code=1)
    compare("create-template", ["new", "trial"], code=0)
    compare("already-exists", ["new", "trial"], code=1)
    compare("invalid-task", ["new", "../trial"], code=1)
    compare("template-status-structural", ["status", "trial"], options=missing_tool, code=1)
    compare("template-status-configured", ["status", "trial"], code=1)
    compare("template-lint-configured", ["lint", "trial", "--strict"], code=0)
    compare("template-lint-structural", ["lint", "trial", "--strict"], options=missing_tool, code=0)

    ledger = repo / "another ledger.md"
    status = ["status", "trial", "--ledger", ledger.name]
    lint = ["lint", "trial", "--ledger", ledger.name]
    ledger.write_text(RUNNABLE, encoding="utf-8")
    compare("unchecked-tool-status", status, code=1)
    compare("unchecked-tool-lint", lint, code=0)
    payload = ["unlazy.gate-definition", 1, RUNNABLE.splitlines()[1].split(": ", 1)[1], "marker present", None]
    digest = hashlib.sha256(json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode()).hexdigest()
    evidence = (f"automatic-evidence=v1; definition-sha256={digest}; exit=0; EXPECT=matched; "
                f"output-sha256={'a' * 64}; output-bytes=0; shell=sh")
    ledger.write_text(RUNNABLE.replace("[ ]", "[x]").replace("pending", evidence), encoding="utf-8")
    assert "verdict=met" in compare("automatic-current", status, code=1)[1]
    ledger.write_text(ledger.read_text().replace("marker present", "changed EXPECT"), encoding="utf-8")
    assert "G1 stale-unmet" in compare("automatic-stale", status, options=missing_tool, code=1)[1]

    ledger.write_bytes(MANUAL.replace("\n", "\r\n").encode())
    compare("manual-structural", status, options=missing_tool, code=0)
    assert "binding=missing" in compare("manual-unbound", status, code=1)[1]
    compare("strict-lint-findings", [*lint, "--strict"], code=1)
    ledger.write_text(RUNNABLE.replace("marker present", "/[/"), encoding="utf-8")
    compare("invalid-expect-status", status, code=1)
    compare("invalid-expect-lint", lint, code=69)
    ledger.write_text(MANUAL + '- [ ] G2: CI verifies all builds\n'
                      'ABANDON: G2 ci-check: "private build (1/2)" "private build (2/2)" later\n', encoding="utf-8")
    for label, options in (("structural", missing_tool), ("configured", env)):
        shown = compare(f"deferred-{label}", status, options=options, code=1)
        assert "OAH_GATE_DEFERRED G2 checks=2" in shown[1] and "private build" not in "".join(shown[1:])
    ledger.write_text(MANUAL + 'ABANDON: G1 transferred to the owner\n', encoding="utf-8")
    assert "OAH_GATE_DEFERRED" not in compare("ordinary-abandon", status, code=1)[1]
    ledger.write_text(MANUAL + 'ABANDON: G1 ci-check: "unfinished name\n', encoding="utf-8")
    compare("malformed-ci-structural", status, options=missing_tool, code=1)
    compare("malformed-ci-configured", status, code=1)
    compare("malformed-ci-lint-structural", lint, options=missing_tool, code=1)
    ledger.write_text(MANUAL, encoding="utf-8")
    compare("invalid-node-configuration", status, options=dict(env, OAH_NODE="not JSON"), code=69)
    compare("node-options-refused", status, options=dict(env, NODE_OPTIONS="--no-warnings"), code=69)
    git_only = root / "git-only"
    git_only.mkdir()
    (git_only / Path(git).name).symlink_to(git)
    compare("missing-node", status, options=dict(env, OAH_NODE="", PATH=str(git_only)), code=0)

    unpinned = root / "unlazy-files-only"
    shutil.copytree(unlazy / "scripts", unpinned / "scripts")
    compare("checkout-required", status, options=dict(env, OAH_UNLAZY_DIR=str(unpinned)), code=69)
    compare("check-source-help", ["check", "--help"], options=dict(env, OPEN_AGENT_HARNESS_PYTHON=str(python)), code=0)
    binding_fixture = (
        "import os\n"
        "from pathlib import Path\n"
        "from oah.gates.bindings import BindingStore\n"
        "from oah.gates.check import _gate_digests, collect_inputs, ledger_key, tool_versions\n"
        "from oah.gates.ledger import parse_ledger\n"
        "root = Path.cwd()\n"
        "ledger = root / 'another ledger.md'\n"
        "store = BindingStore(Path(os.environ['OAH_STATE_DIR']), 'trial')\n"
        "gate = parse_ledger(ledger).gates[0]\n"
        "manifest = collect_inputs(root, [ledger], store, tools=tool_versions(Path(os.environ['OAH_UNLAZY_DIR'])))\n"
        "store.replace(ledger_key(root, ledger), {gate.id: dict(_gate_digests(gate), inputs=manifest.digest_for(gate.inputs))})\n"
    )
    checked([python, "-B", "-c", binding_fixture], cwd=repo, env=env)
    current = run([*source_cli, "gates", *status], cwd=repo, env=env)
    assert current[0] == 0 and "binding=fresh" in current[1], current
    legacy_cases = []
    snapshot = inventory(state)
    for name, options in (
        ("legacy-without-python", env),
        ("legacy-with-pinned-python", dict(env, OPEN_AGENT_HARNESS_PYTHON=str(python))),
        ("legacy-with-invalid-python", dict(env, OPEN_AGENT_HARNESS_PYTHON=str(root / "missing-python"))),
    ):
        result = run([native, "gates", *status], cwd=repo, env=options)
        assert result[0] == 1 and "binding=stale" in result[1] and not result[2], result
        assert inventory(state) == snapshot, name
        legacy_cases.append(name)
    return compared, legacy_cases + native_bindings(root, repo, state, env, python, native, git, node, unlazy)


def write_native_fixture(ledger, native, git, node, shell, unlazy):
    from oah.gates.bindings import BindingStore
    from oah.gates.check import _gate_digests, collect_inputs, ledger_key, tool_versions
    from oah.gates.ledger import parse_ledger

    def digest(data):
        return hashlib.sha256(data).hexdigest()

    def digest_json(data):
        return digest(json.dumps(data, ensure_ascii=False, separators=(",", ":"), sort_keys=True).encode())

    def command(path):
        path = path.resolve(strict=True)
        mode = path.stat().st_mode if os.name != "nt" else (0o100644 if path.stat().st_mode & 0o200 else 0o100444)
        return digest_json([[digest(os.fsencode(path)), mode, digest(path.read_bytes())]])

    root = Path.cwd()
    store = BindingStore(Path(os.environ["OAH_STATE_DIR"]), "trial")
    manifest = collect_inputs(root, [ledger], store, env_names=["GATE_FLAVOR"], tools=tool_versions(unlazy))
    environment = dict(manifest.environment)
    environment.pop("python")
    environment.pop("runtime:python")
    environment["platform"] = {"win32": "windows", "darwin": "macos"}.get(sys.platform, sys.platform)
    environment["runtime:git"] = command(git)
    environment["runtime:oah-native"] = command(native)
    environment["runtime:node"] = command(node)
    environment["runtime:shell"] = command(shell)
    scripts = [
        "gate-check.mjs", "gate-lint.mjs", "stop-hook.mjs", "lib/gates.mjs", "lib/dispatch.mjs",
        "lib/process-tree.mjs", "lib/check-supervisor.mjs", "lib/regex-worker.mjs",
    ]
    environment["tool:unlazy"] = digest_json([
        UNLAZY, {"scripts/" + path: digest((unlazy / "scripts" / path).read_bytes()) for path in scripts},
    ])

    def bind(gate):
        inputs = digest_json({
            "v": 2, "prefixes": "*" if gate.inputs is None else sorted(gate.inputs),
            "environment": sorted(environment.items()),
            "files": [file for file in manifest.files if gate.inputs is None or any(
                file[0] == prefix or file[0].startswith(prefix.rstrip("/") + "/") for prefix in gate.inputs
            )],
        })
        return dict(_gate_digests(gate), inputs=inputs)

    store.replace(ledger_key(root, ledger), {gate.id: bind(gate) for gate in parse_ledger(ledger).gates
                                            if gate.id in ("Z9", "A1", "A4")})


def native_bindings(root, repo, state, env, python, native, git, node, unlazy):
    ledger = repo / "custom [ledger].md"
    full = "- [x] Z9: full scope\n  EVIDENCE: review 99\n"
    scoped = "- [x] A1: source scope\n  OAH-INPUTS: src, lib\n  EVIDENCE: review 42\n"
    abandoned = "- [ ] A2: transferred\nABANDON: A2 handed to the owner\n"
    missing = "- [x] A3: never bound\n  EVIDENCE: review 43\n"
    runnable = RUNNABLE.replace("G1:", "A4:").replace("[ ]", "[x]")
    payload = ["unlazy.gate-definition", 1, runnable.splitlines()[1].split(": ", 1)[1], "marker present", None]
    definition = hashlib.sha256(json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode()).hexdigest()
    evidence = (f"automatic-evidence=v1; definition-sha256={definition}; exit=0; EXPECT=matched; "
                f"output-sha256={'a' * 64}; output-bytes=0; shell=sh")
    runnable = runnable.replace("pending", evidence)
    original = full + scoped + runnable
    ledger.write_text(original, encoding="utf-8")
    (repo / ".oah/config.toml").write_text('[gates]\ninput_env = ["GATE_FLAVOR"]\n', encoding="utf-8")
    (repo / "src").mkdir()
    tracked = repo / "src/main.txt"
    tracked.write_text("alpha\n", encoding="utf-8")
    checked([git, "add", "--", "src/main.txt"], cwd=repo)
    (repo / ".gitignore").write_text("ignored\n", encoding="utf-8")
    (repo / "src/ignored").write_text("before", encoding="utf-8")
    other = repo / "src-other"
    other.write_text("before", encoding="utf-8")
    generated = repo / ".oah/tasks/trial/GATES.summary.md"
    generated.write_text("before", encoding="utf-8")
    hook_state = repo / ".unlazy-hook-state.json"
    hook_state.write_text("before", encoding="utf-8")
    side_ledger = repo / "other [gate].md"
    side_ledger.write_text("before", encoding="utf-8")
    lease = {
        "task": "trial", "agent": "codex", "id": "fixture", "generation": 1,
        "worktree": str(repo), "branch": "main", "scope": ["src"], "gates": [side_ledger.name],
        "note": "", "created_at": "2026-01-01T00:00:00Z", "expires_at": "2999-01-01T00:00:00Z",
    }
    leases = state / "leases.json"
    leases.write_text(json.dumps({"version": 1, "leases": [lease]}), encoding="utf-8")
    shell = root / ("shell.exe" if os.name == "nt" else "shell")
    shutil.copy(os.environ.get("ComSpec", "C:/Windows/System32/cmd.exe") if os.name == "nt" else "/bin/sh", shell)
    options = dict(env, GATE_FLAVOR="original-private-fixture", NODE_GATE_FIXTURE="node-value", UNLAZY_SHELL=str(shell))
    args = [native, "gates", "status", "trial", "--ledger", ledger.name]
    bindings = state / "gates/trial/bindings.json"
    tested = []
    fresh = ["Z9:fresh", "A1:fresh", "A4:fresh"]

    def bind():
        checked([python, "-B", Path(__file__).resolve(), "--emit-native-fixture",
                 ledger, native, git, node, shell, unlazy], cwd=repo, env=options)

    def status(name, expected, *, environment=None, command=None, code=1, diagnostic=""):
        before = inventory(repo), inventory(state)
        result = run(command or args, cwd=repo, env=options if environment is None else environment)
        found = [line.split()[1] + ":" + line.split()[2].removeprefix("binding=")
                 for line in result[1].splitlines() if line.startswith("OAH_GATE ")]
        assert result[0] == code and found == expected and result[2].startswith(diagnostic), (name, result)
        assert before == (inventory(repo), inventory(state)), name
        assert not (repo / "executed-check").exists() and "original-private-fixture" not in str(result), name
        tested.append(name)

    bind()
    first = bindings.read_bytes()
    bind()
    assert first == bindings.read_bytes()
    status("native-current-and-ledger-order", fresh, code=0)
    status("native-never-hands-off", fresh, environment=dict(options, OPEN_AGENT_HARNESS_PYTHON="missing"), code=0)
    for path in [repo / "src/ignored", generated, hook_state, side_ledger]:
        path.write_text("after", encoding="utf-8")
    (repo / ".unlazy").mkdir()
    (repo / ".unlazy/transient").write_text("generated", encoding="utf-8")
    status("generated-ignored-and-declared-ledgers", fresh, code=0)
    other.write_text("changed outside src", encoding="utf-8")
    status("boundary-aware-prefixes", ["Z9:stale", "A1:fresh", "A4:stale"])
    other.write_text("before", encoding="utf-8")
    tracked.write_text("changed\n", encoding="utf-8")
    stale = [gate.replace(":fresh", ":stale") for gate in fresh]
    status("tracked-bytes-change", stale)
    tracked.unlink()
    status("tracked-deletion", stale)
    tracked.write_text("alpha\n", encoding="utf-8")
    if os.name != "nt":
        mode = tracked.stat().st_mode
        tracked.chmod(mode | 0o111)
        status("tracked-executable-bit", stale)
        tracked.chmod(mode)
    untracked = tracked.with_name("added")
    untracked.write_text("addition", encoding="utf-8")
    status("untracked-addition", stale)
    untracked.unlink()
    status("configured-environment-change", stale, environment=dict(options, GATE_FLAVOR="different"))
    status("node-environment-change", stale, environment=dict(options, NODE_GATE_FIXTURE="different"))
    shell_bytes = shell.read_bytes()
    shell.write_bytes(shell_bytes + b"changed")
    status("same-path-shell-bytes-change", stale)
    shell.write_bytes(shell_bytes)
    alias = root / native.name
    shutil.copy2(native, alias)
    status("native-executable-transition", stale, command=[alias, *args[1:]])
    ledger.write_text(original.replace("review 42", "review 44"), encoding="utf-8")
    status("evidence-change", ["Z9:fresh", "A1:stale", "A4:fresh"])
    ledger.write_text(original.replace("source scope", "source scope changed"), encoding="utf-8")
    status("title-change", ["Z9:fresh", "A1:stale", "A4:fresh"])
    ledger.write_text(original.replace("src, lib", "lib, src"), encoding="utf-8")
    status("ordered-prefix-declaration", ["Z9:fresh", "A1:stale", "A4:fresh"])
    ledger.write_text(original.replace("marker present", "different expectation"), encoding="utf-8")
    status("definition-change", ["Z9:fresh", "A1:fresh", "A4:stale"])
    ledger.write_text(original + abandoned + missing, encoding="utf-8")
    status("abandoned-and-missing", [*fresh, "A2:abandoned", "A3:missing"])
    ledger.write_text(original, encoding="utf-8")
    invalid = json.loads(first)
    invalid["ledgers"][ledger.name]["A1"] = "malformed entry"
    bindings.write_text(json.dumps(invalid), encoding="utf-8")
    status("malformed-binding-entry", ["Z9:fresh", "A1:stale", "A4:fresh"])
    invalid["version"] = 9
    bindings.write_text(json.dumps(invalid), encoding="utf-8")
    status("invalid-binding-document", [], code=69, diagnostic="OAH_STATE_CORRUPT:")
    bindings.write_bytes(first)
    lease["design"] = [{"invalid": "an open lease has malformed Design authority"}]
    leases.write_text(json.dumps({"version": 1, "leases": [lease]}), encoding="utf-8")
    status("invalid-design-provenance", stale)
    del lease["design"]
    leases.write_text(json.dumps({"version": 1, "leases": [lease]}), encoding="utf-8")
    ledger.write_text(original + "ABANDON: A4 ci-check: \"unterminated\n", encoding="utf-8")
    status("invalid-ledger", [])
    ledger.write_text(original, encoding="utf-8")
    bindings.unlink()
    status("missing-binding-file", [gate.replace(":fresh", ":missing") for gate in fresh])
    return tested


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--native", type=Path, required=True)
    parser.add_argument("--unlazy", type=Path, required=True)
    parser.add_argument("--fixtures", type=Path, required=True)
    args = parser.parse_args()
    repo_source = Path(__file__).resolve().parents[3]
    with tempfile.TemporaryDirectory(prefix="gates-oracle-", dir=args.fixtures.resolve()) as directory:
        compared, native = replay(Path(directory), repo_source, args.native.resolve(), args.unlazy.resolve())
    print(f"{len(compared)} pinned CLI comparisons matched stdout, stderr and exit status: {', '.join(compared)}")
    print(f"{len(native)} native runtime and freshness cases passed: {', '.join(native)}")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--emit-native-fixture"]:
        write_native_fixture(*map(Path, sys.argv[2:]))
    else:
        main()
