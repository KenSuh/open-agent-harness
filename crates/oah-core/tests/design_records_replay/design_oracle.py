import copy
import hashlib
import json
import sys
import unicodedata
from pathlib import Path

SOURCE = Path(sys.argv[1]).resolve() / "src"
PINS = {
    "model.py": "1010a5c16e2e767ba6a233e420f65b480dca9de656e4e53121a89db110bfd99a",
    "store.py": "c09ec27c9bc45fce795d5662c5be6fcf52bba41b03711db7bf8980d5fa04d127",
    "fs.py": "7c6f89c1272d14281c0a6c2a7e3bc56bef70bfa07abd05b4a077ce8c6bcd5481",
}
if (sys.implementation.name != "cpython" or sys.version_info[:2] != (3, 14)
        or sys.get_int_max_str_digits() != 4300 or unicodedata.unidata_version != "16.0.0"):
    raise RuntimeError("expected CPython 3.14, Unicode 16 and the default integer limit")
for name, pin in PINS.items():
    if hashlib.sha256((SOURCE / "oah/design" / name).read_bytes()).hexdigest() != pin:
        raise RuntimeError(f"unexpected 1.7.14 input: {name}")

sys.path.insert(0, str(SOURCE))
from oah.design import fs, model, store

PROJECT = fs.project_record_rel("acme")
POINTER = fs.pointer_rel("acme", "booking")
REVISIONS = fs.revisions_rel("acme", "booking")
ACCEPTANCES = fs.acceptances_rel("acme", "booking")
R1, R3, R10 = (fs.manifest_rel("acme", "booking", n) for n in (1, 3, 10))
A2, A7 = (fs.acceptance_rel("acme", "booking", n) for n in (2, 7))
BASE = json.loads(Path(__file__).with_name("booking.json").read_bytes())
BAD_DIGEST = "sha256:" + "f" * 64
DIRS = {REVISIONS: ["r10", "r1", "r3"], ACCEPTANCES: ["a7.json", "a2.json"]}


def encoded(record):
    data = record.to_json()
    return [model.canonical(data).decode(), model.file_bytes(data).decode()]


def diagnostic(error):
    text = str(error)
    if ": is not UTF-8 JSON (" in text:
        text = text.split(": is not UTF-8 JSON (")[0] + ": is not UTF-8 JSON"
    return [error.code, error.exit_code, text]


def emit(group, name, files, expected, dirs=None, calls=None):
    print(json.dumps(dict(group=group, name=name, files={k: list(v) for k, v in files.items()},
                          expected=expected, dirs=dirs or {}, calls=calls or []), separators=(",", ":")))


def single(group, name, raw):
    try:
        data = store._loads(raw, group)
        if group == "project":
            record = model.ProjectRecord.from_json(data, group, "acme")
        elif group == "pointer":
            record = model.Pointer.from_json(data, group)
        elif group == "revision":
            record = model.RevisionInfo.from_json(data, group)
        else:
            record = model.AcceptanceInfo.from_json(data, group)
        expected = encoded(record)
        if isinstance(record, model.RevisionInfo):
            expected.append(record.manifest)
        elif isinstance(record, model.AcceptanceInfo):
            expected.append(record.record)
    except model.DesignError as error:
        expected = diagnostic(error)
    emit(group, name, {group: raw}, expected)


def version_cases(source):
    raw = model.canonical(source)
    tokens = {
        "long exponent truncated to one": "1" + "0" * 70_000 + "e-700000",
        "long exponent cancels integer": "1" + "0" * 700_000 + "e-700000",
        "long exponent cancels fraction": "0." + "0" * 700_000 + "1e700001",
        "long exponent with leading zeros": "10e-" + "0" * 70_000 + "1",
        "positive exponent overflow": "1e9223372036854775808",
        "negative exponent overflow": "1e-9223372036854775809",
        "small cancelling negative exponent": "10e-1",
        "small cancelling positive exponent": "0.1e1",
        "exponent uppercase and signed": "1E+0",
        "false version": "false",
        "negative version": "-1",
        "null version": "null",
        "array version": "[1]",
        "object version": '{"1":1}',
        "integer version digit limit": "9" * 4301,
    }
    scale = 10**54
    for edge, units in (("lower", scale - 5**54), ("upper", scale + 2 * 5**54)):
        for offset in (-1, 0, 1):
            whole, fraction = divmod(units + offset, scale)
            tokens[f"{edge} rounding edge {offset:+d}"] = f"{whole}.{fraction:054d}00"
    for name, token in tokens.items():
        single("project", name, raw.replace(b'"version":1', b'"version":' + token.encode(), 1))


