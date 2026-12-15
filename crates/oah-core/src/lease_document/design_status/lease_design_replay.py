import datetime
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile

REF = "a02ace8a61a86562eced2d32a093739584f47150"
base = Path(sys.argv[1])
repo = base / "repo"
state = base / "state"
repo.mkdir()
state.mkdir()
archive = subprocess.check_output(["git", "archive", REF, "src/oah"], cwd=Path(__file__).resolve().parents[5])
with tarfile.open(fileobj=io.BytesIO(archive)) as source:
    source.extractall(base, filter="data")
sys.path.insert(0, str(base / "src"))

from oah import intent
from oah.design import binding, store
from oah.lease import read_lease_document
from oah.lease_cli import lease_design
from oah.wiki.notes import scaffold_files

for key in list(os.environ):
    if key.startswith(("GIT_", "OAH_")):
        del os.environ[key]
os.environ.update(OAH_STATE_DIR=str(state), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
                  GIT_AUTHOR_NAME="Fixture", GIT_COMMITTER_NAME="Fixture",
                  GIT_AUTHOR_EMAIL="fixture@example.invalid", GIT_COMMITTER_EMAIL="fixture@example.invalid")


def git(*args):
    subprocess.run(["git", *args], check=True, cwd=repo, stdout=subprocess.DEVNULL)


def inventory():
    files = {}
    for root in (repo, state):
        for path in [root, *root.rglob("*")]:
            info = path.lstat()
            content = hashlib.sha256(path.read_bytes()).digest() if path.is_file() else None
            files[path] = info.st_mode, info.st_ino, info.st_mtime_ns, content
    return files


git("init", "-q", "-b", "main")
today = datetime.date(2026, 1, 1)
for rel, data in scaffold_files(today).items():
    path = repo / "notes" / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data if isinstance(data, bytes) else data.encode())
(repo / ".oah").mkdir()
(repo / ".oah/config.toml").write_text('[wiki]\ndir = "notes"\n')
packet = """<!-- OAH_INTENT:BEGIN -->
## Intent
Intent-ID: t1
Revision: 1
Status: accepted
### Problem
Missing names
### Desired outcome
Display names
### Success conditions
- AC1: Show every name
### Constraints
### Non-goals
### Open questions
<!-- OAH_INTENT:END -->
"""
source = repo / "task.md"
source.write_text(packet)
git("add", ".")
git("commit", "-qm", "fixture")
db = store.open_store(repo)
db.add_project("demo", title="Test [project]", event="p", today=today)
r1 = db.new("demo", "page", title="예약 | page", parts={"design": "Choices", "aside": "More"},
            event="r1", today=today)
context = db.context("demo", "page")
design = context.binding("current")
identity = binding.TaskIdentity(binding.repo_identity(repo), "t1", "1" * 32)
bound_intent = intent.parse(packet).bind("task.md").to_json()
scope = ["Straße", "café"]
gates = ["Lint"]
basis = binding.TaskBasis.of(identity, project_uid=design.uid, design="page", intent=bound_intent, scope=scope, gates=gates)
record = binding.TaskBinding(identity, basis.digest, design)
lease = dict(id="L", task="t1", agent="a", note="", worktree=str(repo), created_at="2025-01-01T00:00:00+00:00",
             expires_at="2099-01-01T00:00:00+00:00", intent=bound_intent, scope=scope, gates=gates)
events = state / "events.jsonl"
journal = state / "wiki/design-journal.json"
page = db.page_path("demo", "page")
assert page is not None and r1.digest
expired = "2025-02-01T00:00:00+00:00"
start = dict(task="t1", event="lease_started", design_schema=2, lease_id="L", design=record.to_json())
origin = dict(task="t1", event="design_origin", design_schema=2, task_identity=identity.to_json(),
              origin=dict(status="linked", packet_design=design.to_json()))
