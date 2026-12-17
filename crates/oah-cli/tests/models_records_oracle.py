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
import tomllib


RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
PRIVATE = "synthetic-private-계약-🧪"
HASH = "sha256:" + "a" * 64
TOP_KEYS = {
    "format", "run_id", "axes", "stage", "engine", "tier", "tier_source", "rule_tier", "jev_tier",
    "jev_confidence", "jev_status", "tier_floor_raised", "model_judge", "model_judge_confidence",
    "model_choice", "outcome", "unreadable", "not_recorded", "hashed",
}
PAIR_KEYS = {"model", "effort"}


def capture(argv, cwd, env):
    result = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, timeout=30)
    return result.returncode, result.stdout, result.stderr


def checked(argv, cwd=None, env=None):
    code, stdout, stderr = capture(argv, cwd, env)
    assert code == 0, (argv, code, stdout, stderr)
    return stdout


def assert_native_version(native, cwd, env):
    checkout = Path(__file__).resolve().parents[3]
    with (checkout / "Cargo.toml").open("rb") as manifest:
        version = tomllib.load(manifest)["workspace"]["package"]["version"]
    expected = f"oah {version}".encode("ascii")
    actual = checked([native, "--version"], cwd, env).strip()
    assert actual == expected, ("native --version", expected, actual)


def link(path, target, *, directory):
    if os.name == "nt" and directory:
        checked([os.environ["COMSPEC"], "/d", "/c", "mklink", "/J", str(path), str(target)])
    else:
        path.symlink_to(target, target_is_directory=directory)


def snapshot(root):
    entries = {}
    for directory, folders, files in os.walk(root):
        for name in folders + files:
            path = Path(directory) / name
            key = path.relative_to(root).as_posix()
            if path.is_symlink() or path.is_junction():
                entries[key] = ("link", os.readlink(path))
                if name in folders:
                    folders.remove(name)
            elif path.is_file():
                info = path.stat()
                entries[key] = ("file", info.st_mode, info.st_mtime_ns, hashlib.sha256(path.read_bytes()).hexdigest())
            else:
                entries[key] = ("directory",)
    return entries


def add_run(state, n, value=None, *, raw=None, task="synthetic"):
    folder = state / "runs" / task / f"r20260102T030405Z-{n:08x}"
    folder.mkdir(parents=True)
    if raw is not None or value is not None:
        (folder / "result.json").write_bytes(raw if raw is not None else json.dumps(value).encode("ascii"))
    return folder


def sample():
    low = {"model": "gpt-6-luna", "effort": "medium", "source": PRIVATE}
    high = {"model": "gpt-6.1-sol", "effort": "high"}
    return dict(
        stage="initial", engine="codex", tier="high", tier_source="jev", rule_tier="medium", jev_tier="high",
        jev_confidence=0.87654, jev_status="used", jev_truncated=False, tier_floor_raised=True,
        model_judge="rejected(below-floor)", model_judge_confidence=1, status="finished",
        exit_code=0, timed_out=False, duration_s=1.25e-5,
        axes=dict(kind="implementation", intensity="medium", reasoning="high", risk="normal", note=PRIVATE),
        model_choice=dict(mode="scored", floor=dict(high, tier="medium"),
                          candidates=[[low["model"], low["effort"]], high],
                          excluded={high["model"]: "not-allowed", low["model"]: "above-cap"},
                          deterministic=low, proposal=None, requested=high, provider=PRIVATE),
        prompt=PRIVATE, task=PRIVATE, command=[PRIVATE], cwd=PRIVATE, worker_output=PRIVATE,
        warnings=[PRIVATE], error=PRIVATE, provider=PRIVATE,
    )


def check_allowlist(stdout):
    assert PRIVATE.encode() not in stdout and b"synthetic-private" not in stdout, stdout
    for raw in stdout.splitlines():
        row = json.loads(raw)
        assert row.keys() == TOP_KEYS, row
        if isinstance(row["axes"], dict):
            assert row["axes"].keys() == {"kind", "intensity", "reasoning", "risk"}
        if row["outcome"] is not None:
            assert row["outcome"].keys() == {"status", "exit_code", "timed_out", "duration_s"}
        choice = row["model_choice"]
        if isinstance(choice, dict):
            assert choice.keys() == {"mode", "floor", "candidates", "excluded", "deterministic", "proposal", "requested"}
            for pair in [choice["deterministic"], choice["proposal"], choice["requested"],
                         *(choice["candidates"] if isinstance(choice["candidates"], list) else [])]:
                if isinstance(pair, dict):
                    assert pair.keys() == PAIR_KEYS
            if isinstance(choice["floor"], dict):
                assert choice["floor"].keys() == PAIR_KEYS | {"tier"}
            for exclusion in choice["excluded"] if isinstance(choice["excluded"], list) else []:
                assert exclusion.keys() == {"model", "rule"}