def models():
    for group, path in (("project", PROJECT), ("pointer", POINTER), ("revision", R3), ("acceptance", A7)):
        source = BASE[path]
        for key in source:
            single(group, "omit " + key, model.canonical({k: v for k, v in source.items() if k != key}))
        for label, raw in (
            ("plain", model.file_bytes(source)),
            ("wrong shape", b"[]"), ("syntax", b"{"), ("trailing", model.canonical(source) + b"{}"),
            ("utf8", b'{"title":"\xff"}'), ("bom", b"\xef\xbb\xbf" + model.canonical(source)),
            ("integer limit", b'{"ignored":' + b"9" * 4301 + b"," + model.canonical(source)[1:]),
            ("recursion", b"[" * 2000 + b"0" + b"]" * 2000),
            ("deep ignored", b'{"extra":' + b"[" * 2000 + b"0" + b"]" * 2000 + b"," + model.canonical(source)[1:]),
            ("surrogate uid", json.dumps(dict(source, uid="\ud800")).encode()),
            ("surrogate event", json.dumps(dict(source, event="\ud800")).encode()),
            ("last wins", b'{"uid":"wrong","ignored":"\\ud800",' + model.canonical(source)[1:]),
            ("unknown key", b'{"\\ud800":null,' + model.canonical(source)[1:]),
            ("unknown nonfinite", b'{"x":[NaN,Infinity,-Infinity],' + model.canonical(source)[1:]),
            ("nonfinite version", json.dumps(dict(source, version=float("inf"))).encode()),
            ("adjacent tokens", b'{"x":1NaN,' + model.canonical(source)[1:]),
            ("negative nan", b'{"x":-NaN,' + model.canonical(source)[1:]),
            ("bad suffix", b'{"x":Infinity0,' + model.canonical(source)[1:]),
            ("unescaped control", b'{"bad\nkey":true,' + model.canonical(source)[1:]),
            ("quoted constants", json.dumps(dict(source, event="Infinity", extra='"NaN"')).encode()),
            ("bool version", model.canonical(dict(source, version=True, extra=42))),
            ("float version", model.canonical(dict(source, version=1.0))),
            ("wrong version", model.canonical(dict(source, version="1"))),
            ("bad uid", model.canonical(dict(source, uid="A" * 32))),
        ):
            single(group, label, raw)
        cases = {
            "project": {
                "id": ["other", "com1", "nul", "prn", "x--y", "x-", "가", "a" * 41],
                "title": ["\ud800", "a\n", " \u3000 ", "x\x7f", "🚀" * 200, "🚀" * 201],
                "title_revision": [True, 0, 2.0, -1, 3],
                "former_titles": ["bad", [1], [""], ["\udfff"], ["x" * 201]],
                "authority": ["HEAD", "refs/heads/", "refs/heads//x", "refs/heads/.x", "refs/heads/x.lock",
                              "refs/heads/x.", "refs/heads/x..y", "refs/heads/a@{b", "refs/heads/\ud800",
                              *("refs/heads/x" + c for c in " ~^:?*[\\")],
                "event": ["_", "ok?", "X" * 65, "1" + "._-" * 21],
                "created_at": ["2026-01-01T00:00Z", "0000-99-99T+", "2026-01-01T", "2026-01-01t1"],
            },
            "pointer": {
                "current": [None, [], dict(BASE[POINTER]["current"], revision=True)],
                "accepted": [None, [], {}, float("nan"), dict(BASE[POINTER]["accepted"], record=BAD_DIGEST.upper())],
                "id": ["lpt9", "aux", "com0", "a" * 40],
            },
            "revision": {
                "parent": [None, 1, {}, dict(BASE[R3]["parent"], revision=3)],
                "parts": [[], {}, {"x": BAD_DIGEST}, {"design": "not a digest"},
                          {"design": BAD_DIGEST, "nul": BAD_DIGEST}, {"design": BAD_DIGEST, "x" * 33: BAD_DIGEST},
                          {"z": 1, "a": 2, "design": BAD_DIGEST}, {"design": BAD_DIGEST, "bad\nkey": 3},
                          {"design": BAD_DIGEST, "not'valid": 4}, {"design": BAD_DIGEST, "a\x00b": 5},
                          {"design": BAD_DIGEST, **{f"x{i}": BAD_DIGEST for i in range(16)}}],
                "origin": ["con", "unknown-but-valid", "a--b", "x" * 33, "\ud800"],
                "revision": [True, "1", 0, -1, 3.0, 10**40, 10**4299, float("-inf")],
                "title": ["changed", "\udfff"], "digest": [BAD_DIGEST, "sha256:" + "A" * 64],
                "reason": ["a\tb", "", "\ud800", "x" * 201], "event": ["a!", "-a"],
            },
            "acceptance": {
                "previous": [None, False, {}, dict(BASE[A7]["previous"], sequence=7)],
                "sequence": [True, -1, 7.0, 10**50], "revision": [True, 0, 1.0, 10**30],
                "reason": ["\ud800", "  ", "ok\n"], "at": ["2026-03-01T01:02Z", "2026-12-31T.+"],
                "manifest": ["sha256:" + "a" * 63, "sha256:" + "a" * 65],
            },
        }[group]
        for key, values in cases.items():
            for index, value in enumerate(values):
                single(group, f"{key} {index}", json.dumps({**source, key: value}).encode())
        surrogate_order = {
            "project": [
                ("uid", {"title": ""}),
                ("uid", {"created_at": ""}),
                ("authority", {"created_at": ""}),
                ("authority", {"uid": "bad"}),
                ("event", {"id": "other"}),
                ("event", {"uid": "bad"}),
            ],
            "pointer": [
                ("uid", {"id": "!"}),
                ("uid", {"current": dict(BASE[POINTER]["current"], revision=0)}),
            ],
            "revision": [
                ("uid", {"reason": ""}),
                ("uid", {"digest": "bad"}),
                ("event", {"at": ""}),
            ],
            "acceptance": [
                ("uid", {"sequence": 0}),
                ("event", {"at": ""}),
            ],
        }[group]
        for key, other in surrogate_order:
            label = f"surrogate {key} and bad {next(iter(other))}"
            value = "refs/heads/\ud800" if key == "authority" else "\ud800"
            single(group, label, json.dumps({**source, key: value, **other}).encode())

    project = BASE[PROJECT]
    version_cases(project)
    single("project", "paired surrogate authority",
           json.dumps(dict(project, authority="refs/heads/\ud83d\ude80")).encode())
    single("project", "non-string uid and bad title",
           json.dumps(dict(project, uid=None, title="")).encode())
    revision = BASE[R3]
    single("revision", "overwrite part", model.canonical(revision).replace(
        b'"parts":{', b'"parts":{"design":"bad",'))
    parts = {"design": BAD_DIGEST, "x" * 32: BAD_DIGEST, **{f"part-{i}": BAD_DIGEST for i in range(14)}}
    digest = model.content_digest(revision["uid"], "acme", "booking", revision["title"], parts)
    single("revision", "sixteen parts", model.canonical(dict(revision, parts=parts, digest=digest)))


