import datetime as dt
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

from oah.config import load_config
from oah.design import open_store
from oah.design.sources import assessment, association, read_view
from oah.design.sources.check import Sources
from oah.design.sources.model import SourceError, build_spec
from oah.design.sources.state import StateProblem, digest_of
from oah.rerank import DEFAULTS, judge
from oah.wiki.notes import scaffold_files


ROOT = Path.cwd()
STATE = Path(os.environ["OAH_STATE_DIR"])
SOURCES = Sources(STATE)
PROJECT, DESIGN = "acme", "booking"
CONFIG = ROOT / ".oah/config.toml"
ENABLED = "[rerank]\nenabled = true\nprovider = 'typesafe'\n[rerank.judgement]\nenabled = true\n"
ABSENT = "sha256:" + "1" * 64
BASE = ROOT / "replay-fixture.json"


def reader(project, design):
    return read_view(open_store(ROOT), project, design)


def config():
    return load_config(ROOT).section("rerank", DEFAULTS)


def snapshot(spec, tag, notes, now):
    text = notes.encode()
    blob = SOURCES.state.put_blob(text)
    release = None
    document = None
    if spec.track == "release":
        release = dict(id=1, tag=tag, tag_object=None, commit="2" * 40, tree="3" * 40, prerelease=False,
                       published_at=now, metadata_digest=ABSENT, release_observation=ABSENT, selection=ABSENT,
                       notes=dict(bytes=len(text), sha256=blob))
    else:
        document = dict(url=spec.locator, final_url=spec.locator, status=200, content_type="text/html",
                        charset="utf-8", bytes=len(text), sha256=blob, text_sha256=blob, text_bytes=len(text))
    return SOURCES.state.put_record("snapshots", dict(
        version=1, kind="oah-source-snapshot", spec=spec.verification(), spec_digest=spec.spec_digest,
        content_key=digest_of(tag), verified=True, files=[], notices=[], problems=[], license=None,
        observed={"release": release}, document=document,
    ))


def fixture():
    now = dt.datetime.now(dt.timezone.utc) - dt.timedelta(minutes=1)
    when = now.isoformat()
    CONFIG.parent.mkdir(exist_ok=True)
    CONFIG.write_text(ENABLED, encoding="utf-8")
    for rel, body in scaffold_files(now.date()).items():
        path = ROOT / "docs/wiki" / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(body)
    subprocess.run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                    "-c", "commit.gpgSign=false", "commit", "--allow-empty", "-qm", "fixture"], check=True)
    release = SOURCES.register(build_spec(url="https://github.com/example/demo", source_id="release", track="release"))[1]
    docs = SOURCES.register(build_spec(url="https://docs.example.invalid/manual", source_id="docs"))[1]
    heads, references, originals = {}, [], {}
    for spec in (release, docs):
        old = snapshot(spec, "v1.0.0", "시작 \"quoted\"\n" + "x" * 3985 + "새" * 20, when)
        new = snapshot(spec, "v1.1.0", "새 버전 🧪", when)
        originals[spec.id] = old
        heads[spec.id] = dict(
            version=1, kind="oah-source-head", id=spec.id, registration=spec.registration,
            spec_digest=spec.spec_digest, generation=2, attempted_at=when, confirmed_at=when,
            outcome="changed", problems=[], failure=None, retry_after=None,
            verified={"snapshot": new, "at": when}, discovered=None, seen=None, observation=None, selection=None,
        )
        SOURCES.state.write_json(f"heads/{spec.id}.json", heads[spec.id])
        references.append(dict(id=spec.id, locator=spec.locator, spec_digest=spec.spec_digest, snapshot=old))

    def materials(chosen, alternatives):
        return "```oah-materials\n" + json.dumps(dict(
            version=1, materials=[
                dict(id=spec.id, source={"id": spec.id, **spec.verification()}, snapshot=originals[spec.id],
                     spec_digest=spec.spec_digest) for spec in (release, docs)
            ], decisions=[dict(chosen=chosen, alternatives=alternatives)], stacks=[],
        )) + "\n```\n"

    store = open_store(ROOT)
    store.add_project(PROJECT, title="Acme", event="ev-project", today=now.date())
    first = store.new(PROJECT, DESIGN, title="Booking", event="ev-r1", today=now.date(),
                      parts={"design": "Book a lesson.\n", "materials": materials("release", ["docs"])})
    assert first.digest is not None
    store.accept(PROJECT, DESIGN, revision=1, digest=first.digest, reason="Accepted", event="ev-a1", today=now.date())
    store.save(PROJECT, DESIGN, expect_revision=1, expect_digest=first.digest, reason="Recheck",
               parts={"materials": materials(None, ["docs", "release"])}, event="ev-r2", today=now.date())
    view = reader(PROJECT, DESIGN)
    policy = SOURCES.policy_digest()
    key = association.key_of(view.uid, DESIGN)
    binding = association.build(view, references, input_basis={}, generation=1, observed_at=when, policy=policy)
    designs = {"version": 1, "kind": "oah-sources-designs", "designs": {key: binding}}
    SOURCES.state.write_json("designs.json", designs)
    BASE.write_text(json.dumps([designs, heads]), encoding="utf-8")


def observation():
    return {
        str(path.relative_to(ROOT)): (path.stat().st_mtime_ns, path.read_bytes() if path.is_file() else None)
        for path in ROOT.rglob("*") if path != BASE
    }


