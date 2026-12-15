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

from .design_recovery_oracle import RELEASE, SOURCE_TREE, capture, checked, delta, environments, git_run, inventory

PYTHON = [sys.executable, "-S", "-B"]
SEED = r"""
from datetime import date, datetime, timezone
import json
import os
from pathlib import Path

from oah.design import coverage
from oah.design.sources.state import State
from oah.design.store import open_store
from oah.discovery.store import ReviewEvidence, put_review
from oah.wiki.notes import scaffold_files

today = date(2026, 1, 1)
at = datetime(2026, 1, 1, tzinfo=timezone.utc)
for name, content in scaffold_files(today).items():
    path = Path('docs/wiki') / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(content.encode() if isinstance(content, str) else content)

store = open_store(now=lambda: at)
state = Path(os.environ['OAH_STATE_DIR'])
project = 'sample'
design = 'plan'
store.add_project(project, title='테스트 프로젝트', event='add', today=today)
texts = {'design': '합성 주문 흐름 🧪\n\n### [decision:purpose.terms]\n용어의 범위\n'}
first = store.new(project, design, title='테스트 설계 🧪', parts=texts, event='new', today=today)
store.accept(project, design, revision=first.revision, digest=first.digest,
             reason='Fixture approval', event='accept', today=today)
missing = 'sha256:' + 'a' * 64
spec = dict(id='fixture', provider='github', locator='example.test/owner/project', track='commit',
            tag_prefix='', channel='stable', ref=None, paths=[], manifest_path=None, release_order=None,
            selection_policy=None, verification_policy='fixed')
snapshots = [
    State(folder).put_record('snapshots', dict(
        version=1, kind='oah-source-snapshot', content_key='sha256:' + content * 64, spec=spec, notices=[],
        problems=[], verified=True, files=[], license=None, document=None,
        observed=dict(commit=None, ref=None, tree=None, release=None)))
    for folder, content in ((state, '1'), (state / 'skills', '2'))
]
_, review = put_review(state, dict(
    version=1, candidate=dict(provider=None, query_id=None, hit=None, seed=None),
    source=dict(provider='local', source_id='synthetic', spec_digest=missing, locator=spec['locator'],
                commit='ab' * 20, tree=None, path='skills/domain', snapshot=missing, skill_sha256=missing,
                skill_lf_sha256=missing, files=[], references=[]),
    frontmatter=dict(name='domain-modeling', description='Synthetic 검토', model_invocable=True,
                     user_invocable=True, allowed_tools=None),
    license=dict(verdict='recognized', expression='MIT', form='single', eligibility='eligible', governing=[]),
    compatibility=dict(hosts=['codex'], requires_tools=[], scripts_present=False, problems=[]),
    screening=dict(flags=[], marker_collision=False), status='reviewed', reason=None,
    checked_at=at.isoformat(), policy_digest=missing,
))

need = dict(version=1, id=None, design_stage='purpose', check='terms', condition='always', required=True,
            required_by=['user.scope'], scope=['docs/한글🧪.md'], dispatch_stages=['initial'],
            resolution='skill', review=review['id'], gap=None, auxiliary=[], host=['codex'], invocation='model')
need['id'] = coverage.need_id(need)
link = dict(skill='domain-modeling', need_id=need['id'], required=True, required_by=need['required_by'],
            seed=None, review=review['id'], installed=None, condition='always', mode='reference',
            status='linked', reason=None, pin=dict(locator=spec['locator'], commit='ab' * 20, path='skills/domain',
            sha256=missing, lf_sha256=missing), license=dict(expression='MIT', eligibility='eligible'),
            invocation=dict(model=True, user_only=False))
link_op = dict(op='link-skill', stage='purpose', need=need, link=link)
record = coverage.empty('ko')
for stage in record['stages'][:2]:
    stage['deferral'] = dict(reason='나중에 🧪', resolve_by='before-release', impact='minor')
first_ref = dict(project=project, design=design, revision=first.revision, digest=first.digest)
record = coverage.apply(record, dict(version=1, expected=first_ref, ops=[link_op]),
                        texts=texts, ref=first_ref, evidence=ReviewEvidence(state), now=at)
second = store.save(project, design, expect_revision=first.revision, expect_digest=first.digest,
                    parts={'coverage': coverage.render(record)}, reason='Fixture coverage', event='save', today=today)
ref = dict(project=project, design=design, revision=second.revision, digest=second.digest)

malformed = coverage.render(coverage.empty('en'))
store.new(project, 'edited', title='Edited coverage',
          parts=dict(texts, coverage=malformed.replace('# Coverage', '# Changed')), event='edited', today=today)
store.new(project, 'malformed', title='Malformed coverage',
          parts=dict(texts, coverage=malformed.replace('"version":1', '"version":1,"version":1')),
          event='malformed', today=today)
store.new(project, 'empty', title='Empty coverage', parts=texts, event='empty', today=today)

answer = dict(part='design', region='purpose.terms', sha256=None)
answer['sha256'] = coverage.resolve_ref(texts, answer)
gap = dict(op='add-gap', stage='purpose', need_id=need['id'], check='terms', handled_by='official-docs',
           note='근거 확인 🧪', source_refs=[*snapshots, review['id']], decision_ref=answer)
gapped = coverage.apply(record, dict(version=1, expected=ref, ops=[gap]),
                        texts=texts, ref=ref, evidence=ReviewEvidence(state), now=at)
store.new(project, 'gapped', title='Coverage with sources',
          parts=dict(texts, coverage=coverage.render(gapped)), event='gapped', today=today)
caller = Path('../caller')
def edit(name, reference, ops):
    (caller / name).write_bytes(json.dumps(dict(version=1, expected=reference, ops=ops),
                                           ensure_ascii=False).encode())

edit('links.json', ref, [link_op])
edit('근거.json', ref, [gap])
edit('stale.json', first_ref, [gap])
edit('missing-evidence.json', ref, [dict(gap, source_refs=[missing])])
(caller / 'duplicate.json').write_bytes(b'{"version":1,"version":1}')
(caller / 'malformed.json').write_bytes(b'{"version": }')
"""


