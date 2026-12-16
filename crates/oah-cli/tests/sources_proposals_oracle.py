import io
import json
import os
from pathlib import Path
import shutil
import sys
import tarfile
import tempfile

from .sources_read_oracle import RELEASE, TREE, checked, inventory, run, write


def replay(root, source_repo, native):
    home = root / "isolated home"
    repo = root / "fixture project"
    state = root / "source state"
    home.mkdir()
    repo.mkdir()
    env = {key: os.environ[key] for key in ("PATH", "SYSTEMROOT", "WINDIR") if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"),
               OAH_STATE_DIR=str(state), XDG_CONFIG_HOME=str(home / "config"),
               XDG_STATE_HOME=str(home / "state"), XDG_CACHE_HOME=str(home / "cache"),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_ALLOW_PROTOCOL="",
               GIT_CEILING_DIRECTORIES=str(root), GIT_TERMINAL_PROMPT="0", COLUMNS="80",
               PYTHONUTF8="1", PYTHONIOENCODING="utf-8")
    git = shutil.which("git")
    assert git
    assert checked([git, "rev-parse", f"{RELEASE}:src/oah"], source_repo, env).decode().strip() == TREE
    archive = checked([git, "-c", "core.autocrlf=false", "-c", "core.eol=lf", "archive", RELEASE, "src/oah"],
                      source_repo, env)
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(root / "release", filter="data")
    source = root / "release/src"
    reference_env = dict(env, PYTHONPATH=str(source))
    reference = [sys.executable, "-B", "-m", "oah"]
    assert checked([*reference, "--version"], root, reference_env).strip() == b"oah 1.7.14"
    no_python = home / "missing" / ("python.exe" if os.name == "nt" else "python3")
    native_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(no_python))
    checked([git, "init", "-q", "--template="], repo, env)
    prefix = ["sources", "proposals"]
    comparisons = 0

    def fixture_inventory():
        return [
            {rel: (*entry, (path / rel).lstat().st_mtime_ns, (path / rel).lstat().st_ino)
             for rel, entry in inventory(path).items()}
            for path in (repo, state, home)
        ]

    def observe(command, cwd, settings):
        before = fixture_inventory()
        result = run(command, cwd, settings)
        assert fixture_inventory() == before, command
        return result

    def compare(name, args=(), *, code=0, json_output=False, cwd=repo, argv=None, settings=None):
        nonlocal comparisons
        argv = [*prefix, *args] if argv is None else argv
        settings = settings or {}
        expected = observe([*reference, *argv], cwd, dict(reference_env, **settings))
        actual = observe([native, *argv], cwd, dict(native_env, **settings))
        assert (actual[0], actual[2]) == (expected[0], expected[2]), (name, expected, actual)
        assert actual[0] == code, (name, actual)
        if json_output:
            assert json.loads(actual[1]) == json.loads(expected[1]), (name, expected, actual)
        else:
            assert actual[1] == expected[1], (name, expected, actual)
        comparisons += 1
        print(f"PASS {name} (exit {code}, inventory unchanged)", flush=True)
        return actual[1]

    def compare_json(name, args, **kwargs):
        return json.loads(compare(name, args, json_output=True, **kwargs))

    compare("group help outside Git", ["--help"], cwd=home)
    compare("explicit list help", ["list", "-h"], cwd=home)
    compare("assess help", ["assess", "--help"], cwd=home)
    assert observe([native, "help", *prefix], home, native_env) == observe(
        [*reference, *prefix, "--help"], home, reference_env
    )
    assert compare("empty default text") == b""
    empty = {"proposals": [], "findings": []}
    assert compare_json("empty explicit list JSON", ["list", "--json"]) == empty
    assert compare_json("empty abbreviated flags", ["--j", "--des=", "list"]) == empty
    assert compare("empty option separator", ["--"]) == b""
    assert compare("root, group and action separators", argv=["--", "sources", "--", "proposals", "--", "list"]) == b""
    for name, args in [
        ("bad action before help", ["nope", "--help"]),
        ("missing design argument", ["list", "--design", "--json"]),
        ("explicit JSON boolean", ["--json=no"]),
        ("unknown argument", ["list", "--unknown"]),
        ("extra action", ["list", "assess"]),
        ("flags after separator", ["list", "--", "--json"]),
        ("ambiguous flag", ["--=arg"]),
        ("unknown on sources before proposals", []),
    ]:
        argv = ["sources", "--unknown", "proposals", "--json"] if not args else None
        compare(name, args, code=2, argv=argv)
    for design in ("invalid", "/booking", "acme/", "-1e2"):
        compare(f"malformed selector {design!r}", ["--design", design, "--json"], code=1)
    compare("invalid design identifier", ["--design", "acme/booking/extra"], code=69)
    compare("missing design", ["--design", "acme/absent", "--json"], code=69)
    compare("outside Git", ["--design", "bad"], cwd=home, code=69)
    config = repo / ".oah/config.toml"
    write(config, b"[rerank]\nunknown = true\n")
    compare("invalid rerank configuration with no proposals", ["--json"], code=69)
    write(config, b"[wiki]\nunknown = true\n")
    compare("unknown wiki key with no proposals", ["--json"], code=69)
    write(config, b"[wiki]\nstale_days = 0\n")
    expected = observe([*reference, *prefix], repo, reference_env)
    actual = observe([native, *prefix], repo, native_env)
    assert expected[:2] == (1, b"") and actual[:2] == (69, b""), (expected, actual)
    assert expected[2].startswith(b"Traceback") and expected[2].endswith(b"WikiError: " + actual[2])
    print("DIFFERENCE invalid WikiSettings: pinned Python raises WikiError, native emits its configuration diagnostic",
          flush=True)
    config.unlink()
    index = state / "sources/assessment-index.json"
    write(index, {"version": 1, "assessments": {"broken": "not-a-digest"}})
    compare("invalid index with no proposals", ["--json"], code=69)
    index.unlink()

    builder = source_repo / "crates/oah-core/tests/design_source_proposals_recorded.py"
    checked([sys.executable, "-B", builder, "fixture"], repo, reference_env)
    subdir = repo / "nested"
    subdir.mkdir()
    for case, applied in [
        ("valid", "yes"),
        ("source-not-fresh", "no(source-not-fresh)"),
        ("association-changed", "no(stale-or-unknown)"),
        ("disabled", "no(disabled)"),
        ("dismissed", "no(dismissed)"),
        ("missing-evidence", "no(not-assessed)"),
        ("invalid-index", None),
        ("digest-mismatch", None),
        ("oversize-evidence", None),
        ("view-unavailable", "no(stale-or-unknown)"),
    ]:
        checked([sys.executable, "-B", builder, case], repo, reference_env)
        code = 69 if applied is None else 0
        human = compare(f"{case} default text", code=code)
        payload = compare(f"{case} explicit JSON", ["list", "--json"], code=code, json_output=not code)
        if code:
            continue
        report = json.loads(payload)
        assert [item["source"] for item in report["proposals"]] == ["docs", "release"], report
        assert report["proposals"][1]["assessment"]["applied"] == applied, report
        if case == "valid":
            assert b"  jev: may_break_users (0.70)" in human and b"  jev: drops_platform (0.92)" in human
            assert compare_json("filter resolves project UID", ["--de", "acme/booking", "--j", "list"]) == report
            nested = compare_json("nested cwd uses its rerank settings and relative source state",
                                  ["--json", "--design=acme/booking"], cwd=subdir,
                                  settings={"OAH_STATE_DIR": os.path.relpath(state, subdir)})
            assert [row["assessment"]["applied"] for row in nested["proposals"]] == ["no(disabled)"] * 2

    designs = state / "sources/designs.json"
    case = json.loads(designs.read_bytes())
    assoc = next(iter(case["designs"].values()))
    foreign_sources = [ref for ref in assoc["sources"] if ref["id"] == "release"]
    case["designs"]["00-foreign"] = dict(assoc, project_uid="foreign", sources=foreign_sources)
    case["designs"]["01-invalid"] = None
    assoc["sources"].extend([{"id": "unregistered"}, dict(assoc["sources"][0], locator="somewhere else")])
    write(designs, case)
    write(index, {"version": 1, "assessments": {}})
    report = compare_json("mixed findings and proposal ordering", ["--json"])
    assert [row["kind"] for row in report["findings"]] == ["state-corrupt", "unregistered", "locator-mismatch"]
    assert [row["source"] for row in report["proposals"]] == ["release", "docs", "release"], report
    compare("mixed findings text")
    filtered = compare_json("same slug with another UID is excluded", ["list", "--design", "acme/booking", "--json"])
    assert filtered["proposals"] == report["proposals"][1:]
    assert filtered["findings"] == report["findings"]
    write(designs, b"{")
    corrupt = compare_json("invalid designs state becomes a finding", ["--json"])
    assert not corrupt["proposals"] and corrupt["findings"][0]["kind"] == "state-corrupt"

    compat = [
        [*prefix, "assess", "--design", "bad"],
        [*prefix, "--design", "bad", "--json", "assess"],
        [*prefix, "--design=bad", "--", "assess"],
        ["sources", "check", "--help"],
    ]
    venv = root / "compatibility"
    checked([sys.executable, "-B", "-m", "venv", "--without-pip", venv], root, env)
    python = venv / ("Scripts/python.exe" if os.name == "nt" else "bin/python3")
    site = Path(os.fsdecode(checked([python, "-B", "-c", "import sysconfig; print(sysconfig.get_path('purelib'))"],
                                   root, env).strip()))
    write(site / "pinned-oah.pth", (str(source) + "\n").encode())
    compat_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(python))
    for argv in compat:
        expected = observe([*reference, *argv], repo, reference_env)
        assert expected[0] == (1 if argv[:2] == prefix else 0), expected
        assert observe([native, *argv], repo, compat_env) == expected, argv
        code, out, err = observe([native, *argv], repo, native_env)
        assert code == 69 and not out and err.startswith(b"OAH_SOURCE_PYTHON_INVALID:"), (argv, code, out, err)
        print(f"PASS compatibility route {argv!r} (inventory unchanged)", flush=True)
    for sibling in ("materials", "schedule"):
        argv = ["sources", sibling, "--help"]
        expected = observe([*reference, *argv], repo, reference_env)
        assert expected[0] == 0 and observe([native, *argv], repo, native_env) == expected, argv
        print(f"PASS native sibling route {argv!r} (inventory unchanged)", flush=True)
    assert not no_python.exists()
    print(f"v1.7.14 {RELEASE} src/oah {TREE}: {comparisons} native proposals comparisons, "
          f"{len(compat)} compatibility routes, no fixture writes", flush=True)


if __name__ == "__main__":
    source_repo, native = (Path(text).resolve() for text in sys.argv[1:])
    with tempfile.TemporaryDirectory(prefix="sources-proposals-", dir=source_repo / "target") as folder:
        replay(Path(folder), source_repo, str(native))
