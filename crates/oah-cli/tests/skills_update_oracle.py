import argparse
from datetime import datetime, timezone
import difflib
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

PIN = "a02ace8a61a86562eced2d32a093739584f47150"
CATALOG = Path("src/oah/templates/toolkit/upstreams.json")
LICENSE = ("Permission is hereby granted, free of charge.\n"
           "The above copyright notice and this permission notice shall be included.\n")
SKILL = "---\nname: fixture\ndescription: synthetic fixture\n---\n\nFixture.\n"
NEXT = SKILL + "Next line.\n"
MARKER = ".oah-skill.json"
RECEIPT = "UPSTREAM.json"
SCANNER = (
    'fn main() {\n'
    '    let args: Vec<_> = std::env::args_os().collect();\n'
    '    assert_eq!(args[1], "detect");\n'
    '    let source = args.iter().position(|a| a == "--source").unwrap();\n'
    '    let source = std::path::Path::new(&args[source + 1]);\n'
    '    assert!(source.join("SKILL.md").is_file());\n'
    '    if source.join("scanner-fixture.txt").is_file() { std::process::exit(1); }\n'
    '}\n'
)


def write(path, content):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8", newline="\n")


def capture(argv, cwd, env=None, answer=None):
    if answer is None:
        result = subprocess.run(argv, cwd=cwd, env=env, input=b"", capture_output=True, timeout=30)
    else:
        import pty

        master, slave = pty.openpty()
        try:
            os.write(master, answer)
            result = subprocess.run(argv, cwd=cwd, env=env, stdin=slave, capture_output=True, timeout=30)
        finally:
            os.close(master)
            os.close(slave)
    return result.returncode, result.stdout, result.stderr


def run_checked(argv, cwd, env=None):
    result = capture(argv, cwd, env)
    assert result[0] == 0, (argv, result)
    return result[1]


def original_tree(root):
    tree = {}
    for folder, dirs, files in os.walk(root):
        folder = Path(folder)
        dirs.sort()
        for path in (folder / name for name in dirs + sorted(files)):
            key = path.relative_to(root).as_posix()
            info = path.lstat()
            if path.is_symlink():
                value = os.readlink(path)
            elif path.is_file():
                value = hashlib.sha256(path.read_bytes()).hexdigest(), info.st_mtime_ns
            else:
                value = None
            tree[key] = info.st_mode, value
    return tree


def fixture_tools(root, git):
    env = {key: os.environ[key] for key in (
        "PATH", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN", "SYSTEMROOT", "WINDIR", "LIB", "INCLUDE", "SDKROOT",
    ) if key in os.environ}
    env.update(HOME=str(root), USERPROFILE=str(root), TMPDIR=str(root), TMP=str(root), TEMP=str(root))
    rustc = shutil.which("rustc")
    assert rustc, "The portable fake gitleaks executable requires rustc"
    if rustup := shutil.which("rustup"):
        rustup_env = env | {"RUSTUP_HOME": os.environ.get("RUSTUP_HOME", str(Path.home() / ".rustup")),
                            "RUSTUP_AUTO_INSTALL": "0"}
        rustc = os.fsdecode(run_checked([rustup, "which", "rustc"], root, rustup_env).strip())
    source = root / "scanner.rs"
    write(source, SCANNER)
    run_checked([rustc, "--edition=2024", source, "-o",
                 root / ("gitleaks.exe" if os.name == "nt" else "gitleaks")], root, env)
    if os.name == "nt":
        return os.pathsep.join([str(root), str(Path(git).parent)])
    (root / "git").symlink_to(git)
    return str(root)


def retry_readonly_git_unlink(remove, name, error, object_roots):
    if (not isinstance(error, PermissionError) or getattr(error, "winerror", None) != 5
            or remove not in (os.unlink, os.remove)):
        raise error
    path = Path(name)
    resolved = path.resolve(strict=True)
    if (path.is_symlink() or not any(resolved.is_relative_to(root) for root in object_roots)
            or not path.is_file() or path.stat().st_mode & stat.S_IWRITE):
        raise error
    path.chmod(stat.S_IWRITE)
    remove(name)


