import base64
import contextlib
import dataclasses
import datetime
import json
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

PIN = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE = Path(sys.argv[1]).resolve() / "src"
for name in ("model.py", "store.py", "pages.py", "fs.py"):
    rel = f"src/oah/design/{name}"
    if (SOURCE.parent / rel).read_bytes() != subprocess.check_output(["git", "show", f"{PIN}:{rel}"]):
        raise RuntimeError(f"{rel} differs from {PIN}")

sys.path.insert(0, str(SOURCE))
from oah.design import fs, model, store

NOW = datetime.datetime(2026, 1, 2, 3, 4, 5, tzinfo=datetime.timezone.utc)
PROJECT = "acme"
UID = "a" * 32
PROJECT_FILE = model.file_bytes(
    model.ProjectRecord(PROJECT, UID, "ACME", 1, (), "refs/heads/main", model.iso(NOW), "register").to_json()
)


class MemoryReader:
    def __init__(self):
        self.files = {fs.project_record_rel(PROJECT): PROJECT_FILE}

    def read(self, rel):
        return self.files.get(rel)

    def read_many(self, rels):
        return {rel: self.read(rel) for rel in rels}

    def list_dir(self, rel):
        prefix = rel + "/"
        return sorted({name[len(prefix):].split("/", 1)[0] for name in self.files if name.startswith(prefix)})


class MemoryStore(store.DesignStore):
    def __init__(self):
        root = Path("/synthetic")
        reader = MemoryReader()
        super().__init__(SimpleNamespace(root=root, common_dir=root / ".git"),
                         store.WikiSettings(dir="wiki"), root / "state", now=lambda: NOW, reader=reader)
        self.files = reader.files
        self.journal = None

    @contextlib.contextmanager
    def _session(self):
        yield

    def _require_authority(self, project):
        return project.authority

    def _page_rel(self, project, design):
        return f"wiki/{project}/{design}.md"

    def _read_page(self, rel):
        return None

    def _plan(self, *args, **kwargs):
        return store._Plan()

    def _preflight_log(self, key, title, body, today):
        return {}

    def _run(self, journal, fault, result):
        self.journal = journal
        files, (path, _, after) = self._rebuild(journal)
        self.files.update(files)
        self.files[path] = after
        return result


def decode_file(data):
    return base64.b64decode(data).decode()


def encoded_revision(info, files, pointer):
    return dict(file=decode_file(files[0]["data"]), pointer=pointer, digest=info.digest,
                identifier=info.manifest, parts=[[part["part"], decode_file(part["data"])] for part in files[1:]])


def encoded_acceptance(info, data, pointer):
    return dict(file=data, pointer=pointer, digest=info.digest, identifier=info.record)


cases = []
mem = MemoryStore()


def run(action, **params):
    design = params.pop("design", "booking")
    at = NOW + datetime.timedelta(seconds=len(cases) + 1)
    mem._now = lambda: at
    params.setdefault("event", f"event-{len(cases) + 1}")
    params.setdefault("reason", " \t결정 🌿 ")
    preview = {}
    if action == "save":
        record = store.load_design(mem.reader, store.load_project(mem.reader, PROJECT), design)
        texts = store.read_texts(mem.reader, record.current)
        preview["previous_request"] = texts.get("request")
        texts.update(params.get("parts", {}))
        for name in params.get("drop", []):
            texts.pop(name)
        preview["parts"] = texts
    mem.journal = None
    try:
        result = getattr(mem, action)(PROJECT, design, today=NOW.date(), **params)
        if mem.journal is None:
            expected = {"status": result.action}
        else:
            files = mem.journal["files"]
            pointer = decode_file(mem.journal["pointer"]["after"])
            data = decode_file(files[0]["data"])
            if action == "accept":
                info = model.AcceptanceInfo.from_json(json.loads(data), "acceptance")
                preview["number"] = str(info.sequence)
                expected = encoded_acceptance(info, data, pointer)
            else:
                info = model.RevisionInfo.from_json(json.loads(data), "revision")
                preview["number"] = str(info.revision)
                expected = encoded_revision(info, files, pointer)
    except model.DesignError as error:
        expected = {"error": error.code}
    cases.append({**params, **preview, "action": action, "design": design, "at": model.iso(at),
                  "expected": expected})
    return expected


first = run("new", title='\x1c설계 "plan" \\ α 🌿\u3000', parts={
    "zebra": "e\u0301\r\n", "aaa": "\ufeff본문\r마지막\r\n\n",
    "design": "안녕하세요 🌿\r\n\r\n", "request": "원문\n",
})
saved = run("save", expect_revision=1, expect_digest=first["digest"], title=" 다음 설계 ",
            parts={"design": "v2\r\n", "request": "원문\n덧붙임\n"}, drop=["zebra"])