class Reader:
    def __init__(self, files, dirs):
        self.files, self.dirs, self.calls = files, dirs, []

    def read(self, rel):
        self.calls.append(rel)
        return self.files.get(rel)

    def list_dir(self, rel):
        self.calls.append(rel)
        return self.dirs.get(rel)

    def read_many(self, rels):
        return {rel: self.read(rel) for rel in rels}


def history(name, records, dirs=DIRS):
    files = {path: data if isinstance(data, bytes) else model.file_bytes(data) for path, data in records.items()}
    reader = Reader(files, dirs)
    try:
        project = store.load_project(reader, "acme")
        record = store.load_design(reader, project, "booking")
        assert project.record_bytes == files[PROJECT] and record.pointer_bytes == files[POINTER]
        expected = dict(project=encoded(project), pointer=encoded(record.pointer),
                        chain=[[*encoded(r), r.manifest] for r in record.chain],
                        acceptances=[[*encoded(a), a.record] for a in record.acceptances],
                        current=str(record.current.revision), status=record.status,
                        accepted=str(record.accepted.revision) if record.accepted else None,
                        numbers=list(map(str, sorted(record.numbers))), sequences=list(map(str, sorted(record.sequences))),
                        orphans=record.orphans)
    except model.DesignError as error:
        expected = diagnostic(error)
    emit("store", name, files, expected, dirs, reader.calls)