carry_target = dict(lease_id="L", expected_design_record_digest=record.digest)
carry = dict(task="t1", event="design_carried", design_schema=2, design=record.to_json(), target=carry_target)


def check(name, *, history=(), bound: binding.TaskBinding | None = record, refusal=None, **fields):
    if history is None:
        events.unlink(missing_ok=True)
    elif isinstance(history, bytes):
        events.write_bytes(history)
    else:
        events.write_text("".join(json.dumps(e) + "\n" for e in history))
    row = dict(lease)
    if bound:
        row["design"] = bound.to_json()
    row.update(fields)
    document = state / "leases.json"
    document.write_text(json.dumps(dict(version=1, leases=[row]), ensure_ascii=False), encoding="utf-8")
    before = inventory()
    captured = read_lease_document(document.read_bytes(), document).records[0].lease
    judged = lease_design(captured, state)
    assert before == inventory(), f"reference changed inventory at {name}"
    reference = [judged.state, judged.reason]
    if refusal:
        print(f"{name} reference => {judged.state}: {judged.reason}", file=sys.stderr)
    print(json.dumps(dict(name=name, expected=["unknown", refusal] if refusal else reference)), flush=True)
    assert input() == "checked"
    assert before == inventory(), f"native changed inventory at {name}"


check("no events", bound=None, history=None)
check("other task", bound=None, history=[dict(origin, task="t2", origin=None)])
check("transport", bound=None, history=[dict(event="design_transport", task="t1", design=False)])
check("origin", bound=None, history=[origin, origin, start, carry])
check("wrong schema", history=[dict(start, design_schema=1)])
check("wrong status", history=[dict(origin, origin=dict(status="stale"))])
check("invalid packet", history=[dict(origin, origin=dict(status="error"))])
check("bad start", history=[dict(start, design={})])
check("bad decision", history=[dict(start, design=dict(record.to_json(), carried=[{}]))])
check("wrong origin identity", history=[dict(origin, task_identity={})])
finished = dict(start, event="lease_finished", transaction_id="finish-1")
target = dict(carry_target, closing_transaction_id="finish-1")
check("closed carry origin", bound=None, history=[start, finished, dict(carry, target=target)])
check("wrong closing transaction", history=[start, finished, dict(carry, target=dict(target, closing_transaction_id="x"))])
check("expired origin", bound=None, history=[start, dict(task="t1", event="lease_expired", lease_id="L")])
check("bad renewal", history=[start, dict(task="t1", event="lease_renewed", lease_id="L")])
check("bad carry", history=[start, dict(carry, target={})])
check("last problem", history=[dict(origin, origin=None), dict(carry, target={}), start])
check("invalid before problem", design=None, history=[dict(start, design={})])
check("unreadable before invalid", design=None, history=b"{}\n{")
check("nonobject", history=b"[]\n")
check("envelope", design=dict(invalid=True, version=1, document_sha256="kept", code="previous"))
check("expired unbound", bound=None, expires_at=expired)
check("expired record", expires_at=expired)
check("intent absent", intent=None)
check("no accepted revision")
db.accept("demo", "page", revision=1, digest=r1.digest, reason="ok", event="a1", today=today)
check("accepted", history=[start, carry])
check("foreign task", design=dict(record.to_json(), task_identity=dict(identity.to_json(), task_id="t2")),
      refusal="the design record names another task")
check("foreign repository", design=dict(record.to_json(), task_identity=dict(identity.to_json(), repo_common_identity="sha256:" + "0" * 64)),
      refusal="the design record cannot be verified against this repository")
check("unregistered worktree", worktree=str(repo / "notes"),
      refusal="the recorded worktree cannot be verified against this repository")
check("outside intent", intent=dict(bound_intent, source="../outside.md"),
      refusal="the bound intent source is not a verified worktree path")
