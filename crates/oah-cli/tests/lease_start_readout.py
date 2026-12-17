import base64
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
from unicodedata import normalize


def canonical(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))


def sha(data: bytes) -> str:
    return "sha256:" + hashlib.sha256(data).hexdigest()


def saved_digest(value) -> str:
    return sha((json.dumps(value, ensure_ascii=False, sort_keys=True, indent=1) + "\n").encode())


def release_records(spec_digest: str, registration: str, original: bytes) -> tuple[
    dict[str, object], dict[str, object], dict[str, object]
]:
    digest = sha(original)[7:]
    release_observation: dict[str, object] = dict(kind="oah-release-observation", version=1, spec_digest=spec_digest,
                               metadata_digest=sha(b"Fixture metadata"), release_id=1, tag="v1.0.0", notes=None)
    release: dict[str, object] = dict(id=1, tag="v1.0.0", notes=None, tag_object="d" * 40, commit="c" * 40,
                   tree=sha(b"Fixture tree"), metadata_digest=release_observation["metadata_digest"],
                   release_observation=saved_digest(release_observation))
    selection: dict[str, object] = dict(kind="oah-release-selection", version=2, source_registration=registration, spec_digest=spec_digest,
                     policy=dict(version="release-selection-v2"),
                     selected=dict(release_id=release["id"], tag=release["tag"], tag_object=release["tag_object"],
                                   peeled_commit=release["commit"], fetched_commit=release["commit"],
                                   tree_digest=release["tree"], release_observation_digest=release["release_observation"]),
                     originals=dict(advertisements=[dict(round=1, chunks=[digest])],
                                    metadata=[dict(chunks=[digest], bytes=len(original), sha256=digest)]),
                     ref_observations=[dict(round=1, bytes=len(original), raw_sha256=digest)])
    return release_observation, release, selection


def materials(original: bytes, *, historical="verified", narrative="Choose the café catalog.", provider="github",
              encoded_data: bytes | None = None, release_track: bool = False) -> dict[str, object]:
    original_sha = sha(original)[7:]
    files = [dict(path="README.md", mode="100644", blob="b" * 40, size=len(original), sha256=original_sha)]
    spec = dict(provider="github", locator="https://github.com/example/fixture", track="commit", tag_prefix="",
                channel="stable", ref="HEAD", paths=["README.md"], manifest_path=None, release_order="",
                selection_policy=None, verification_policy="source-verification-v1")
    observed: dict[str, object] = dict(commit="c" * 40, ref="HEAD", release=None)
    kind, location, document = "selected-file", "README.md", None
    if provider == "http":
        spec.update(provider="http", locator="https://example.test/fixture", track="doc", paths=[], ref="")
        files = []
        observed = dict(commit=None, ref=None, release=None)
        document = dict(sha256=original_sha, bytes=len(original), text_sha256=original_sha, text_bytes=len(original))
        kind, location = "document-body", "document.sha256"
    if release_track:
        spec.update(track="release", ref="", release_order="auto", selection_policy="release-selection-v2")
    spec_digest = sha(canonical(spec).encode())
    source = dict(spec, id="fixture")
    registration = "a" * 32
    release_observation, release, selection = (
        release_records(spec_digest, registration, original) if release_track else (None, None, None)
    )
    selection_digest = saved_digest(selection) if selection is not None else None
    if release is not None:
        release["selection"] = selection_digest
    observed["release"] = release
    manifest = dict(version=1, kind="oah-source-snapshot", spec=spec, spec_digest=spec_digest,
                    content_key=sha(canonical(files).encode()), files=files, license=None, document=document,
                    notices=[], observed=observed, verified=True, problems=[])
    snapshot = saved_digest(manifest)
    times = dict.fromkeys(("attempted_at", "observed_at", "confirmed_at", "verified_at"), "2026-01-01T12:00:00+00:00")
    observation = dict(version=1, kind="oah-source-observation", outcome="established", head_generation=1,
                       source=dict(id=source["id"], registration=registration, spec_digest=spec_digest),
                       snapshot=snapshot, previous=None, selection_observation=selection_digest,
                       verification_policy=spec["verification_policy"], **times)
    observation_digest = saved_digest(observation)
    provenance: dict[str, object] = dict(claim="local-observation", registration=registration, observation=observation,
                      observation_digest=observation_digest, release_observation=None, release_observation_digest=None)
    if release is not None:
        provenance.update(release_observation=release_observation,
                          release_observation_digest=release["release_observation"],
                          selection=selection, selection_digest=selection_digest)
    blobs = [dict(id=sha(original), kind=kind, path_or_field=location, encoding="base64",
                  bytes=len(original), sha256=original_sha,
                  data=base64.b64encode(original if encoded_data is None else encoded_data).decode())]
    external = dict(version=1, kind="oah-portable-evidence", source=source, spec_digest=spec_digest,
                    snapshot=dict(digest=snapshot, manifest=manifest), provenance=provenance, blobs=blobs)
    reviewed: dict[str, object] = dict(files=files, commit=observed["commit"], ref=observed["ref"])
    if release is not None:
        reviewed.update(tree=release["tree"], tag_object=release["tag_object"])
    material = dict(id="fixture", source=source, snapshot=snapshot, spec_digest=spec_digest,
                    portable_evidence_id=sha(canonical(external).encode()),
                    checked=dict(historical=historical, observation=observation_digest, **times),
                    reviewed=reviewed, release=release)
    return dict(version=2, lang="en", narrative=narrative, decision_inputs={"ratio": 1.0, "epsilon": 1e-7},
                decisions=[], materials=[material], stacks=[], portable_evidence=[external])


