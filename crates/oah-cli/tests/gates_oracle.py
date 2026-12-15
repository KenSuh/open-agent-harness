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
    compare("legacy-bound-source-compat", status, options=dict(env, OPEN_AGENT_HARNESS_PYTHON=str(python)), code=0)
    unavailable = run([native, "gates", *status], cwd=repo, env=env)
    assert unavailable[0] == 1 and "binding=stale" in unavailable[1], unavailable
    return compared


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--native", type=Path, required=True)
    parser.add_argument("--unlazy", type=Path, required=True)
    parser.add_argument("--fixtures", type=Path, required=True)
    args = parser.parse_args()
    repo_source = Path(__file__).resolve().parents[3]
    with tempfile.TemporaryDirectory(prefix="gates-oracle-", dir=args.fixtures.resolve()) as directory:
        compared = replay(Path(directory), repo_source, args.native.resolve(), args.unlazy.resolve())
    print(f"{len(compared)} pinned CLI comparisons matched stdout, stderr and exit status: {', '.join(compared)}")


if __name__ == "__main__":
    main()
