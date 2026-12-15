import copy
from datetime import datetime
import hashlib
import io
import json
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path


REFERENCE = "a02ace8a61a86562eced2d32a093739584f47150"
ARCHIVE = tempfile.TemporaryDirectory(prefix="oah-coverage-")
archive = subprocess.run(["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf",
                          "archive", "--format=tar", REFERENCE, "src/oah"],
                         cwd=Path(__file__).resolve().parents[3], check=True, stdout=subprocess.PIPE).stdout
with tarfile.open(fileobj=io.BytesIO(archive), mode="r:") as files:
    files.extractall(ARCHIVE.name, filter="data")
SOURCE = Path(ARCHIVE.name) / "src"
PINS = {
    "design/coverage.py": "0c09ec8e91a8e701ccd2b8df22407d1e1d935c05708234366bfa0a2e41a2943e",
    "design/stages.py": "73c838bb074dd31653d1a934055c8fa498f0a07dfd1803e77972bf9c2c43008e",
    "design/sources/state.py": "69a2bca7b6aa996f065885388654e75bad31061ca23128470204048ad5ec5ba1",
    "design/sources/diff.py": "a411b1b7b7082a2450c2a2f7420d64c31bb8d3dbdbaeff3f002b38711995742e",
    "design/model.py": "1010a5c16e2e767ba6a233e420f65b480dca9de656e4e53121a89db110bfd99a",
    "wiki/base.py": "8dc9e5ae6bc90e7aaff860be66f65a871ae52e1f2a27f05267a279cf618bd51a",
    "atomic.py": "0ce65bbc4804a5c755760d423005722826daeb2d9da325e978374891b6038a09",
    "lockfile.py": "27eacac648caceebae243f336f8af7acd61f3fa0ac1c07e4fade8863b15755ce",
}
if sys.implementation.name != "cpython" or sys.version_info[:2] != (3, 14):
    raise RuntimeError("expected CPython 3.14")
for name, digest in PINS.items():
    if hashlib.sha256((SOURCE / "oah" / name).read_bytes()).hexdigest() != digest:
        raise RuntimeError(f"unexpected pinned Python input: {name}")
sys.path.insert(0, str(SOURCE))
from oah.design import coverage, materials, model, stages


HASH = "sha256:" + "a" * 64
AT = "2026-01-02T03:04:05.123456+00:00"


def need(stage, check, **changes):
    result = dict(version=1, id=None, design_stage=stage, check=check, condition="always", required=True,
                  required_by=["user.scope"], scope=["docs/한글🧪.md"], dispatch_stages=["initial", "review"],
                  resolution="unresolved", review=None, gap=None, auxiliary=[], host=["claude", "codex"],
                  invocation="model")
    result.update(changes)
    result["id"] = coverage.need_id(result)
    return result


def populated(lang):
    record = coverage.empty(lang)
    record["tech"] = {"ui": dict(value="cli", decision=None, note="가" * 200),
                      "runtime": dict(value="other:local-engine", decision="stack", note=None)}
    purpose, behavior, data, access, server, _, _, materials, confirm = record["stages"]
    ref = dict(part="design-main", region="purpose.terms", sha256=HASH)
    purpose["checks"][3].update(status="answered", answer_refs=[ref], note="상태\u0085\u2028🧪")
    behavior["checks"][0].update(status="proposed", impact="minor", answer_refs=[ref])
    behavior["checks"][1].update(status="deferred", impact="outcome", reason="Later", resolve_by="data")
    access.update(applicability="not-applicable", reason="로컬 | 경로\\ 🧪\u2028\u202e\u0085")
    server["deferral"] = dict(reason="보류 | 외부 작업", resolve_by="before-release", impact="minor")
    data["confirmation"] = dict(revision=7, basis={name: HASH for name in stages.reach_into("data")}, at=AT)
    confirm["confirmation"] = dict(revision=10, basis={name: HASH for name in stages.reach_into("confirm")}, at=AT)
    materials["recheck"] = [dict(because="근거 변경", **{"from": None, "to": "검토"}, noted_at="2026-01-02T03:04:05Z")]
    skill = need("purpose", "terms", condition="tech:runtime=rust,other AND check:data.entities!=not-applicable",
                 invocation="user-only", resolution="skill", review=HASH,
                 auxiliary=[dict(path="참" * 512, required=False, sha256=None)])
    purpose["needs"] = [skill, need(None, None, required=False, required_by=[], condition="applies:access")]
    purpose["skills"] = [dict(skill="domain-modeling", need_id=skill["id"], required=True,
                              required_by=skill["required_by"], seed="M2", review=HASH,
                              installed=dict(origin="local", digest16="1234abcd" * 2), condition=skill["condition"],
                              mode="reference", status="linked", reason=None,
                              pin=dict(locator="example.test/owner/project", commit="ab" * 20,
                                       path="skills/도메인", sha256=HASH, lf_sha256=HASH),
                              license=dict(expression="MIT", eligibility="eligible"),
                              invocation=dict(model=None, user_only=True))]
    mirror = dict(handler="official-docs", reason="확인 필요 🧪", source_refs=[HASH], decision_ref=ref)
    obligation = need("data", "integrity", resolution="gap", gap=mirror)
    data["needs"] = [obligation]
    gap = dict(version=1, id=None, need_id=obligation["id"], check="integrity", handled_by=mirror["handler"],
               note=mirror["reason"], source_refs=mirror["source_refs"], decision_ref=mirror["decision_ref"])
    gap["id"] = coverage.gap_id(gap)
    data["gaps"] = [gap]
    record["discovery"] = [dict(design_stage="quality", check="accessibility", tech={"ui": "web"}, query_ids=[HASH],
                               last=dict(provider="local", outcome="found", at=AT, result_ref=HASH))]
    return record