config = repo / ".oah/config.toml"
settings = config.read_bytes()
config.write_text('[wiki]\ndir = "../outside"\n')
check("outside wiki", refusal="the repository wiki settings cannot be verified")
config.write_bytes(settings)
check("normalized inputs", scope=["CAFE\u0301", "STRASSE", "Straße"], gates=["lint", "LINT"])
check("scope", scope=["other"])
check("gates", gates=["test"])
check("intent source", intent=dict(bound_intent, source="missing.md"))
source.write_text(packet.replace("every name", "all names"))
check("intent edited")
check("fresh intent on old basis", intent=intent.parse(source.read_text()).bind("task.md").to_json())
source.write_text(packet)
check("wrong uid", design=dict(record.to_json(), binding=dict(design.to_json(), uid="f" * 32)))
check("wrong digest", design=dict(record.to_json(), binding=dict(design.to_json(), digest="sha256:" + "f" * 64)))
check("unrecorded", design=dict(record.to_json(), binding=dict(design.to_json(), revision=9)))
check("missing design", design=dict(record.to_json(), binding=dict(design.to_json(), design="absent")))
original = page.read_bytes()
page.write_bytes(original + b"Edit\n")
check("human edit")
page.write_bytes(b"foreign\n")
check("foreign page")
page.unlink()
check("missing page")
page.write_bytes(original)
for label, data in [("pending", '{"project":"demo","design":"page"}'), ("corrupt journal", "{"),
                    ("project recovery", '{"project":"demo"}'), ("different design", '{"project":"demo","design":"other"}')]:
    journal.write_text(data)
    check(label)
journal.unlink()
part = repo / ".oah/designs/demo/page/revisions/r1/design.md"
content = part.read_bytes()
part.unlink()
check("missing part")
part.write_bytes(b"changed")
check("invalid part")
part.write_bytes(content)
r2 = db.save("demo", "page", expect_revision=1, expect_digest=r1.digest, reason="change",
             parts={"design": "Updated"}, event="r2", today=today)
check("newer draft")
new_page = page.read_bytes()
page.write_bytes(original)
check("older generated page")
page.write_bytes(new_page)
check("draft and changed scope", scope=["other"])
assert r2.digest
current = dict(revision=2, digest=r2.digest)
accepted = dict(revision=1, digest=r1.digest)
ack = binding.Decision("draft", accepted, None, record.basis, accepted, current, "checked", "a",
                       "2026-01-02T00:00:00Z", "1" * 16, None)
acked = binding.TaskBinding(identity, basis.digest, design, draft_ack=ack)
check("acknowledged", bound=acked)
check("acknowledged event", history=[dict(start, design=acked.to_json()),
                                     dict(carry, target=dict(carry_target, expected_design_record_digest=acked.digest))])
check("invalid acknowledgment reference",
      history=[dict(start, design=dict(record.to_json(), draft_ack=dict(ack.to_json(), to={})))])
check("invalid decision type", history=[dict(start, design=dict(record.to_json(), carried=[ack.to_json()]))])
check("acknowledged and inputs changed", bound=acked, gates=["test"])
check("ack wrong basis", design=dict(acked.to_json(), draft_ack=dict(ack.to_json(), basis="sha256:" + "0" * 64)))
check("ack wrong revision", design=dict(acked.to_json(), draft_ack=dict(ack.to_json(), to=current)))
check("ack wrong draft", design=dict(acked.to_json(), draft_ack=dict(ack.to_json(), viewed=dict(working=accepted, accepted=accepted))))
part.write_bytes(b"changed")
check("invalid accepted part")
part.write_bytes(content)
git("add", ".")
git("commit", "-qm", "draft")
git("branch", "topic")
db.accept("demo", "page", revision=2, digest=r2.digest, reason="ok", event="a2", today=today)
check("moved")
latest = binding.TaskBinding(identity, basis.digest, db.context("demo", "page").binding("accepted"))
git("add", ".")
git("commit", "-qm", "accept")
git("switch", "-q", "topic")
check("pinned newer acceptance")
check("pinned current", bound=latest)
git("branch", "-m", "main", "absent")
check("authority unavailable")
