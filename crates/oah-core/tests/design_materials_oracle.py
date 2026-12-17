import base64
import copy
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
from unittest.mock import patch


REFERENCE = "a02ace8a61a86562eced2d32a093739584f47150"
repo = os.environ.get("OAH_MATERIALS_REFERENCE", Path(__file__).resolve().parents[3])
archive = subprocess.run(
    ["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf", "archive", REFERENCE, "src/oah", "tests"],
    cwd=repo, check=True, stdout=subprocess.PIPE,
).stdout
source = tempfile.TemporaryDirectory(prefix="oah-materials-oracle-")
with tarfile.open(fileobj=io.BytesIO(archive), mode="r:") as files:
    files.extractall(source.name, filter="data")
sys.path[:0] = [str(Path(source.name) / "src"), source.name]

from oah.design import materials
from oah.design.sources import portable
from oah.design.sources.adapters import Transport
from oah.design.sources.check import Sources
from oah.design.sources.model import build_spec
from oah.design.sources.state import record_bytes, record_digest
from tests.helpers import make_tmp_dir
from tests.test_design_materials import LOCATOR, MULTI, MaterialsCase
from tests.test_design_sources import Pages, git


parse_only = sys.argv[1:] == ["--parse"]


def parse_case(name, text, *, exact_wire=False):
    def outcome(function):
        try:
            return {"value": materials.canonical_json(function(text))}
        except materials.MaterialsError as error:
            return {"error": str(error)}

    material_errors = {"sentinel": "existing entry"}
    strict = outcome(materials.parse)
    collected = outcome(lambda text: materials.parse(text, material_errors=material_errors))
    refs = outcome(materials.refs_of)
    print(json.dumps(dict(name=name, text=text, strict=strict, collected=collected,
                          material_errors=material_errors, refs=refs, exact_wire=exact_wire)))


def framed(record):
    return "Edited human text\n```oah-materials\n" + materials.canonical_json(record) + "\n```\n"


def mutate(name, record, path, value):
    record = copy.deepcopy(record)
    parent = record
    for key in path[:-1]:
        parent = parent[key]
    parent[path[-1]] = value
    parse_case(name, framed(record))


def boundary_cases(record):
    text = framed(record)
    parse_case("last-fence-crlf", ("```oah-materials\nunclosed earlier fence\n" + text).replace("\n", "\r\n") + "\x1c")
    parse_case("later-incomplete-fence", text + "```oah-materials")
    parse_case("missing-fence", "Unfenced")
    parse_case("trailing-content", text + "more text")
    parse_case("duplicate-key", text.replace('"version":2', '"version":2,"v\\u0065rsion":2'))
    parse_case("nonfinite", text.replace('"version":2', '"version":Infinity'))
    parse_case("exponent-overflow", text.replace('"version":2', '"version":1e400'))
    parse_case("long-integer", text.replace('"version":2', '"version":' + "1" * 21))
    parse_case("non-compact-json", text.replace('"version":2', '"version" : 2.0'))
    parse_case("malformed-json", text.replace('"version":2}', '"version":2,}'))
    parse_case("depth", framed(dict(version=1, decisions=[], materials=[], stacks=[], extra=[None]))
               .replace('"extra":[null]', '"extra":' + "[" * 31 + "null" + "]" * 31))
    parse_case("legacy-max-depth", framed(dict(version=1, decisions=[], materials=[], stacks=[], extra=[None]))
               .replace('"extra":[null]', '"extra":' + "[" * 30 + "null" + "]" * 30), exact_wire=True)
    mutate("narrative-newline", record, ("narrative",), "notes\r\n")
    mutate("narrative-marker", record, ("narrative",), "\t<!-- OAH note -->")
    mutate("narrative-format", record, ("narrative",), "notes\U00013439")
    mutate("wrong-list", record, ("stacks",), {})

    digest = lambda digit: "sha256:" + digit * 64
    fixture = lambda ident, source, snapshot: dict(id=ident, source=source, snapshot=digest(snapshot),
                                                   spec_digest=digest("1"))
    first = fixture("item", dict(id="external", locator="notes"), "2")
    legacy = dict(version=True, decisions=[False, {}], stacks=[None], materials=[
        first, fixture("first", dict(id="external"), "0"), copy.deepcopy(first),
        fixture("last", dict(id="external", locator="memo"), "2"),
        fixture("origin", dict(id="local", provider="authored"), "0"),
    ], legacy_field="kept")
    parse_case("legacy-dedup-and-stable-order", framed(legacy))
    mutate("legacy-missing-stacks", legacy, ("stacks",), None)
    mutate("legacy-bad-digest", legacy, ("materials", 0, "snapshot"), "sha256:missing")
    native = framed(dict(version=1, decisions=[], materials=[], stacks=[], extra="marker"))
    parse_case("legacy-wide-integer", native.replace('"marker"', "18446744073709551616"),
               exact_wire=True)
    parse_case("legacy-unpaired-surrogate", native.replace("marker", r"\ud800"), exact_wire=True)
    parse_case("legacy-opaque-duplicate-key", native.replace('"marker"', r'{"\ud800":0,"\uD800":1}'))
    parse_case("legacy-opaque-overlong-integer", native.replace('"marker"', "1" * 21))

    large = 18446744073709551616
    locator = {"\ud800": [-large, large, "\udfff"]}
    equivalent = {"\ud800": [float(-large), float(large), "\udfff"]}
    other = {"\ud800": [-large, large + 1, "\udfff"]}
    sources = [fixture(ident, dict(id="external", locator=value), "2")
               for ident, value in zip(("exact", "duplicate", "neighbor"), (locator, equivalent, other))]
    parse_case("legacy-lossless-references", framed(dict(legacy, materials=sources)), exact_wire=True)