def project(record):
    return dict(canonical=coverage.canonical_json(record), render=coverage.render(record))


def emit(name, lang, operation, value, code=None):
    try:
        if operation == "empty":
            expected = project(coverage.empty(lang))
        elif operation == "validate":
            expected = project(coverage._validate(value))
        elif operation == "parse":
            expected = project(coverage.parse(value))
        elif operation == "read":
            expected = project(coverage.read(value, lang))
        elif operation == "envelope":
            coverage.check_envelope(value)
            expected = True
        else:
            expected = [coverage.need_id(value[0]), coverage.gap_id(value[1])]
        assert code is None, (name, code)
    except coverage.CoverageError as err:
        assert err.code == code, (name, code, str(err))
        expected = dict(code=err.code)
    print(json.dumps(dict(name=name, lang=lang, operation=operation, input=value, expected=expected)))


BAD = coverage.INVALID_CODE
EDITED = coverage.EDITED_CODE


def cases(lang):
    emit("empty", lang, "empty", None)
    emit("missing", lang, "read", {"design": "# Sample"})
    empty = coverage.empty(lang)
    emit("unresolved accessibility", lang, "parse", coverage.render(empty))
    record = populated(lang)
    rendered = coverage.render(record)
    data = coverage.canonical_json(record)
    head = rendered.split(coverage.FENCE, 1)[0]

    def document(raw):
        return f"{head}{coverage.FENCE}\n{raw}\n```\n"

    emit("populated", lang, "validate", record)
    emit("ids with Unicode", lang, "ids", [record["stages"][0]["needs"][0], record["stages"][2]["gaps"][0]])
    emit("canonical", lang, "parse", rendered)
    emit("BOM and CRLF", lang, "parse", "\ufeff" + rendered.replace("\n", "\r\n") + "\r\n")
    emit("bare CR", lang, "parse", rendered.replace("\n", "\r"))
    emit("stored language", "ko" if lang == "en" else "en", "read", {"coverage": rendered})
    wide = copy.deepcopy(record)
    wide["stages"][2]["confirmation"]["revision"] = 99999999999999999999
    emit("20 digit confirmation", lang, "parse", coverage.render(wide))
    coercions = copy.deepcopy(record)
    coercions["version"] = True
    coercions["stages"][0]["skills"][0]["required"] = 1.0
    emit("Python numeric equivalence", lang, "parse", coverage.render(coercions))
    limits = coverage.empty(lang)
    limits["stages"][0]["needs"] = [need("purpose", None, scope=[f"docs/{index}"]) for index in range(64)]
    emit("total needs inclusive", lang, "validate", limits)
    limits["stages"][1]["needs"] = [need("behavior", None)]
    emit("total needs exceeded across stages", lang, "validate", limits, BAD)
    limits = coverage.empty(lang)
    aux = [dict(path=f"docs/{index}", required=False, sha256=None) for index in range(128)]
    limits["stages"][0]["needs"] = [need("purpose", None, auxiliary=aux)]
    emit("total auxiliary files inclusive", lang, "validate", limits)
    limits["stages"][1]["needs"] = [need("behavior", None, auxiliary=aux[:1])]
    emit("total auxiliary files exceeded across stages", lang, "validate", limits, BAD)
    emit("human change", lang, "parse", rendered.replace("|---|", "|-----|", 1), EDITED)
    emit("noncanonical JSON", lang, "parse", document(json.dumps(record, ensure_ascii=False)), EDITED)
    emit("last fence wins", lang, "parse", coverage.FENCE + "\ninvalid\n```\n" + rendered, EDITED)
    emit("trailing whitespace line", lang, "parse", rendered + " \t\u00a0\u001c\n", EDITED)
    emit("trailing prose", lang, "parse", rendered + "extra\n", BAD)
    emit("missing fence", lang, "parse", head, BAD)
    emit("missing close", lang, "parse", rendered[:-4], BAD)
    emit("multiline block", lang, "parse", document(data + "\n{}"), BAD)
    emit("escaped duplicate key", lang, "parse", document(data.replace('"catalog"', '"l\\u0061ng":"en","catalog"', 1)), BAD)
    emit("nonfinite constant", lang, "parse", document(data.replace('"version":1', '"version":NaN', 1)), BAD)
    emit("nonfinite float", lang, "parse", document(data.replace('"version":1', '"version":1e9999', 1)), BAD)
    emit("21 digit integer", lang, "parse", document(data.replace('"version":1', '"version":100000000000000000000', 1)), BAD)
    emit("deep JSON", lang, "parse", document("[" * 33 + "0" + "]" * 33), BAD)
    padding = " " * (coverage.MAX_BYTES - len(rendered.encode("utf-8")))
    emit("byte limit inclusive", lang, "parse", padding + rendered, EDITED)
    emit("byte limit exceeded", lang, "parse", " " + padding + rendered, BAD)

    mutations = [
        ("stage order", ("stages", 0, "id"), "data"),
        ("check order", ("stages", 0, "checks", 0, "id"), "terms"),
        ("required applicability", ("stages", 0, "applicability"), "undecided"),
        ("missing applicability reason", ("stages", 3, "reason"), None),
        ("invalid UTC offset", ("stages", 2, "confirmation", "at"), "2026-01-02T03:04:05+01:00"),
        ("incorrect confirmation basis", ("stages", 2, "confirmation", "basis"), {"data": HASH}),
        ("boolean revision", ("stages", 2, "confirmation", "revision"), True),
        ("float revision", ("stages", 2, "confirmation", "revision"), 7.0),
        ("empty answer provenance", ("stages", 0, "checks", 3, "answer_refs"), []),
        ("synthetic answer provenance", ("stages", 0, "checks", 3, "answer_refs", 0, "part"), "materials"),
        ("invalid answer region", ("stages", 0, "checks", 3, "answer_refs", 0, "region"), "data.unknown"),
        ("character note limit", ("tech", "ui", "note"), "가" * 201),
        ("byte explanation limit", ("stages", 3, "reason"), "가" * 1366),
        ("control byte", ("stages", 3, "reason"), "text\x7f"),
        ("bad local tech", ("tech", "runtime", "value"), "other:local--engine"),
        ("unrecognized need condition", ("stages", 0, "needs", 0, "condition"), "always OR user-only"),
        ("unordered dispatch stages", ("stages", 0, "needs", 0, "dispatch_stages"), ["review", "initial"]),
        ("unordered hosts", ("stages", 0, "needs", 0, "host"), ["codex", "claude"]),
        ("missing auxiliary digest", ("stages", 0, "needs", 0, "auxiliary", 0, "required"), True),
        ("incorrect need digest", ("stages", 0, "needs", 0, "id"), HASH),
        ("unmatched link", ("stages", 0, "skills", 0, "need_id"), HASH),
        ("link disagreement", ("stages", 0, "skills", 0, "required_by"), ["other"]),
        ("nonboolean invocation", ("stages", 0, "skills", 0, "invocation", "model"), 1),
        ("incorrect invocation", ("stages", 0, "skills", 0, "invocation", "user_only"), False),
        ("unrecognized seed", ("stages", 0, "skills", 0, "seed"), "M8"),
        ("invalid installed digest", ("stages", 0, "skills", 0, "installed", "digest16"), "A" * 16),
        ("invalid pin commit", ("stages", 0, "skills", 0, "pin", "commit"), "a" * 39),
        ("unnormalized pin folder", ("stages", 0, "skills", 0, "pin", "path"), "skills/./sample"),
        ("invalid license eligibility", ("stages", 0, "skills", 0, "license", "eligibility"), "Eligible"),
        ("duplicate link", ("stages", 0, "skills"), record["stages"][0]["skills"] * 2),
        ("incorrect gap digest", ("stages", 2, "gaps", 0, "id"), HASH),
        ("gap mirror disagreement", ("stages", 2, "gaps", 0, "note"), "different"),
        ("missing gap", ("stages", 2, "gaps"), []),
        ("duplicate gap", ("stages", 2, "gaps"), record["stages"][2]["gaps"] * 2),
        ("unsourced external gap", ("stages", 2, "needs", 0, "gap", "source_refs"), []),
        ("discovery query limit", ("discovery", 0, "query_ids"), [HASH] * 9),
        ("discovery row limit", ("discovery",), record["discovery"] * 65),
    ]
    for name, path, replacement in mutations:
        bad = copy.deepcopy(record)
        parent = bad
        for key in path[:-1]:
            parent = parent[key]
        parent[path[-1]] = replacement
        emit(name, lang, "validate", bad, BAD)
    clear = dict(op="clear-recheck", stage="purpose")
    envelope = dict(version=1, expected=dict(project="test.scope", design="local_design", revision=8, digest=HASH),
                    ops=[clear, dict(op="confirm-stage", stage="purpose", user_confirmation={})])
    emit("edit envelope shape", lang, "envelope", envelope)
    emit("boolean expected revision", lang, "envelope",
         dict(envelope, expected=dict(project="test.scope", design="local_design", revision=True, digest=HASH)), BAD)
    for name, ops in (
        ("orphan clear", [clear]),
        ("extra op field", [dict(clear, extra=None)]),
        ("unknown op", [dict(op="unknown")]),
        ("unknown op stage", [dict(op="clear-recheck", stage="unknown")]),
        ("op limit", [dict(op="confirm-stage", stage="data", user_confirmation={})] * 257),
    ):
        emit(name, lang, "envelope", dict(envelope, ops=ops), BAD)


