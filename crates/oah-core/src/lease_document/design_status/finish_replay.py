import datetime
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile

PIN = "a02ace8a61a86562eced2d32a093739584f47150"
source_tree = Path(__file__).resolve().parents[5]
base = Path(sys.argv[1])
repo = base / "repo"
state = base / "state"
repo.mkdir()
state.mkdir()
(state / ".lock").touch()
archive = subprocess.check_output(["git", "archive", PIN, "src/oah"], cwd=source_tree)
with tarfile.open(fileobj=io.BytesIO(archive)) as source:
    source.extractall(base, filter="data")
sys.path.insert(0, str(base / "src"))

from oah import intent
from oah.design import binding, store
from oah.design.model import DesignError
from oah.lease import Store
from oah.lease_cli import _design_outputs, _finish_design, _wiki_settings
from oah.wiki.notes import scaffold_files

for key in list(os.environ):
    if key.startswith(("GIT_", "OAH_")):
        del os.environ[key]
os.environ.update(OAH_STATE_DIR=str(state), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
                  GIT_AUTHOR_NAME="Fixture", GIT_COMMITTER_NAME="Fixture",
                  GIT_AUTHOR_EMAIL="fixture@example.invalid", GIT_COMMITTER_EMAIL="fixture@example.invalid")


def git(*args):
    return subprocess.check_output(["git", *args], cwd=repo).decode().strip()


def put(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data.encode("utf-8") if isinstance(data, str) else data)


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
now = "2026-01-01T00:00:00+00:00"
for rel, data in scaffold_files(today).items():
    put(repo / "notes" / rel, data)
put(repo / ".oah/config.toml", '[wiki]\ndir = "notes"\n')
packet = repo / ".oah/tasks/t1/PACKET.md"
text = "\n".join((
    "<!-- OAH_INTENT:BEGIN -->", "## Intent", "Intent-ID: t1", "Revision: 1", "Status: accepted",
    "### Problem", "Missing names", "### Desired outcome", "Display names",
    "### Success conditions", "- AC1: Show every name", "### Constraints", "### Non-goals",
    "### Open questions", "<!-- OAH_INTENT:END -->", "",
))
put(packet, text)
git("add", ".")
git("commit", "-qm", "fixture")
db = store.open_store(repo)
db.add_project("demo", title="Test project", event="p", today=today)
r1 = db.new("demo", "page", title="예약 page", parts={"design": "Choices"}, event="r1", today=today)
d1 = r1.digest
assert d1 is not None
db.accept("demo", "page", revision=1, digest=d1, reason="ok", event="a1", today=today)
design = db.context("demo", "page").binding("current")
identity = binding.TaskIdentity(binding.repo_identity(repo), "t1", "1" * 32)
bound = intent.parse(text).bind(".oah/tasks/t1/PACKET.md").to_json()
scope = ["Straße", "src"]
basis = binding.TaskBasis.of(identity, project_uid=design.uid, design="page", intent=bound, scope=scope, gates=[])
record = binding.TaskBinding(identity, basis.digest, design)
legacy = dict(id="L", task="t1", agent="a", note="", worktree=str(repo), created_at=now,
              expires_at="2099-01-01T00:00:00+00:00", scope=scope, gates=[])
head = git("rev-parse", "HEAD")
row: dict[str, object] = dict(legacy, intent=bound, design=record.to_json(), head_at_start=head)
state_store = Store(state)
readme = ".oah/designs/README.md"
template = (repo / readme).read_bytes()
packet_r1 = binding.replace_section(text, binding.PacketDesign.of(design))
baseline = binding.output_baseline(repo, _wiki_settings(repo), design, head=head)
start = dict(task="t1", event="lease_started", design_schema=2, lease_id="L",
             design=record.to_json(), design_output_baseline=baseline)


def event_log(*items):
    put(state_store.events_path, "".join(json.dumps(item) + "\n" for item in items))


def capture(lease):
    put(state_store.leases_path, json.dumps(dict(version=1, leases=[lease]), ensure_ascii=False))
    return state_store.capture_document().records[0].lease


def compare(name, stage, run, paths):
    before = inventory()
    try:
        expected = run()
    except DesignError as error:
        expected = {"code": error.code, "message": str(error).removeprefix(error.code + ": ")}
    assert inventory() == before, f"Python wrote files at {name}/{stage}"
    print(json.dumps(dict(name=name, stage=stage, expected=expected, paths=paths)), flush=True)
    assert input() == "checked"
    assert inventory() == before, f"Rust wrote files at {name}/{stage}"


def preliminary(name, lease=row, paths=None):
    captured = capture(lease)
    check = outputs = None

    def run():
        nonlocal check, outputs
        check = _finish_design(captured, state_store)
        if check is None:
            return None
        if paths is not None:
            outputs = _design_outputs(captured, state_store, captured.design_record(), paths)
        return dict(bound=True, outputs=outputs)

    compare(name, "preliminary", run, paths)
    return check, outputs


def locked(name, first, lease=row, paths: list[str] | None = None):
    check, outputs = first
    assert check is not None, name
    captured = capture(lease)

    def run():
        changed = paths
        if changed is None:
            return check(captured)

        def recompute(live, changed=changed):
            return _design_outputs(live, state_store, live.design_record(), changed)

        return check(captured, recompute, outputs)

    compare(name, "locked", run, paths)


