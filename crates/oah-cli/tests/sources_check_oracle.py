from datetime import UTC, datetime, timedelta
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from .skills_schedule_oracle import PIN, extract_pinned_source
from .sources_read_oracle import addressed, checked, digest, inventory, run, write


OFFLINE_PYTHON = '''
import json
import os
from pathlib import Path
import sys

from oah import sources_cli
from oah.design.sources import open_sources
from oah.design.sources.adapters import Transport
from oah.design.sources.web import WebFailure

def offline(url, *args, **kwargs):
    assert url == "https://docs.example.invalid/fixture", url
    if path := os.environ.get("FIXTURE_ARGV"):
        Path(path).write_text(json.dumps(sys.argv[1:]), encoding="utf-8")
    raise WebFailure("content-type", http_status=200)

sources_cli._sources = lambda: open_sources(Path.cwd(), transport=Transport(getter=offline))
'''


def replay(root: Path, repo: Path, native: Path) -> None:
    git = shutil.which("git")
    rustc = shutil.which("rustc")
    assert git and rustc
    release = root / "release"
    extract_pinned_source(git, repo, release)
    tools = root / "fixture tools"
    tools.mkdir()
    executable = tools / ("git.exe" if os.name == "nt" else "git")
    fixture = Path(__file__).with_name("fixtures") / "sources_check_git.rs"
    subprocess.run([rustc, "--edition=2024", fixture, "-o", executable], check=True)
    write(tools / "real-git", os.fsencode(git))
    calls = tools / "calls"
    home, cache, upstream = root / "empty home", root / "local data", tools / "upstream"
    for directory in (home, cache, upstream):
        directory.mkdir()
    absent = home / ("python.exe" if os.name == "nt" else "python3")
    assert not absent.exists() and shutil.which("python3", path=str(tools)) is None
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT") if key in os.environ}
    env.update(PATH=str(tools), HOME=str(home), USERPROFILE=str(home), LOCALAPPDATA=str(cache),
               TMP=str(cache), TEMP=str(cache), TMPDIR=str(cache), XDG_CACHE_HOME=str(cache),
               OAH_HOME=str(home / "oah"), COLUMNS="80", GIT_CONFIG_NOSYSTEM="1",
               GIT_CONFIG_GLOBAL=os.devnull, GIT_ALLOW_PROTOCOL="file", PYTHONUTF8="1",
               PYTHONIOENCODING="utf-8", OPEN_AGENT_HARNESS_PYTHON=str(absent))
    checked([git, "init", "-q", "--template=", "-b", "main"], upstream, env)
    write(upstream / "README.md", b"fixture contents\n")
    checked([git, "add", "README.md"], upstream, env)
    checked([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
             "-c", "commit.gpgsign=false", "commit", "-qm", "fixture"], upstream, env)

    venv = root / "pinned console"
    checked([sys.executable, "-B", "-m", "venv", "--without-pip", venv], root, env)
    python = venv / ("Scripts/python.exe" if os.name == "nt" else "bin/python3")
    site = Path(checked([python, "-B", "-c", "import sysconfig; print(sysconfig.get_path('purelib'))"],
                        root, env).decode().strip())
    write(site / "pinned-oah.pth", (str(release / "src") + "\nimport oah_check_fixture\n").encode())
    write(site / "oah_check_fixture.py", OFFLINE_PYTHON.encode())
    legacy = [python, "-B", "-m", "oah"]
    assert checked([*legacy, "--version"], root, env).strip() == b"oah 1.7.14"

    ref_dir, native_dir = root / "reference 한", root / "native 한"
    for directory in (ref_dir, native_dir):
        directory.mkdir()
        checked([git, "init", "-q", "--template="], directory, env)

    def compare(label: str, args: list[str], code: int = 0, *, normalize: bool = False,
                outside: bool = False) -> bytes:
        wanted = run([*legacy, *args], root if outside else ref_dir, env)
        actual = run([native, *args], root if outside else native_dir, env)
        assert wanted[0] == actual[0] == code, (label, wanted, actual)
        assert actual[2] == wanted[2], (label, wanted, actual)
        if normalize:
            left, right = (json.loads(item[1]) for item in (wanted, actual))
            assert tuple(left) == tuple(right)
            for a, b in zip(left["results"], right["results"], strict=True):
                assert tuple(a) == tuple(b), (label, a, b)
            for report, directory in ((left, ref_dir), (right, native_dir)):
                for row in report["results"]:
                    for key, kind in (("observation", "observations"), ("selection", "selections")):
                        if row[key] is not None:
                            raw = addressed(state(directory), kind, row[key]).read_bytes()
                            assert digest(raw) == row[key]
                            row[key] = "digest"
            assert left == right, (label, left, right)
        else:
            assert wanted[1] == actual[1], (label, wanted, actual)
        print(f"PASS {label} (exit {code})", flush=True)
        return actual[1]

    check = ["sources", "check"]
    root_usage = "usage: oah [-h] [--version] <command> ...\n"

    def not_found(token: str) -> str:
        return f"OAH_SOURCES_NOT_FOUND: no registered source {token!r}; oah sources list shows them\n"

    def rejected(error: str, code: int = 2) -> tuple[int, bytes, bytes]:
        return code, b"", error.replace("\n", os.linesep).encode()

    def compare_versioned(args: list[str], baseline: tuple[int, bytes, bytes],
                          newer: tuple[int, bytes, bytes]) -> None:
        wanted = run([*legacy, *args], ref_dir, env)
        actual = run([native, *args], native_dir, env)
        expected = newer if sys.version_info >= (3, 14) else baseline
        assert actual == baseline and wanted == expected, (args, baseline, expected, wanted, actual)
        print(f"PASS versioned argv {args!r}: released={wanted!r}, native={actual!r}", flush=True)

    def compare_numeric_prefix(token: str, *, scheduled: bool = False) -> None:
        args = [*check, "--scheduled", token] if scheduled else [*check, token]
        newer_error = ("OAH_SOURCES_USAGE: --scheduled checks the persistent queue; give no source IDs\n"
                       if scheduled else not_found(token))
        compare_versioned(args, root_unknown(token), rejected(newer_error, 1))

    def root_unknown(token: str) -> tuple[int, bytes, bytes]:
        return rejected(f"{root_usage}oah: error: unrecognized arguments: {token}\n")

    check_usage = "usage: oah sources check [-h] [--scheduled] [--json] [id ...]\n"
    sources_usage = "usage: oah sources [-h] <sources command> ...\n"
    source_choices = "register remove list show check diff proposals dismiss materials schedule".split()

    def ambiguous(token: str, *, root: bool) -> tuple[int, bytes, bytes]:
        if root:
            return rejected(f"{root_usage}oah: error: ambiguous option: {token} could match --help, --version\n")
        return rejected(f"{check_usage}oah sources check: error: ambiguous option: {token} "
                        "could match --help, --scheduled, --json\n")

    def invalid_source(token: str, *, quoted: bool = True) -> tuple[int, bytes, bytes]:
        choices = ", ".join(map(repr, source_choices) if quoted else source_choices)
        return rejected(f"{sources_usage}oah sources: error: argument <sources command>: "
                        f"invalid choice: {token!r} (choose from {choices})\n")

    check_help = compare("check help outside Git", [*check, "--help"], outside=True)
    for before, token, after in (
        ([], "--=x", []),
        ([], "--=x", ["--help"]),
        (["--help"], "--=x", []),
        (["--sc"], "--=", ["a"]),
        (["--json"], "--=y", []),
        ([], "--=", []),
    ):
        newer = (0, check_help, b"") if before == ["--help"] else ambiguous(token, root=False)
        compare_versioned([*check, *before, token, *after], ambiguous(token, root=True), newer)
    compare_versioned([*check, "--sch=one", "--=x", "-h"], ambiguous("--=x", root=True),
                      rejected(f"{check_usage}oah sources check: error: argument --scheduled: "
                               "ignored explicit argument 'one'\n"))
    compare_versioned(["sources", "--=x", "check"], ambiguous("--=x", root=True),
                      rejected(f"{sources_usage}oah sources: error: argument -h/--help: "
                               "ignored explicit argument 'x'\n"))
    compare("leaf separator keeps a would-be ambiguous flag literal", [*check, "--", "--=x"], 1)
    for token in ("-０", "-１", "-x y", "-1", "-.١", "-１\n", "-"):
        compare_versioned(["sources", token, "check"], invalid_source(token),
                          invalid_source(token, quoted=False))
    compare("negative infinity before check is unknown", ["sources", "-inf", "check"], 2)
    compare_versioned(["sources", "-1e5", "check"], root_unknown("-1e5"),
                      invalid_source("-1e5", quoted=False))
    sources_help = compare("outer help is consumed before Check options",
                           ["sources", "-hh", "check", "--j=x"])
    compare_versioned(["sources", "--help", "check", "--=x"], ambiguous("--=x", root=True),
                      (0, sources_help, b""))
    compare("outer attached help value precedes Check help", ["sources", "--he=x", "check", "--help"], 2)
    compare_versioned(["sources", "-１", "--help", "check"], invalid_source("-１"),
                      invalid_source("-１", quoted=False))
    compare("help prefix overrides unknown", [*check, "--stray", "--he"], outside=True)
    compare("attached value before help", [*check, "--sch=one", "-h"], 2, outside=True)
    compare("space in attached option value", [*check, "--j=yes no"], 2, outside=True)
    compare("short help cluster", [*check, "-hh"], outside=True)
    compare("attached value in short help cluster", [*check, "-hh=one"], 2, outside=True)
    compare("a second positional group is rejected", [*check, "first", "--json", "second", "--", "third"], 2)
    compare("group and action unknowns are kept in order", ["sources", "--unknown", "check", "first", "--extra"], 2)
    compare("scheduled resolves repository before validating IDs", [*check, "--scheduled", "alpha"], 69,
            outside=True)
    compare("scheduled rejects explicit IDs", [*check, "--scheduled", "alpha", "--json"], 1)
    compare("first requested unknown wins", [*check, "--json", "--", "missing-z", "missing-a"], 1)
    for zero, one in (("0", "1"), ("０", "١")):
        for token in (f"-{zero}{one}", f"-{zero}.{one}", f"-.{one}", f"-{one}\n"):
            compare(f"negative numeric ID {token!r}", [*check, "--json", token], 1)
        prefix = f"-{zero}fixture"
        for token in (prefix, f"-.{one}fixture", f"-{zero}.", f"-{one}e2"):
            compare_numeric_prefix(token)
        compare_numeric_prefix(prefix, scheduled=True)
        compare(f"explicit literal ID {prefix!r}", [*check, "--", prefix], 1)
        compare(f"attached flag value {prefix!r}", [*check, f"--j={prefix}", "-h"], 2)
        compare(f"attached short cluster value {prefix!r}", [*check, f"-hh={prefix}"], 2)
        compare(f"short cluster tail {prefix!r}", [*check, f"-hh{prefix}"], 2)
        compare(f"short cluster as a literal ID {prefix!r}", [*check, "--", f"-hh{prefix}"], 1)
    compare("non-decimal superscript is an option", [*check, "-²"], 2)
    unicode_15_kawi_zero = "\U00011f50"
    compare_numeric_prefix(f"-{unicode_15_kawi_zero}")
    compare("unknown dash-leading value with a space is an ID", [*check, "--my id"], 1)
    root_choices = ("bridge call wait worker-run capabilities check ci design doctor eval fix gates graph hook hooks "
                    "impact init intent land start renew status finish release log models packet preflight recommend "
                    "review rules skills sources update wiki")
    root_error = (f"{root_usage}oah: error: argument <command>: invalid choice: '--' "
                  f"(choose from {', '.join(map(repr, root_choices.split()))})\n")
    literal_missing = rejected(not_found("-missing"), 1)
    compare_versioned(["--", *check, "--", "-missing"], rejected(root_error), literal_missing)
    compare_versioned(["sources", "--", "check", "--", "-missing"], invalid_source("--"), literal_missing)
    compare_versioned(["--", "sources", "--", "check", "--", "-missing"], rejected(root_error), literal_missing)
    compare_versioned(["--", "sources", "--help", "check"], rejected(root_error), (0, sources_help, b""))
    assert not calls.exists()

    def state(directory: Path) -> Path:
        return directory / ".git/oah/sources"

    no_work = json.loads(compare("empty ordinary report", [*check, "--json"]))
    assert no_work == {"results": []}
    for directory in (ref_dir, native_dir):
        assert not (state(directory) / "heads").exists()
        config = directory / ".oah/config.toml"
        write(config, b"[sources]\nauto_check = false\n")
    compare("disabled scheduled report", [*check, "--scheduled"])
    for directory in (ref_dir, native_dir):
        (directory / ".oah/config.toml").unlink()
        (state(directory) / "schedule.json").unlink()
        for id_, options in (
            ("alpha", ["--track", "commit", "--paths", "README.md"]),
            ("beta", ["--track", "commit", "--ref", "main", "--paths", "README.md"]),
            ("tags", ["--track", "release"]),
        ):
            checked([*legacy, "sources", "register", "https://github.com/fixture/upstream", "--id", id_,
                     *options], directory, env)

    ordinary = json.loads(compare("manual path snapshots in fair order", [*check, "--json", "beta", "alpha"],
                                  normalize=True))
    assert [(row["source"], row["result"]) for row in ordinary["results"]] == [
        ("alpha", "changed"), ("beta", "changed")]
    for row in ordinary["results"]:
        raw = addressed(state(native_dir), "snapshots", row["snapshot"]).read_bytes()
        assert digest(raw) == row["snapshot"] and json.loads(raw)["files"][0]["path"] == "README.md"
    compare("unchanged text with explicit IDs", [*check, "beta", "alpha"])
    release_result = json.loads(compare("release without matching tags", [*check, "tags", "--json"], 1,
                                        normalize=True))["results"][0]
    assert release_result["result"] == "blocked" and release_result["problems"] == ["no-matching-release"]
    assert release_result["selection"].startswith("sha256:") and release_result["snapshot"] is None

    attempted = datetime.now(UTC).replace(microsecond=0)
    for directory in (ref_dir, native_dir):
        schedule = state(directory) / "schedule.json"
        data = json.loads(schedule.read_bytes())
        data["scan"]["last_attempted"] = "alpha"
        write(schedule, data)
        tags_head = state(directory) / "heads/tags.json"
        data = json.loads(tags_head.read_bytes())
        data["attempted_at"] = attempted.isoformat()
        data["retry_after"] = (attempted + timedelta(hours=1)).isoformat()
        data.update(outcome="failed", problems=["rate-limited"],
                    failure={"code": "rate-limited", "http": 429, "count": 1, "since": data["attempted_at"]})
        write(tags_head, data)
        checked([*legacy, "sources", "register", "https://github.com/fixture/upstream", "--id", "unborn",
                 "--track", "commit", "--ref", "missing"], directory, env)
    trace = calls.read_bytes()
    scan = json.loads(compare("bounded scheduled pass rotates and respects retry", [*check, "--sch", "--js"],
                              normalize=True))
    assert scan["outcome"] == "complete" and scan["outstanding"] == []
    assert [(row["source"], row["result"]) for row in scan["results"]] == [
        ("beta", "skipped-fresh"), ("tags", "skipped-rate-limited"), ("unborn", "blocked"),
        ("alpha", "skipped-fresh")]
    evidence = json.loads((state(native_dir) / "schedule.json").read_bytes())
    assert evidence["source_command_run"]["counts"] == {"blocked": 1, "skipped-fresh": 2, "skipped-rate-limited": 1}
    assert evidence["cooperative_scheduled_run"]["job"] is None
    assert calls.read_bytes()[len(trace):].splitlines() == [b"ls-remote refs/heads/missing"] * 2
    trace = calls.read_bytes()
    compare("subsequent scheduled pass is not due", [*check, "--scheduled"])
    assert calls.read_bytes() == trace

    for directory in (ref_dir, native_dir):
        checked([*legacy, "sources", "register", "https://docs.example.invalid/fixture", "--id", "docs"],
                directory, env)
        checked([*legacy, "sources", "register", "https://github.com/fixture/other", "--id", "odd-ref",
                 "--track", "commit", "--ref", "parent/.hidden"], directory, env)
        registry = state(directory) / "registry.json"
        data = json.loads(registry.read_bytes())
        data["sources"].update({"unreadable-z": None, "unreadable-a": None})
        write(registry, data)

    bad = json.loads(compare("unreadable IDs keep requested order in mixed registry",
                             [*check, "unreadable-z", "unreadable-a", "--json"], 1))
    assert [row["source"] for row in bad["results"]] == ["unreadable-z", "unreadable-a"]
    compare("unknown ID wins over unsupported transport", [*check, "--json", "docs", "absent-id"], 1)
    compare("supported explicit IDs in a mixed registry", [*check, "--json", "alpha"], normalize=True)
    trace = calls.read_bytes()
    before = inventory(native_dir)
    for args in ([*check, "--j", "--", "docs", "alpha"], [*check, "odd-ref"],
                 [*check, "--json"], [*check, "--scheduled"]):
        code, out, err = run([native, *args], native_dir, env)
        assert code == 69 and not out and err.startswith(b"OAH_SOURCE_PYTHON_INVALID:"), (args, code, out, err)
        assert inventory(native_dir) == before and calls.read_bytes() == trace, args
        print(f"PASS compatibility refusal with no state or Git work {args!r} (exit {code})", flush=True)
        print(err.decode().strip(), flush=True)

    argv_record = root / "compat argv.json"
    args = [*check, "--j", "--", "docs"]
    wanted = run([*legacy, *args], ref_dir, env)
    actual = run([native, *args], native_dir,
                 dict(env, OPEN_AGENT_HARNESS_PYTHON=str(python), FIXTURE_ARGV=str(argv_record)))
    assert wanted == actual and actual[0] == 1, (wanted, actual)
    result = json.loads(actual[1])["results"][0]
    assert result["http"] == 200 and result["problems"] == ["content-type"], (wanted, actual)
    assert json.loads(argv_record.read_bytes()) == args
    print(f"PASS original compatibility argv {args!r} (exit {actual[0]})", flush=True)

    raced = root / "concurrent registry"
    raced.mkdir()
    checked([git, "init", "-q", "--template="], raced, env)
    checked([*legacy, "sources", "register", "https://github.com/fixture/upstream", "--id", "alpha",
             "--track", "commit"], raced, env)
    registry = state(raced) / "registry.json"
    concurrent = json.loads(registry.read_bytes())
    mixed = json.loads((state(native_dir) / "registry.json").read_bytes())
    concurrent["sources"]["docs"] = mixed["sources"]["docs"]
    write(tools / "registry-path", os.fsencode(registry))
    write(tools / "incoming-registry.json", concurrent)
    args = [*check, "--scheduled", "--json"]
    code, out, err = run([native, *args], raced, env)
    assert code == 1 and not err, (code, out, err)
    report = json.loads(out)
    assert report["outcome"] == "partial(interrupted)" and report["outstanding"] == ["docs"]
    assert [(row["source"], row["result"]) for row in report["results"]] == [("alpha", "changed")]
    evidence = json.loads((state(raced) / "schedule.json").read_bytes())
    assert evidence["scan"]["reservation"] is None and evidence["scan"]["last_complete_scan_at"] is None
    assert evidence["source_command_run"]["outcome"] == "partial(interrupted)"
    assert evidence["source_command_run"]["counts"] == {"changed": 1}
    assert not (state(raced) / "heads/docs.json").exists()
    before = inventory(raced)
    code, out, err = run([native, *args], raced, env)
    assert code == 69 and not out and err.startswith(b"OAH_SOURCE_PYTHON_INVALID:")
    assert inventory(raced) == before
    print("PASS source added during a pass remains pending for compatibility", flush=True)
    print(f"v1.7.14 {PIN} source check oracle on {sys.platform} with CPython {sys.version.split()[0]}", flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="sources-check-oracle-") as directory:
        replay(Path(directory).resolve(), Path.cwd(), Path(sys.argv[1]).resolve(strict=True))
