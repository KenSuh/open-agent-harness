import copy
import datetime as dt
import hashlib
import json
import sys
import tempfile
from pathlib import Path
from types import SimpleNamespace


SOURCE = Path(sys.argv[1]).resolve() / "src"
PINS = {
    "oah/design/model.py": "1010a5c16e2e767ba6a233e420f65b480dca9de656e4e53121a89db110bfd99a",
    "oah/design/store.py": "c09ec27c9bc45fce795d5662c5be6fcf52bba41b03711db7bf8980d5fa04d127",
    "oah/design/fs.py": "7c6f89c1272d14281c0a6c2a7e3bc56bef70bfa07abd05b4a077ce8c6bcd5481",
}
if sys.implementation.name != "cpython" or sys.version_info[:2] != (3, 14):
    raise RuntimeError("expected CPython 3.14")
for name, pin in PINS.items():
    if hashlib.sha256((SOURCE / name).read_bytes()).hexdigest() != pin:
        raise RuntimeError(f"unexpected 1.7.14 input: {name}")
sys.path.insert(0, str(SOURCE))
from oah.design import fs, model, store


PROJECT = fs.project_record_rel("acme")
POINTER = fs.pointer_rel("acme", "booking")
UID = "0123456789abcdef0123456789abcdef"
WHEN = dt.datetime(2026, 1, 2, 3, 4, 5, tzinfo=dt.timezone.utc)
AT = model.iso(WHEN)
BRANCH = "refs/heads/정본"
BAD = "f" * 64


class Reader:
    def __init__(self, files):
        self.files = files

    def read(self, path):
        return self.files.get(path)

    def read_many(self, paths):
        return {path: self.read(path) for path in paths}

    def list_dir(self, path):
        prefix = path + "/"
        return sorted({name[len(prefix):].split("/", 1)[0] for name in self.files if name.startswith(prefix)})


def case(target, name, data, live, *, canonical=False):
    target.reader = Reader(live)
    if isinstance(data, dict):
        data = model.file_bytes(data)
    if data is None:
        target.journal_path.unlink(missing_ok=True)
    else:
        target.journal_path.write_bytes(data)
    plan, pointer_state, error = None, None, None
    try:
        journal = target._load_journal()
    except model.DesignError as exc:
        journal = None
        error = ["structure", exc.code]
    if journal is not None:
        files, (path, before, after) = target._rebuild(journal)
        plan = [dict(files), path, before, after]
        try:
            target._verify_journal_change(journal)
        except model.DesignError as exc:
            error = ["change", exc.code]
        else:
            current = live.get(path)
            if current == after:
                pointer_state = "Applied"
            elif (current is None and before is None) or (current is not None and store._sha(current) == before):
                pointer_state = "Baseline"
            else:
                pointer_state = "Conflict"
    print(json.dumps(dict(name=name, data=data, live=live, plan=plan, state=pointer_state,
                          error=error, canonical=canonical), default=list))


def revision(number, parent, part):
    text = model.stored_text(part)
    assert text is not None
    parts = {"design": model.text_digest(text)}
    title = f"예약 🚀 {number}"
    digest = model.content_digest(UID, "acme", "booking", title, parts)
    return model.RevisionInfo.build(project="acme", uid=UID, design="booking", revision=number,
                                   parent=parent, digest=digest, title=title, parts=parts, reason="Synthetic",
                                   origin="new" if parent is None else "wiki-edit", event=f"R-{number}", at=AT)


def acceptance(number, info, previous=None):
    return model.AcceptanceInfo.build(project="acme", uid=UID, design="booking", sequence=number,
                                      previous=previous, revision=info.revision, digest=info.digest,
                                      manifest=info.manifest, reason="Synthetic", event=f"A-{number}", at=AT)


def pointer(info, accepted=None):
    return model.Pointer("acme", UID, "booking", AT, (info.revision, info.digest, info.manifest), accepted).to_json()


def revision_files(info, part):
    return [dict(role="manifest", revision=info.revision, data=store._b64(model.file_bytes(info.to_json()))),
            dict(role="part", revision=info.revision, part="design", data=store._b64(part))]