def framed(body: str) -> str:
    return "## Materials\nThe local catalog fixture.\n```oah-materials\n" + body + "\n```\n"


def wire_text(text: str, windows_client: bool) -> str:
    return text.replace("\n", "\r\n") if windows_client else text


def compare_readouts(repo: Path, setup, git_run, write, packet, capture, clients) -> dict[str, dict[str, object]]:
    original = b"Synthetic public catalog entry.\n" * 6500
    short = framed(canonical(materials(b"A public notice.\n")))
    large = framed(canonical(materials(original)))
    stale = framed(canonical(materials(original, historical="stale")))
    edited = framed(json.dumps(materials(original), ensure_ascii=False, sort_keys=True))
    duplicate = framed(canonical(materials(b"Public.\n"))[:-1] + ',"version":2}')
    unscreenable = framed(canonical(materials(b"Synthetic\x00control.\n")))
    decoded_privacy = framed(canonical(materials(b"PASSWORD = example-fixture-value\n")))
    placeholder = framed(canonical(materials(b"PASSWORD = ${EXAMPLE_PLACEHOLDER}\n")))
    too_long = framed(canonical(materials(b"x" * 210_000 + b"\n")))
    still_large = framed(canonical(materials(original, narrative="Semantic field text. " * 14_000)))
    forged = materials(original, encoded_data=b"F" + original[1:])
    too_many = dict(forged, portable_evidence=[dict(blobs=[dict(data="")] * 513)])
    cases = (
        ("short", short, "whole"), ("large", large, "preview"), ("shared", large, "preview"),
        ("stale", stale, "none"), ("edited", edited, "none"), ("duplicate", duplicate, "refused"),
        ("controls", unscreenable, "refused"), ("codec", too_long, "none"),
        ("semantic-budget", still_large, "none"),
        ("http", framed(canonical(materials(original, provider="http"))), "preview"),
        ("decoded-privacy", decoded_privacy, "refused"), ("placeholder", placeholder, "whole"),
        ("forged-original", framed(canonical(forged)), "none"),
        ("entry-bound", framed(canonical(too_many)), "limited"),
        ("mixed", large, "preview"), ("bundle-budget", "Budget fixture.\n", "none"),
        ("github-release", framed(canonical(materials(original, release_track=True))), "preview"),
    )
    data_path = repo / ".oah-design-data"
    state = repo / ".git/oah"
    packet_path = ".oah/tasks/task/PACKET.md"
    design_store = repo / ".oah/designs/acme"
    uid = json.loads((design_store / "project.json").read_bytes())["uid"]
    common = normalize("NFC", (repo / ".git").resolve().as_posix())
    identity = dict(repo_common_identity=sha(common.encode("utf-8")),
                    task_id="task", task_instance_id="b" * 32)

    evidence = {}
    for name, text, mode in cases:
        design = f"readout-{name}"
        shared = name == "shared"
        write("fixture-ignored", "Accepted catalog design.\n" if shared else text)
        parts = {"materials": text} if shared else {}
        if name == "mixed":
            parts["edited"] = framed(json.dumps(materials(b"Small original.\n"), ensure_ascii=False, sort_keys=True))
        if name == "bundle-budget":
            parts = {
                f"datum-{n}": framed(canonical(materials(f"Public catalog {n}.\n".encode() * 22_000)))
                for n in range(5)
            }
        extra = []
        for part_name, part_text in parts.items():
            file = f"public-material-fixture-{part_name}"
            write(file, part_text)
            extra.extend(("--part", f"{part_name}={file}"))
        setup("design", "new", "acme", design, "--title", name, "--file", "fixture-ignored", *extra)
        records = design_store / design / "revisions"
        accepted = json.loads((records / "r1/revision.json").read_bytes())["digest"]
        setup("design", "accept", "acme", design, "--revision", "1", "--digest", accepted, "--reason", "Approved")
        draft = ()
        if shared:
            write("fixture-ignored", "New draft catalog design.\n")
            setup("design", "save", "acme", design, "--expect-revision", "1", "--expect-digest", accepted,
                  "--reason", "Draft change", "--file", "fixture-ignored")
            working = json.loads((records / "r2/revision.json").read_bytes())["digest"]
            draft = ("--draft-revision", "2", "--draft-digest", working, "--draft-reason", "Viewed draft")
        section = f"## Design\n\n- design: acme/{design}\n- project uid: {uid}\n- revision: 1\n- digest: {accepted}\n\n"
        write(packet_path, packet(design=section))
        git_run(repo, "add", ".oah", "docs/wiki")
        git_run(repo, "commit", "-qm", design)

        results = []
        for binary, env in clients:
            state.mkdir(exist_ok=True)
            event = dict(event="design_origin", task="task", design_schema=2, task_identity=identity,
                         origin=dict(status="linked", packet_design=dict(project="acme", design=design, uid=uid,
                                                                          revision=1, digest=accepted)))
            log = state / "events.jsonl"
            log.write_text(canonical(event) + "\n", encoding="utf-8")
            index = repo / ".git/index"
            before = (log.read_bytes(), index.read_bytes())
            command = [*binary, "start", "--task", "task", "--agent", "codex", "--packet", packet_path]
            result = capture([*command, *draft, "--json"], cwd=repo, env=env)
            assert not data_path.exists() and not (state / "transaction.json").exists(), name
            if mode in ("refused", "limited"):
                assert result["code"] == 1 and result["stdout"] == "", (name, result)
                diagnostic = "OAH_DESIGN_REFERENCE_UNAVAILABLE" if mode == "refused" else "OAH_DESIGN_CONTEXT_TOO_LARGE"
                assert result["stderr"].startswith(diagnostic + ":"), (name, result)
                assert not (state / "leases.json").exists() and before == (log.read_bytes(), index.read_bytes()), name
                results.append(result)
            else:
                assert result["code"] == 0, (name, result)
                context = json.loads(result["stdout"])["design_context"]
                assert_context(name, mode, context, text, original)
                raw = capture(command, cwd=repo, env=env)
                assert raw["code"] == 0 and raw["stderr"] == "", (name, raw)
                suffix = context["block"] or f"OAH_DESIGN_CONTEXT_NOT_DELIVERED: {context['plan']}\n"
                windows_client = os.name == "nt" or env.get("OS") == "Windows_NT"
                expected_wire_suffix = wire_text(suffix, windows_client)
                actual = raw["stdout"]
                assert actual.endswith(expected_wire_suffix), (
                    name, binary, "Windows" if windows_client else "POSIX",
                    f"actual tail={actual[-700:]!r}",
                    f"expected suffix={expected_wire_suffix[-700:]!r}",
                )
                if shared:
                    info = context["record"]
                    ack = info["task"]["draft_ack"]
                    context["block"] = context["block"].replace(ack["at"], "<ack-time>")
                    ack["at"] = ack["decision_id"] = "<ack>"
                    info["fingerprint"] = "<fingerprint>"
                    info["block_bytes"] = info["transport"]["block_bytes"] = len(context["block"].encode())
                    info["block_sha256"] = info["transport"]["block_sha256"] = sha(context["block"].encode())
                results.append(context)
            shutil.rmtree(state)
        reference, native = results
        for field, expected in reference.items():
            assert native.get(field) == expected, (name, field, repr(expected)[:700], repr(native.get(field))[:700])
        assert native.keys() == reference.keys(), name
        evidence[name] = native
    return evidence


