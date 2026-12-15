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
TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
PAST = "2020-01-02T03:04:05.123456+00:00"
FUTURE = "2099-01-02T03:04:05+00:00"
TOKEN = "a" * 32
ABSENT = "sha256:" + "1" * 64
POLICY = "source-verification-v1"


def run(argv, directory, env):
    process = subprocess.run(argv, cwd=directory, env=env, capture_output=True, timeout=30)
    return process.returncode, process.stdout, process.stderr


def checked(argv, directory, env):
    code, stdout, stderr = run(argv, directory, env)
    assert code == 0, (argv, code, stdout, stderr)
    return stdout


def digest(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()


def registration(id_, track="doc"):
    doc = track == "doc"
    spec = {
        "provider": "http" if doc else "github",
        "locator": "https://docs.example.invalid/synthetic" if doc else "https://github.com/example/synthetic",
        "track": track, "tag_prefix": "package@" if track == "release" else "",
        "channel": "prerelease" if track == "release" else "stable",
        "ref": "refs/heads/feature/synthetic" if track == "commit" else "",
        "paths": [] if doc else ["docs/café", "src/api.rs"],
        "manifest_path": None if doc else "Cargo.toml",
        "release_order": "published" if track == "release" else "",
        "selection_policy": "release-selection-v2" if track == "release" else None,
        "verification_policy": POLICY,
    }
    return dict(spec, id=id_, registration=TOKEN, registered_at=PAST,
                **{"for": ["p/z", "a/b", "a/b"]},
                spec_digest=digest(json.dumps(spec, ensure_ascii=False, sort_keys=True,
                                              separators=(",", ":")).encode()))


def head(spec, **changes):
    return dict({
        "version": 1, "kind": "oah-source-head", "id": spec["id"], "registration": TOKEN,
        "spec_digest": spec["spec_digest"], "generation": 31, "attempted_at": PAST,
        "confirmed_at": PAST, "outcome": "changed", "problems": [], "failure": None, "retry_after": None,
        "verified": {"snapshot": ABSENT, "at": PAST}, "discovered": None, "seen": None,
        "observation": None, "selection": None,
    }, **changes)


def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data if isinstance(data, bytes) else json.dumps(data, ensure_ascii=False).encode())


def addressed(state, kind, address):
    return state / kind / address[7:9] / (address[7:] + ".json")


def save_record(state, kind, record):
    raw = (json.dumps(record, ensure_ascii=False, sort_keys=True, indent=1) + "\n").encode()
    address = digest(raw)
    write(addressed(state, kind, address), raw)
    return address


def inventory(root):
    items = {}
    for path in root.rglob("*"):
        rel = path.relative_to(root)
        if path.is_symlink():
            items[rel] = ("link", os.readlink(path))
        elif path.is_file():
            try:
                items[rel] = ("bytes", path.read_bytes())
            except PermissionError:
                stat = path.stat()
                items[rel] = ("unreadable", stat.st_mode, stat.st_size, stat.st_mtime_ns)
        elif path.is_dir():
            items[rel] = ("directory",)
    return items