def replay(native, git, root, source):
    fixture = root / "run"
    project, home, upstream, scratch = (fixture / name for name in ("checkout", "home", "upstream", "scratch"))
    installed_native = project / "bin" / native.name
    tools = root / "tools"
    tools.mkdir()
    path = fixture_tools(tools, git)
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR", "PATHEXT") if key in os.environ}
    env.update(
        PATH=path, HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"),
        OAH_KIT_DIR=str(project), OAH_SCRATCH_DIR=str(scratch),
        LOCALAPPDATA=str(home), APPDATA=str(home), XDG_CACHE_HOME=str(home),
        TMPDIR=str(scratch), TEMP=str(scratch), TMP=str(scratch),
        GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_SYSTEM=os.devnull,
        GIT_ALLOW_PROTOCOL="file", GIT_TERMINAL_PROMPT="0", GIT_ATTR_NOSYSTEM="1",
        GIT_CEILING_DIRECTORIES=str(fixture), GIT_AUTHOR_DATE="2026-01-01T00:00:00Z",
        GIT_COMMITTER_DATE="2026-01-01T00:00:00Z", LC_ALL="C",
        COLUMNS="80", PYTHON_COLORS="0", NO_COLOR="1", PYTHONUTF8="1", PYTHONIOENCODING="utf-8",
        OPEN_AGENT_HARNESS_PYTHON=str(fixture / "unavailable-python"),
    )
    python = [sys.executable, "-S", "-B", "-X", "utf8", "-m", "oah"]
    reference_env = env | {"PYTHONPATH": str(project / "src")}
    state = project / ".git/oah"
    installed = project / ".claude/skills/fixture"
    second = project / ".agents/skills/fixture"
    user = home / ".agents/skills/fixture"
    vendor = project / "skills/fixture"
    cache = state / "toolkit/cache/fixture"
    config = project / ".oah/config.toml"
    catalog = project / CATALOG
    cases = []

    def g(folder, *args):
        return run_checked([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                            "-c", "commit.gpgsign=false", "-c", "core.autocrlf=false", *args], folder, env)

    def commit(folder):
        g(folder, "add", "--all")
        g(folder, "commit", "-qm", "synthetic fixture")
        return g(folder, "rev-parse", "HEAD").decode().strip()

    def setup():
        if fixture.exists():
            if os.name == "nt":
                object_roots = tuple((repo / ".git/objects").resolve(strict=True)
                                     for repo in (project, upstream))
                shutil.rmtree(fixture, onexc=lambda remove, name, error:
                              retry_readonly_git_unlink(remove, name, error, object_roots))
            else:
                shutil.rmtree(fixture)
        for folder in (project, home, upstream, scratch):
            folder.mkdir(parents=True, mode=0o700)
        for folder in (project, upstream):
            g(folder, "init", "-q", "--template=", "--initial-branch=main")
        write(project / "README.md", "Synthetic checkout\n")
        commit(project)
        write(upstream / "SKILL.md", SKILL)
        write(upstream / "LICENSE", LICENSE)
        pin = commit(upstream)
        write(upstream / "SKILL.md", NEXT)
        head = commit(upstream)
        entry = dict(name="fixture", kind="skill", repository=str(upstream), subpath="", ref="main",
                     commit=pin, spdx="MIT", license_path="LICENSE", skills=["."],
                     purpose="Synthetic fixture", official_install="Local fixture")
        shutil.copytree(source / "src", project / "src")
        run_checked([sys.executable, "-S", "-B", "-c", "from oah.scratch import base; base()"],
                    project, reference_env)
        write(catalog, json.dumps(dict(version=1, bundled=[entry], linked=[], mcp=[]), indent=2) + "\n")
        write(config, "[skills]\nauto_update = false\n")
        vendor.parent.mkdir()
        installed_native.parent.mkdir()
        try:
            os.link(native, installed_native)
        except OSError:
            shutil.copy2(native, installed_native)
        return entry, head

    def seed(folder, entry, *, stamp=None, head=None):
        commit_id = head or entry["commit"]
        skill = NEXT if head else SKILL
        write(folder / "SKILL.md", skill)
        write(folder / "LICENSE", LICENSE)
        common = dict(repository=entry["repository"], subpath="", commit=commit_id, spdx="MIT",
                      license_file="LICENSE", license_sha256=hashlib.sha256(LICENSE.encode()).hexdigest(),
                      executables=[])
        if stamp:
            record = common | dict(kit="open-agent-harness", item="fixture", skill=".", installed_at=stamp)
            write(folder / MARKER, json.dumps(record, sort_keys=True, indent=2) + "\n")
        else:
            files = {name: hashlib.sha1(f"blob {len(data)}\0".encode() + data).hexdigest()
                     for name, data in (("SKILL.md", skill.encode()), ("LICENSE", LICENSE.encode()))}
            record = common | dict(name="fixture", ref="main", license_path="LICENSE",
                                   notice_files=[], files=files, fetched="2026-01-01")
            write(folder / RECEIPT, json.dumps(record, indent=2) + "\n")

    def seed_install(folder, entry, head=None):
        seed(folder, entry, stamp="2026-01-01T00:00:00Z", head=head)

    def active(scope="README.md"):
        run_checked([*python, "start", "--task", "busy-fixture", "--agent", "fixture", "--scope", scope,
                     "--note", "busy fixture"], project, reference_env)

    def update_log():
        path = state / "toolkit/updates.jsonl"
        return [json.loads(line) for line in path.read_bytes().splitlines()] if path.exists() else []

    def state_observation():
        def normalized(path):
            record = json.loads(path.read_bytes())
            for field in ("installed_at", "fetched", "last_check"):
                if field in record:
                    record[field] = "<time>"
            return record

        tree = {}
        for folder in (installed, second, user, vendor, cache):
            for path in folder.rglob("*"):
                if path.is_file():
                    tree[path.relative_to(fixture).as_posix()] = (
                        normalized(path) if path.name in (MARKER, RECEIPT) else path.read_bytes())
        tree["catalog"] = normalized(catalog)
        run_record = state / "toolkit/updates.json"
        tree["state"] = normalized(run_record) if run_record.is_file() else None
        tree["log"] = [event | {"ts": "<time>"} for event in update_log()]
        leases = state / "leases.json"
        tree["lease_tasks"] = [record["task"] for record in normalized(leases)["leases"]] if leases.is_file() else []
        events = state / "events.jsonl"
        tree["lease_events"] = [(event["event"], event["task"], event.get("reason")) for event in (
            json.loads(line) for line in events.read_bytes().splitlines())] if events.exists() else []
        return tree

    def compare(label, args, code=0, *, prepare=None, readonly=True, verify=None,
                cwd=project, overrides=None, answer=None):
        outcomes = []
        for command, vars in ((python, reference_env), ([installed_native], env)):
            entry, head = setup()
            if prepare:
                prepare(entry, head)
            before = original_tree(fixture) if readonly else None
            result = capture([*command, "skills", "update", *args], cwd, vars | (overrides or {}), answer)
            if before is not None:
                after = original_tree(fixture)
                assert before == after, (label, "fixture changed",
                                            [key for key in before.keys() | after.keys() if before.get(key) != after.get(key)])
            if verify:
                verify(entry, head)
            outcomes.append((result, state_observation()))
        (pinned, expected), (rust, actual) = outcomes
        for stream, left, right in zip(("stdout", "stderr"), pinned[1:], rust[1:]):
            if left != right:
                sys.stderr.writelines(difflib.unified_diff(
                    left.decode().splitlines(True), right.decode().splitlines(True),
                    f"{label} 1.7.14 {stream}", f"{label} native {stream}"))
        assert pinned == rust and rust[0] == code, (label, pinned, rust)
        assert expected == actual, (label, {key: (expected.get(key), actual.get(key))
                                             for key in expected.keys() | actual.keys()
                                             if expected.get(key) != actual.get(key)})
        cases.append(label)

    def due(_entry, _head):
        write(config, "[skills]\nauto_update = true\n")

    def recent(entry, head):
        due(entry, head)
        write(state / "toolkit/updates.json", json.dumps({"last_check": datetime.now(timezone.utc).isoformat()}))

    def lease_for_schedule(entry, head):
        due(entry, head)
        active()

    def seed_both(entry, head):
        seed_install(installed, entry)
        seed_install(second, entry, head)

    def seed_global(entry, _head):
        seed_install(user, entry)

    def seed_kit(entry, _head):
        seed(vendor, entry)

    def seed_cache_at_upstream_tip(entry, _head):
        g(upstream, "reset", "-q", "--hard", entry["commit"])

    def scanner_blocks(_entry, _head):
        write(upstream / "scanner-fixture.txt", "Only the synthetic scanner treats this as a finding.\n")
        commit(upstream)

    def registry_offline(_entry, _head):
        data = json.loads(catalog.read_bytes())
        data["mcp"] = [dict(name="fixture", package="@fixture/tool", version="1.0.0",
                            templates=["mcp/claude/fixture.json", "mcp/codex/fixture.toml"],
                            source="https://example.invalid/fixture", license="MIT", purpose="Synthetic fixture")]
        write(catalog, json.dumps(data, indent=2) + "\n")
        write(config, '[skills]\npins = ["fixture"]\n')

    def verified_copy(path, why, *, leased=False, vendored=False):
        def verify(entry, head):
            record = json.loads((path / (RECEIPT if vendored or path == cache else MARKER)).read_bytes())
            assert record["commit"] == head
            assert (path / "SKILL.md").read_bytes() == NEXT.encode()
            rows = update_log()
            assert rows[0]["old_commit"] == entry["commit"] and rows[0]["new_commit"] == head
            assert rows[0]["status"] == "advanced" and rows[0]["why"] == why
            assert (state / "toolkit/updates.json").is_file() == (path == cache)
            if leased:
                assert json.loads((state / "leases.json").read_bytes())["leases"] == []
                events = [json.loads(line) for line in (state / "events.jsonl").read_bytes().splitlines()]
                assert [event["event"] for event in events] == ["lease_started", "lease_released"]
                assert events[0]["scope"] == (["skills", CATALOG.as_posix()] if vendored
                                               else [".claude/skills", ".agents/skills"])
                assert events[0]["lease_id"] == events[1]["lease_id"]
            assert json.loads(catalog.read_bytes())["bundled"][0]["commit"] == (head if vendored else entry["commit"])
        return verify

    def verified_seed(entry, _head):
        record = json.loads((cache / RECEIPT).read_bytes())
        assert record["commit"] == entry["commit"] and (cache / "SKILL.md").read_bytes() == SKILL.encode()
        assert [event["status"] for event in update_log()] == ["seeded"]

    def verified_block(entry, _head):
        assert json.loads((vendor / RECEIPT).read_bytes())["commit"] == entry["commit"]
        assert json.loads(catalog.read_bytes())["bundled"][0]["commit"] == entry["commit"]
        assert (vendor / "SKILL.md").read_bytes() == SKILL.encode()
        assert [event["status"] for event in update_log()] == ["rolled-back"]

    def verified_after_project(entry, head):
        assert json.loads((installed / MARKER).read_bytes())["commit"] == head
        assert json.loads((cache / RECEIPT).read_bytes())["commit"] == head
        assert [event["why"] for event in update_log()] == ["update --project", "automatic"]

    compare("help without Git", ["--help"], cwd=home, overrides={"PATH": str(home)})
    compare("mutually exclusive destinations", ["--global", "--project"], 2)
    compare("unknown option", ["--user"], 2)
    compare("scheduled preview refusal", ["--scheduled", "--check"], 1, cwd=home)
    compare("outside any Git worktree", ["--check"], 69, cwd=home)
    compare("cache check from fetched pin", ["--check"])
    compare("MCP offline notice without opening a socket", ["--check"], prepare=registry_offline,
            overrides={"HTTPS_PROXY": "http://synthetic-user@127.0.0.1:9"})
    compare("cache advance from fetched pin", [], readonly=False, verify=verified_copy(cache, "update"))
    compare("cache seeds when the tracked tip is the pin", [], readonly=False,
            prepare=seed_cache_at_upstream_tip, verify=verified_seed)
    compare("scheduled disabled", ["--scheduled"])
    compare("scheduled not due", ["--scheduled"], prepare=recent)
    compare("scheduled deferral", ["--scheduled"], prepare=lease_for_schedule)
    compare("manual cache refusal while active", [], 1, prepare=lambda *_: active())
    compare("cache preview still reads while active", ["--check"], prepare=lambda *_: active())
    compare("scheduled advance", ["--scheduled"], prepare=due, readonly=False, verify=verified_copy(cache, "automatic"))
    compare("project has no copies", ["--project"])
    compare("global has no copies", ["--global"])
    compare("project current copy precedes the available copy", ["--project", "--check"], prepare=seed_both)
    compare("project update and scoped lease release", ["--project"], prepare=seed_both,
            readonly=False, verify=verified_copy(installed, "update --project", leased=True))
    compare("project update runs due cache maintenance after lease release", ["--project"], readonly=False,
            prepare=lambda entry, head: (seed_both(entry, head), due(entry, head)), verify=verified_after_project)
    compare("global check without consent", ["--global", "--check"], prepare=seed_global)
    compare("global refuses without consent", ["--global"], 1, prepare=seed_global)
    compare("global refuses while a lease is active", ["--global", "--yes"], 1,
            prepare=lambda entry, head: (seed_global(entry, head), active()))
    if os.name != "nt":
        compare("global interactive decline", ["--global"], 1, prepare=seed_global, answer=b"n\n")
    compare("global update with consent", ["--global", "--yes"], prepare=seed_global,
            readonly=False, verify=verified_copy(user, "update --global"))
    compare("vendored wrong checkout even with consent", ["--vendored", "--yes"], 1, cwd=upstream)
    compare("vendored mismatched kit override", ["--vendored", "--check"], 1,
            overrides={"OAH_KIT_DIR": str(home)})
    compare("vendored check without consent", ["--vendored", "--check"], prepare=seed_kit)
    compare("vendored requires consent", ["--vendored"], 1, prepare=seed_kit)
    compare("vendored publication and catalog update", ["--vendored", "--yes"], prepare=seed_kit,
            readonly=False, verify=verified_copy(vendor, "update --vendored", leased=True, vendored=True))
    def outside(entry, _head):
        seed(home / "external", entry)
        vendor.symlink_to(home / "external", target_is_directory=True)

    if os.name != "nt":
        compare("vendored external alias refusal", ["--vendored", "--yes"], 1, prepare=outside)
    compare("scanner refusal on preview", ["--check"], 1, prepare=scanner_blocks)
    compare("scanner refusal holds the vendored catalog", ["--vendored", "--check"], 1,
            prepare=lambda entry, head: (seed_kit(entry, head), scanner_blocks(entry, head)))
    compare("blocked vendored publication records rollback and preserves the pin", ["--vendored", "--yes"], 1,
            readonly=False, prepare=lambda entry, head: (seed_kit(entry, head), scanner_blocks(entry, head)),
            verify=verified_block)
    print(f"PASS {len(cases)} pinned skills update CLI comparisons with disposable local fixtures")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("--reference", type=Path)
    options = parser.parse_args()
    binary = options.binary.resolve(strict=True)
    git = shutil.which("git")
    assert git
    source_repo = options.reference or Path(__file__).resolve().parents[3]
    if options.reference:
        assert run_checked([git, "rev-parse", "HEAD"], source_repo).decode().strip() == PIN
        assert not run_checked([git, "status", "--porcelain", "--", "src/oah"], source_repo)
    archive = run_checked([git, "archive", PIN, "src/oah"], source_repo)
    with tempfile.TemporaryDirectory(prefix="skills-update-") as directory:
        root = Path(directory).resolve()
        source = root / "source"
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            for member in tar:
                if member.isfile():
                    path = source / member.name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    stream = tar.extractfile(member)
                    assert stream is not None
                    path.write_bytes(stream.read())
        replay(binary, git, root, source)


if __name__ == "__main__":
    main()