def compare(case):
    designs, heads = json.loads(BASE.read_text(encoding="utf-8"))
    CONFIG.write_text(ENABLED, encoding="utf-8")
    SOURCES.state.write_json("designs.json", designs)
    SOURCES.state.write_json("dismissals.json", {"version": 1, "dismissed": {}})
    for source, head in heads.items():
        if source == "release" and case == "source-not-fresh":
            head["confirmed_at"] = "2000-01-01T00:00:00+00:00"
        SOURCES.state.write_json(f"heads/{source}.json", head)

    rows, _ = SOURCES.proposals()
    assert [row.source for row in rows] == ["docs", "release"], rows
    pointers = {}
    cfg = config()
    policy = SOURCES.policy_digest()
    for row in rows:
        if case == "missing-pointer":
            break
        basis, view = assessment._basis(SOURCES, row, reader)
        request = assessment.request_for(SOURCES, row, basis, view)
        fields = {role: value.text for role, value in request.fields
                  if isinstance(value, (judge.PublicSnapshotField, judge.PublicLabel))}
        assert fields["role"] == ("chosen" if row.source == "release" else "alternative"), fields
        identity = judge.identity_of(request, policy=policy, provider="typesafe", model="jev-latest",
                                     settings=judge.judgement_settings(cfg))
        rubric = judge.RUBRICS[request.rubric]
        assert isinstance(rubric, judge.ImpactRubric)
        answers = {
            "may_break_users": {"type": "noul", "noul": .7},
            "security_fix": {"type": "noul", "noul": .6},
            "drops_platform": {"type": "noul", "noul": .92},
            "urgency": {"type": "score", "score": 1.7, "confidence": .8,
                        "legend": dict(zip(map(str, range(3)), rubric.urgency.levels)),
                        "probabilities": {"0": .1, "1": .1, "2": .8}},
        }
        judgment = judge.Judgement("used(cache)", request.purpose, identity, answers=answers,
                                    answered_model="jev-1.2.3", assessed_at="2000-01-01T00:00:00+00:00").to_record()
        identity = judgment["identity"]
        evidence = dict(version=1, kind="oah-proposal-assessment", proposal=row.key, input_ref=digest_of(basis),
                        basis=basis, judgement=judgment, applied={"deliberately": "ignored"},
                        at=None if case != "digest-mismatch" else "2000-01-02T00:00:00+00:00")
        if row.source == "release":
            if case in ("constructor-changed", "policy-changed", "provider-changed", "stale-input"):
                field = {"constructor-changed": "constructor", "policy-changed": "policy",
                         "provider-changed": "provider", "stale-input": "request_digest"}[case]
                identity[field] = "other"
            elif case == "settings-changed":
                identity["settings"]["cache_hours"] = 5
            elif case == "thresholds-changed":
                identity["thresholds"]["yes"] = .99
            elif case == "field-changed":
                identity["fields"][0]["bytes_digest"] = "0" * 64
            elif case == "field-unavailable":
                identity["fields"][0]["snapshot_ref"] = ABSENT
            elif case == "bad-response":
                judgment["answers"]["urgency"]["probabilities"]["2"] = 1
            elif case == "probability-boundary":
                p0, p1, p2 = .4130797693894735, .36020355817311384, .21671667243741274
                judgment["answers"]["urgency"].update(
                    probabilities={"0": p0, "1": p1, "2": p2}, score=p1 + 2 * p2)
            elif case == "uncertain":
                for name in ("may_break_users", "drops_platform"):
                    judgment["answers"][name]["noul"] = .5
                judgment["answers"]["urgency"].update(
                    probabilities={"0": .5, "1": 0, "2": .5}, score=1)
            elif case == "unused":
                judgment["status"] = "unused(insufficient-input)"
            elif case == "unknown-envelope":
                evidence["basis"] = {}
        pointers[row.key] = SOURCES.store_assessment(evidence)
        if row.source == "release":
            if case == "digest-mismatch":
                matches = list((STATE / "sources/assessments").glob(f"*/{pointers[row.key][7:]}.json"))
                matches[0].write_text("{}")
            if case == "missing-evidence":
                pointers[row.key] = ABSENT
            if case == "invalid-index":
                pointers[row.key] = "not-a-digest"
            if case == "oversize-evidence":
                blob = b" " * (256 * 1024 + 1)
                addr = hashlib.sha256(blob).hexdigest()
                path = STATE / "sources/assessments" / addr[:2] / f"{addr}.json"
                path.parent.mkdir(exist_ok=True)
                path.write_bytes(blob)
                pointers[row.key] = "sha256:" + addr

    if case == "association-changed":
        entry = next(iter(designs["designs"].values()))
        entry["binding"]["authority_observation"]["page_state"] = "edited"
        SOURCES.state.write_json("designs.json", designs)
    if case == "view-unavailable":
        page = open_store(ROOT).context(PROJECT, DESIGN).page
        assert page is not None
        (ROOT / page).unlink()
    if case == "dismissed":
        SOURCES.state.write_json("dismissals.json", {"version": 1, "dismissed": {
            rows[-1].key: {"at": "2020-01-01T00:00:00+00:00", "reason": "Later"},
        }})
    if case == "disabled":
        CONFIG.write_text(ENABLED.replace("enabled = true", "enabled = false", 1), encoding="utf-8")
    SOURCES.state.write_json("assessment-index.json", {"version": 1, "assessments": pointers})

    before = observation()
    rows, findings = SOURCES.proposals()
    try:
        proposals = [row.to_json() for row in assessment.recorded(SOURCES, rows, reader=reader, config=config())]
        result = {"proposals": proposals, "findings": [finding.to_json() for finding in findings]}
    except (SourceError, StateProblem) as exc:
        result = {"error": str(exc)}
    assert observation() == before, "Python replay changed the repository or state"
    print(json.dumps(result))


if sys.argv[1] == "fixture":
    fixture()
else:
    compare(sys.argv[1])
