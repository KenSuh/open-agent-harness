import base64
import copy
import dataclasses
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
from urllib.parse import quote


PIN = "a02ace8a61a86562eced2d32a093739584f47150"
repo = Path(__file__).resolve().parents[3]
archive = subprocess.check_output(
    ["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf", "archive", PIN, "src/oah"], cwd=repo,
)
source = tempfile.TemporaryDirectory(prefix="oah-portable-oracle-")
with tarfile.open(fileobj=io.BytesIO(archive)) as files:
    files.extractall(source.name, filter="data")
sys.path.insert(0, str(Path(source.name) / "src"))

from oah.design.sources import gitref, portable, release, web
from oah.design.sources.model import build_spec
from oah.design.sources.state import canonical, digest_of, record_digest, sha256_hex


NOW = "2026-01-01T00:00:00+00:00"
REGISTRATION = "1" * 32
COMMIT = "a" * 40
TREE = digest_of({})


def fixture(track, *, order="auto", more_tags=False, tag_prefix=""):
    blobs = {}

    def put(data):
        sha = sha256_hex(data)
        blobs[sha] = data
        return sha

    locator = "https://example.com/docs" if track == "doc" else "https://github.com/example/library"
    spec = build_spec(url=locator, track=track, tag_prefix=tag_prefix,
                      release_order=None if track != "release" else order,
                      paths=[] if track == "doc" else ["src/한.txt"],
                      manifest_path=None if track == "doc" else "package.json")
    spec = dataclasses.replace(spec, registration=REGISTRATION)
    body = b"\x00\x81\r\n"
    document_text = "Read me ☁\n```oah-materials\n".encode()
    first = dict(path="src/한.txt", mode="100644", blob=COMMIT, size=len(body), sha256=put(body))
    evidence = None
    document = None
    observed: dict[str, object] = dict(commit=None if track == "doc" else COMMIT, ref=spec.ref, tree=TREE, release=None)
    selection = release_record = None
    if track == "doc":
        document = dict(url=spec.locator, final_url=spec.locator, status=200, content_type="text/plain",
                        charset="utf-8", bytes=len(body), sha256=first["sha256"],
                        text_bytes=len(document_text), text_sha256=put(document_text))
    else:
        package = b'{"license":" MIT "}'
        notice = dict(path="NOTICE", blob=COMMIT, size=len(body), sha256=first["sha256"])
        evidence = dict(scopes=[], files=[], notices=[notice], problems=[],
                        declared=dict(path="package.json", field="license", value="MIT"),
                        manifest=dict(path="package.json", blob=COMMIT, size=len(package), sha256=put(package)))
    if track == "release":
        target = tag_prefix + "v1.2.3+cpu"
        alternative = tag_prefix + "v1.2.3+gpu"
        tags = [target, alternative, tag_prefix + "v2.0.0", tag_prefix + "v3.0.0-rc.1"]
        if more_tags:
            tags.extend(tag_prefix + f"tag-{i}" for i in range(21))
        raw = "".join(f"{COMMIT}\trefs/tags/{tag}\r\n" for tag in tags).encode()
        raw += f"{COMMIT}\trefs/tags/{target}^{{}}\n".encode()
        refs = gitref.parse(raw, tags_only=True)
        notes = "Full release notes ☁\r\n"
        fields = dict(id=17, tag_name=target, draft=False, prerelease=False,
                      created_at="2025-01-01T00:00:00Z", published_at="2025-01-02T00:00:00Z",
                      updated_at=None, html_url="https://example.com/release", body=notes)
        old = dict(fields, id=18, tag_name=alternative, published_at="2025-01-01T00:00:00Z", body=None)
        unpublished = dict(fields, id=19, tag_name=tags[2], draft=True, published_at=None)

        def get(url, **unused):
            tag_url = "/releases/tags/" + quote(target, safe="")
            if url.endswith("/releases?per_page=100"):
                data = [old, unpublished, fields]
            elif url.endswith((tag_url, "/releases/17")):
                data = fields
            elif url.endswith("/releases/tags/" + quote(alternative, safe="")):
                data = old
            elif url.endswith("/releases/tags/" + quote(tags[2], safe="")) and order != "auto":
                data = unpublished
            else:
                raise web.WebFailure("not-found", 404)
            return web.WebResult(200, url, {}, canonical(data))

        selector = release.Selector(
            spec, api_base="https://api.github.com", git_url=spec.locator, getter=get,
            policy=lambda size, timeout: web.WebPolicy(max_bytes=size, timeout=timeout), deadline=600, timeout=30,
            put_blob=put, clock=lambda: 0.0, wall=lambda: NOW,
            advertiser=lambda *_args, **_kwargs: gitref.Advertisement(raw, len(refs), NOW, NOW, refs),
        )
        selector.observe(None)
        selector.confirm()
        selector.content = {"commit": COMMIT, "tree": TREE}
        selector.outcome = "latest-observed"
        release_record = selector.release_observation_record(put(notes.encode()))
        selector.release_observation = record_digest(release_record)
        selection = selector.record()
        observed["release"] = dict(id=fields["id"], tag=fields["tag_name"], tag_object=COMMIT, commit=COMMIT,
                                   tree=TREE, prerelease=False, published_at=fields["published_at"],
                                   metadata_digest=release_record["metadata_digest"], notes=release_record["notes"],
                                   release_observation=selector.release_observation, selection=record_digest(selection))
    manifest = dict(version=1, kind="oah-source-snapshot", spec=spec.verification(), spec_digest=spec.spec_digest,
                    content_key=digest_of({"track": track}), notices=[], problems=[], verified=True,
                    files=[] if track == "doc" else [first], license=evidence, observed=observed, document=document)
    snapshot = record_digest(manifest)
    observation = dict(version=1, kind="oah-source-observation",
                       source=dict(id=spec.id, spec_digest=spec.spec_digest, registration=REGISTRATION),
                       outcome="established", attempted_at=NOW, observed_at=NOW, confirmed_at=NOW, verified_at=NOW,
                       snapshot=snapshot, head_generation=1, selection_observation=None if selection is None else
                       record_digest(selection), verification_policy=spec.verification()["verification_policy"], previous=None)
    inputs = dict(source_id=spec.id, spec=spec.verification(), manifest=manifest, snapshot=snapshot,
                  registration=REGISTRATION, observation=observation, release_observation=release_record,
                  selection=selection)
    return inputs, blobs