def generate(target):
    def make(kind, after, *, prior=None, info=None, files=None):
        design = None if info is None else "booking"
        number, digest = ((after["title_revision"], model.title_digest(after["title"])) if info is None
                          else (info.revision, info.digest))
        event = info.event if info else ("P-rename" if kind == "renamed" else after["event"])
        key = model.event_key(kind, UID, "acme", design or "", number, digest)
        return target._journal(kind, project="acme", design=design, event=event, branch=BRANCH, files=files or [],
                               pointer=dict(role="project" if info is None else "design",
                                            before=store._sha(prior) if prior is not None else None,
                                            after=store._b64(model.file_bytes(after))),
                               log=dict(key=key, title="합성", body="예약 🚀\n", date="2026-01-02"))

    def applied(data, live):
        files, (path, _, after) = target._rebuild(data)
        return {**live, **dict(files), path: after}

    project = model.ProjectRecord("acme", UID, "학원", 1, (), BRANCH, AT, "P-register").to_json()
    registered = make("registered", project)
    project_live = applied(registered, {})
    renamed = make("renamed", dict(project, title="새 학원", title_revision=2, former_titles=["학원"]),
                   prior=project_live[PROJECT])
    part1, part3 = "\ufeff예약\r\n\r\n".encode("utf-8"), "변경\r본문\r\n".encode("utf-8")
    r1 = revision(1, None, part1)
    created = make("created", pointer(r1), info=r1, files=revision_files(r1, part1))
    design_live = applied(created, project_live)
    r3 = revision(3, (1, r1.manifest), part3)
    a2 = acceptance(2, r1)
    accept1 = make("accepted", pointer(r1, (2, 1, r1.digest, a2.record)), prior=design_live[POINTER], info=a2,
                   files=[dict(role="acceptance", sequence=2, data=store._b64(model.file_bytes(a2.to_json())))])
    accept1_live = applied(accept1, design_live)
    saved = make("saved", pointer(r3, (2, 1, r1.digest, a2.record)), prior=accept1_live[POINTER], info=r3,
                 files=revision_files(r3, part3))
    saved["page"] = {"design": "booking", "sha256": store._sha(part3)}
    saved_live = applied(saved, accept1_live)
    a7 = acceptance(7, r3, (2, a2.record))
    accepted = make("accepted", pointer(r3, (7, 3, r3.digest, a7.record)), prior=saved_live[POINTER], info=a7,
                    files=[dict(role="acceptance", sequence=7, data=store._b64(model.file_bytes(a7.to_json())))])

    case(target, "no journal", None, {})
    case(target, "JSON null", b" \r\nnull\n", {})
    case(target, "malformed JSON", b'{"version":', {})
    case(target, "non-UTF-8 JSON", b"\xff", {})
    for journal, live in [(registered, {}), (renamed, project_live), (created, project_live),
                          (accept1, design_live), (saved, accept1_live), (accepted, saved_live)]:
        name = journal["kind"] + " " + journal["event"]
        case(target, name, journal, live, canonical=True)
        case(target, name + " applied", journal, applied(journal, live))

    def change(name, journal, live, update):
        journal = copy.deepcopy(journal)
        update(journal)
        case(target, name, journal, live)

    def change_pointer(journal, **values):
        after = json.loads(store._unb64(journal["pointer"]["after"]))
        journal["pointer"]["after"] = store._b64(model.file_bytes(dict(after, **values)))

    for key, value in [("version", 2), ("kind", "other"), ("root", None), ("files", [{}]), ("design", "../other")]:
        change(f"invalid {key}", saved, accept1_live, lambda j: j.update({key: value}))
    for value in (False, 0.0, {}, "", None):
        change(f"falsey files {value!r}", registered, {}, lambda j: j.update(files=value))
    change("Python numeric version", registered, {}, lambda j: j.update(version=True))
    change("missing advisory fields", registered, {}, lambda j: [j.pop(k) for k in ("created_at", "wiki_dir", "design")])
    change("other project pointer", registered, {}, lambda j: change_pointer(j, id="other"))
    change("other design pointer", created, project_live, lambda j: change_pointer(j, id="other"))
    change("other project UID", created, project_live, lambda j: change_pointer(j, uid="a" * 32))
    change("other authority", saved, accept1_live, lambda j: j.update(branch="refs/heads/other"))
    change("other event", saved, accept1_live, lambda j: j.update(event="Other"))
    change("registration event mismatch", registered, {}, lambda j: j.update(event="Other"))
    change("registration starts at revision two", registered, {},
           lambda j: change_pointer(j, title_revision=2, former_titles=["School"]))
    change("malformed event with valid structure", registered, {}, lambda j: j.update(event=""))
    change("wrong log key", saved, accept1_live, lambda j: j["log"].update(key=BAD))
    change("bad log date", saved, accept1_live, lambda j: j["log"].update(date="2026-02-30"))
    change("week log date", saved, accept1_live, lambda j: j["log"].update(date="2026-W01-5"))
    change("bad page digest", saved, accept1_live, lambda j: j["page"].update(sha256="1"))
    change("other page design", saved, accept1_live, lambda j: j["page"].update(design="other"))
    change("bad before digest", saved, accept1_live, lambda j: j["pointer"].update(before=BAD.upper()))
    change("duplicate manifest", saved, accept1_live, lambda j: j["files"].append(j["files"][0]))
    change("bad revision number", saved, accept1_live, lambda j: j["files"][0].update(revision=True))
    change("different manifest path", saved, accept1_live, lambda j: j["files"][0].update(revision=5))
    change("extra immutable part", saved, accept1_live,
           lambda j: j["files"].append(dict(j["files"][1], part="request")))
    change("malformed manifest", saved, accept1_live, lambda j: j["files"][0].update(data=store._b64(b"{")))
    change("malformed acceptance", accepted, saved_live,
           lambda j: j["files"][0].update(data=store._b64(b'{"version":1}')))
    change("bad base64", created, project_live, lambda j: j["files"][1].update(data="Zg==\n"))
    change("unused base64 bits", created, project_live, lambda j: j["files"][1].update(data="Zh=="))
    change("corrupt raw part", saved, accept1_live, lambda j: j["files"][1].update(data=store._b64(b"\xff")))
    change("part digest mismatch", saved, accept1_live, lambda j: j["files"][1].update(data=store._b64(b"changed\n")))
    for bad in (b"\0\n", b" \t\n", "\x1c <!-- OAẖ note".encode("utf-8")):
        info = revision(1, None, bad)
        case(target, f"new part policy {bad!r}", make("created", pointer(info), info=info,
             files=revision_files(info, bad)), project_live)
    case(target, "stale pointer", saved, {**accept1_live, POINTER: design_live[POINTER]})
    case(target, "missing previous pointer", saved, {k: v for k, v in accept1_live.items() if k != POINTER})
    case(target, "different bytes with equivalent pointer", saved,
         {**accept1_live, POINTER: model.canonical(json.loads(accept1_live[POINTER]))})
    case(target, "bad previous part digest", saved,
         {**accept1_live, fs.part_rel("acme", "booking", 1, "design"): b"bad\n"})
    case(target, "live immutable conflict left to caller", saved,
         {**accept1_live, fs.part_rel("acme", "booking", 3, "design"): b"unrelated local bytes\n"})
    change("rename changes baseline identity", renamed, project_live, lambda j: change_pointer(j, uid="a" * 32))
    change("save changes baseline identity", saved, accept1_live, lambda j: change_pointer(j, created_at="2026-04-01T00:00:00+00:00"))
    change("save drops prior acceptance", saved, accept1_live, lambda j: change_pointer(j, accepted=None))
    change("save baseline does not match the parent", saved, saved_live,
           lambda j: j["pointer"].update(before=store._sha(saved_live[POINTER])))
    change("acceptance changes current", accept1, saved_live, lambda j: j["pointer"].update(before=store._sha(saved_live[POINTER])))


with tempfile.TemporaryDirectory(prefix="journal-oracle-", dir=SOURCE.parent.parent) as scratch:
    target = object.__new__(store.DesignStore)
    target.info = SimpleNamespace(common_dir=Path(scratch) / "common")
    target.root = Path(scratch) / "worktree"
    target.wiki_dir = "wiki"
    target._now = lambda: WHEN
    target.journal_path = Path(scratch) / store.JOURNAL_NAME
    generate(target)
