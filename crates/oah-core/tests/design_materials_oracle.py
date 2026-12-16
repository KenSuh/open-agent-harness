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
from oah.design.sources.adapters import Transport
from oah.design.sources.check import Sources
from oah.design.sources.model import build_spec
from tests.helpers import make_tmp_dir
from tests.test_design_materials import LOCATOR, MULTI, MaterialsCase
from tests.test_design_sources import Pages


def emit(name, record, *, inline_offset=None):
    materials._validate(record)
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
    emit("authored-ko", materials.build(local, case.sources, view=view, allow_unverified=True, now=now,
                                       title="Title | 한글\\🧪\t\u0085\u2028\u202e").record)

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

    case.save({"materials": built.text}, "Materials")
    case.save({"request": MULTI}, "Change the input")
    carry = materials.resolution_template(case.saved_text(), sources, case.view(), "storage", kind="carry")
    carry.update(reason="Reviewed both inputs", actor="reviewer", at=case.clock.now().isoformat())
    carry_record = materials.build(dict(selected, resolutions=[carry]), sources, view=case.view(),
                                   now=case.clock.now()).record
    emit("carry-en", carry_record)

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


case = MaterialsCase()
try:
    case.setUp()
    fixtures(case)
finally:
    case.doCleanups()