def expected(function):
    try:
        return {"ok": function()}
    except portable.PortableError as error:
        return {"error": str(error), "code": error.code}


def encoded(blobs):
    return {sha: base64.b64encode(data).decode() for sha, data in blobs.items()}


def emit_build(name, inputs, blobs):
    result = expected(lambda: canonical(portable.build(**inputs, read=blobs.get)).decode())
    print(json.dumps(dict(name=name, inputs=inputs, bytes=encoded(blobs), expected=result)))
    if "ok" in result:
        return json.loads(result["ok"])


def emit_verify(name, envelope):
    def verify():
        result = portable.verify(envelope)
        return dict(ident=result.ident, source_id=result.source_id, spec=result.spec, spec_digest=result.spec_digest,
                    snapshot=result.snapshot, manifest=result.manifest, observation=result.observation,
                    release_observation=result.release_observation, selection=result.selection, blobs=encoded(result.blobs),
                    times=result.times())

    print(json.dumps(dict(name=name, envelope=envelope, expected=expected(verify),
                          ident=portable.envelope_id(envelope), payload=portable.payload_bytes(envelope),
                          uses=expected(lambda: portable.uses(envelope["snapshot"]["manifest"],
                                                             envelope["provenance"]["selection"])))))


def reseal(envelope):
    manifest = envelope["snapshot"]["manifest"]
    provenance = envelope["provenance"]
    if provenance["selection"] is not None:
        selected = record_digest(provenance["selection"])
        provenance["selection_digest"] = manifest["observed"]["release"]["selection"] = selected
    snapshot = record_digest(manifest)
    envelope["snapshot"]["digest"] = snapshot
    observation = provenance["observation"]
    if observation:
        observation["snapshot"] = snapshot
        provenance["observation_digest"] = record_digest(observation)