def fixtures(root, source, native):
    home, repo, outside, no_git = (root / name for name in ("home", "repo", "outside", "empty-path"))
    for path in (home, repo, outside, no_git):
        path.mkdir()
    git = shutil.which("git")
    assert git is not None
    if os.name == "nt":
        git_path = Path(git).parent
    else:
        git_path = root / "git-only"
        git_path.mkdir()
        link(git_path / "git", Path(git), directory=False)
    assert not any(shutil.which(program, path=str(git_path)) for program in ("claude", "codex", "python", "python3"))
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR", "PATHEXT") if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"), PATH=str(git_path),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_CEILING_DIRECTORIES=str(root),
               NO_COLOR="1", PYTHON_COLORS="0",
               PYTHONUTF8="1", PYTHONIOENCODING="utf-8", COLUMNS="80")
    ref_env = dict(env, PYTHONPATH=str(source / "src"))
    native_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(root / "unusable-python"))
    oracle = [sys.executable, "-S", "-B", "-m", "oah"]
    assert checked([*oracle, "--version"], outside, ref_env).strip() == b"oah 1.7.14"
    assert_native_version(native, outside, env)
    checked([git, "init", "-q", str(repo)], outside, env)
    artifacts = []

    def compare(label, *args, cwd=repo, code=0, **overrides):
        before = snapshot(root)
        left = capture([*oracle, "models", *args], cwd, ref_env | overrides)
        assert snapshot(root) == before, (label, "reference changed fixture")
        right = capture([native, "models", *args], cwd, native_env | overrides)
        assert snapshot(root) == before, (label, "native changed fixture")
        if left != right:
            import difflib
            for stream, expected, actual in zip(("stdout", "stderr"), left[1:], right[1:]):
                sys.stderr.writelines(difflib.unified_diff(expected.decode().splitlines(True), actual.decode().splitlines(True),
                                                           f"{label} pinned {stream}", f"{label} native {stream}"))
        assert left == right and right[0] == code, (label, left[0], right[0], code)
        if "export" in args and code == 0 and not any(flag in args for flag in ("-h", "--help")):
            check_allowlist(right[1])
        artifacts.append(dict(case=label, args=args, exit=right[0], stdout=right[1].decode(), stderr=right[2].decode()))
        return right

    def formats(label, **kwargs):
        for args in (("report",), ("report", "--json"), ("export",)):
            compare(f"{label}: {' '.join(args)}", *args, **kwargs)

    formats("empty unborn repository")
    compare("relative Unicode state path", "report", "--json", OAH_STATE_DIR="./résultats-한글-🧪//./")
    compare("no Git worktree with override", "report", "--json", cwd=outside, code=69, OAH_STATE_DIR=str(root / "unused"))
    compare("Git missing", "export", code=69, PATH=str(no_git))

    for args, code in (
        (("--json", "report"), 0), (("report", "--json", "--js"), 0), (("--json", "export"), 0),
        (("--", "report"), 0), (("--refresh", "report"), 2), (("--re", "export"), 2),
        (("report", "--refresh"), 2), (("--refresh", "export", "--json"), 2),
        (("report", "--", "--json"), 2), (("--json=true", "report"), 2), (("report", "--json=true"), 2),
        (("--bad", "report", "--bad2"), 2), (("--refresh", "report", "--help"), 0),
        (("report", "--bad", "--help"), 0), (("export", "-h"), 0), (("--help", "report"), 0),
    ):
        compare("options: " + " ".join(args), *args, cwd=outside if code == 2 or "--help" in args or "-h" in args else repo, code=code)

    state = repo / ".git" / "oah"
    record = sample()
    add_run(state, 1, record)
    formats("populated default source state")

    checked([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "fixture",
             "--allow-empty"], repo, env)
    worktree = root / "linked worktree"
    checked([git, "worktree", "add", "-q", "--detach", str(worktree), "HEAD"], repo, env)
    nested = worktree / "nested folder"
    nested.mkdir()
    formats("shared Git state from linked worktree subdirectory", cwd=nested)
    compare("empty override uses common Git state", "report", OAH_STATE_DIR="")

    mixed = root / "résultats-한글-🧪"
    (mixed / "runs" / "noise!").mkdir(parents=True)
    task = mixed / "runs" / "alpha"
    task.mkdir()
    (task / ".new.tmp").mkdir()
    (task / "intent-binding.json").write_bytes(b"{}")
    (task / "other").write_bytes(b"noise")
    legacy = dict(stage="review", engine="claude", tier="medium", tier_source=None, status="queued")
    add_run(mixed, 1, legacy, task="alpha")
    add_run(mixed, 2, dict(legacy, model_judge="used", model_choice=None), task="alpha")
    prior = {key: value for key, value in record.items() if key not in ("model_judge_confidence", "tier_floor_raised")}
    base_choice = record["model_choice"]
    assert isinstance(base_choice, dict)
    add_run(mixed, 3, dict(prior, jev_confidence=0.00009999, jev_status="below-threshold 0.0001"), task="alpha")
    add_run(mixed, 4, dict(record, stage="correction", engine="claude", jev_confidence=None,
                          jev_status="below-threshold none", model_judge="unused(error: RuntimeError)",
                          model_judge_confidence=None, model_choice=dict(base_choice, requested={"model": HASH, "effort": "high"})), task="alpha")
    add_run(mixed, 1, dict(legacy, tier_floor_raised=HASH, model_judge_confidence=0.2), task="zeta")
    formats("mixed versions on an absolute Unicode override", OAH_STATE_DIR=str(mixed))

    malformed = root / "malformed"
    task = malformed / "runs" / "alpha"
    for n, raw in enumerate((b"{", b"[]", b'{"stage":"\xff"}', b"null", b'{"stage":"initial","engine":false}',
                             b'{"stage":"unknown","engine":"codex"}', b'{"engine":"codex"}',
                             b'{"stage":"initial","engine":"codex","ignored":"\\q"}'), 1):
        add_run(malformed, n, raw=raw, task="alpha")
    add_run(malformed, 9, task="alpha")
    (task / "r20260102T030405Z-0000000a").write_bytes(b"not a directory")
    (add_run(malformed, 11, task="alpha") / "result.json").mkdir()
    original = add_run(root / "alias-target", 1, record)
    link(task / "r20260102T030405Z-0000000c", original, directory=True)
    link(malformed / "runs" / "linked-task", original.parent, directory=True)
    if os.name != "nt":
        link(add_run(malformed, 13, task="alpha") / "result.json", original / "result.json", directory=False)
    add_run(malformed, 14, dict(record, jev_confidence=0.9, jev_status="below-threshold 0.8", tier_floor_raised=[],
                               model_choice=dict(base_choice, requested={"model": PRIVATE}, candidates=[[], 3, HASH])))
    add_run(malformed, 15, raw=b'{"stage":"initial","engine":"codex","duration_s":Infinity,"exit_code":-0,"ignored":NaN}')
    add_run(malformed, 16, raw=b'{"stage":"initial","engine":"codex","duration_s":18446744073709551616000,"exit_code":-18446744073709551616}')
    add_run(malformed, 17, raw=b'{"stage":"initial","engine":"codex","duration_s":-Infinity,"exit_code":' + b"9" * 4301 + b"}")
    formats("malformed records and linked paths", OAH_STATE_DIR=str(malformed))
    refused = root / "refuse-linked-runs"
    refused.mkdir()
    link(refused / "runs", original.parent.parent, directory=True)
    compare("refuse linked runs root before output", "report", "--json", code=69, OAH_STATE_DIR=str(refused))
    compare("refuse linked runs root for export", "export", code=69, OAH_STATE_DIR=str(refused))
    (root / "not-a-state-folder").write_bytes(b"file")
    file_state = str(root / "not-a-state-folder")
    file_state_code = 0 if os.name == "nt" else 69
    compare("file-valued state root report", "report", code=file_state_code, OAH_STATE_DIR=file_state)
    compare("file-valued state root export", "export", code=file_state_code, OAH_STATE_DIR=file_state)

    unicode_state = root / "unicodé"
    odd_pair = {"model": PRIVATE, "effort": "높음-\ud800"}
    choice = dict(base_choice, floor=dict(odd_pair, tier="한글"), requested=odd_pair,
                  deterministic=odd_pair, excluded={"🧪": "not-allowed", "\udc00": PRIVATE}, candidates=[odd_pair])
    add_run(unicode_state, 1, dict(record, model_choice=choice, tier_source="규칙", status=PRIVATE), task="alpha")
    add_run(unicode_state, 2, raw=b'{"stage":"review","stage":"initial","engine":"codex","model_judge":"used",'
            b'"model_choice":{"excluded":{"z":"above-cap","a":"below-floor","z":"not-allowed"}}}', task="alpha")
    add_run(unicode_state, 3, dict(record, jev_status="below-threshold \ud800"), task="alpha")
    formats("Unicode and lone surrogate records", OAH_STATE_DIR=str(unicode_state))
    last = json.loads(artifacts[-1]["stdout"].splitlines()[0])
    expected = hashlib.sha256(odd_pair["effort"].encode("utf-8", "surrogatepass")).hexdigest()
    assert last["model_choice"]["requested"]["effort"] == f"sha256:{expected}", last

    assert checked([native, "models", "report"], repo, env).startswith(b"oah models report")
    assert json.loads(checked([native, "models", "export"], repo, env))["run_id"].endswith("00000001")
    return artifacts


def main():
    parser = argparse.ArgumentParser(description="Compare native model record commands with pinned public v1.7.14")
    parser.add_argument("--native", type=Path, required=True)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    git = ["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf", "-C", str(Path(__file__).resolve().parents[3])]
    assert checked([*git, "rev-parse", f"{RELEASE}:src/oah"]).decode().strip() == SOURCE_TREE
    archive = checked([*git, "archive", "--format=tar", RELEASE, "src/oah"])
    native = args.native.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="model-records-", dir=native.parent) as directory:
        root = Path(directory).resolve()
        source = root / "source"
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(source, filter="data")
        outcomes = fixtures(root, source, native)
    if args.output:
        args.output.write_text(json.dumps(dict(release=RELEASE, source_tree=SOURCE_TREE, outcomes=outcomes), indent=2), encoding="utf-8")
    print(f"{len(outcomes)} exact outcomes against {RELEASE}, plus 3 native routing checks")


if __name__ == "__main__":
    main()
