import argparse
from datetime import datetime, timedelta, timezone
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
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"


MARKER = ".oah-skill.json"
SKILL = b"---\nname: fixture\ndescription: synthetic fixture\n---\n\n[license](LICENSE)\n"


def write(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(value, encoding="utf-8", newline="\n")


def capture(argv, cwd, env, answer=None):
    if answer is None:
        result = subprocess.run(argv, cwd=cwd, env=env, input=b"",
                                capture_output=True, timeout=30)
    else:
        import pty

        master, slave = pty.openpty()
        try:
            os.write(master, answer)
            result = subprocess.run(argv, cwd=cwd, env=env, stdin=slave,
                                    capture_output=True, timeout=30)
        finally:
            os.close(master)
            os.close(slave)
    return result.returncode, result.stdout, result.stderr


def snapshot(root):
    return {
        path.relative_to(root): (path.stat().st_mtime_ns, hashlib.sha256(path.read_bytes()).digest())
        if path.is_file() else None
        for path in root.rglob("*")
    }


def run_checked(argv, cwd, env=None):
    result = capture(argv, cwd, env)
    assert result[0] == 0, (argv, result)
    return result[1]


def seed_item(catalog, root, name, commit="a", body=SKILL, notices=True):
    entry = next(item for item in catalog["bundled"] if item["name"] == name)
    folder = root / name
    license_bytes = b"synthetic license\r\n"
    files = {"legal/LICENSE": license_bytes}
    if notices:
        files["legal/NOTICE"] = "이름 notice\n".encode()
    workers = []
    for directory in entry["skills"]:
        prefix = "" if directory == "." else directory + "/"
        files[prefix + "SKILL.md"] = body
        files[prefix + "sub/setup"] = bytes([0, 1, 255, 10])
        workers.append(prefix + "sub/setup")
    for paths in entry.get("support", {}).values():
        for path in paths:
            files[f"{path}/synthetic"] = b"support bytes\n"
            workers.append(f"{path}/synthetic")
    for relative, content in files.items():
        path = folder / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)
        if os.name != "nt" and relative in workers:
            path.chmod(0o755)
    receipt = {
        "name": name, "repository": "https://example.invalid/synthetic/toolkit",
        "subpath": entry["subpath"], "ref": "main", "commit": commit * 40, "spdx": "MIT",
        "license_path": "LICENSE", "license_file": "legal/LICENSE",
        "license_sha256": hashlib.sha256(license_bytes).hexdigest(),
        "notice_files": ["legal/NOTICE"] if notices else [], "executables": workers,
        "fetched": "2026-01-01",
        "files": {
            name: hashlib.sha1(f"blob {len(data)}\0".encode() + data).hexdigest()
            for name, data in files.items()
        },
    }
    write(folder / "UPSTREAM.json", json.dumps(receipt))


def skill_trees(repo, home):
    contents = {}
    for level, root in (("project", repo), ("user", home)):
        for engine in (".agents", ".claude"):
            for path in sorted((root / engine / "skills").rglob("*")):
                key = level, path.relative_to(root).as_posix()
                if path.is_dir():
                    contents[key] = None
                    continue
                data = path.read_bytes()
                if path.name == MARKER:
                    marker = json.loads(data)
                    if "installed_at" in marker:
                        stamp = marker["installed_at"]
                        assert stamp.endswith("Z")
                        data = data.replace(stamp.encode(), b"STAMP", 1)
                bits = stat.S_IMODE(path.stat().st_mode) & 0o111 if os.name != "nt" else 0
                contents[key] = (data, bits)
    return contents


def build_stub(root, env):
    source = root / "linked_fixture.rs"
    executable = root / ("npx.exe" if os.name == "nt" else "npx")
    write(source,
          'fn main() {\n'
          '    println!("synthetic linked installer {:?}", std::env::args().skip(1).collect::<Vec<_>>());\n'
          '    std::process::exit(if std::env::var_os("OAH_FIXTURE_LINKED_FAIL").is_some() { 7 } else { 0 });\n'
          '}\n')
    rustc = shutil.which("rustc")
    assert rustc, "rustc is needed to compile the portable installer stub"
    if rustup := shutil.which("rustup"):
        rustc = os.fsdecode(run_checked([rustup, "which", "rustc"], root, env).strip())
    env = env | {"HOME": str(root), "USERPROFILE": str(root), "TMPDIR": str(root),
                 "TEMP": str(root), "TMP": str(root)}
    run_checked([rustc, "--edition=2024", source, "-o", executable], root, env)
    for tool in ("pipx", "graphify"):
        shutil.copy2(executable, executable.with_stem(tool))