def reviewed(link, *, commit=None, eligibility="eligible"):
    pin = link["pin"]
    return dict(
        version=1, candidate=dict(provider=None, query_id=None, hit=None, seed=None),
        source=dict(provider="local", source_id="synthetic", spec_digest=HASH, locator=pin["locator"],
                    commit=commit or pin["commit"], tree=None, path=pin["path"], snapshot=HASH, skill_sha256=pin["sha256"],
                    skill_lf_sha256=pin["lf_sha256"], files=[], references=[]),
        frontmatter=dict(name=link["skill"], description="Synthetic 검토", model_invocable=True, user_invocable=True,
                         allowed_tools=None),
        license=dict(verdict="recognized", expression="MIT", form="single", eligibility=eligibility, governing=[]),
        compatibility=dict(hosts=["codex"], requires_tools=[], scripts_present=False, problems=[]),
        screening=dict(flags=[], marker_collision=False), status="reviewed", reason=None,
        checked_at=AT, policy_digest=HASH, id=link["review"],
    )


class FixtureEvidence(coverage.Evidence):
    def __init__(self, reviews, sources):
        self.reviews = reviews
        self.sources = sources

    def review(self, digest):
        return self.reviews.get(digest)

    def source(self, digest):
        return self.sources.get(digest)


ADVICE = [
    dict(status="accepted", applied=True, choice="o1"),
    dict(status="unknown-choice", applied=True, choice="quality", reason="opaque ID required"),
    dict(status="refused", applied=False, choice="o1", reason=""),
]