run("accept", revision=1, digest=first["digest"])
later = run("save", expect_revision=2, expect_digest=saved["digest"], parts={"aaa": "v3\n"})
run("accept", revision=3, digest=later["digest"])
run("accept", revision=3, digest=later["digest"])
run("accept", revision=1, digest=first["digest"])
run("accept", revision=2, digest=first["digest"])
run("accept", revision=42, digest=first["digest"])
run("save", expect_revision=2, expect_digest=saved["digest"], title="stale read")
run("save", expect_revision=3, expect_digest=saved["digest"], title="wrong digest")
run("save", expect_revision=3, expect_digest=later["digest"], parts={"request": "rewritten"})
run("save", expect_revision=3, expect_digest=later["digest"], parts={"design": "v2\n"})
run("save", expect_revision=3, expect_digest=later["digest"], origin="nul", title="wrong origin")
run("save", expect_revision=3, expect_digest=later["digest"], event="event-2", title="reused event")
for title, parts, event in [
    ("two\nlines", {"design": "text"}, "bad-title"),
    ("missing design", {"other": "text"}, "missing-design"),
    ("part ID", {"design": "text", "con": "reserved"}, "bad-part"),
    ("control", {"design": "NUL\0"}, "bad-control"),
    ("marker", {"design": "ordinary\n\u3000<!-- oAh:any"}, "bad-marker"),
    ("empty", {"design": "\x1c\u3000"}, "empty-part"),
    ("event", {"design": "text"}, "-invalid"),
]:
    run("new", design="bad-input", title=title, parts=parts, event=event)


def large_revision(number, parent, title, text):
    design, event, reason = "large", f"large-{number % 100}", "Large"
    at = model.iso(NOW + datetime.timedelta(seconds=number % 100))
    parts = {"design": text}
    digests = {"design": model.text_digest(text)}
    info = model.RevisionInfo.build(
        project=PROJECT, uid=UID, design=design, revision=number, parent=parent,
        digest=model.content_digest(UID, PROJECT, design, title, digests), title=title, parts=digests,
        reason=reason, origin="new" if parent is None else "save", event=event, at=at,
    )
    fields = dict(action="new" if parent is None else "save", design=design, at=at, event=event, reason=reason,
                  title=title, parts=parts, number=str(number))
    return model.RevisionInfo.from_json(info.to_json(), "large"), fields, store.DesignStore._revision_files(info, parts)


def accept_large(info, pointer, sequence, previous):
    accept = model.AcceptanceInfo.build(
        project=info.project, uid=info.uid, design=info.design, revision=info.revision,
        digest=info.digest, manifest=info.manifest, sequence=sequence, previous=previous,
        reason="Large", at=model.iso(NOW + datetime.timedelta(seconds=sequence % 100)),
        event=f"accept-{sequence % 100}",
    )
    accept = model.AcceptanceInfo.from_json(accept.to_json(), "large")
    new_pointer = dataclasses.replace(pointer, accepted=(sequence, info.revision, info.digest, accept.record))
    cases.append(dict(action="accept", design=info.design, revision=str(info.revision), digest=info.digest,
                      number=str(sequence), at=accept.at, reason=accept.reason, event=accept.event,
                      expected=encoded_acceptance(accept, model.file_bytes(accept.to_json()).decode(),
                                                  model.file_bytes(new_pointer.to_json()).decode())))
    return accept, new_pointer


large = 10**4299 + 10**90 + 8
info, fields, files = large_revision(large, None, "Large title", "large one\n")
pointer = model.Pointer(info.project, info.uid, info.design, info.at, (info.revision, info.digest, info.manifest), None)
cases.append(dict(fields, expected=encoded_revision(info, files, model.file_bytes(pointer.to_json()).decode())))
accepted, pointer = accept_large(info, pointer, large + 1, None)
child, fields, files = large_revision(large + 2, (info.revision, info.manifest), "Large title", "large two\n")
pointer = dataclasses.replace(pointer, current=(child.revision, child.digest, child.manifest))
cases.append(dict(fields, expect_revision=str(info.revision), expect_digest=info.digest,
                  expected=encoded_revision(child, files, model.file_bytes(pointer.to_json()).decode())))
accept_large(child, pointer, large + 5, (accepted.sequence, accepted.record))

print(json.dumps({"project": PROJECT_FILE.decode(), "cases": cases}, ensure_ascii=False))