def alter(name, envelope, mutate, *, seal=False):
    envelope = copy.deepcopy(envelope)
    mutate(envelope)
    if seal:
        reseal(envelope)
    emit_verify(name, envelope)


for name, (inputs, blobs) in [
    ("commit", fixture("commit")),
    ("document", fixture("doc")),
    ("release-semver", fixture("release")),
    ("release-published", fixture("release", order="published", tag_prefix="library/")),
    ("release-short-list", fixture("release", order="published", more_tags=True)),
]:
    envelope = emit_build("build-" + name, inputs, blobs)
    assert envelope is not None
    emit_verify("verify-" + name, envelope)
    if name == "commit":
        missing = dict(blobs)
        sha = envelope["blobs"][0]["sha256"]
        del missing[sha]
        emit_build("build-missing-original", inputs, missing)
        emit_build("build-mismatched-original", inputs, dict(blobs, **{sha: b"other"}))
        emit_build("build-snapshot-digest", dict(inputs, snapshot=digest_of({})), blobs)
        alter("missing-original", envelope, lambda e: e["blobs"].pop(0))
        alter("duplicate-original", envelope, lambda e: e["blobs"].append(e["blobs"][0]))
        alter("blob-path", envelope, lambda e: e["blobs"][0].update(path_or_field="different"))
        alter("blob-role", envelope, lambda e: e["blobs"][0].update(kind="notice"))
        alter("blob-digest", envelope, lambda e: e["blobs"][0].update(data="YQJhYQ=="))
        alter("blob-size", envelope, lambda e: e["blobs"][0].update(bytes=5))
        alter("noncanonical-base64", envelope, lambda e: e["blobs"][0].update(data="AIEHCh=="))
        alter("bad-base64", envelope, lambda e: e["blobs"][0].update(data="AIEHCh=!"))
        alter("redundant-padding", envelope, lambda e: e["blobs"][0].update(data="AAAA===="))
        alter("observation-digest", envelope, lambda e: e["provenance"].update(observation_digest=None))
        alter("spec-digest", envelope, lambda e: e.update(spec_digest=digest_of({})))
        alter("snapshot-digest", envelope, lambda e: e["snapshot"].update(digest=digest_of({})))
        alter("file-size", envelope, lambda e: e["snapshot"]["manifest"]["files"][0].update(size=0), seal=True)
        alter("file-membership", envelope, lambda e: e["snapshot"]["manifest"].update(files=[7]), seal=True)
        alter("declared-license", envelope,
              lambda e: e["snapshot"]["manifest"]["license"]["declared"].update(value="BSD"), seal=True)
    elif name == "document":
        alter("unobserved-document", envelope, lambda e: e["provenance"].update(observation=None, observation_digest=None))
        alter("document-original-missing", envelope, lambda e: e["blobs"].pop())
        alter("selection-without-release", envelope, lambda e: e["provenance"].update(selection={}))
    elif name == "release-semver":
        alter("missing-release-observation", envelope, lambda e: e["provenance"].update(release_observation=None))
        alter("missing-release-selection", envelope, lambda e: e["provenance"].update(selection=None))
        alter("release-winner", envelope,
              lambda e: e["provenance"]["selection"]["selected"].update(release_id=9), seal=True)
        alter("release-budget", envelope,
              lambda e: e["provenance"]["selection"]["budget"].update(requests_used=1), seal=True)
        alter("release-originals-extra-field", envelope,
              lambda e: e["provenance"]["selection"]["originals"].update(extra=[]), seal=True)
        alter("release-window-start-missing", envelope,
              lambda e: e["provenance"]["selection"]["window"].pop("started_at"), seal=True)
        alter("release-budget-deadline-missing", envelope,
              lambda e: e["provenance"]["selection"]["budget"].pop("deadline_remaining"), seal=True)
        alter("release-advertisement", envelope,
              lambda e: e["provenance"]["selection"]["ref_observations"][1].update(rows=1), seal=True)
        alter("release-metadata", envelope,
              lambda e: e["provenance"]["selection"]["originals"]["metadata"][0].update(endpoint="/releases/17"), seal=True)
        alter("release-original-missing", envelope, lambda e: e["blobs"].pop())