def emit_evaluation(name, lang, record, texts, *, reviews=None, sources=None, advice=(), refs=()):
    stored = coverage.render(record)
    record = coverage.parse(stored)
    reviews, sources = reviews or {}, sources or {}
    evidence = FixtureEvidence(reviews, sources)
    report = coverage.evaluate(record, texts, evidence=evidence)
    fresh = coverage.digests(record, texts, evidence=evidence)
    picks, offered = [coverage.choose_stage(report)], []
    for mock in advice:
        def advise(options):
            offered.append(list(options.items()))
            return mock
        picks.append(coverage.choose_stage(report, advise=advise))
    links = coverage.links(record, evidence=evidence)
    expected = dict(report=report, digests=fresh, digests_order=list(fresh), report_order=list(report),
                    stage_order=list(report["stages"][0]), choice_order=list(picks[0]), picks=picks, offered=offered,
                    basis={stage: coverage.basis(stage, fresh) for stage in stages.STAGE_IDS},
                    required={row["id"]: coverage._required_checks(record, row) for row in record["stages"]},
                    projection=coverage.materials_projection(texts), needs=coverage.needs(record, texts, evidence=evidence),
                    links=links, refs=[coverage.resolve_ref(texts, ref) for ref in refs])
    expected["nested_order"] = {name: [list(item) for row in report["stages"] for item in row[name]]
                                for name in ("skills", "needs")}
    expected["nested_order"]["confirmation"] = [list(row["confirmation"]) for row in report["stages"]
                                                if row["confirmation"] is not None]
    expected["nested_order"]["links"] = [list(link) for link in links]
    data = dict(record=stored, texts=texts, reviews=reviews, sources=sources, advice=advice, refs=refs)
    print(json.dumps(dict(name=name, lang=lang, operation="evaluate", input=data, expected=expected), ensure_ascii=False))
    return report


def evaluated_materials(variant="authored"):
    ident = "local-notes"
    subject = "Synthetic 자료 🧪"
    src = materials._authored_source(dict(kind="authored", origin="Synthetic 설계", revision="", author="",
                                          at=None, limitations=["Scope 한정"], evidence=[], text="본문 🧪"), ident, None)
    material = dict(id=ident, decision="runtime", choice="selected", **materials._authored_facts(src),
                    package=None, integration=materials._integration(None, ident, None), services=[],
                    unverified=[], notes="Projection ignores these notes")
    envelopes = []
    if variant == "authored-changed":
        material.update(source=dict(src, text="본문 🧪 Changed"))
    elif variant == "notes":
        material.update(notes="Projection ignores these notes 수정")
    elif variant in ("portable", "missing-envelope"):
        envelope = {"kind": "synthetic-portable-evidence"}
        envelopes.append(envelope)
        material.update(
            source=dict(id=ident, provider="github", locator="example.test/demo/fixture", track="branch",
                        tag_prefix="", channel="", ref="main", paths=[], manifest_path=None, release_order=None,
                        selection_policy=None, verification_policy="default"),
            observation="verified",
            portable_evidence_id=coverage._digest(envelope) if variant == "portable" else HASH,
        )
    decision_ref = dict(project="demo", uid="synthetic", design="design", revision=99999999999999999999, digest=HASH)
    input_basis = dict(version=1, project="demo", uid="synthetic", design="design", title=subject,
                       parts={"design": HASH}, decision_inputs_digest=HASH)
    decision = dict(id="runtime", need=subject, status="selected", chosen=ident, alternatives=[ident], reason="",
                    based_on=decision_ref, unverified=[], input_basis=input_basis, supported_bases=[HASH], resolutions=[])
    stack = materials._stack(dict(id="base", languages=["Rust"], materials=[ident]), {ident: material}, None)
    return dict(version=2, lang="ko", narrative=subject,
                decision_inputs=dict(runtime=materials._decision_inputs(dict(need=subject), "runtime")),
                decisions=[decision], materials=[material], stacks=[stack], portable_evidence=envelopes)