def replay(root, source_repo, native):
    home = root / "home"
    home.mkdir()
    git = shutil.which("git")
    assert git
    env = {key: os.environ[key] for key in ("PATH", "SYSTEMROOT", "WINDIR") if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"),
               XDG_CONFIG_HOME=str(home / "config"), XDG_STATE_HOME=str(home / "state"),
               XDG_CACHE_HOME=str(home / "cache"), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
               GIT_CEILING_DIRECTORIES=str(root), GIT_TERMINAL_PROMPT="0", GIT_ALLOW_PROTOCOL="",
               PYTHONUTF8="1", PYTHONIOENCODING="utf-8",
               COLUMNS="80")
    assert checked([git, "rev-parse", f"{RELEASE}:src/oah"], source_repo, env).decode().strip() == TREE
    archive = checked([git, "-c", "core.autocrlf=false", "-c", "core.eol=lf", "archive", RELEASE, "src/oah"],
                      source_repo, env)
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(root / "release", filter="data")
    reference_env = dict(env, PYTHONPATH=str(root / "release/src"))
    reference = [sys.executable, "-B", "-m", "oah"]
    assert checked([*reference, "--version"], root, reference_env).strip() == b"oah 1.7.14"
    no_python = str(home / "missing" / ("python.exe" if os.name == "nt" else "python3"))
    native_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=no_python)

    repo = root / "repository with spaces"
    repo.mkdir()
    checked([git, "init", "-q", "--template="], repo, env)
    subdir = repo / "subdir"
    subdir.mkdir()
    state_dir = root / "source state"
    state = state_dir / "sources"
    registry = state / "registry.json"
    cases = []

    def compare(name, args, code=0, *, cwd=repo, override: str | None = str(state_dir), extra=None):
        settings = {} if override is None else {"OAH_STATE_DIR": override}
        settings.update(extra or {})
        before = (inventory(repo), inventory(state_dir), inventory(home))
        expected = run([*reference, *args], cwd, dict(reference_env, **settings))
        assert (inventory(repo), inventory(state_dir), inventory(home)) == before, name
        actual = run([native, *args], cwd, dict(native_env, **settings))
        assert (inventory(repo), inventory(state_dir), inventory(home)) == before, name
        if code == 0 and "--json" in args:
            assert expected[0] == actual[0] and expected[2] == actual[2], (name, expected, actual)
            assert json.loads(expected[1]) == json.loads(actual[1]), (name, expected, actual)
        else:
            assert expected == actual, (name, expected, actual)
        assert actual[0] == code, (name, actual)
        cases.append(name)
        return json.loads(actual[1]) if code == 0 and "--json" in args else actual[1]

    compare("sources help outside a repository", ["sources", "--help"], cwd=home)
    compare("list help", ["sources", "list", "--help"], cwd=home)
    compare("show help", ["sources", "show", "--help"], cwd=home)
    compare("top-level missing action", ["sources"], 2)
    compare("unknown sources action", ["sources", "unknown"], 2)
    compare("missing id", ["sources", "show", "--json"], 2)
    compare("invalid option argument", ["sources", "list", "--json=yes"], 2)
    compare("unexpected argument", ["sources", "list", "extra"], 2)
    compare("outside Git", ["sources", "list", "--json"], 69, cwd=home)
    compare("missing Git", ["sources", "list"], 69, extra={"PATH": str(home / "no-bin")})
    compare("empty registry without creating state", ["sources", "list", "--json"])
    assert not state_dir.exists()
    compare("empty text", ["sources", "list"])
    compare("invalid id without traversal", ["sources", "show", "../outside", "--json"], 1)
    compare("quoted id", ["sources", "show", "can't find it"], 1)
    compare("credential redaction", ["sources", "show", "synthetic-secret"], 1,
            extra={"FIXTURE_TOKEN": "synthetic-secret"})
    compare("separator protects option-like id", ["sources", "show", "--", "--json"], 1)
    compare("root and command separators", ["--", "sources", "--", "list", "--json"])

    specs = {key: registration(key, track) for key, track in [
        ("alpha", "release"), ("broken-head", "commit"), ("dirty-snapshot", "doc"),
        ("failed", "doc"), ("future", "doc"), ("missing-head", "doc"), ("old-registration", "doc"),
        ("pointer", "doc"), ("spec-mismatch", "doc"), ("unverified", "doc"),
    ]}
    entries = dict(specs, **{"bad-entry": 1, "invalid/ID": registration("invalid/ID"),
                             "wrong-key": specs["alpha"], "nul": registration("nul"),
                             "bad-digest": dict(registration("bad-digest"), spec_digest=ABSENT)})
    write(registry, {"version": 1, "kind": "oah-sources-registry", "sources": entries})
    previous = ABSENT
    for generation in range(1, 26):
        previous = save_record(state, "observations", {
            "version": 1, "kind": "oah-source-observation",
            "source": {key: specs["alpha"][key] for key in ("id", "registration", "spec_digest")},
            "attempted_at": PAST, "observed_at": PAST, "confirmed_at": PAST, "verified_at": PAST,
            "outcome": "confirmed", "snapshot": ABSENT, "head_generation": generation,
            "selection_observation": None, "verification_policy": POLICY, "previous": previous,
        })
    heads = state / "heads"
    write(heads / "alpha.json", head(specs["alpha"], observation=previous))
    write(heads / "broken-head.json", head(specs["broken-head"], version=2))
    write(heads / "dirty-snapshot.json", head(specs["dirty-snapshot"], verified={"snapshot": ABSENT, "at": PAST}))
    write(addressed(state, "snapshots", ABSENT), b"wrong bytes")
    write(heads / "spec-mismatch.json", head(specs["spec-mismatch"], spec_digest=ABSENT))
    write(heads / "pointer.json", head(specs["pointer"], verified={"snapshot": ABSENT}))
    write(heads / "old-registration.json", head(specs["old-registration"], registration="b" * 32))
    for key, changes in {
        "failed": {"outcome": "failed", "failure": {"since": PAST, "count": 2, "http": 503, "code": "network"}},
        "future": {"confirmed_at": FUTURE},
        "unverified": {"outcome": "unverified"},
    }.items():
        write(heads / f"{key}.json", head(specs[key], verified=None, **changes))

    compare("mixed registry list formatting", ["sources", "list"])
    for key in ["broken-head", "pointer", "spec-mismatch", "bad-entry", "wrong-key", "invalid/ID"]:
        compare(f"malformed {key} from show", ["sources", "show", key, "--json"], 69)
    compare("digest-mismatched snapshot leaves status unknown", ["sources", "show", "dirty-snapshot", "--json"])
    addressed(state, "snapshots", ABSENT).unlink()
    write(heads / "future.json", head(specs["future"], confirmed_at=FUTURE))
    write(heads / "failed.json", head(specs["failed"], outcome="failed", failure={
        "since": PAST, "count": 2, "http": 503, "code": "network",
    }))
    result = compare("freshness and registry entry isolation", ["sources", "list", "--json"])
    assert isinstance(result, dict)
    freshness = {row["source"]["id"]: row["freshness"] for row in result["sources"]}
    assert freshness == {"alpha": "stale", "broken-head": "unknown", "dirty-snapshot": "stale",
                         "failed": "unavailable", "future": "stale", "missing-head": "unknown",
                         "old-registration": "unknown", "pointer": "unknown", "spec-mismatch": "unknown",
                         "unverified": "unverified"}
    compare("missing head", ["sources", "show", "missing-head", "--json"])
    compare("old registration ignores head", ["sources", "show", "old-registration"])
    compare("show text chain", ["sources", "show", "alpha"], cwd=subdir)
    detail = compare("show follows 20 newest observations only", ["sources", "show", "--json", "alpha"])
    assert isinstance(detail, dict)
    assert [record["head_generation"] for record in detail["observations"]] == list(range(25, 5, -1))
    compared = compare("relative state override", ["sources", "show", "alpha", "--json"],
                       cwd=subdir, override=os.path.relpath(state_dir, subdir))
    assert compared == detail

    local_registry = repo / ".git/oah/sources/registry.json"
    write(local_registry, {"version": 1, "kind": "oah-sources-registry", "sources": {"alpha": specs["alpha"]}})
    compare("default Git common directory", ["sources", "list", "--json"], cwd=subdir, override=None)
    compare("empty override uses Git common directory", ["sources", "show", "alpha", "--json"], override="")

    write(heads / "alpha.json", head(specs["alpha"], observation=ABSENT))
    compare("missing first observation", ["sources", "show", "alpha", "--json"], 69)
    write(addressed(state, "observations", ABSENT), {"never": "valid"})
    compare("wrong-address observation", ["sources", "show", "alpha", "--json"], 69)
    bad = save_record(state, "observations", {"version": 2, "kind": "oah-source-observation"})
    write(heads / "alpha.json", head(specs["alpha"], observation=bad))
    compare("version-2 observation", ["sources", "show", "alpha"], 69)
    bad = save_record(state, "snapshots", {
        "kind": "oah-source-snapshot", "version": 1, "content_key": ABSENT, "spec": {},
    })
    write(heads / "alpha.json", head(specs["alpha"], discovered={"snapshot": bad, "at": PAST}))
    compare("snapshot shape error on discovered pointer", ["sources", "show", "alpha", "--json"])
    source_spec = {key: specs["alpha"][key] for key in (
        "provider", "locator", "track", "tag_prefix", "channel", "ref", "paths", "manifest_path",
        "release_order", "selection_policy", "verification_policy",
    )}
    snapshot = save_record(state, "snapshots", {
        "kind": "oah-source-snapshot", "version": 1, "content_key": ABSENT, "spec": source_spec,
        "notices": [], "problems": [], "verified": True, "files": [],
        "observed": {"commit": None, "tree": None, "ref": None},
    })
    write(heads / "alpha.json", head(specs["alpha"], verified={"snapshot": snapshot, "at": PAST}))
    valid = compare("valid content-addressed snapshot", ["sources", "show", "alpha", "--json"])
    assert isinstance(valid, dict) and valid["freshness"] == "stale"

    config = repo / ".oah/config.toml"
    for case, data in [
        ("freshness setting out of bounds", b"[sources]\nfresh_hours = 721\n"),
        ("reserved settings validated on reads", b"[sources]\nlicense_allow = ['invalid']\n"),
        ("unknown source setting", b"[sources]\nunknown_check_options = []\n"),
    ]:
        write(config, data)
        compare(case, ["sources", "list", "--json"], 69)
    config.unlink()

    for case, data in [
        ("version-2 registry", b'{"version":2,"kind":"oah-sources-registry","sources":{}}'),
        ("invalid UTF-8 registry", b"\xff"),
        ("malformed JSON registry", b"{"),
        ("duplicate keys", b'{"sources":{"x":0,"x":1}}'),
        ("nonfinite constant", b'{"x":NaN}'),
        ("nonfinite exponent", b'{"x":1e999}'),
        ("oversize integer", b'{"x":123456789012345678901}'),
        ("deep registry", b'{"x":' + b"[" * 32 + b"0" + b"]" * 32 + b"}"),
        ("oversize registry", b" " * ((1 << 20) + 1)),
    ]:
        write(registry, data)
        compare(case, ["sources", "list", "--json"], 69)
    registry.unlink()
    registry.mkdir()
    if os.name != "nt":
        compare("nonregular registry", ["sources", "list", "--json"], 69)
    registry.rmdir()
    target = state_dir / "unrelated local record"
    write(target, {"version": 1, "kind": "oah-sources-registry", "sources": {}})
    try:
        registry.symlink_to(target)
    except OSError as error:
        if os.name != "nt":
            raise
        print(f"SKIP file symlink unavailable: {error}")
    else:
        compare("registry link refusal", ["sources", "list", "--json"], 69)
        registry.unlink()
    if os.name != "nt" and os.geteuid() != 0:
        write(registry, b"test-restricted")
        registry.chmod(0)
        try:
            compare("permission-denied registry", ["sources", "list", "--json"], 69)
            compare("permission-denied relative registry", ["sources", "list", "--json"], 69, cwd=subdir,
                    override=os.path.relpath(state_dir, subdir))
        finally:
            registry.chmod(0o600)

    delegated = run([native, "sources", "register", "--help"], repo, native_env)
    assert delegated[0] == 69 and b"OAH_SOURCE_PYTHON_INVALID" in delegated[2], delegated
    assert b"sources" in checked([native, "--help"], repo, env)
    for name in cases:
        print(f"PASS {name}")
    print(f"v1.7.14 {RELEASE}: {len(cases)} sources comparisons, plus native help and compatibility routing")


if __name__ == "__main__":
    source_repo, native = map(lambda text: Path(text).resolve(), sys.argv[1:])
    scratch = source_repo / "target"
    scratch.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="sources-replay-", dir=scratch) as folder:
        replay(Path(folder), source_repo, str(native))