preliminary("origin-free", legacy)
put(packet, packet_r1)
preliminary("working packet requires a binding", legacy)
git("add", "--", bound["source"])
git("commit", "-qm", "packet design")
packet.unlink()
preliminary("deleted working packet has a committed origin", legacy)
put(packet, text)
preliminary("bound packet omits Design")
put(packet, packet_r1.replace("- revision: 1", "- revision: invalid"))
preliminary("bound packet has an invalid Design section")
put(packet, binding.replace_section(text, binding.PacketDesign("other", design.uid, "page", 1, d1)))
preliminary("bound packet names another project")
put(packet, binding.replace_section(text, binding.PacketDesign("demo", "2" * 32, "page", 1, d1)))
preliminary("bound packet names another project UID")
put(packet, binding.replace_section(text, binding.PacketDesign("demo", design.uid, "page", 1, "sha256:" + "2" * 64)))
preliminary("bound packet names another digest")
put(packet, packet_r1)
preliminary("lost record retains intent and origin", dict(legacy, intent=bound))
preliminary("expired binding", dict(row, expires_at="2025-12-01T00:00:00+00:00"))
preliminary("changed scope", dict(row, scope=["lib"]))
preliminary("absent intent", dict(row, intent=None))
preliminary("invalid stored Design", dict(row, design=None))
locked("bound report without outputs", preliminary("bound report without outputs"))
first = preliminary("lost binding under lock")
locked("lost binding under lock", first, legacy)
event_log(start)
preliminary("event alone is an origin", dict(legacy, intent=dict(bound, source="other.md")))
first = preliminary("lost binding under lock retains start event")
locked("lost binding under lock retains start event", first, legacy)

first = preliminary("packet Design changes after preliminary")
put(packet, text)
locked("packet Design changes after preliminary", first)
put(packet, packet_r1)
first = preliminary("intent changes after preliminary")
put(packet, packet_r1.replace("Revision: 1", "Revision: 2"))
locked("intent changes after preliminary", first)
put(packet, packet_r1)

first = preliminary("generated output report", paths=[readme])
locked("generated output report", first, paths=[readme])
first = preliminary("baseline changes with the same files", paths=[readme])
event_log(dict(start, design_output_baseline=dict(baseline, reliable=False)))
locked("baseline changes with the same files", first, paths=[readme])
event_log(start)
first = preliminary("output bytes change", paths=[readme])
put(repo / readme, template + b"changed")
locked("output bytes change", first, paths=[readme])
put(repo / readme, template)
first = preliminary("generated output becomes unreadable", paths=[readme])
(repo / readme).unlink()
(repo / readme).mkdir()
locked("generated output becomes unreadable", first, paths=[readme])
(repo / readme).rmdir()
put(repo / readme, template)
first = preliminary("a generated output enters the changed list", paths=[])
locked("a generated output enters the changed list", first, paths=[readme])

r2 = db.save("demo", "page", expect_revision=1, expect_digest=d1, reason="Updated",
             parts={"design": "Refined choices"}, event="r2", today=today)
d2 = r2.digest
assert d2 is not None
preliminary("unacknowledged draft")
context = db.context("demo", "page")
ack = binding.draft_decision(context, basis=basis.digest, revision=2, digest=d2,
                             reason="Reviewed 예약", actor="a", at=now, authority=None)
assert ack is not None
acknowledged = dict(row, design=dict(record.to_json(), draft_ack=ack.to_json()))
locked("acknowledged draft fingerprint", preliminary("acknowledged draft fingerprint", acknowledged), acknowledged)
first = preliminary("ack reason whitespace normalizes", acknowledged)
normalized = dict(row, design=dict(record.to_json(), draft_ack=dict(ack.to_json(), reason="  Reviewed 예약  ")))
locked("ack reason whitespace normalizes", first, normalized)
first = preliminary("decision changes while design stays current", acknowledged, paths=[readme])
changed = dict(row, design=dict(record.to_json(), draft_ack=dict(ack.to_json(), reason="Different assessment")))
locked("decision changes while design stays current", first, changed, paths=[readme])
first = preliminary("new acceptance invalidates the live binding", acknowledged)
db.accept("demo", "page", revision=2, digest=d2, reason="ok", event="a2", today=today)
locked("new acceptance invalidates the live binding", first, acknowledged)

latest = db.context("demo", "page").binding("current")
ref = dict(revision=2, digest=d2)
carry = binding.Decision("carry", ref, dict(revision=1, digest=d1), basis.digest,
                         ref, ref, "Scope unchanged", "a", now, "9" * 16, None)
carried = binding.TaskBinding(identity, basis.digest, latest, carried=(carry,))
carried_row = dict(row, design=carried.to_json())
locked("packet names a carried revision", preliminary("packet names a carried revision", carried_row), carried_row)
wrong = dict(row, design=dict(carried.to_json(), carried=[dict(carry.to_json(), basis="sha256:" + "3" * 64)]))
preliminary("carry for different inputs cannot satisfy the packet", wrong)
