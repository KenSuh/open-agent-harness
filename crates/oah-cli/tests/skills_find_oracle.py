import argparse
import difflib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import venv

from .skills_list_oracle import PIN, SOURCE_TREE, capture, snapshot, write


SEED_DESIGNS = """
from datetime import date
from pathlib import Path
from oah.design import coverage
from oah.design.store import open_store
from oah.wiki.notes import scaffold_files

today = date(2026, 1, 1)
for name, body in scaffold_files(today).items():
    path = Path('docs/wiki') / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(body.encode() if isinstance(body, str) else body)

store = open_store()
store.add_project('fixture', title='Fixture', event='register', today=today)
view = coverage.empty('ko')
view['tech'] = {key: dict(value=value, decision=None, note=None) for key, value in
                dict(database='postgresql', ui='web', auth='password', platform='supabase', runtime='other:local-term').items()}
first = store.new('fixture', 'booking', title='예약', event='create', today=today,
                  parts={'design': '# Booking', 'coverage': coverage.render(view)})
store.accept('fixture', 'booking', revision=first.revision, digest=first.digest,
             reason='Initial', event='accept', today=today)
view['tech']['database']['value'] = 'mysql'
view['tech']['ui']['value'] = 'cli'
payment = next(row for row in view['stages'] if row['id'] == 'payment')
payment.update(applicability='not-applicable', reason='Free')
server = next(row for row in view['stages'] if row['id'] == 'server')
next(row for row in server['checks'] if row['id'] == 'secrets').update(status='not-applicable', reason='No secrets')
store.save('fixture', 'booking', expect_revision=first.revision, expect_digest=first.digest, reason='Current decisions',
           parts={'coverage': coverage.render(view)}, event='change', today=today)
store.new('fixture', 'empty', title='Empty', parts={'design': '# Empty'}, event='empty', today=today)
store.new('fixture', 'malformed', title='Malformed', event='malformed', today=today,
          parts={'design': '# Booking', 'coverage': 'Invalid coverage'})"""


def source_sentinel(root):
    environment = root / "source-sentinel"
    venv.EnvBuilder(with_pip=False).create(environment)
    python = environment / ("Scripts/python.exe" if os.name == "nt" else "bin/python3")
    site = subprocess.check_output([python, "-B", "-c", "import sysconfig; print(sysconfig.get_path('purelib'))"],
                                   text=True).strip()
    assert Path(site).is_relative_to(environment)
    write(Path(site) / "oah/__init__.py", '__version__ = "1.7.14"\n')
    write(Path(site) / "oah/cli.py", "import json, sys\ndef main():\n    print(json.dumps(sys.argv[1:]))\n    return 37\n")
    return python