def evaluation_cases(lang):
    authored = "Intro\r\n### [decision:purpose.terms]\r\n한국어 🧪\r\n### [decision:data.entities]\rend"
    texts = {"design-main": authored, "empty-region": "### [decision:purpose.terms]",
             "duplicate": "### [decision:purpose.terms]\n내용\n### [decision:purpose.terms]\n"}
    term_ref = dict(part="design-main", region="purpose.terms", sha256=HASH)
    term_hash = coverage.resolve_ref(texts, term_ref)
    assert term_hash is not None
    term_ref["sha256"] = term_hash
    refs = [term_ref, dict(term_ref, region="whole"), dict(term_ref, region="purpose.users"),
            dict(term_ref, part="empty-region"), dict(term_ref, part="duplicate"),
            dict(term_ref, part="materials", region="whole"), dict(term_ref, part="missing")]
    empty = coverage.empty(lang)
    report = emit_evaluation("open and unresolved applicability", lang, empty, texts, advice=ADVICE, refs=refs)
    assert report["frontier"] == ["purpose"]

    full = coverage.empty(lang)
    full["tech"] = {name: dict(value=value, decision=None, note=None) for name, value in
                    dict(ui="web", database="postgresql", auth="passkey", platform="supabase", hosting="serverless",
                         runtime="rust", **{"payment-provider": "stripe", "durable-workflow": "temporal"}).items()}
    for row in full["stages"]:
        row["applicability"] = "applies"
        for check in row["checks"]:
            check.update(status="answered", answer_refs=[term_ref])
    material_record = evaluated_materials()
    texts["materials"] = materials.render(material_record)
    fresh = coverage.digests(full, texts)
    for row in full["stages"]:
        row["confirmation"] = dict(revision=99999999999999999999 if row["id"] == "confirm" else 7,
                                   basis=coverage.basis(row["id"], fresh), at=AT)
    report = emit_evaluation("complete with authored v2 materials and wide revision", lang, full, texts, advice=ADVICE)
    assert report["complete"] and not report["frontier"]
    report = emit_evaluation("answers changed", lang, full, dict(texts, **{"design-main": authored.replace("한국어", "개정")}))
    assert all(stage["recheck"] for stage in report["stages"])
    emit_evaluation("duplicate target heading", lang, full, dict(texts, **{"design-main": texts["duplicate"]}))
    emit_evaluation("malformed materials", lang, full, dict(texts, materials="No data block"))

    emit_evaluation("malformed authored facts", lang, full,
                    dict(texts, materials=material_text(evaluated_materials("authored-changed"))))
    report = emit_evaluation("nonsemantic materials change", lang, full,
                             dict(texts, materials=material_text(evaluated_materials("notes"))))
    assert report["complete"]
    emit_evaluation("portable v2 projection", lang, full,
                    dict(texts, materials=material_text(evaluated_materials("portable"))))
    emit_evaluation("portable v2 missing envelope", lang, full,
                    dict(texts, materials=material_text(evaluated_materials("missing-envelope"))))
    legacy = dict(version=1, decisions=[dict(id="legacy", chosen="fixture", status="selected")],
                  decision_inputs={"fixture": {"value": 34.602416548150995, "text": "재료",
                                               "number": -99999999999999999999}}, stacks=[],
                  materials=[dict(id="fixture", decision="legacy", choice="selected", spec_digest=HASH, snapshot=HASH,
                                  source=dict(id="local", description="검토", count=99999999999999999999))])
    emit_evaluation("legacy projection", lang, full,
                    dict(texts, materials="## Materials\r\n```oah-materials\r\n" + json.dumps(legacy) + "\r\n```\r\n"))
    emit_evaluation("duplicate materials JSON key", lang, full,
                    dict(texts, materials='```oah-materials\n{"version":1,"version":2}\n```\n'))

    frontier = copy.deepcopy(full)
    frontier["stages"][2:] = copy.deepcopy(empty["stages"][2:])
    report = emit_evaluation("parallel frontier and mock advice", lang, frontier, texts, advice=ADVICE)
    assert report["frontier"] == ["data", "quality"]
    deferred = copy.deepcopy(full)
    deferred["stages"][-1]["deferral"] = dict(reason="Wait 보류", resolve_by="before-release", impact="minor")
    emit_evaluation("blocked with no frontier", lang, deferred, texts, advice=ADVICE)

    record = populated(lang)
    purpose, _, _, _, _, _, _, _, _ = record["stages"]
    link = purpose["skills"][0]
    skill = purpose["needs"][0]
    review = reviewed(link)
    link["condition"] = skill["condition"] = "always"
    link["need_id"] = skill["id"] = coverage.need_id(skill)
    inputs = dict(texts, materials=materials.render(material_record))
    verified = {HASH: review}
    source = {HASH: dict(verified=True, name="source 근거", confidence=0.000001)}
    emit_evaluation("linked skill and verified gap", lang, record, inputs, reviews=verified, sources=source)
    emit_evaluation("gap falls back to typed review", lang, record, inputs, reviews=verified, sources={HASH: {}})
    emit_evaluation("review and gap source missing", lang, record, inputs)
    disputed = reviewed(link, commit="cd" * 20)
    emit_evaluation("review pin disputed", lang, record, inputs, reviews={HASH: disputed}, sources=source)
    disputed = reviewed(link, eligibility="eligible-by-choice")
    emit_evaluation("review license disputed", lang, record, inputs, reviews={HASH: disputed}, sources=source)
    link["condition"] = skill["condition"] = "tech:database=postgresql AND check:data.entities!=not-applicable"
    link["need_id"] = skill["id"] = coverage.need_id(skill)
    emit_evaluation("required link condition unknown", lang, record, inputs, reviews=verified, sources=source)
    link["condition"] = skill["condition"] = "applies:access AND tech:database=postgresql"
    link["need_id"] = skill["id"] = coverage.need_id(skill)
    emit_evaluation("not applicable link condition", lang, record, inputs, reviews=verified, sources=source)


