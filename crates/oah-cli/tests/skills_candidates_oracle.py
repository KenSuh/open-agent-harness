import argparse
import difflib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from .design_read_oracle import inventory
from .skills_list_oracle import PIN, SOURCE_TREE, capture


SETUP = """
from datetime import date
from pathlib import Path
import os
from oah import discovery
from oah.design import coverage
from oah.design.store import open_store
from oah.discovery import providers, store
from oah.wiki.notes import scaffold_files

today = date(2026, 1, 1)
for name, body in scaffold_files(today).items():
    path = Path('docs/wiki') / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(body.encode('utf-8') if isinstance(body, str) else body)
design = open_store()
design.add_project('fixture', title='Fixture', event='register', today=today)
design.new('fixture', 'empty', title='Empty', parts={'design': '# Empty'}, event='empty', today=today)
state = Path(os.environ['OAH_STATE_DIR'])

view = coverage.empty('ko')
view['tech'] = {key: dict(value=value, decision=None, note=None) for key, value in
                dict(database='postgresql', ui='web', auth='password', platform='supabase', runtime='other:local').items()}
r1 = design.new('fixture', 'booking', title='예약', event='create', today=today,
                parts={'design': '# Booking', 'coverage': coverage.render(view)})
design.accept('fixture', 'booking', revision=1, digest=r1.digest, reason='Initial', event='accept', today=today)
view['tech']['database']['value'] = 'mysql'
view['tech']['ui']['value'] = 'cli'
payment = next(row for row in view['stages'] if row['id'] == 'payment')
payment.update(applicability='not-applicable', reason='Free')
server = next(row for row in view['stages'] if row['id'] == 'server')
next(row for row in server['checks'] if row['id'] == 'secrets').update(status='not-applicable', reason='No secrets')
design.save('fixture', 'booking', expect_revision=1, expect_digest=r1.digest, reason='Current decisions',
            title='예약', parts={'coverage': coverage.render(view)}, drop=(), event='change', today=today)
design.new('fixture', 'bad-coverage', title='Bad coverage', parts={'design': '# Invalid', 'coverage': 'Invalid'},
           event='invalid-coverage', today=today)

def query(text, names, *, stage='data', check='entities', outcome='ok', checked_at='2020-01-01T00:00:00+00:00'):
    ident = store.query_id(providers.PROVIDER, text, providers.PARSER)
    hits = [dict(name=name, source='fixture/examples', installs=i) for i, name in enumerate(names)]
    store.put_query(state, dict(version=1, provider=providers.PROVIDER, query=text, parser=providers.PARSER,
                                 query_id=ident, purpose=dict(design_stage=stage, check=check), detail='',
                                 outcome=outcome, checked_at=checked_at, count=len(hits), hits=hits))
    return ident, hits

def review(name, *, hit=None, ident=None, seed=None, status='reviewed', reason=None, eligibility='eligible'):
    hash_ = 'sha256:' + 'a' * 64
    candidate = dict(provider='skills-sh' if ident else 'github', query_id=ident, hit=hit, seed=seed)
    source = dict(provider='github', source_id='fixture', spec_digest=hash_,
                  locator='https://github.com/fixture/examples', commit='a' * 40, tree='b' * 40,
                  path='skills/example', snapshot=hash_, skill_sha256=hash_, skill_lf_sha256=hash_, files=[], references=[])
    frontmatter = dict(name=name, description='Synthetic', allowed_tools=[], metadata={})
    license_ = dict(verdict='recognized', expression='MIT', form='single', eligibility=eligibility, governing=[])
    compatibility = dict(hosts=['claude', 'codex'], requires_tools=[], scripts_present=False, problems=[])
    _, stored = store.put_review(state, dict(version=1, candidate=candidate, source=source, frontmatter=frontmatter,
        license=license_, compatibility=compatibility, screening={}, status=status, reason=reason,
        checked_at='2020-01-01T00:00:00+00:00', policy_digest=hash_))
    return stored['id']

mysql, hits = query('mysql schema design', ['current', 'excluded', '검색 🧪', '검색 🧪'], stage='purpose', check='terms')
review('current', hit=hits[0], ident=mysql)
review('excluded', hit=hits[1], ident=mysql, eligibility='not-allowed')
pg, hits = query('postgresql schema design', ['previous'])
review('previous', hit=hits[0], ident=pg)
review(None, status='rejected', reason='malformed-frontmatter')
review('explicit 한글')
review('always-seed', seed='M1')
review('postgres-seed', seed='S1')
review('secrets-seed', seed='W3')
review('payment-seed', seed='P1')
review('unknown-seed', seed='Z9')
review('user-only-seed', seed='M5')
review('forgotten', ident='sha256:' + 'e' * 64, seed='M1')
query('domain modeling', ['domain'], stage='purpose', check='terms', checked_at='2020-01-01T00:00:00Z')
query('mysql migrations constraints', ['integrity'])
query('mysql backup recovery', ['lifetime'])
query('password authorization patterns', ['auth'], stage='access', check='rules')
query('supabase row level security', ['platform'], stage='access', check='rules')
query('incident runbook', ['incident'], stage='quality', check='recovery-scenario')
query('secrets management', ['disabled'], stage='server', check='secrets')
query('web accessibility audit', ['condition-false'], stage='quality', check='accessibility')
query('cli accessibility audit', ['wrong-condition'], stage='quality', check='accessibility')
query('codebase design modules', ['provider-failure'], stage='materials', outcome='unavailable')

needs = discovery.needs_for(record=view)
need = next(need for need in needs if need['check'] == 'stack-options')
chosen, hits = query('public local runtime term', ['chosen', 'unreviewed-choice'], stage='quality', check='platforms')
review('chosen', hit=hits[0], ident=chosen)
discovery.choose_public(state, need_id=need['id'], query='public local runtime term', source='https://example.test/runtime',
                        needs=needs, settings={})
old_choice, hits = query('old public term', ['old-choice'], check='lifetime')
review('old-choice', hit=hits[0], ident=old_choice)
store.put_record(state, 'choices', dict(version=1, need_id=store.digest({'old': True}), exact_query='old public term'))
colliding_review, hits = query('domain modeling', ['collision'])
review('collision', hit=hits[0], ident=colliding_review)
discovery.choose_public(state, need_id=need['id'], query='domain modeling', source='https://example.test/domain',
                        needs=needs, settings={})
query('domain modeling', ['collision', 'domain'], stage='purpose', check='terms')
"""


