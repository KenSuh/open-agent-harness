import copy
import hashlib
import json
import sys
from pathlib import Path


SOURCE = Path(sys.argv[1]).resolve() / "src"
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
from oah.design import coverage, stages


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


for lang in ("en", "ko"):
    cases(lang)
emit("invalid language", "ja", "empty", None, BAD)