def replay(root, source, native):
    seed = root / "seed"
    for name in ("repo", "home", "state", "caller"):
        (seed / name).mkdir(parents=True)
    git_run(seed, source, "init", "-qb", "main")
    git_run(seed, source, "commit", "--allow-empty", "-qm", "Synthetic empty base")
    _, oracle_env, _ = environments(seed, source)
    assert checked([*PYTHON, "-m", "oah", "--version"], cwd=source, env=oracle_env).strip() == "oah 1.7.14"
    checked([*PYTHON, "-c", SEED], cwd=seed / "repo", env=oracle_env)
    fixtures = [root / "python", root / "native"]
    for fixture in fixtures:
        shutil.copytree(seed, fixture)
    count = 0

    def compare(label, args, code=0, *, files=(), extra_env=None, data=None, group="coverage", expect=()):
        nonlocal count
        results = []
        for fixture, command, python in zip(fixtures, ([*PYTHON, "-m", "oah"], [native]), (True, False)):
            _, oracle_env, native_env = environments(fixture, source)
            env = dict(oracle_env if python else native_env, **(extra_env or {}))
            before = inventory(fixture)
            argv = [*command, "design", *([group] if group else []), *args]
            status, stdout, stderr = capture(argv, cwd=fixture / "repo", env=env, input=data)
            after = inventory(fixture)
            changed = delta(before, after)
            assert changed == set(files), (label, python, changed)
            assert status == code, (label, python, status, stdout[:500], stderr[:2000])
            for part in expect:
                assert part in stdout + stderr, (label, python, part, stdout[:500], stderr[:2000])
            results.append((stdout.replace(str(fixture), "<fixture>"), stderr.replace(str(fixture), "<fixture>"),
                            {name: after[name] for name in changed}))
        if results[0] != results[1]:
            for index in (0, 1):
                left, right = results[0][index], results[1][index]
                if left != right:
                    diff = "".join(difflib.unified_diff(left.splitlines(True), right.splitlines(True),
                                                        fromfile="pinned", tofile="native"))
                    print(diff, file=sys.stderr)
            raise AssertionError((label, results[0][2].keys(), delta(results[0][2], results[1][2])))
        count += 1
        print(f"{label}: exit {code}, exact stdout, stderr and file changes {sorted(files)}", flush=True)
        return results[0][0]

    base = ("sample", "plan")
    edit = ("edit", *base)
    compare("group help", ("--help",), group="")
    compare("coverage help", ("--help",))
    compare("missing arguments", (), 2)
    compare("invalid language", (*edit, "--lang", "de"), 2)
    compare("invalid integer", (*base, "--revision", "no"), 2)
    compare("unknown command flag", (*base, "--unknown"), 2)
    compare("current", base, expect=("r2", "(current)", "frontier: data, quality"))
    compare("current JSON with reviewed skill", (*base, "--json"), expect=('"status": "linked"', "purpose"))
    compare("accepted", (*base, "--accepted"), expect=("r1", "(accepted)"))
    compare("accepted absent", ("sample", "edited", "--accepted"), 1, expect=("no accepted revision yet",))
    compare("explicit historical revision", (*base, "--revision", "1", "--json"), expect=('"source": "revision"',))
    compare("missing revision", (*base, "--revision", "3"), 1, expect=("not in the history",))
    compare("negative revision", (*base, "--revision", "-1"), 1, expect=("use a whole number from 1",))
    compare("incomplete", (*base, "--check"), 1, expect=("OAH_COVERAGE_INCOMPLETE",))
    compare("incomplete JSON", (*base, "--json", "--check"), 1)
    compare("next historical revision refused", (*base, "--next", "--revision", "1"), 1,
            expect=("--next reads the current revision only",))
    compare("next single stage", ("sample", "empty", "--next"), expect=("next: purpose (jev=unused(single-option)",))
    compare("next deterministic", (*base, "--next"), expect=("next: data (jev=unused(design-text-off)",))
    compare("worker may read", (*base, "--next"), extra_env={"OAH_WORKER": "1"})
    compare("edited coverage", ("sample", "edited"), 1, expect=("OAH_COVERAGE_EDITED",))
    compare("malformed coverage", ("sample", "malformed"), 1, expect=("OAH_COVERAGE_INVALID",))
    compare("selector conflict", (*base, "--accepted", "--revision", "1"), 1)
    compare("next with accepted", (*base, "--next", "--accepted"), 1)
    compare("read with edit option", (*base, "--from", "unused.json"), 1)
    compare("edit with selector", (*edit, "--json"), 1)
    compare("edit missing input", edit, 1)
    compare("edit missing file", (*edit, "--from", "../caller/missing.json"), 1)
    compare("edit invalid JSON", (*edit, "--from", "../caller/malformed.json"), 1)
    compare("edit duplicate key", (*edit, "--from", "../caller/duplicate.json"), 1)
    compare("oversized UTF-8 stdin", (*edit, "--from", "-"), 1, data=("가" * 90000).encode(),
            expect=("the edit is over 262144 bytes",))
    compare("stale edit", (*edit, "--from", "../caller/stale.json"), 1, expect=("OAH_DESIGN_CONTEXT_STALE",))
    compare("missing source or review", (*edit, "--from", "../caller/missing-evidence.json"), 1)
    compare("actual linked review", (*edit, "--from", "../caller/links.json"), expect=("coverage-r2-",))
    compare("actual snapshots and review fallback", (*edit, "--from", "../caller/근거.json", "--lang", "en"),
            expect=("# Coverage", "나중에 🧪", "coverage-r2-"))
    gapped = ("sample", "gapped", "--json")
    original = json.loads(compare("actual source evidence in report", gapped, expect=("근거 확인 🧪",)))
    compare("worker edit via stdin", (*edit, "--from", "-"), extra_env={"OAH_WORKER": "1"},
            data=(seed / "caller" / "근거.json").read_bytes(), expect=("# 설계 범위 점검",))
    compare("worker may not save", (*base, "--expect-revision", "2", "--expect-digest", "placeholder",
                                    "--reason", "attempt"), 1, group="save", extra_env={"OAH_WORKER": "1"},
            expect=("OAH_DESIGN_WORKER_REFUSED",))
    compare("output creation", (*edit, "--from", "../caller/근거.json", "--out", "../caller/새 범위 'v2'.md"),
            files=("caller/새 범위 'v2'.md",), expect=("wrote", "--part", "coverage-r2-"))
    compare("output exists", (*edit, "--from", "../caller/근거.json", "--out", "../caller/새 범위 'v2'.md"),
            1, expect=("exists; --out takes a new file name",))
    if os.name != "nt":
        for fixture in fixtures:
            (fixture / "caller" / "dangling").symlink_to("not created")
        compare("output dangling symlink", (*edit, "--from", "../caller/근거.json", "--out", "../caller/dangling"), 1)

    for fixture in fixtures:
        for snapshot in (fixture / "state/sources/snapshots").glob("*/*.json"):
            snapshot.unlink()
    missing = json.loads(compare("missing source changes report digest", gapped))
    assert missing["digests"]["purpose"] != original["digests"]["purpose"]

    for policy, config in (
        ("judgement-off", "[rerank.judgement]\nsend_design_text=true\n"),
        ("not-enabled", "[rerank.judgement]\nsend_design_text=true\nenabled=true\n"),
        ("no key", "[rerank]\nenabled=true\nprovider='typesafe'\n[rerank.judgement]\nsend_design_text=true\nenabled=true\n"),
    ):
        for fixture in fixtures:
            (fixture / "repo" / ".oah" / "config.toml").write_bytes(config.encode())
        compare(f"next policy {policy}", (*base, "--next", "--json"), expect=(f"unused({policy})",))
    print(f"{count} native coverage calls matched pinned v1.7.14 ({RELEASE})")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--native", type=Path, required=True)
    args = parser.parse_args()
    repo = Path(__file__).resolve().parents[3]
    git = ["git", "-C", str(repo)]
    git_env = dict(os.environ, GIT_NO_LAZY_FETCH="1")
    assert checked([*git, "rev-parse", f"{RELEASE}:src/oah"], env=git_env).strip() == SOURCE_TREE
    archive = subprocess.check_output([*git, "-c", "core.autocrlf=false", "-c", "core.eol=lf",
                                       "archive", "--format=tar", RELEASE, "src/oah"], env=git_env)
    with tempfile.TemporaryDirectory(prefix="oah-design-coverage-") as tmp:
        root = Path(tmp).resolve()
        source = root / "source"
        with tarfile.open(fileobj=io.BytesIO(archive)) as data:
            data.extractall(source, filter="data")
        replay(root, source, args.native.resolve())


if __name__ == "__main__":
    main()