def emit(name, record, *, inline_offset=None):
    materials._validate(record)
    if parse_only:
        with patch.object(materials, "MAX_BYTES", 2 * materials.MAX_BYTES):
            text = materials.render(record)
        parse_case(name, text)
        if name == "empty-en":
            boundary_cases(record)
        return
    canonical = materials.canonical_json(record)
    try:
        text = materials.render(record)
    except materials.MaterialsError as error:
        result = dict(message=str(error), code=error.code, size=error.details)
    else:
        projection = materials.projection(text, record)
        result = dict(text=text, projection=projection,
                      size=materials._size_report(record, len(text.encode("utf-8"))))
        if inline_offset is not None:
            padding = materials.INLINE_BUDGET - projection["semantic_bytes"] + inline_offset
            result.update(padding=padding, padded_projection=materials.projection("x" * padding + text, record))
    print(json.dumps(dict(name=name, record=record, canonical=canonical, expected=result)))


def fixtures(case):
    now = case.clock.now()
    view = case.view()
    for lang in ("en", "ko"):
        record = materials.build(dict(lang=lang), case.sources, view=view, now=now).record
        emit(f"empty-{lang}", record, inline_offset=(0 if lang == "en" else 1))

    run = dict(at=now.isoformat(), command="cargo test", exit=0, environment="Local fixture",
               output_sha256="a" * 64)
    authored = dict(kind="local-unverified", origin="Architecture note", revision="v1 | memo\\test",
                    author=None, at=None, limitations=["No registry check"], evidence=[], text="로컬 근거 🧪.")
    local = case.selection(
        lang="ko", narrative="작업 메모 🧪\n\n- 기준", materials=[
            dict(id="lib", source=authored, choice="selected", decision="storage",
                 integration=dict(method="reference", status="tested", evidence=[run]),
                 services=["offline"], notes="사용자 메모"),
            dict(id="memo", source=dict(authored, revision=None)),
        ],
        stacks=[dict(id="z-stack", languages=["Rust | CLI", "Python\\Shell"], materials=["lib"],
                     compatibility="tested", learning_cost="낮음 | 테스트", operating_cost="로컬",
                     reason="검증용", chosen=True, evidence=[run]),
                dict(id="a-stack", languages=["한국어"])],
    )
    local["decisions"][0]["unverified"] = ["장기 확인"]
    local["decisions"].append(dict(id="open"))
    local["decision_inputs"]["open"] = dict(need="Another decision", kind="research", platform=["Local"])
    authored_record = materials.build(local, case.sources, view=view, allow_unverified=True, now=now,
                                      title="Title | 한글\\🧪\t\u0085\u2028\u202e").record
    emit("authored-ko", authored_record)
    if parse_only:
        mutate("bad-authored-text", authored_record, ("materials", 0, "source", "text"), "different facts")
        mutate("bad-authored-id", authored_record, ("materials", 0, "source", "id"), "wrong")
        mutate("invalid-material-id", authored_record, ("materials", 0, "id"), "con")
        mutate("bad-evidence-time", authored_record, ("materials", 0, "integration", "evidence", 0, "at"),
               "2026-01-01T00:00:00.001Z")
        mutate("bad-evidence-exit", authored_record, ("materials", 0, "integration", "evidence", 0, "exit"), True)
        mutate("noncanonical-services", authored_record, ("materials", 0, "services"), [" local  only "])
        mutate("bad-stack", authored_record, ("stacks", 1, "materials"), ["missing"])
        mutate("noncanonical-stack", authored_record, ("stacks", 1, "materials"), ["lib", "lib"])
        mutate("duplicate-stack", authored_record, ("stacks", 1), authored_record["stacks"][0])
        mutate("out-of-order-stacks", authored_record, ("stacks",), authored_record["stacks"][::-1])
        mutate("noncanonical-input", authored_record, ("decision_inputs", "storage", "constraints"), None)
        mutate("noncanonical-reference", authored_record, ("decisions", 1, "based_on", "uid"), "  uid  ")
        mutate("bad-revision-type", authored_record, ("decisions", 1, "based_on", "revision"), True)
        mutate("wrong-decision-need", authored_record, ("decisions", 1, "need"), "Other need")
        mutate("selected-without-choice", authored_record, ("decisions", 1, "chosen"), None)
        mutate("unlisted-material-decision", authored_record, ("materials", 1, "decision"), "other")
        mutate("duplicate-supported-basis", authored_record, ("decisions", 1, "supported_bases"),
               authored_record["decisions"][1]["supported_bases"] * 2)
        broken = copy.deepcopy(authored_record)
        broken["materials"][0]["notes"] = True
        broken["materials"][1]["choice"] = "gone"
        parse_case("collect-two-errors", framed(broken))
        broken["decisions"][1]["status"] = "gone"
        parse_case("collect-before-fatal-error", framed(broken))
        del broken["materials"][1]["notes"]
        parse_case("closed-material-shape-is-fatal", framed(broken))

    case.clock.advance(60)
    case.release("v1.0.1", {
        "Cargo.toml": b'[package]\nname = "example"\nversion = "1.0.1"\nlicense = "MIT"\n',
        "NOTICE": b"Copyright (c) 2026 Acme\n", "src/한글.rs": b"pub fn fixture() {}\n",
    })
    pages = Pages()
    pages.body = b"<html><body>Fixture text.</body></html>"
    transport = Transport(
        git_url=lambda _: str(case.upstream),
        getter=lambda url, **kwargs: case.github(url, **kwargs) if url.startswith("https://api.github.com/")
        else pages(url, **kwargs),
    )
    sources = Sources(make_tmp_dir(case) / "multiple", transport=transport,
                      now=case.clock.now, clock=case.clock.monotonic)
    chosen = dict(id="lib", source="lib", choice="selected", decision="storage",
                  package=dict(ecosystem="cargo", name="example", version="1.0.1"))
    specs = [build_spec(url=LOCATOR, paths=["src"], manifest_path="Cargo.toml", tag_prefix="v")]
    docs = []
    for name in ("z", "y", "x", "w", "v"):
        specs.append(build_spec(url=f"https://docs.example.org/{name}", source_id=f"doc-{name}"))
        docs.append(dict(id=f"manual-{name}", source=f"doc-{name}", decision="storage"))
    for spec in specs:
        case.assertEqual("changed", sources.check_one(sources.register(spec)[1]).result)
    selected = case.selection(materials=docs + [chosen])
    selected["decisions"][0]["alternatives"] = ["manual-z", "manual-w"]
    built = materials.build(selected, sources, view=view, now=case.clock.now())
    assert built.record["materials"][0]["license"]["declared"]
    emit("portable-en", built.record, inline_offset=1)
    emit("portable-ko", dict(built.record, lang="ko"), inline_offset=0)
    if parse_only:
        envelopes = built.record["portable_evidence"]
        mutate("envelope-not-object", built.record, ("portable_evidence", 0), None)
        mutate("duplicate-envelope", built.record, ("portable_evidence", 0), envelopes[1])
        mutate("out-of-order-envelopes", built.record, ("portable_evidence",), envelopes[::-1])
        mutate("missing-envelope-reference", built.record, ("materials", 0, "portable_evidence_id"), None)
        mutate("bad-source-shape", built.record, ("materials", 0, "source", "paths"), [1])
        mutate("bad-release-shape", built.record, ("materials", 0, "release", "id"), True)
        mutate("bad-license-shape", built.record, ("materials", 0, "license", "policy"), [1])
        mutate("bad-reviewed-shape", built.record, ("materials", 0, "reviewed", "commit"), True)
        mutate("bad-checked-shape", built.record, ("materials", 0, "checked", "historical"), True)
        mutate("unsorted-alternatives", built.record, ("decisions", 0, "alternatives"), ["manual-z", "manual-w"])
        opaque = copy.deepcopy(built.record)
        envelope = {"record": "parse checks this by canonical ID"}
        old_id = opaque["materials"][0]["portable_evidence_id"]
        opaque["materials"][0]["portable_evidence_id"] = portable.envelope_id(envelope)
        opaque["portable_evidence"] = sorted(
            [item for item in envelopes if portable.envelope_id(item) != old_id] + [envelope],
            key=portable.envelope_id)
        parse_case("opaque-envelope-matching-id", framed(opaque))

    case.save({"materials": built.text}, "Materials")
    case.save({"request": MULTI}, "Change the input")
    carry = materials.resolution_template(case.saved_text(), sources, case.view(), "storage", kind="carry")
    carry.update(reason="Reviewed both inputs", actor="reviewer", at=case.clock.now().isoformat())
    carry_record = materials.build(dict(selected, resolutions=[carry]), sources, view=case.view(),
                                   now=case.clock.now()).record
    emit("carry-en", carry_record)
    if parse_only:
        mutate("resolution-wrong-decision", carry_record, ("decisions", 0, "resolutions", 0, "decision_id"), "other")
        mutate("resolution-unsorted-dependencies", carry_record, ("decisions", 0, "resolutions", 0, "source_dependencies"),
               carry_record["decisions"][0]["resolutions"][0]["source_dependencies"][::-1])

    case.clock.advance(60)
    case.release("v1.0.2", {"src/large.bin": bytes(range(256)) * 2812})
    case.assertEqual("changed", case.sources.check_one(case.spec).result)
    with patch.object(materials, "MAX_BYTES", 2 * materials.MAX_BYTES):
        large = materials.build(case.selection(narrative="x"), case.sources, view=view,
                                now=case.clock.now())
    slack = materials.MAX_BYTES - len(large.text.encode("utf-8"))
    assert 3 < slack < 2 * materials.NARRATIVE_LIMIT, slack
    for offset in (-1, 0, 1):
        delta = slack + offset
        record = copy.copy(large.record)
        record["narrative"] += "x" * ((delta - 3 * (delta % 2)) // 2) + "\\" * (delta % 2)
        with patch.object(materials, "MAX_BYTES", 2 * materials.MAX_BYTES):
            assert len(materials.render(record).encode("utf-8")) == 1048576 + offset
        emit(f"part-limit{offset:+d}", record)



def build_case(name, selection, sources, view, now, *, allow_unverified=False, title=None, parts=None,
               status_override=None, state_files=None):
    statuses, evidence, heads = {}, {}, {}

    class Adapter:
        settings = sources.settings

        def registry(self):
            return sources.registry()

        def status(self, spec):
            status = sources.status(spec) if status_override is None else status_override(sources.status(spec))
            head = status.head
            statuses[spec.id] = dict(spec_digest=spec.spec_digest, freshness=status.freshness, problem=status.problem,
                                     verified=head.verified.snapshot if head and head.verified else None,
                                     discovered=head.discovered.snapshot if head and head.discovered else None)
            return status

        def head(self, spec):
            try:
                head = sources.head(spec)
            except materials.StateProblem:
                heads[spec.id] = dict(registered_spec=spec.spec_digest, verified=None)
                raise
            heads[spec.id] = dict(registered_spec=spec.spec_digest,
                                  verified=head.verified.snapshot if head and head.verified else None)
            return head

        def portable(self, spec, digest):
            try:
                envelope = sources.portable(spec, digest)
                facts = materials._facts(portable.verify(envelope), self.settings["license_allow"])
            except (materials.SourceError, portable.PortableError) as error:
                evidence[spec.id, digest] = dict(code=error.code, message=str(error).partition(": ")[2])
                raise
            except materials.StateProblem as error:
                evidence[spec.id, digest] = dict(code="OAH_SOURCES_STATE_CORRUPT",
                                                 message=str(error).partition(": ")[2])
                raise
            evidence[spec.id, digest] = dict(envelope=envelope, reviewed=facts["reviewed"],
                                             release=facts["release"], license=facts["license"])
            if state_files is not None:
                evidence[spec.id, digest]["facts"] = facts
            return envelope

    record = None
    try:
        built = materials.build(selection, Adapter(), view=view, now=now,
                                allow_unverified=allow_unverified, title=title, parts=parts)
    except materials.MaterialsError as error:
        expected = dict(code=error.code, message=str(error).partition(": ")[2], details=error.details)
    except materials.StateProblem as error:
        expected = dict(code="OAH_SOURCES_STATE_CORRUPT", message=str(error).partition(": ")[2], details={})
    else:
        record = built.record
        expected = dict(record=record, text=built.text, warnings=[item.to_json() for item in built.warnings],
                        projection=built.projection)
    encoded_view = view.to_json()
    for key in ("current", "accepted"):
        snapshot = getattr(view, key)
        if snapshot is not None:
            encoded_view[key]["materials"] = snapshot.texts.get("materials")
    inputs = dict(need="Basis 🧪", kind="library")
    basis = {key: materials.input_basis(view, inputs, which=key, title=title, parts=parts)
             for key in ("current", "accepted")}
    print(json.dumps(dict(name=name, selection=selection, view=encoded_view, now=now.isoformat(),
                          allow_unverified=allow_unverified, title=title, parts=parts, basis_inputs=inputs,
                          basis=basis, license_allow=sources.settings["license_allow"],
                          policy=materials._policy_digest(sources.settings["license_allow"]), statuses=statuses, heads=heads,
                          evidence=[dict(source=source, snapshot=snapshot, **row)
                                    for (source, snapshot), row in evidence.items()], expected=expected,
                          state_files=state_files)))
    return record


def build_fixtures(case):
    from dataclasses import replace

    first_view = case.view()

    def emit(name, selection=None, *, sources=case.sources, view=None, **options):
        return build_case(name, selection, sources, view or case.view(), case.clock.now(), **options)

    emit("empty", {})
    emit("no-accepted", {}, view=replace(case.view(), accepted=None))
    emit("not-an-object", ["selection"])
    emit("unknown-fields", dict(zzz=True, aaa=False))
    emit("wrong-decisions-section", dict(decisions={"unsupported": True}))
    run = dict(at="2026-11-01T12:05:00.000000Z", command="cargo test", exit=0,
               environment=" Local   fixture ", output_sha256="a" * 64)
    source = dict(kind="authored", origin="Architecture note", revision=None, author=" Ken ",
                  at=run["at"], limitations=["No license verified"], evidence=[], text="\r\n내용 🧪\r\n")
    authored = case.selection(lang="ko", narrative="\r\n메모\r", materials=[
        dict(id="lib", source=source, choice="selected", decision="storage", reviewed="ignored", license="ignored",
             integration=dict(status="tested", evidence=[run])),
    ], stacks=[dict(id="rust", languages=[" Rust "], materials=["lib", "lib"], chosen=True)])
    authored["decisions"][0]["based_on"] = "ignored"
    emit("authored-consent", authored)
    emit("authored-combined", authored, allow_unverified=True, title="제안 🧪",
         parts={"request": "sha256:" + "1" * 64, "materials": "sha256:" + "2" * 64})
    broken = copy.deepcopy(authored)
    broken["materials"][0]["source"]["extra"] = True
    emit("authored-shape", broken, allow_unverified=True)
    broken = copy.deepcopy(authored)
    broken["materials"][0]["source"]["at"] = "2026-11-01T12:05:00.000001Z"
    emit("future-authored", broken, allow_unverified=True)
    broken = copy.deepcopy(authored)
    broken["materials"][0]["integration"]["evidence"][0]["at"] = "2026-11-01T12:05:00.000001Z"
    emit("future-integration", broken, allow_unverified=True)
    broken = copy.deepcopy(authored)
    broken["stacks"][0].update(compatibility="tested", evidence=[dict(run, at="2026-11-01T12:06:00Z")])
    emit("future-stack", broken, allow_unverified=True)
    broken = copy.deepcopy(authored)
    broken["stacks"][0]["materials"] = ["missing"]
    emit("unknown-stack-material", broken, allow_unverified=True)
    broken = copy.deepcopy(authored)
    broken["decisions"][0]["need"] = "Different need"
    emit("decision-need-mismatch", broken, allow_unverified=True)
    broken = copy.deepcopy(authored)
    broken["decisions"][0]["alternatives"] = ["missing"]
    emit("unknown-alternative", broken, allow_unverified=True)

    selected = case.selection()
    initial = emit("collected", selected)
    assert initial is not None
    initial_digest = initial["materials"][0]["snapshot"]
    emit("collected-ignores-input-facts", case.selection(materials=[
        dict(selected["materials"][0], tested=True, license={"eligibility": "allowed"},
             reviewed="input claim", checked={"confirmed_at": "input claim"}),
    ]))
    pages = Pages()
    pages.body = b"<html><body>Collected document.</body></html>"
    docs = Sources(make_tmp_dir(case) / "docs", transport=Transport(getter=pages),
                   now=case.clock.now, clock=case.clock.monotonic)
    doc = docs.register(build_spec(url="https://docs.example.org/guide", source_id="guide"))[1]
    assert docs.check_one(doc).result == "changed"
    emit("collected-document", dict(materials=[dict(id="guide", source=doc.id)]), sources=docs)
    duplicate = copy.deepcopy(selected)
    duplicate["materials"].insert(0, dict(id="a-copy", source="lib", snapshot=initial_digest))
    emit("deduplicated-envelope", duplicate)
    emit("unregistered", case.selection(materials=[dict(id="lib", source="unknown")]))
    emit("unreadable", selected, status_override=lambda status: replace(status, problem="fixture unreadable"))
    emit("no-head", selected, status_override=lambda status: replace(status, head=None))
    for name, value in (("malformed-pin", "wrong"), ("missing-pin", "sha256:" + "f" * 64)):
        emit(name, case.selection(materials=[dict(selected["materials"][0], snapshot=value)]))
    case.clock.advance(60 * 60 * 100)
    stale = emit("stale-collected", selected)
    assert stale is not None
    assert stale["materials"][0]["checked"]["freshness_when_recorded"] == "stale"

    case.save({"materials": "a human note"}, "Malformed previous materials")
    emit("invalid-previous", selected)
    legacy = framed(dict(version=1, decisions=[], materials=[], stacks=[]))
    case.save({"materials": legacy}, "Legacy materials")
    emit("legacy-previous", selected)
    case.save({"materials": materials.render(initial)}, "Materials")
    case.accept_current()
    emit("same-basis", selected)
    strict = case.make_sources(case.sources.state_dir, license_allow=["MIT", "Apache-2.0"])
    emit("policy-changed", selected, sources=strict)
    case.save({"request": MULTI}, "Change inputs")
    emit("changed-basis", selected)
    carry = case.resolve("carry")
    emit("carry", dict(selected, resolutions=[carry]))
    for key, suffix in (("from_basis", "from"), ("to_basis", "to"), ("policy_digest", "policy")):
        emit(f"carry-bad-{suffix}", dict(selected, resolutions=[dict(carry, **{key: "sha256:" + "b" * 64})]))
    for key in ("old", "new"):
        bad_ref = dict(carry["old_and_new_design_refs"][key], digest="sha256:" + "b" * 64)
        emit(f"carry-bad-{key}-ref", dict(selected, resolutions=[
            dict(carry, old_and_new_design_refs=dict(carry["old_and_new_design_refs"], **{key: bad_ref})),
        ]))
    emit("carry-bad-dependencies", dict(selected, resolutions=[dict(carry, source_dependencies=[])]))
    emit("future-resolution", dict(selected, resolutions=[dict(carry, at="2027-11-01T12:00:00Z")]))
    changed_claim = case.selection(materials=[
        dict(selected["materials"][0], integration=dict(method="reference")),
    ], resolutions=[carry])
    emit("carry-changed-claim", changed_claim)
    case.release("v1.1.0", {"src/lib.rs": "pub fn b() {}\n"})
    case.sources.check_one(case.spec)
    emit("new-head-invalidates-carry", dict(selected, resolutions=[carry]))
    pinned = case.selection(materials=[dict(selected["materials"][0], snapshot=initial_digest)])
    pinned_carry = case.resolve("carry", selection=pinned)
    emit("pinned-carry-after-head-change", dict(pinned, resolutions=[pinned_carry]))
    reselect = case.resolve("reselected", selection=selected)
    emit("reselected", dict(selected, resolutions=[reselect]))

    git(case.upstream, "tag", "-d", "v1.1.0")
    case.release("v1.1.0", {"src/lib.rs": "pub fn moved() {}\n"})
    case.clock.advance(60)
    moved = case.sources.check_one(case.spec)
    assert moved.result == "unverified"
    emit("verified-preferred", selected, view=first_view, allow_unverified=True)
    emit("explicit-unverified-refusal", case.selection(materials=[
        dict(selected["materials"][0], snapshot=moved.snapshot),
    ]), view=first_view)

    def discovered_only(status):
        assert status.head is not None and status.head.discovered is not None
        return replace(status, head=replace(status.head, verified=None))

    emit("discovered-needs-consent", selected, view=first_view, status_override=discovered_only)
    emit("discovered-with-consent", selected, view=first_view, allow_unverified=True, status_override=discovered_only)


def check_case(name, text, view=None, sources=None, policy=None, unavailable=None, *,
               registry_unreadable=False, status_unreadable=False):
    statuses, heads, facts = {}, {}, {}

    class Adapter:
        def __init__(self, sources: Sources):
            self.sources = sources
            self.settings = sources.settings

        def registry(self):
            if registry_unreadable:
                raise materials.StateProblem("fixture", "registry", "unreadable")
            return self.sources.registry()

        def head(self, spec):
            head = self.sources.head(spec)
            heads[spec.id] = dict(registered_spec=spec.spec_digest,
                                  verified=head.verified.snapshot if head and head.verified else None)
            return head

        def spec(self, source):
            return self.sources.spec(source)

        def status(self, spec):
            if status_unreadable:
                raise materials.StateProblem("fixture", "status", "unreadable")
            status = self.sources.status(spec)
            statuses[spec.id] = dict(spec_digest=spec.spec_digest, freshness=status.freshness,
                                     problem=status.problem, verified=None, discovered=None)
            return status

    oracle_facts = materials._facts

    def capture(evidence, allow):
        actual = oracle_facts(evidence, allow)
        facts[evidence.ident] = actual
        return actual

    with patch.object(materials, "_facts", capture):
        expected = materials.check(text, None if sources is None else Adapter(sources), policy, view,
                                   unavailable=unavailable)
    print(json.dumps(dict(name=name, text=text, view=None if view is None else view.to_json(),
                          license_allow=None if sources is None else sources.settings["license_allow"],
                          override=None if policy is None else policy.get("license_allow") or [],
                          unavailable=unavailable, registry_unreadable=registry_unreadable,
                          status_unreadable=status_unreadable, statuses=statuses, heads=heads, facts=facts,
                          expected=expected)))


def check_fixtures(case):
    from dataclasses import replace

    initial = materials.build(case.selection(), case.sources, view=case.view(), now=case.clock.now())
    case.save({"materials": initial.text})
    case.accept_current()
    stable = case.view()

    def emit(name, text: str | None = initial.text, view=stable, sources=case.sources, **options):
        check_case(name, text, view, sources, **options)

    emit("current")
    emit("current-normalized", "\ufeff" + initial.text.replace("\n", "\r\n") + "\r\r")
    emit("current-offline", sources=None)
    emit("current-unregistered", sources=case.make_sources(make_tmp_dir(case) / "empty"))
    emit("current-unreadable-registry", registry_unreadable=True)
    emit("current-unreadable-freshness", status_unreadable=True)
    case.clock.advance(60 * 60 * 100)
    emit("stale-upstream")

    emit("absent-materials-and-authority", None, None, sources=None, unavailable="OAH_DESIGN_NOT_FOUND")
    emit("absent-materials", None)
    emit("absent-authority", view=None, unavailable="OAH_DESIGN_NOT_FOUND")
    emit("absent-authority-empty-code", view=None, unavailable="")
    emit("unresolved-authority", view=replace(stable, authority="", freshness="stale",
                                              page_state="dirty", recovery_pending=True))
    emit("acceptance-mismatch", view=replace(stable, acceptance=dict(stable.acceptance, sequence=False)))
    emit("snapshot-ref-mismatch", view=replace(stable, current=replace(
        stable.current, ref=replace(stable.current.ref, project="other"))))
    emit("foreign-design", view=replace(stable, uid="different"))
    emit("unknown-revision", view=replace(stable, history=()))
    emit("same-revision-different-digest", view=replace(stable, history=tuple(
        replace(ref, digest="sha256:" + "c" * 64) for ref in stable.history)))
    emit("legacy", framed(dict(version=True, decisions=[False, {}, dict(id="old", status="selected"),
                                                        dict(id={"legacy": ["any"]}, status=7)],
                               stacks=[], materials=[])))
    emit("broken-frame", "No data block.")
    emit("reserved-marker", " <!-- OAH marker\n" + initial.text)
    emit("blank-part", "\u0085\n")
    emit("visible-edit", "An extra line.\n" + initial.text)
    emit("edited-inputs", materials.render(dict(initial.record, decision_inputs={
        "storage": dict(initial.record["decision_inputs"]["storage"], constraints=["different"]),
    })))

    other = case.make_sources(make_tmp_dir(case) / "other")
    other.register(build_spec(url=LOCATOR, paths=["different"]))
    emit("registered-spec-mismatch", sources=other)
    emit("policy-changed", policy={"license_allow": ["Apache-2.0"]})
    emit("policy-explicit-empty", policy={})
    unsupported = copy.deepcopy(initial.record)
    unsupported["materials"][0]["license"]["eligibility"] = "ineligible"
    emit("claim-unsupported", materials.render(unsupported))
    emit("old-policy-eligibility-not-an-identity-claim", materials.render(unsupported),
         policy={"license_allow": ["Apache-2.0"]})

    selection = case.selection(materials=[
        case.selection()["materials"][0],
        dict(id="memo", source=dict(kind="authored", origin="Local note", author="Fixture",
                                    at=case.clock.now().isoformat(), text="Example note",
                                    revision=None, limitations=["Unverified"], evidence=[]),
             decision="extra", choice="selected"),
    ])
    selection["decision_inputs"]["extra"] = dict(need="Design note")
    selection["decisions"].append(dict(id="extra", status="selected", chosen="memo"))
    selection["decision_inputs"]["open"] = dict(need="Review alternatives")
    selection["decisions"].append(dict(id="open", alternatives=["lib"]))
    multiple = materials.build(selection, case.sources, view=stable, allow_unverified=True,
                               now=case.clock.now())
    emit("authored-and-portable", multiple.text)
    broken = copy.deepcopy(multiple.record)
    broken["materials"][0]["notes"] = True
    emit("damaged-material-healthy-sibling", framed(broken))
    missing = dict(multiple.record, portable_evidence=[])
    emit("missing-envelope-healthy-sibling", framed(missing))
    broken = copy.deepcopy(multiple.record)
    envelope = broken["portable_evidence"][0]
    envelope["blobs"][0]["data"] = "eA=="
    broken["materials"][0]["portable_evidence_id"] = portable.envelope_id(envelope)
    emit("damaged-envelope-healthy-sibling", materials.render(broken))

    pages = Pages()
    pages.body = b"<html><body>Reference documentation.</body></html>"
    docs = Sources(make_tmp_dir(case) / "check-docs", transport=Transport(getter=pages),
                   now=case.clock.now, clock=case.clock.monotonic)
    doc = docs.register(build_spec(url="https://docs.example.org/guide", source_id="guide"))[1]
    assert docs.check_one(doc).result == "changed"
    guide = materials.build(dict(materials=[dict(id="guide", source=doc.id)]), docs,
                            view=stable, now=case.clock.now())
    emit("document-without-license", guide.text, sources=docs)
    broken = copy.deepcopy(guide.record)
    broken["materials"][0]["notes"] = False
    emit("damaged-unattached-material", framed(broken), sources=docs)

    case.save({"request": MULTI})
    changed = case.view()
    emit("working-input-changed", view=changed)
    carry = case.resolve("carry")
    carried = materials.build(case.selection(resolutions=[carry]), case.sources, view=changed,
                              now=case.clock.now())
    emit("carried-working-basis", carried.text, changed)
    broken = copy.deepcopy(carried.record)
    broken["decisions"][0]["supported_bases"].reverse()
    emit("broken-carry-chain", materials.render(broken), changed)
    broken = copy.deepcopy(carried.record)
    refs = broken["decisions"][0]["resolutions"][-1]["old_and_new_design_refs"]
    refs["old"]["digest"] = refs["new"]["digest"] = "sha256:" + "d" * 64
    emit("unresolved-carry-refs", materials.render(broken), changed)
    case.accept_current()
    emit("accepted-input-changed", view=case.view())
    emit("carried-accepted-basis", carried.text, case.view())

    case.release("v1.1.0", {"src/lib.rs": "pub fn added() {}\n"})
    assert case.sources.check_one(case.spec).result == "changed"
    emit("changed-head", view=stable)
    emit("stale-and-changed-head", view=case.view())
    pinned = case.selection()
    pinned["materials"][0]["snapshot"] = initial.record["materials"][0]["snapshot"]
    pinned["resolutions"] = [case.resolve("carry", selection=pinned)]
    acknowledged = materials.build(pinned, case.sources, view=case.view(), now=case.clock.now())
    emit("carry-covers-changed-head", acknowledged.text, case.view())
    emit("old-carry-does-not-cover-head", carried.text, case.view())
    case.save({"materials": acknowledged.text})
    reselect = case.resolve("reselected", selection=case.selection())
    reselected = materials.build(case.selection(resolutions=[reselect]), case.sources, view=case.view(),
                                 now=case.clock.now())
    emit("reselection-resets-supported-bases", reselected.text, case.view())


def adapter_fixtures(case):
    sources = case.sources
    view = case.view()
    selected = case.selection()

    def addressed(kind, digest, suffix=".json"):
        _, _, sha = digest.rpartition(":")
        return sources.state_dir / "sources" / kind / sha[:2] / (sha + suffix)

    def saved_files(active_sources):
        root = active_sources.state_dir
        return {p.relative_to(root).as_posix(): base64.b64encode(p.read_bytes()).decode("ascii")
                for p in sorted((root / "sources").rglob("*")) if p.is_file()}

    def emit(name, selection=selected, active_sources=sources):
        before = saved_files(active_sources)
        result = build_case(name, selection, active_sources, view, case.clock.now(), state_files=before)
        assert before == saved_files(active_sources)
        return result

    initial = emit("release-established")
    assert initial is not None
    digest = initial["materials"][0]["snapshot"]
    case.clock.advance(60)
    assert sources.check_one(case.spec).result == "unchanged"
    confirmed = emit("release-newest-observation")
    assert confirmed is not None
    assert confirmed["materials"][0]["snapshot"] == digest
    assert confirmed["materials"][0]["checked"]["observation"] != initial["materials"][0]["checked"]["observation"]

    case.release("v1.1.0", {
        "src/lib.rs": "pub fn b() {}\n", "NOTICE": "Copyright (c) 2026 Example\n",
        "Cargo.toml": '[package]\nname = "example"\nversion = "1.1.0"\nlicense = "MIT"\n',
    })
    case.clock.advance(60)
    assert sources.check_one(case.spec).result == "changed"
    pinned = case.selection(materials=[dict(selected["materials"][0], snapshot=digest)])
    emit("historical-snapshot", pinned)

    commit = sources.register(build_spec(url=LOCATOR, source_id="commit", track="commit", ref="HEAD",
                                         paths=["src"], manifest_path="Cargo.toml"))[1]
    assert sources.check_one(commit).result == "changed"
    commit_selection = dict(materials=[dict(id="commit", source="commit")])
    allowed = emit("commit-declared-license", commit_selection)
    assert allowed is not None and allowed["materials"][0]["license"]["eligibility"] == "eligible"
    policy = case.make_sources(sources.state_dir, license_allow=["Apache-2.0"])
    excluded = emit("commit-excluded-by-current-policy", commit_selection, policy)
    assert excluded is not None and excluded["materials"][0]["license"]["eligibility"] == "excluded"

    pages = Pages()
    pages.body = b"<html><body>Collected documentation.</body></html>"
    docs = Sources(make_tmp_dir(case) / "docs", transport=Transport(getter=pages),
                   now=case.clock.now, clock=case.clock.monotonic)
    doc = docs.register(build_spec(url="https://docs.example.org/guide", source_id="guide"))[1]
    doc_snapshot = docs.check_one(doc).snapshot
    assert doc_snapshot is not None
    emit("document", dict(materials=[dict(id="guide", source="guide")]), docs)
    foreign = docs.snapshot(doc_snapshot)
    assert foreign is not None
    assert sources.state.put_record("snapshots", foreign) == doc_snapshot
    emit("another-spec", case.selection(materials=[dict(selected["materials"][0], snapshot=doc_snapshot)]))

    case.clock.advance(60 * 60 * 100)
    stale = emit("stale")
    assert stale is not None and stale["materials"][0]["checked"]["freshness_when_recorded"] == "stale"
    emit("missing-snapshot", case.selection(materials=[
        dict(selected["materials"][0], snapshot="sha256:" + "f" * 64),
    ]))
    head = sources.head(case.spec)
    assert head is not None and head.verified is not None and head.observation is not None
    snapshot = sources.snapshot(head.verified.snapshot)
    assert snapshot is not None
    release = snapshot["observed"]["release"]
    for name, path, replacement in (
        ("missing-release-observation", addressed("release-observations", release["release_observation"]), None),
        ("missing-selection", addressed("selections", release["selection"]), None),
        ("altered-selection", addressed("selections", release["selection"]), b"{}\n"),
        ("altered-observation", addressed("observations", head.observation), b"{}\n"),
        ("missing-original", addressed("blobs", snapshot["files"][0]["sha256"], ""), None),
        ("altered-original", addressed("blobs", snapshot["license"]["files"][0]["sha256"], ""), b"other bytes"),
        ("altered-snapshot", addressed("snapshots", head.verified.snapshot), record_bytes(dict(snapshot, verified=False))),
    ):
        original = path.read_bytes()
        try:
            if replacement is None:
                path.unlink()
            else:
                path.write_bytes(replacement)
            assert emit(name) is None
        finally:
            path.write_bytes(original)

    head_path = sources.state_dir / "sources" / "heads" / "lib.json"
    original = head_path.read_bytes()
    registry = sources.state_dir / "sources" / "registry.json"
    old_registry = registry.read_bytes()
    new_registry = json.loads(old_registry)
    new_registry["sources"][case.spec.id]["registration"] = "f" * 32
    try:
        registry.write_bytes(record_bytes(new_registry))
        assert emit("retired-head") is None
        explicit = emit("same-spec-pin-without-current-head", pinned)
        assert explicit is not None and explicit["materials"][0]["checked"]["historical"] == "unverified"
    finally:
        registry.write_bytes(old_registry)

    observation = sources.observation(head.observation)
    observation["source"]["registration"] = "f" * 32
    wrong_address = record_digest(observation)
    assert sources.state.put_record("observations", observation) == wrong_address
    tampered_head = json.loads(original)
    tampered_head["observation"] = wrong_address
    try:
        head_path.write_bytes(record_bytes(tampered_head))
        assert emit("foreign-observation") is not None
    finally:
        head_path.write_bytes(original)


def cli_fixtures(case, binary):
    env = {key: os.environ[key] for key in ("PATH", "SYSTEMROOT", "WINDIR") if key in os.environ}
    env.update(HOME=str(case.repo.parent), USERPROFILE=str(case.repo.parent),
               OAH_HOME=str(case.repo.parent / "unused-oah-home"), OAH_STATE_DIR=str(case.sources.state_dir),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_ALLOW_PROTOCOL="",
               GIT_NO_LAZY_FETCH="1", OPEN_AGENT_HARNESS_PYTHON=str(case.repo / "absent" / "python3"))
    python = [sys.executable, "-X", "utf8", "-I", "-S", "-B", "-c",
              "import sys; sys.path.insert(0, sys.argv.pop(1)); from oah.cli import main; "
              "raise SystemExit(main())", str(Path(source.name) / "src")]

    def command(argv, stdin=None, *, native=False):
        prefix = [binary] if native else python
        result = subprocess.run(prefix + list(argv), cwd=case.repo, env=env, input=stdin,
                                capture_output=True, timeout=30)
        return result.returncode, result.stdout.replace(b"\r\n", b"\n"), result.stderr.replace(b"\r\n", b"\n")

    def compare(argv, stdin=None, *, status=0, error=None, structured=False):
        reference = command(argv, stdin)
        actual = command(argv, stdin, native=True)
        assert actual[0] == reference[0] == status, (argv, reference, actual)
        if structured:
            assert json.loads(actual[1]) == json.loads(reference[1]), (argv, reference, actual)
        else:
            assert actual[1] == reference[1], (argv, reference, actual)
        if error is not None:
            assert actual[2].startswith(error) and reference[2].startswith(error), (argv, reference, actual)
        else:
            assert actual[2] == reference[2], (argv, reference, actual)
        return actual[1]

    def inventory(root):
        return {path.relative_to(root): (path.stat().st_mtime_ns, path.read_bytes())
                for path in root.rglob("*") if path.is_file()}

    group = ["sources", "materials"]
    render = group + ["render", "--design", "acme/booking", "--input", "-"]
    check = group + ["check", "--design", "acme/booking"]
    selection = case.selection()
    data = json.dumps(selection).encode()
    selection_file = case.repo.parent / "selection.json"
    selection_file.write_bytes(data)
    compare(group + ["--help"])
    compare(group + ["render", "--help"])
    compare(group + ["check", "--help"])
    compare(group + ["render"], status=2, error=b"usage: oah sources materials render")
    compare(check + ["--json"], status=1, error=b"OAH_MATERIALS_MISSING:")
    before = inventory(case.repo), inventory(case.sources.state_dir)
    markdown = compare(render, data)
    assert compare(render[:-1] + [str(selection_file)]) == markdown
    assert compare(render + ["--allow-unverified"], data) == markdown
    result = json.loads(compare(render + ["--json"], data, structured=True))
    assert result["text"].encode() == markdown and result["projection"]["part_bytes"] == len(markdown)
    compare(render + ["--json"], b"{", status=1, error=b"OAH_MATERIALS_INVALID:")
    assert before == (inventory(case.repo), inventory(case.sources.state_dir))

    case.save({"materials": markdown.decode()}, "Materials")
    before = inventory(case.repo), inventory(case.sources.state_dir)
    report = json.loads(compare(check + ["--json"], structured=True))
    assert report["overall"] == "current" and report["source_reads"][0]["historical_evidence"] == portable.HISTORICAL
    compare(check)
    unavailable = json.loads(compare(check + ["--revision", "999", "--json"], status=1, structured=True))
    assert unavailable["overall"] == "unknown" and not unavailable["source_reads"]
    assert before == (inventory(case.repo), inventory(case.sources.state_dir))

    (case.repo / "out").mkdir()
    target = case.repo / "out" / "materials.md"
    out_args = render + ["--out", "out/materials.md", "--json"]
    reference = command(out_args, data)
    assert reference[0] == 0 and target.read_bytes() == markdown, reference
    target.unlink()
    env["TMPDIR"] = str(case.repo.parent / "missing" / "temporary")
    actual = command(out_args, data, native=True)
    assert actual[0] == 0 and json.loads(actual[1]) == json.loads(reference[1]), (reference, actual)
    assert target.read_bytes() == markdown
    assert [path.name for path in target.parent.iterdir()] == ["materials.md"]
    assert not Path(env.pop("TMPDIR")).exists()
    compare(out_args, data, status=1, error=b"OAH_MATERIALS_OUTPUT_EXISTS:")
    assert [path.name for path in target.parent.iterdir()] == ["materials.md"]
    assert target.read_bytes() == markdown
    for unsafe in ("../elsewhere.md", str(case.repo.parent / "elsewhere.md")):
        compare(render + ["--out", unsafe], data, status=1, error=b"OAH_MATERIALS_OUTPUT_PATH_INVALID:")
    for missing in ("missing/output.md", "out/missing/nested/output.md"):
        argv = render + ["--out", missing]
        if sys.platform == "win32":
            expected = b"OAH_MATERIALS_OUTPUT_PATH_INVALID: an output parent does not exist " \
                       b"(stage=parent-open, winerror=2) (missing-parent)\n"
            reference = command(argv, data)
            actual = command(argv, data, native=True)
            assert actual == reference == (1, b"", expected), (argv, reference, actual)
        else:
            compare(argv, data, status=1, error=b"OAH_MATERIALS_OUTPUT_PATH_INVALID:")
    assert target.read_bytes() == markdown and not (case.repo.parent / "elsewhere.md").exists()

    saved = case.sources.snapshot(case.sources.head(case.spec).verified.snapshot)
    address = saved["observed"]["release"]["selection"].split(":")[1]
    proof = case.sources.state_dir / "sources" / "selections" / address[:2] / (address + ".json")
    contents = proof.read_bytes()
    try:
        proof.unlink()
        before = inventory(case.sources.state_dir)
        compare(render + ["--json"], data, status=1, error=b"OAH_SOURCES_EVIDENCE_MISSING:")
        compare(check + ["--json"], structured=True)
        assert before == inventory(case.sources.state_dir)
        proof.write_bytes(b"{}\n")
        before = inventory(case.sources.state_dir)
        compare(render + ["--json"], data, status=69, error=b"OAH_SOURCES_STATE_CORRUPT:")
        compare(check + ["--json"], structured=True)
        assert before == inventory(case.sources.state_dir)
    finally:
        proof.write_bytes(contents)

    forged = json.loads(materials.canonical_json(materials.parse(markdown.decode())))
    forged["materials"][0]["license"]["expression"] = "Apache-2.0"
    case.save({"materials": materials.render(forged)}, "Unsupported stored license claim")
    invalid = json.loads(compare(check + ["--json"], status=1, structured=True))
    assert invalid["overall"] == "invalid"
    historical = json.loads(compare(check + ["--revision", "2", "--json"], structured=True))
    assert historical["overall"] == "current"
    case.save({"request": MULTI}, "Multi-organization")
    historical = json.loads(compare(check + ["--revision", "2", "--json"], status=1, structured=True))
    assert historical["overall"] == "needs-review"
    assert not (case.repo.parent / "unused-oah-home").exists()


case = MaterialsCase()
if sys.argv[1:2] == ["--cli"]:
    case.shared_state = True
try:
    case.setUp()
    if sys.argv[1:] == ["--build"]:
        build_fixtures(case)
    elif sys.argv[1:] == ["--check"]:
        check_fixtures(case)
    elif sys.argv[1:] == ["--adapter"]:
        adapter_fixtures(case)
    elif sys.argv[1:2] == ["--cli"]:
        cli_fixtures(case, sys.argv[2])
    else:
        fixtures(case)
finally:
    case.doCleanups()