def replay(native, git, root, source):
    ref = [sys.executable, "-S", "-B", "-X", "utf8", "-m", "oah"]
    catalog = json.loads((source / "src/oah/templates/toolkit/upstreams.json").read_bytes())
    fixture = root / "fixtures"
    fake = root / "fake-tools"
    fake.mkdir()
    git_parent = Path(git).parent
    if os.name != "nt":
        git_parent = root / "git-only"
        git_parent.mkdir()
        (git_parent / "git").symlink_to(git)
    build_stub(fake, {key: os.environ[key] for key in (
        "PATH", "HOME", "USERPROFILE", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN",
        "SYSTEMROOT", "WINDIR", "TEMP", "TMP", "LIB", "INCLUDE", "SDKROOT",
    ) if key in os.environ})
    repo, home, kit = (fixture / p for p in ("project", "home 한글", "kit"))
    cache = repo / ".git/oah/toolkit/cache"
    settings = repo / ".oah/config.toml"
    fake_env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR", "PATHEXT") if key in os.environ}
    fake_env.update(
        HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"),
        OAH_KIT_DIR=str(kit), PATH=str(git_parent), GIT_CONFIG_NOSYSTEM="1",
        GIT_CONFIG_GLOBAL=os.devnull, GIT_CEILING_DIRECTORIES=str(fixture),
        GIT_ALLOW_PROTOCOL="", GIT_TERMINAL_PROMPT="0", GIT_ATTR_NOSYSTEM="1",
        COLUMNS="80", PYTHON_COLORS="0", PYTHONUTF8="1", PYTHONIOENCODING="utf-8", NO_COLOR="1",
        TMPDIR=str(fixture / "scratch"), TMP=str(fixture / "scratch"), TEMP=str(fixture / "scratch"),
        LOCALAPPDATA=str(home), APPDATA=str(home), XDG_CACHE_HOME=str(home),
        HTTPS_PROXY="http://127.0.0.1:9", HTTP_PROXY="http://127.0.0.1:9",
    )
    native_env = fake_env | {"OPEN_AGENT_HARNESS_PYTHON": str(fixture / "nonexistent")}
    reference_env = fake_env | {"PYTHONPATH": str(source / "src")}
    outcomes = []
    fixture_expiry = (datetime.now(timezone.utc) + timedelta(days=1)).replace(
        microsecond=0).isoformat().replace("+00:00", "Z")

    def setup():
        if fixture.exists():
            shutil.rmtree(fixture)
        for folder in (repo, home, kit, fixture / "scratch"):
            folder.mkdir(parents=True, exist_ok=True)
        run_checked([sys.executable, "-S", "-B", "-X", "utf8", "-c",
                     "from oah.scratch import base; base()"], repo, reference_env)
        run_checked([git, "init", "-q", "--template=", "--initial-branch=fixture"], repo, fake_env)
        write(settings, "[skills]\nauto_update = false\n")
        seed_item(catalog, kit / "skills", "ponytail")
        seed_item(catalog, cache, "ponytail", "b")
        seed_item(catalog, kit / "skills", "computer-use")
        seed_item(catalog, kit / "skills", "humanize-korean")

    def compare(label, args, code=0, no_change=True, prepare=None, cwd=repo, extra=None,
                inspect=None, answer=None):
        results = []
        for command, env in ((ref, reference_env), ([native], native_env)):
            setup()
            if prepare:
                prepare()
            before = snapshot(fixture)
            outcome = capture([*command, "skills", "install", *args], cwd, env | (extra or {}), answer)
            if no_change:
                after = snapshot(fixture)
                changed = {p for p in before.keys() | after.keys()
                           if p not in before or p not in after or before[p] != after[p]}
                assert not changed, (label, "changed fixture", sorted(str(p) for p in changed), outcome)
            results.append((outcome, skill_trees(repo, home)))
            if inspect:
                inspect(outcome)
        (left, before), (right, after) = results
        for stream, wanted, got in zip(("stdout", "stderr"), left[1:], right[1:]):
            if wanted != got:
                sys.stderr.writelines(difflib.unified_diff(
                    wanted.decode().splitlines(True), got.decode().splitlines(True),
                    f"{label}: pinned {stream}", f"{label}: native {stream}",
                ))
        assert left == right and right[0] == code, (label, left, right)
        assert before == after, (label, before.keys() ^ after.keys(),
                                 [p for p in before.keys() & after.keys() if before[p] != after[p]])
        outcomes.append(label)
        return right[1].decode()

    setup()
    assert run_checked([*ref, "--version"], repo, reference_env).strip() == b"oah 1.7.14"
    compare("help without tools", ["--help"], cwd=home, extra={"PATH": str(home)})
    compare("short help", ["-h"])
    compare("short help rejects explicit value", ["-h=verbose"], code=2)
    compare("parser rejects incompatible scopes", ["ponytail", "--user", "--project"], code=2)
    compare("parser rejects explicit flag value", ["--all=true"], code=2)
    compare("parser rejects unknown option", ["--unknown"], code=2)
    compare("parser rejects missing target", ["ponytail", "--target"], code=2)
    compare("outside Git even for toolkit user install", ["ponytail", "--global"], code=69, cwd=home)
    compare("missing Git", ["ponytail"], code=69, extra={"PATH": str(home)})
    compare("empty selection", [], code=1)
    compare("mixed all and names", ["--all", "ponytail"], code=1)
    compare("unknown", ["nonexistent"], code=1)
    description = compare("default plan excludes opt-in and linked items", ["--all", "--dry-run"])
    defaults = {item["name"] for item in catalog["bundled"] if item.get("default", True)}
    assert set(line.split(":", 1)[0].split()[-1] for line in description.splitlines()
               if line.startswith("  source ")) == defaults
    compare("explicit opt-in and cache precedence", ["computer-use", "ponytail", "--dry-run", "--target", "claude"])
    compare("global preview", ["--user", "--target=codex", "ponytail", "--dry-run"])
    compare("noninteractive consent refusal", ["--global", "ponytail"], code=1)
    if os.name != "nt":
        compare("interactive decline", ["--global", "ponytail"], code=1, answer=b"n\n")
        compare("interactive consent", ["--global", "ponytail", "--target", "claude"],
                no_change=False, answer=b"yes\n")
    compare("duplicate leaf refusal", ["ponytail", "ponytail", "--dry-run"], code=1)

    foreign = repo / ".agents/skills/ponytail"
    compare("one conflict blocks both engines before dry run", ["ponytail", "--dry-run"], code=1,
            prepare=lambda: write(foreign / "SKILL.md", "local data"))
    compare("one conflict blocks both engines on apply", ["ponytail", "--yes"], code=1,
            prepare=lambda: write(foreign / "SKILL.md", "local data"))
    compare("manual-only link", ["superpowers"])
    compare("linked preview", ["graphify", "--dry-run"])
    compare("linked consent refusal", ["graphify"], code=1)
    compare("missing installer", ["graphify", "--yes"], code=69)
    stub_path = os.pathsep.join([str(fake), str(git_parent)])
    compare("linked installers receive arguments in order", ["graphify", "--yes"], extra={"PATH": stub_path})
    compare("linked command failure", ["vercel-react-best-practices", "--yes"], code=1,
            extra={"PATH": stub_path, "OAH_FIXTURE_LINKED_FAIL": "1"})

    def lease_events(outcome):
        assert outcome[0] == 0, outcome
        state = repo / ".git/oah"
        assert json.loads((state / "leases.json").read_bytes())["leases"] == []
        events = [json.loads(line) for line in (state / "events.jsonl").read_bytes().splitlines()]
        assert [event["event"] for event in events] == ["lease_started", "lease_released"]
        assert all(event["task"] == "oah-skills" and event["agent"] == "oah" for event in events)
        assert events[0]["scope"] == [".claude/skills", ".agents/skills"]
        assert events[0]["lease_id"] == events[1]["lease_id"]

    compare("actual project publication and released lease", ["ponytail", "--project"],
            no_change=False, inspect=lease_events)
    compare("global publish", ["ponytail", "--global", "--yes", "--target", "codex"], no_change=False)
    assert (home / ".agents/skills/ponytail/SKILL.md").read_bytes() == SKILL
    compare("support folders and executable mapping", ["humanize-korean", "--target", "claude"], no_change=False)
    compare("relative kit override", ["computer-use", "--target", "codex"], no_change=False,
            extra={"OAH_KIT_DIR": ".." + os.sep + "kit"})

    def seed_defaults():
        for name in defaults - {"ponytail", "humanize-korean"}:
            seed_item(catalog, kit / "skills", name)

    compare("publish every default bundled item", ["--all", "--target", "codex"], no_change=False,
            prepare=seed_defaults)

    def existing(folder, commit):
        write(folder / "SKILL.md", "local edits to preserve on keep")
        write(folder / "user-notes.txt", "local notes")
        write(folder / MARKER, json.dumps({"kit": "open-agent-harness", "item": "ponytail", "commit": commit * 40}))

    def kept(outcome):
        kept_line = f"OAH_SKILL_INSTALLED {foreign}".encode()
        assert outcome[0] == 0 and kept_line not in outcome[1].splitlines(), outcome
        assert (foreign / "user-notes.txt").read_bytes() == b"local notes"
        assert (foreign / "SKILL.md").read_bytes() == b"local edits to preserve on keep"

    compare("retained project pin", ["ponytail", "--target", "codex"], no_change=False,
            prepare=lambda: existing(foreign, "b"), inspect=kept)
    compare("stale project pin", ["ponytail", "--target", "codex"], code=1,
            prepare=lambda: existing(foreign, "a"))
    user = home / ".agents/skills/ponytail"
    compare("replace managed user copy", ["ponytail", "--global", "--yes", "--target", "codex"],
            no_change=False, prepare=lambda: existing(user, "a"))

    def with_lease(scope, update):
        if update:
            write(settings, "[skills]\nauto_update = true\n")
        run_checked([*ref, "start", "--task", "fixture-lease", "--agent", "fixture", "--scope", scope],
                    repo, reference_env)
        lease_file = repo / ".git/oah/leases.json"
        record = json.loads(lease_file.read_bytes())
        record["leases"][0]["expires_at"] = fixture_expiry
        write(lease_file, json.dumps(record) + "\n")

    compare("competing project lease", ["ponytail"], code=1,
            prepare=lambda: with_lease(".agents/skills", False))
    compare("automatic maintenance defers on an active lease", ["superpowers"],
            prepare=lambda: with_lease("README.md", True))
    setup()
    before = skill_trees(repo, home)
    missing = capture([native, "skills", "install", "orca-cli"], repo,
                      native_env | {"HTTPS_PROXY": "http://["})
    assert missing[0] == 69 and missing[2].startswith(b"OAH_SKILLS_FETCH_FAILED:"), missing
    assert b"HTTPS_PROXY is not a credential-free proxy" in missing[2], missing
    assert skill_trees(repo, home) == before
    assert json.loads((repo / ".git/oah/leases.json").read_bytes())["leases"] == []
    assert not any(p.name.startswith(("oah-skills-", "oah-git-home-")) for p in home.rglob("*"))
    starter_args = ["skills", "install", "tdd", "--global", "--dry-run"]
    assert capture([native, *starter_args, "--toolkit"], repo, native_env) == capture(
        [*ref, *starter_args], repo, reference_env)
    def due_settings():
        pins = json.dumps([entry["name"] for entry in catalog["bundled"]])
        write(settings, f"[skills]\nauto_update = true\npins = {pins}\n")

    def due_record(outcome, toolkit=cache.parent):
        record = json.loads((toolkit / "updates.json").read_bytes())
        assert record["why"] == "automatic"
        assert datetime.fromisoformat(record["last_check"]).tzinfo is not None
        assert [r["status"] for r in record["results"]] == (
            ["pinned"] * len(catalog["bundled"]) + ["unused(offline)"] * len(catalog["mcp"])
        )
        rows = [json.loads(line) for line in (toolkit / "updates.jsonl").read_bytes().splitlines()]
        assert rows == [r | {"ts": record["last_check"], "why": "automatic"} for r in record["results"]]
        assert b"OAH_SKILLS_AUTO_UPDATE kit cache checked" in outcome[1]
        assert b"OAH_SKILL_LINKED superpowers" in outcome[1]
        assert outcome[2] == b""

    compare("due automatic cache records held pins and offline MCP", ["superpowers"],
            no_change=False, prepare=due_settings, inspect=due_record,
            extra={"HTTPS_PROXY": "http://synthetic-user@127.0.0.1:9"})
    relative_state = Path("override/nested/state")
    compare("due automatic cache honors a relative state directory", ["superpowers"],
            no_change=False, prepare=due_settings,
            inspect=lambda outcome: due_record(outcome, repo / relative_state / "toolkit"),
            extra={"HTTPS_PROXY": "http://synthetic-user@127.0.0.1:9", "OAH_STATE_DIR": str(relative_state)})

    def recent_record():
        due_settings()
        stamp = datetime.now(timezone.utc).isoformat()
        write(cache.parent / "updates.json", json.dumps({"last_check": stamp}))

    compare("recent automatic cache record is reused", ["superpowers"],
            prepare=recent_record, extra={"HTTPS_PROXY": "http://synthetic-user@127.0.0.1:9"})
    print(f"PASS {len(outcomes)} pinned install CLI comparisons with isolated filesystem and bytes")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    workspace = Path(__file__).resolve().parents[3]
    git = shutil.which("git")
    assert git
    tree = run_checked([git, "rev-parse", f"{PIN}:src/oah"], workspace).decode().strip()
    assert tree == SOURCE_TREE
    fixture_parent = binary.parent
    if os.name == "nt":
        private_temp = Path.home() / "AppData" / "Local" / "Temp"
        fixture_parent = private_temp if private_temp.is_dir() else Path.home()
    with tempfile.TemporaryDirectory(prefix="skills-install-", dir=fixture_parent) as directory:
        root = Path(directory).resolve()
        source = root / "source"
        archive = run_checked([git, "archive", PIN, "src/oah"], workspace)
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