def material_text(record):
    return "```oah-materials\n" + materials.canonical_json(record) + "\n```\n"


EDIT_REF = dict(project="synthetic", design="demo", revision=7, digest=HASH)


def emit_edit(name, lang, record, ops, *, texts, reviews=None, sources=None, ref=EDIT_REF,
              built_from=None, code=None, compare_message=True):
    reviews, sources = reviews or {}, sources or {}
    edit_expected = built_from if built_from is not None else ref
    envelope = dict(version=1, expected=edit_expected, ops=ops)
    revision = edit_expected["revision"]
    stored = coverage.render(record)
    data = dict(record=stored, envelope=json.dumps(envelope), ref=dict(ref, revision=str(ref["revision"])),
                texts=texts, reviews=reviews, sources=sources, at=AT,
                wide=isinstance(revision, int) and revision >= 2**64)
    expected = {}
    try:
        coverage.check_envelope(envelope)
        expected["summary"] = coverage.summary(envelope)
        updated = coverage.apply(
            record, envelope, texts=texts, ref=ref, evidence=FixtureEvidence(reviews, sources),
            now=datetime.fromisoformat(AT),
        )
        assert code is None, (name, code)
        expected["result"] = project(updated)
    except (coverage.CoverageError, model.DesignError) as err:
        assert err.code == code, (name, code, str(err))
        expected["result"] = dict(code=err.code)
        if compare_message:
            expected["result"]["error"] = str(err)
        updated = None
    if updated is not None:
        try:
            coverage.parse(coverage.render(updated))
        except coverage.CoverageError as err:
            expected["read_error"] = err.code
    assert coverage.render(record) == stored, name
    print(json.dumps(dict(name=name, lang=lang, operation="edit", input=data, expected=expected)))
    return updated


def edit_op(op, stage, **fields):
    return dict(op=op, stage=stage, **fields)


def edit_check(stage, check, **fields):
    base = dict(status="not-applicable", reason="Outside this decision", impact=None, note=None,
                decision=None, resolve_by=None, answer_refs=[])
    return edit_op("set-check", stage, check=check, **(base | fields))


def edit_confirm(stage, confirmed: bool | int = True):
    return edit_op("confirm-stage", stage, user_confirmation=dict(source_ref=HASH, confirmed=confirmed))