def histories():
    history("draft ahead", BASE)
    history("unlisted", BASE, {})
    history("crlf", {path: model.file_bytes(data).replace(b"\n", b"\r\n") for path, data in BASE.items()})
    history("nested extensions", {path: {key: dict(value, extra=True) if isinstance(value, dict) and key != "parts"
                                          else value for key, value in data.items()} for path, data in BASE.items()})
    dirs = {REVISIONS: ["r10", "r1", "r3", "r02", "r0", "r20", "r4", "r²", "r９", "r٠٨", "r4", "r" + "9" * 5000],
            ACCEPTANCES: ["a7.json", "a2.json", "a01.json", "a11.json", "a4.json", "a².json", "a٣.json", "a1.JSON"]}
    history("numbered orphans", {**BASE, f"{REVISIONS}/r4/revision.json": b"{", f"{ACCEPTANCES}/a11.json": b"{"}, dirs)
    history("no acceptance", {**BASE, POINTER: dict(BASE[POINTER], accepted=None)}, dirs)
    history("current accepted", {**BASE, POINTER: dict(BASE[POINTER], current=dict(
        revision=3, digest=BASE[R3]["digest"], manifest=BASE[A7]["manifest"]))})
    for path in BASE:
        history("missing " + path, {k: v for k, v in BASE.items() if k != path})
        history("not json " + path, {**BASE, path: b"\xff"})
    for path, key, value in (
        (POINTER, "project", "other"), (POINTER, "id", "other"), (POINTER, "uid", "a" * 32),
        (R3, "revision", 4), (R1, "reason", "edited"), (R10, "title", "edited"),
        (A7, "project", "other"), (A7, "design", "other"), (A7, "uid", "a" * 32), (A2, "sequence", 3),
        (A2, "reason", "edited"), (A7, "reason", "edited"),
    ):
        history(f"{path} {key}", {**BASE, path: dict(BASE[path], **{key: value})})
    for key in ("project", "design", "uid"):
        revision = dict(BASE[R3], **{key: "a" * 32 if key == "uid" else "other"})
        revision["digest"] = model.content_digest(*(revision[k] for k in ("uid", "project", "design", "title", "parts")))
        history("other revision " + key, {**BASE, R3: revision})
    for section, field, value in (("current", "digest", BAD_DIGEST), ("current", "manifest", BAD_DIGEST),
                                  ("accepted", "revision", 10), ("accepted", "digest", BAD_DIGEST),
                                  ("accepted", "record", BAD_DIGEST)):
        records = copy.deepcopy(BASE)
        records[POINTER][section][field] = value
        history(f"pointer {section} {field}", records)
    for key, value in (("digest", BAD_DIGEST), ("manifest", BAD_DIGEST), ("revision", 2),
                       ("previous", dict(sequence=1, record=BAD_DIGEST))):
        records = copy.deepcopy(BASE)
        records[A7][key] = value
        records[POINTER]["accepted"]["record"] = model.digest_of(records[A7])
        history("rehash " + key, records)
    for n, path in ((3, R3), (10, R10)):
        records = copy.deepcopy(BASE)
        records[A2].update(revision=n, digest=BASE[path]["digest"], manifest=model.digest_of(BASE[path]))
        records[A7]["previous"]["record"] = model.digest_of(records[A2])
        records[POINTER]["accepted"]["record"] = model.digest_of(records[A7])
        history(f"acceptance order {n}", records)


models()
histories()