def assert_context(name: str, mode: str, context, text: str, original: bytes) -> None:
    info = context["record"]
    block = context["block"]
    assert not context["delivered"] and not info["delivered"], name
    assert info["inline_complete"] == context["offered"] == (mode != "none"), name
    if mode == "none":
        assert block is None and info["included"] == [] and info["block_sha256"] is None, name
        assert all(item["reason"] == "over-budget" for item in info["omitted"]), name
        assert "Reference delivery is not possible either" in context["plan"], name
        if name == "bundle-budget":
            assert "the reference bundle is " in context["plan"] and "bytes, over 4194304" in context["plan"], name
        return
    assert info["block_bytes"] == len(block.encode()) <= info["limit"], name
    assert info["block_sha256"] == sha(block.encode()) and context["plan"] is None, name
    if mode == "whole":
        assert text in block and info["receiving"]["references_offered"] == 0, name
        return
    wire = info["transport"]
    plan = wire["read_plan"]
    manifest = {key: plan[key] for key in ("version", "target_identity", "files")}
    assert plan["manifest_sha256"] == plan["bundle_identity"] == sha((canonical(manifest) + "\n").encode()), name
    assert {item["sha256"] for item in plan["files"]} == {sha(original), sha(text.encode())}, name
    assert wire["receiving"] == info["receiving"] and wire["receiving"]["references_offered"] == 1, name
    match = re.search(r"`{3,}oah-materials-projection\n([^\n]+)", block)
    assert match is not None, name
    projected = json.loads(match[1])
    blob = projected["portable_evidence"][0]["blobs"][0]
    assert blob["data"] == dict(oah_read=sha(original)[7:], bytes=len(original), sha256=sha(original)), name
    blob["data"] = base64.b64encode(original).decode()
    assert framed(canonical(projected)) == text, name
    if name == "shared":
        assert info["shared"] == [dict(revision=2, part="materials", digest=sha(text.encode()), same_as=1)], name
        assert [(part["revision"], part["part"]) for part in info["included"]] == [
            (1, "design"), (1, "materials"), (2, "design"),
        ], name
    if name == "mixed":
        assert len(wire["problems"]) == 1 and wire["problems"][0].startswith("part edited r1: "), name
        assert [(part["part"], part["mode"]) for part in info["included"]] == [
            ("design", "materials-projection"), ("edited", "whole-inline"),
        ], name