def edit_cases(lang):
    record = coverage.empty(lang)
    texts = {"design-main": "### [decision:purpose.terms]\r\n용어 🧪\r\n",
             "materials": materials.render(evaluated_materials())}
    answer = dict(part="design-main", region="purpose.terms", sha256=None)
    answer["sha256"] = coverage.resolve_ref(texts, answer)
    set_answer = edit_check("purpose", "terms", status="answered", reason=None, answer_refs=[answer])
    reviewed_need = need("purpose", "terms", resolution="skill", review=HASH, host=["codex"])
    link = dict(populated(lang)["stages"][0]["skills"][0], need_id=reviewed_need["id"], seed=None,
                condition="always", invocation=dict(model=True, user_only=False))
    review = reviewed(link)
    add_link = edit_op("link-skill", "purpose", need=reviewed_need, link=link)
    unlink = edit_op("unlink-skill", "purpose", need_id=reviewed_need["id"], skill=link["skill"], reason="Replaced")
    gap = edit_op("add-gap", "purpose", need_id=reviewed_need["id"], check="terms",
                  handled_by="official-docs", note="Source verified 🧪", source_refs=[HASH], decision_ref=answer)
    tech = dict(op="set-tech", label="ui", value="cli", decision="stack", note="Local tool")
    defer = edit_op("defer-stage", "purpose", deferral=dict(reason="Later", resolve_by="behavior", impact="minor"))
    clear = edit_op("clear-recheck", "purpose")
    purpose = [edit_check("purpose", check) for check in stages.all_checks("purpose") if check != "terms"]
    behavior = [edit_check("behavior", check) for check in stages.all_checks("behavior")]
    verified = {HASH: review}

    emit_edit("empty edit", lang, record, [], texts=texts)
    emit_edit("shape pass before value checks", lang, record, [dict(tech, value=False)], texts=texts,
              code=BAD, compare_message=False)
    emit_edit("clear without confirm", lang, record, [clear], texts=texts, code=BAD)
    emit_edit("wrong op keys", lang, record, [dict(tech, extra=True)], texts=texts,
              code=BAD, compare_message=False)
    emit_edit("unknown op before stale", lang, record, [dict(tech, op="n/a")], texts=texts,
              built_from=dict(EDIT_REF, digest="sha256:" + "b" * 64), code=BAD)
    for field, change in (("project", "another"), ("design", "another"), ("revision", 6),
                          ("digest", "sha256:" + "b" * 64)):
        emit_edit("stale " + field, lang, record, [], texts=texts, built_from=dict(EDIT_REF, **{field: change}),
                  code=model.CONTEXT_STALE_CODE)
    emit_edit("boolean revision", lang, record, [], texts=texts, built_from=dict(EDIT_REF, revision=True), code=BAD)
    emit_edit("operation limit", lang, record, [tech] * 257, texts=texts, code=BAD)
    emit_edit("at operation limit", lang, record, [tech] * 256, texts=texts)

    confirmed = emit_edit(
        "multi-edit, replace skill with gap, and confirm", lang, record,
        [tech, dict(tech, value="undecided"), tech, defer, *purpose, set_answer, add_link, unlink, add_link, gap,
         dict(defer, deferral=None), clear, edit_confirm("purpose"), *behavior, edit_confirm("behavior")],
        texts=texts, reviews=verified,
    )
    assert confirmed is not None
    emit_edit("source without review can back a gap", lang, confirmed,
              [dict(gap, source_refs=["sha256:" + "b" * 64])], texts=texts,
              sources={"sha256:" + "b" * 64: {"verified": True}})
    emit_edit("questions gap without refs and relink", lang, confirmed,
              [dict(gap, handled_by="oah-questions", source_refs=[]), add_link], texts=texts, reviews=verified)
    emit_edit("unknown source", lang, confirmed, [gap], texts=texts, code=BAD)
    emit_edit("source required for official docs", lang, confirmed, [dict(gap, source_refs=[])],
              texts=texts, code=BAD)
    emit_edit("gap check does not own need", lang, confirmed, [dict(gap, check="users")], texts=texts, code=BAD)
    emit_edit("stale gap decision", lang, confirmed, [dict(gap, decision_ref=dict(answer, sha256=HASH))],
              texts=texts, reviews=verified, code=BAD)
    emit_edit("late op rolls back", lang, record, [tech, add_link, unlink, unlink], texts=texts,
              reviews=verified, code=BAD)
    emit_edit("old answer digest", lang, record, [tech, dict(set_answer, answer_refs=[dict(answer, sha256=HASH)])],
              texts=texts, code=BAD)
    duplicate = dict(texts, **{"design-main": texts["design-main"] * 2})
    emit_edit("duplicate region", lang, record, [set_answer], texts=duplicate, code=BAD)
    emit_edit("missing answer during confirmation", lang, confirmed, [edit_confirm("purpose")],
              texts={"materials": texts["materials"]}, code=BAD)
    changed = dict(texts, **{"design-main": texts["design-main"] + "New text\n"})
    emit_edit("confirmation refreshes authored hashes", lang, confirmed, [edit_confirm("purpose"), clear],
              texts=changed, reviews=verified)
    conditional = dict(reviewed_need, condition="tech:runtime=rust")
    conditional["id"] = coverage.need_id(conditional)
    legacy_link = dict(add_link, need=conditional, link=dict(
        link, need_id=conditional["id"], condition=conditional["condition"], required=1.0,
    ))
    emit_edit("numeric link required affects the confirmation basis", lang, confirmed,
              [legacy_link, edit_confirm("behavior")], texts=texts, reviews=verified)
    emit_edit("confirmation needs known upstream inputs", lang, confirmed,
              [edit_confirm("behavior")], texts={"materials": texts["materials"]}, code=BAD)
    emit_edit("confirmation needs explicit yes", lang, record, [edit_confirm("purpose", 1)], texts=texts, code=BAD)
    emit_edit("cannot confirm open checks", lang, record, [edit_confirm("purpose")], texts=texts, code=BAD)
    emit_edit("cannot confirm a deferral", lang, record, [defer, edit_confirm("purpose")], texts=texts, code=BAD)
    emit_edit("cannot confirm inapplicable stage", lang, record,
              [edit_op("set-applicability", "access", value="not-applicable", reason="Local"),
               edit_confirm("access")], texts=texts, code=BAD)

    change = edit_check("purpose", "users", reason="Different scope")
    emit_edit("change adds downstream rechecks and skips same edit confirmation", lang, confirmed,
              [change, edit_confirm("purpose")], texts=texts, reviews=verified)
    capped = copy.deepcopy(confirmed)
    capped["stages"][1]["recheck"] = [dict(because=f"History {i}", **{"from": None, "to": "z"}, noted_at=AT)
                                    for i in range(64)]
    emit_edit("rechecks keep the last 64", lang, capped, [change], texts=texts, reviews=verified)
    reapplied = emit_edit("initial recheck", lang, confirmed, [change], texts=texts, reviews=verified)
    assert reapplied is not None
    duplicate_recheck = copy.deepcopy(confirmed)
    duplicate_recheck["stages"][1]["recheck"] = reapplied["stages"][1]["recheck"]
    emit_edit("duplicate recheck cause and destination", lang, duplicate_recheck, [change],
              texts=texts, reviews=verified)

    wide_number = 99_999_999_999_999_999_999
    wide = dict(EDIT_REF, revision=wide_number)
    wide_record = emit_edit("wide confirmation revision", lang, record, [*purpose, set_answer, edit_confirm("purpose")],
                            texts=texts, ref=wide)
    emit_edit("edit preserves a previously stored wide revision", lang, wide_record, [tech], texts=texts)
    huge_number = int("1" + "7" * 350)
    huge = dict(EDIT_REF, revision=huge_number)
    emit_edit("pure edits preserve very wide revisions", lang, record, [*purpose, set_answer, edit_confirm("purpose")],
              texts=texts, ref=huge)
    emit_edit("distinct wide revisions are stale", lang, record, [], texts=texts, ref=huge,
              built_from=dict(huge, revision=huge_number + 1), code=model.CONTEXT_STALE_CODE)

    final_checks = [edit_check("confirm", check) for check in stages.all_checks("confirm")]
    emit_edit("final confirmation waits on other stages", lang, confirmed, [*final_checks, edit_confirm("confirm")],
              texts=texts, reviews=verified, code=BAD)
    other_stages = [
        edit_op("set-applicability", stage, value="not-applicable", reason="Local") if stage in ("payment", "access", "server")
        else edit_op("defer-stage", stage, deferral=dict(reason="Can wait", resolve_by="before-release", impact="minor"))
        for stage in ("data", "access", "server", "payment", "quality", "materials")
    ]
    emit_edit("final confirmation accepts minor deferrals", lang, confirmed,
              [*other_stages, *final_checks, edit_confirm("confirm")], texts=texts, reviews=verified)

    emit_edit("link needs a review", lang, record, [add_link], texts=texts, code=BAD)
    emit_edit("link pin must match", lang, record, [add_link], texts=texts,
              reviews={HASH: reviewed(link, commit="cd" * 20)}, code=BAD)
    emit_edit("link license must match", lang, record, [add_link], texts=texts,
              reviews={HASH: reviewed(link, eligibility="excluded")}, code=BAD)
    ineligible = reviewed(link, eligibility="excluded")
    emit_edit("link license must be eligible", lang, record, [dict(add_link, link=dict(
              link, license=dict(expression="MIT", eligibility="excluded")))], texts=texts,
              reviews={HASH: ineligible}, code=BAD)
    compatibility = review["compatibility"]
    frontmatter = review["frontmatter"]
    assert isinstance(compatibility, dict) and isinstance(frontmatter, dict)
    emit_edit("link host unavailable", lang, record, [add_link], texts=texts,
              reviews={HASH: review | {"compatibility": compatibility | {"hosts": []}}}, code=BAD)
    emit_edit("link model invocation unavailable", lang, record, [add_link], texts=texts,
              reviews={HASH: review | {"frontmatter": frontmatter | {"model_invocable": False}}}, code=BAD)

    def scoped_link(i, scope, stage="purpose"):
        item = dict(reviewed_need, design_stage=stage, check=None, scope=[f"{i}/{entry}" for entry in scope])
        item["id"] = coverage.need_id(item)
        return dict(add_link, stage=stage, need=item, link=dict(link, need_id=item["id"]))

    emit_edit("global need limit", lang, record,
              [scoped_link(i, ["scope"], "purpose" if i < 64 else "behavior") for i in range(65)],
              texts=texts, reviews=verified, code=BAD)
    emit_edit("rendered UTF-8 byte limit", lang, record, [scoped_link(i, ["가" * 500] * 4) for i in range(23)],
              texts=texts, reviews=verified, code=BAD)


for lang in ("en", "ko"):
    cases(lang)
    evaluation_cases(lang)
    edit_cases(lang)
emit("invalid language", "ja", "empty", None, BAD)