def replay(root, binary, git, source):
    fixture = root / "fixture"
    repo, home, empty, state = (fixture / name for name in ("repo", "홈 & user", "no-tools", "state"))
    for directory in (repo, home, empty):
        directory.mkdir(parents=True)
    git_path = git.parent
    if os.name != "nt":
        git_path = root / "git-only"
        git_path.mkdir()
        (git_path / "git").symlink_to(git)
    for name in ("python", "python3", "uv", "node", "curl", "claude", "codex", "gitleaks", "oah-project-tools"):
        assert shutil.which(name, path=str(git_path)) is None, name
    env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "PATHEXT") if name in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"), PATH=str(git_path),
               OAH_STATE_DIR=str(state), OAH_KIT_DIR=str(fixture / "missing-kit"),
               CODEX_HOME=str(home / "custom-codex"), CLAUDE_CONFIG_DIR=str(home / "custom-claude"),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_CEILING_DIRECTORIES=str(fixture),
               GIT_ALLOW_PROTOCOL="file", GIT_TERMINAL_PROMPT="0", COLUMNS="80", PYTHON_COLORS="0",
               PYTHONUTF8="1", PYTHONIOENCODING="utf-8", NO_COLOR="1")
    reference = [sys.executable, "-S", "-B", "-m", "oah"]
    reference_env = dict(env, PYTHONPATH=str(source / "src"))
    native_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(home / "missing-python"))
    assert capture([*reference, "--version"], repo, reference_env)[1].strip() == b"oah 1.7.14"
    assert capture([git, "init", "-q", "-b", "main", "--template="], repo, env)[0] == 0
    labels = []

    def compare(label, *args, code=0, cwd=repo, extra=None, candidate=None, help_alias=False):
        base = extra or {}
        before = snapshot(fixture)
        expected = capture([*reference, "skills", "find", *args], cwd, reference_env | base)
        assert snapshot(fixture) == before, (label, "pinned changed fixture")
        tail = ["help", "skills", "find"] if help_alias else ["skills", "find", *args]
        actual = capture([binary, *tail], cwd, native_env | base | (candidate or {}))
        if actual != expected:
            for name, left, right in zip(("stdout", "stderr"), expected[1:], actual[1:]):
                sys.stderr.writelines(difflib.unified_diff(left.decode().splitlines(True), right.decode().splitlines(True),
                                                            f"{label} pinned {name}", f"{label} native {name}"))
        assert actual == expected and actual[0] == code, (label, expected[0], actual[0], code)
        assert snapshot(fixture) == before, (label, "candidate changed fixture")
        labels.append(label)
        return json.loads(actual[1]) if code == 0 and "--json" in args else {}

    empty_path = {"PATH": str(empty)}
    compare("public help", "--help", cwd=home, extra=empty_path)
    compare("short help", "-h", cwd=home, extra=empty_path)
    compare("help alias", "--help", cwd=home, extra=empty_path, help_alias=True)
    for argv in [("--provider", "no-provider"), ("--provider", "seed", "--check"), ("--je=1",),
                 ("--d", "data"), ("--json=yes",), ("--", "--provider", "seed"),
                 ("--provider", "seed", "--engine", "other")]:
        compare(f"parser error {argv}", *argv, extra=empty_path, code=2)
    compare("worker refuses without Git", "--provider=seed", "--json", cwd=home,
            extra=empty_path | {"OAH_WORKER": "1"}, code=1)
    compare("missing Git", "--provider=installed", extra=empty_path, code=69)
    compare("outside Git", "--provider=seed", cwd=home, code=69)
    seed = ("--provider", "seed")
    installed = ("--provider", "installed")
    for argv in [("--tech", "private=red"), ("--tech", "database"), ("--tech", "database=LocalVendor"),
                 ("--tech=database=undecided", "--tech=database=mysql"), ("--design-stage", "wrong"),
                 ("--design-stage", ""), ("--check", "entities"), ("--design-stage=data", "--check=users"),
                 ("--out", "should-not-exist"), ("--required",), ("--constraint=",), ("--design=missing-separator",),
                 ("--design=fixture/booking", "--tech=database=mysql")]:
        compare(f"local input error {argv}", *seed, *argv, code=1)
    for value in ("-", "-1abc", "-1.", "-1e5", "-1.2.3", "-.٥suffix", "-x y", "-x=y z"):
        compare(f"dash-leading stage value {value!r}", *seed, "--design-stage", value, code=1)
    compare("attached stage value preserves equals", *seed, "--design-stage=-x=y", code=1)
    for flag in ("--", "-x", "--json", "--check=x y", "--ch=x y", "--d=x y", "-h x"):
        compare(f"stage value stops at {flag!r}", *seed, "--design-stage", flag, code=2)
    compare("parser error precedes stage validation", *seed, "--design-stage", "-x y", "--provider", "bad", code=2)

    compare("all seeds text", *seed)
    compare("all seeds JSON", *seed, "--json")
    compare("last provider is effective", "--provider=skills-sh", *seed, "--design-stage=purpose")
    report = compare("technology, stage and check", "--prov=seed", "--design-st=data", "--ch=entities",
                     "--tech", "database=postgresql", "--dispatch-stage=review", "--engine=codex", "--json")
    assert report["operation"] == {"kind": "public-explore", "task": None, "lease": None, "design": None}
    assert report["needs"][0]["queries"] == [{"text": "postgresql schema design", "used": {"database": "postgresql"}}]
    compare("access with two technology decisions", *seed, "--design-stage=access", "--check=rules",
            "--tech=auth=oauth", "--tech=platform=supabase", "--json")
    compare("empty seed matches", *seed, "--design-stage=confirm", "--check=packet-ready", "--json")
    compare("conditional no match", *seed, "--design-stage=quality", "--check=accessibility", "--tech=ui=cli", "--json")
    compare("empty installed matches", *installed, "--design-stage=data", "--tech=database=undecided", "--json")

    def skill(folder, name, description):
        write(folder / "SKILL.md", f"---\nname: {name}\ndescription: >-\n  {description}\n---\nBody\n")

    skill(repo / ".claude/skills/z-project", "shared", "PostgreSQL schema patterns.")
    skill(repo / ".agents/skills/a-project", "프로젝트", "Migrations and constraints.")
    skill(repo / ".agents/skills/private", "private-match", "private-customer-term")
    skill(home / "custom-claude/skills/shadow", "SHARED", "PostgreSQL schema patterns.")
    skill(home / "custom-codex/skills/user", "사용자", "PostgreSQL or MySQL backup recovery.")
    skill(home / ".agents/skills/plain", "common-words", "Design patterns and best practices.")
    cached = state / "toolkit/cache/orca-cli"
    write(cached / "UPSTREAM.json", "{}\n")
    skill(cached, "kit-copy", "PostgreSQL and MySQL schema design.")
    skill(cached.parent / "ponytail/ponytail", "unpublished", "PostgreSQL schema design.")
    report = compare("installed precedence and metadata JSON", *installed, "--design-stage=data",
                     "--tech=database=postgresql", "--json")
    assert [(item["skill"], item["origin"]) for item in report["installed"]] == [
        ("shared", "project"), ("프로젝트", "project"), ("kit-copy", "kit"), ("사용자", "user")]
    assert all(len(item["digest16"]) == 16 for item in report["installed"])
    compare("installed text", *installed, "--design-stage=data", "--tech=database=postgresql")
    nested = repo / "nested"
    nested.mkdir()
    compare("installed from nested cwd and relative state", *installed, "--design-stage=data", "--tech=database=postgresql",
            "--json", cwd=nested, extra={"OAH_STATE_DIR": os.path.join("..", "..", "state")})
    report = compare("private technical choice", *installed, "--design-stage=data", "--tech=database=other:private-customer-term", "--json")
    assert not report["installed"] and all(not need["queries"] and need["outcome"] == "local-only" for need in report["needs"])
    compare("local-only labels text", *seed, "--design-stage=data", "--tech=database=none")
    compare("unlisted runtime suppresses a public template", *installed, "--design-stage=materials", "--tech=runtime=other", "--json")

    config = repo / ".oah/config.toml"
    write(config, '[skills]\npins = ["ORCA-CLI"]\n[skills.discovery]\nprovider = "installed"\nenabled = false\nmax_queries = 0\ncache_hours = 12\n')
    report = compare("configured installed with kit pin and zero budget", "--design-stage=data", "--tech=database=postgresql", "--json")
    assert report["budget"] == report["requests"] == 0 and all(item["origin"] != "kit" for item in report["installed"])
    compare("explicit seed overrides configured installed", *seed, "--design-stage=data")
    write(config, '[skills.discovery]\nprovider = "seed"\nmax_queries = 16\n')
    compare("configured seed text", "--design-stage=data", "--check=entities")
    compare("configured seed JSON", "--design-stage=materials", "--tech=runtime=rust", "--json")

    for text in ('[skills.discovery]\nprovider = "invalid"\n', '[skills.discovery]\nmax_queries = 17\n',
                 '[skills.discovery]\ncache_hours = -1\n', '[skills.discovery]\nenabled = 1\n',
                 '[skills]\npins = [1]\n', '[skills]\nupdate_interval_days = 0\n',
                 '[skills.discovery]\nunrecognized = false\n'):
        write(config, text)
        compare(f"config validation {text!r}", *seed, "--json", code=69)
    write(config, '[skills.discovery]\nprovider = "seed"\nmax_queries = 4\n')

    result = capture([sys.executable, "-S", "-B", "-c", SEED_DESIGNS], repo, reference_env)
    assert result[0] == 0, result
    report = compare("verified current design snapshot JSON", "--design=fixture/booking", "--json")
    assert report["operation"]["design"]["revision"] == 2 and report["operation"]["kind"] == "design-inspect"
    assert not any(need["design_stage"] == "payment" or need["check"] in ("secrets", "accessibility") for need in report["needs"])
    compare("verified current design snapshot text", "--design=fixture/booking")
    compare("installed from design decisions", *installed, "--design=fixture/booking", "--design-stage=data", "--json")
    compare("design default coverage", *seed, "--design=fixture/empty", "--json")
    compare("invalid coverage", *seed, "--design=fixture/malformed", code=1)
    compare("missing design", *seed, "--design=fixture/missing", code=1)
    compare("invalid design identifier", *seed, "--design=fixture/../escape", code=1)

    sentinel_env = {"OPEN_AGENT_HARNESS_PYTHON": str(source_sentinel(root))}
    compare("native ignores opt-in Python sentinel", *installed, "--design-stage=data", "--tech=database=postgresql",
            "--json", candidate=sentinel_env)
    before = snapshot(fixture)
    delegated = [("--provider=skills-sh", "--tech", "database=mysql", "--json"),
                 ("--provider=seed", "--query=exact public words", "--public-source", "https://example.invalid/public", "--need", "id"),
                 ("--ta=task-1", "--dispatch-stage=correction", "--constraint=a b", "--out=should-not-exist"),
                 ("--constraint", "-x y", "--task", "task-1"),
                 ("--constraint", "-1.2.3", "--task", "task-1"),
                 ("--design-stage", "-1abc", "--task=task-1"),
                 ("--provider=seed", "--public-query", "-1 words", "--need", "id", "--public-source", "https://example.invalid/public"),
                 ("--task=task-1", "--future-option"), ("--json",)]
    for tail in delegated:
        args = ("skills", "find", *tail)
        actual = capture([binary, *args], repo, native_env | empty_path | sentinel_env)
        assert (actual[0], json.loads(actual[1]), actual[2]) == (37, list(args), b""), actual
        assert snapshot(fixture) == before, (tail, "compatibility handoff changed fixture")

    for configured in ("skills-sh", "none"):
        write(config, f'[skills.discovery]\nprovider = "{configured}"\n')
        before = snapshot(fixture)
        args = ("skills", "find", "--design-stage=quality", "--json")
        actual = capture([binary, *args], repo, native_env | sentinel_env)
        assert (actual[0], json.loads(actual[1]), actual[2]) == (37, list(args), b""), actual
        assert snapshot(fixture) == before, (configured, "configured compatibility handoff changed fixture")
    print(f"PASS {len(labels)} exact pinned find comparisons and {len(delegated) + 2} original-argv handoffs")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("--git", type=Path, default=shutil.which("git"))
    args = parser.parse_args()
    assert sys.version_info[:2] == (3, 14), "use Python 3.14 for exact argparse diagnostics"
    if os.name == "nt":
        whoami = Path(os.environ["SYSTEMROOT"]) / "System32/whoami.exe"
        groups = subprocess.check_output([whoami, "/groups", "/fo", "csv", "/nh"])
        assert b'"S-1-16-8192"' in groups, "run this fixture at Windows medium integrity"
    binary = args.binary.resolve(strict=True)
    git = args.git.absolute()
    workspace = Path(__file__).resolve().parents[3]
    tree = subprocess.check_output([git, "rev-parse", f"{PIN}:src/oah"], cwd=workspace).decode().strip()
    assert tree == SOURCE_TREE
    archive = subprocess.check_output([git, "-c", "core.autocrlf=false", "-c", "core.eol=lf",
                                       "archive", PIN, "src/oah"], cwd=workspace)
    with tempfile.TemporaryDirectory(prefix="skills-find-", dir=binary.parent) as temp:
        root = Path(temp).resolve()
        source = root / "source"
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(source, filter="data")
        replay(root, binary, git, source)


if __name__ == "__main__":
    main()