def replay(root, binary, reference):
    repo, home, empty_path = (root / name for name in ("repo", "홈", "empty-path"))
    for directory in (repo, home, empty_path):
        directory.mkdir()
    git_executable = shutil.which("git")
    assert git_executable is not None
    git = Path(git_executable).absolute()
    git_path = git.parent
    if os.name != "nt":
        git_path = root / "git-only"
        git_path.mkdir()
        (git_path / "git").symlink_to(git)
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR", "PATHEXT") if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"), PATH=str(git_path),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_CEILING_DIRECTORIES=str(root),
               GIT_ALLOW_PROTOCOL="file", GIT_TERMINAL_PROMPT="0", COLUMNS="80", PYTHON_COLORS="0",
               PYTHONUTF8="1", PYTHONIOENCODING="utf-8", NO_COLOR="1")
    native_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(home / "no-python"))
    python_env = dict(env, PYTHONPATH=str(reference / "src"))
    python = [sys.executable, "-S", "-B"]
    oracle = [*python, "-m", "oah", "skills", "candidates"]
    native = [binary, "skills", "candidates"]
    assert capture([*python, "-m", "oah", "--version"], repo, python_env)[1].strip() == b"oah 1.7.14"
    assert capture([git, "init", "-q", "-b", "main", "--template="], repo, env)[0] == 0
    labels = []

    def compare(label, *args, status=0, cwd=repo, native_args=None, **extra):
        before = inventory(root)
        expected = capture([*oracle, *args], cwd, python_env | extra)
        assert inventory(root) == before, (label, "Python modified fixture")
        actual = capture(native_args or [*native, *args], cwd, native_env | extra)
        assert inventory(root) == before, (label, "native modified fixture")
        if actual != expected:
            for output, left, right in zip(("stdout", "stderr"), expected[1:], actual[1:]):
                sys.stderr.writelines(difflib.unified_diff(left.decode().splitlines(True), right.decode().splitlines(True),
                                                           f"{label} Python {output}", f"{label} native {output}"))
        assert expected == actual and actual[0] == status, (label, expected[0], actual[0], status)
        labels.append(label)
        return json.loads(actual[1])["candidates"] if "--json" in args and status == 0 else []

    compare("help without Git", "--help", cwd=home, PATH=str(empty_path))
    compare("help alias", "--help", native_args=[binary, "help", "skills", "candidates"])
    for args in (("--de",), ("--des=fixture/booking",), ("--design",), ("--design-stage", "--json"), ("--json=yes",),
                 ("-h=no",), ("--unknown",), ("--", "--json"), ("stray", "--unknown")):
        compare(f"arguments {args}", *args, status=2)
    compare("worker refused before Git and design parsing", "--design", "bad", "--json", status=1,
            cwd=home, OAH_WORKER="1", PATH=str(empty_path))
    compare("outside Git", "--json", status=69, cwd=home)
    compare("missing Git", "--json", status=69, PATH=str(empty_path))
    compare("empty default state", "--json")
    compare("empty text", "--design-stage", "-1")
    compare("malformed design selector", "--design", "bad", status=1)
    compare("malformed design ID", "--design", "fixture/Bad", status=1)
    compare("missing project", "--design", "absent/design", status=1)

    state = root / "state"
    result = capture([*python, "-c", SETUP], repo, dict(python_env, OAH_STATE_DIR=str(state)))
    assert result[0] == 0, result
    selected = ("--design", "fixture/booking")
    options = {"OAH_STATE_DIR": str(state)}

    def stored(label, *args, status=0):
        return compare(label, *args, status=status, **options)

    bare = stored("stored reviews without design", "--json")
    assert all(row["state"] != "unreviewed-hit" for row in bare)
    assert [row["review"] for row in bare] == sorted(row["review"] for row in bare)
    stored("stored review text and Unicode padding", *selected)
    rows = stored("stored review and hit JSON bytes", *selected, "--json")
    by_name = {row["skill"]: (row["state"], row["reason"], row["design_stage"], row["check"]) for row in rows}
    assert by_name["current"] == ("current", None, "data", "entities")
    assert by_name["previous"] == ("stale", "decision-changed", "data", "entities")
    assert by_name["chosen"] == ("current", None, "materials", "stack-options")
    assert by_name["old-choice"] == ("stale", "decision-changed", "data", "lifetime")
    assert by_name["collision"] == ("current", None, "purpose", "terms")
    assert by_name["excluded"][:2] == ("excluded", "license")
    assert by_name[None][:2] == ("excluded", "rejected:malformed-frontmatter")
    assert by_name["always-seed"][:3] == ("current", None, "purpose")
    assert by_name["forgotten"][0] == "stale"
    for skill in ("postgres-seed", "secrets-seed", "payment-seed", "user-only-seed"):
        assert by_name[skill][0] == "stale"
    hits = [row for row in rows if row["state"] == "unreviewed-hit"]
    assert [row["skill"] for row in hits] == ["domain", "검색 🧪", "검색 🧪", "integrity", "lifetime", "auth", "platform", "incident"]
    assert [row["hit"].rsplit(":", 1)[1] for row in hits[:3]] == ["1", "2", "3"]
    assert stored("stage filtering with abbreviated flags", "--design=fixture/booking", "--design-s=data", "--json") == [
        row for row in rows if row["design_stage"] == "data"]
    assert stored("unknown stage is an empty filter", *selected, "--design-stage", "arbitrary", "--json") == []
    assert stored("empty stage leaves all rows", *selected, "--design-stage=", "--json") == rows
    stored("snapshot without a coverage part", "--design", "fixture/empty", "--json")
    stored("design without a record", "--design", "fixture/missing", status=1)
    stored("invalid coverage", "--design", "fixture/bad-coverage", status=1)
    coverage_part = repo / ".oah/designs/fixture/booking/revisions/r2/coverage.md"
    original = coverage_part.read_bytes()
    coverage_part.write_bytes(original + b"tampered\n")
    stored("reject modified snapshot bytes", *selected, status=69)
    coverage_part.write_bytes(original)
    config = repo / ".oah/config.toml"
    config.write_bytes(b"[wiki\n")
    stored("malformed design config", *selected, status=69)
    assert stored("config is not used without design", "--json") == bare
    config.write_text(f"[wiki]\ndir = {json.dumps((repo / 'docs/wiki').as_posix())}\n", encoding="utf-8")
    assert stored("design with an absolute in-repository wiki directory", *selected, "--json") == rows
    config.write_text(f"[wiki]\ndir = {json.dumps(home.as_posix())}\n", encoding="utf-8")
    assert stored("usable snapshot with unavailable wiki directory", *selected, "--json") == rows
    config.unlink()

    skills = state / "skills"
    (skills / "reviews/index.json").write_bytes(b"not authoritative")
    assert stored("ignored review index", *selected, "--json") == rows
    bad_choice = skills / "choices/00.json"
    bad_review = skills / "reviews/00/00.json"
    bad_review.parent.mkdir(exist_ok=True)
    bad_review.write_bytes(b'{}')
    bad_choice.write_bytes(b'{"duplicate":1,"duplicate":2}')
    stored("invalid choice precedes invalid review", "--json", status=69)
    bad_choice.unlink()
    stored("invalid review digest", *selected, "--design-stage=arbitrary", status=69)
    for label, payload in [("invalid object", b'[]'), ("invalid UTF-8", b'\xff'), ("invalid JSON", b'{'),
                           ("bounded depth", b'{"deep":' + b'[' * 33 + b'0' + b']' * 33 + b'}'),
                           ("bounded file size", b' ' * ((1 << 20) + 1))]:
        bad_review.write_bytes(payload)
        stored(label, "--json", status=69)
    bad_review.unlink()
    bad_review.mkdir()
    stored("invalid record file type", "--json", status=69)
    bad_review.rmdir()
    by_query = {json.loads(path.read_bytes())["query"]: path for path in (skills / "queries").glob("??/*.json")}
    mysql = by_query["mysql schema design"]
    original = json.loads(mysql.read_bytes())
    for label, field, value in [("misnamed query", "query_id", "different"), ("invalid query version", "version", True),
                                ("invalid query hit", "hits", [{"name": "missing-source"}]),
                                ("naive query timestamp", "checked_at", "2020-01-01T00:00:00"),
                                ("bad query timestamp", "checked_at", "not-a-date"),
                                ("invalid timestamp month", "checked_at", "2020-13-01T00:00:00+00:00"),
                                ("invalid timestamp day", "checked_at", "2020-02-30T00:00:00+00:00"),
                                ("invalid timestamp midnight", "checked_at", "2020-01-01T24:01:00+00:00"),
                                ("invalid timestamp second", "checked_at", "2020-01-01T01:00:60+00:00")]:
        mysql.write_bytes(json.dumps(original | {field: value}).encode())
        stored(label, *selected, "--json", status=69)
    mysql.write_bytes(json.dumps(original).encode())
    shutil.copytree(skills, repo / ".git/oah/skills")
    assert compare("records under the Git common directory", *selected, "--json") == rows
    print(f"{len(labels)} stored candidate cases matched status, stdout, stderr, and unchanged fixture inventory")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("--reference", type=Path, required=True)
    args = parser.parse_args()
    reference = args.reference.resolve()
    command = ["git", "-C", str(reference)]
    assert subprocess.check_output([*command, "rev-parse", "HEAD"], text=True).strip() == PIN
    assert subprocess.check_output([*command, "rev-parse", "HEAD:src/oah"], text=True).strip() == SOURCE_TREE
    assert not subprocess.check_output([*command, "status", "--porcelain", "--untracked-files=all"])
    with tempfile.TemporaryDirectory(prefix="oah-skills-candidates-") as temp:
        replay(Path(temp).resolve(), args.binary.resolve(), reference)


if __name__ == "__main__":
    main()
