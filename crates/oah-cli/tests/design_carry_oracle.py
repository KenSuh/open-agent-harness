import argparse
import copy
import datetime
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

from .design_recovery_oracle import RELEASE, capture, checked, environments, git_run
from .lease_start_oracle import packet


TASK = "carry-fixture"
PACKET = f".oah/tasks/{TASK}/PACKET.md"
AGENT = "fixture"
GENERATION = 2**53 + 17
FILES = ("leases.json", "events.jsonl")
DIGEST = "sha256:" + "0" * 64
PYTHON = [sys.executable, "-S", "-B"]
SEED = r"""
import datetime, json, sys
from pathlib import Path
from oah import __version__, intent
from oah.design import binding, store
from oah.wiki.notes import scaffold_files

assert __version__ == '1.7.14'
task, source, text, advance, accepted = sys.argv[1:]
today = datetime.date(2026, 1, 1)
for relative, data in scaffold_files(today).items():
    path = Path('docs/wiki') / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data.encode() if isinstance(data, str) else data)
db = store.open_store()
db.add_project('sample', title='Fixture', event='project', today=today)
r1 = db.new('sample', 'plan', title='Plan', parts={'design': 'Initial revision\n'},
            event='revision-1', today=today)
db.accept('sample', 'plan', revision=1, digest=r1.digest, reason='Reviewed', event='accept-1', today=today)
old = db.context('sample', 'plan').binding('current')
text = binding.replace_section(text, binding.PacketDesign.of(old))
path = Path(source)
path.parent.mkdir(parents=True)
path.write_bytes(text.encode())
bound = intent.parse(text).bind(source).to_json()
identity = binding.TaskIdentity(binding.repo_identity(Path.cwd()), task, '1' * 32)
scope, gates = ['src', 'Straße'], ['Lint']
basis = binding.TaskBasis.of(identity, project_uid=old.uid, design='plan', intent=bound, scope=scope, gates=gates)
record = binding.TaskBinding(identity, basis.digest, old)
digests = [r1.digest]
for revision in range(2, int(advance) + 1):
    new = db.save('sample', 'plan', expect_revision=revision - 1, expect_digest=digests[-1],
                  reason='Clarify wording', parts={'design': f'Revision {revision}\n'},
                  event=f'revision-{revision}', today=today)
    digests.append(new.digest)
    if revision <= int(accepted):
        db.accept('sample', 'plan', revision=revision, digest=new.digest, reason='Reviewed',
                  event=f'accept-{revision}', today=today)
print(json.dumps(dict(record=record.to_json(), scope=scope, gates=gates, intent=bound, digests=digests)))
"""

REPLAY = r"""
import json, sys
from pathlib import Path
from oah.design.binding import task_view
state, task = sys.argv[1:]
view = task_view(Path(state), task)
assert view.unreadable is None and view.problem is None and view.record is not None, view
print(json.dumps(view.record.to_json()))
"""

HOLD_LOCK = r"""
import sys
from pathlib import Path
from oah.lockfile import StateLock
with StateLock(Path(sys.argv[1]), timeout=8):
    print('locked', flush=True)
    sys.stdin.read(1)
"""


def write_json(path, value):
    path.write_bytes((json.dumps(value, indent=2, sort_keys=True) + "\n").encode())


def encode_events(records):
    return b"".join((json.dumps(record) + "\n").encode() for record in records)


def snapshot(state):
    return {name: (state / name).read_bytes() for name in FILES}


def restore(state, data):
    for name, raw in data.items():
        (state / name).write_bytes(raw)


def canonical_digest(value):
    raw = json.dumps(value, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode()
    return "sha256:" + hashlib.sha256(raw).hexdigest()


def normalize_event(event):
    event = copy.deepcopy(event)
    assert datetime.datetime.fromisoformat(event["ts"]).utcoffset() == datetime.timedelta(0)
    assert re.fullmatch("[0-9a-f]{32}", event.pop("transaction_id"))
    del event["ts"]
    old = event["old_design"]
    new = event["design"]
    created = new["carried"][len(old["carried"]):] + ([new["draft_ack"]] if new["draft_ack"] else [])
    ids = set()
    for decision in created:
        assert re.fullmatch("[0-9a-f]{16}", decision["decision_id"])
        assert datetime.datetime.fromisoformat(decision["at"]).utcoffset() == datetime.timedelta(0)
        ids.add(decision.pop("decision_id"))
        del decision["at"]
    assert len(ids) == len(created)
    return event


def run_locked(cmd, kwargs, env, state, mutate):
    with subprocess.Popen([*PYTHON, "-c", HOLD_LOCK, str(state / ".lock")], cwd=kwargs["cwd"],
                          env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE) as holder:
        assert holder.stdout is not None
        ready = holder.stdout.readline().rstrip()
        assert ready == b"locked", holder.communicate(timeout=10)[1]
        with subprocess.Popen(cmd, cwd=kwargs["cwd"], env=kwargs["env"],
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
            try:
                time.sleep(0.15)
                assert process.poll() is None, "carry exited while the fixture held the lock"
                mutate()
            finally:
                holder.communicate(b"x", timeout=10)
            stdout, stderr = process.communicate(timeout=20)
            return process.returncode, stdout.decode(), stderr.decode()


def simultaneous(cmd, kwargs):
    with subprocess.Popen(cmd, cwd=kwargs["cwd"], env=kwargs["env"],
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as first:
        second = capture(cmd, **kwargs)
        stdout, stderr = first.communicate(timeout=20)
    return sorted([(first.returncode, stdout.decode(), stderr.decode()), second])


def run_fixtures(root, source, native):
    oracle = [*PYTHON, "-m", "oah"]
    reads = [*oracle, "design", "carry"]

    def diff_case(name, *, close=None, override=None, code=0, action=None, error=None, attempts=1,
                  lock_edit=None, parallel=False, alter_packet=None, worker=False, legacy=False):
        lease: dict[str, object] = dict(lease_base, **(override or {}))
        if legacy:
            del lease["generation"]
        started = dict(start, **{key: lease[key] for key in ("generation", "worktree") if key in lease})
        log: list[dict[str, object]] = [started] if close != "never" else []
        if close in ("finished", "released", "expired", "unbound-finished"):
            kind = "finished" if close == "unbound-finished" else close
            closed = dict(event=f"lease_{kind}", task=TASK, lease_id=lease["id"],
                          transaction_id="a" * 32, generation=lease.get("generation"), scope=lease["scope"],
                          worktree=lease["worktree"], declared_gates=lease["gates"], bound_intent=lease["intent"])
            if close == "finished":
                closed.update(design_schema=2, design=lease["design"])
            log.append(closed)
        rows = [unrelated] if close else [unrelated, lease]
        write_json(state / "leases.json", dict(version=1, leases=rows))
        (state / "events.jsonl").write_bytes(encode_events(log))
        base_state = snapshot(state)
        old_packet = (repo / PACKET).read_bytes()
        if alter_packet is not None:
            (repo / PACKET).write_bytes(alter_packet(old_packet))

        args = dict(agent=AGENT, revision=str(len(digests)), digest=digests[-1], reason=" Wording only – 예약 ")
        args.update(overrides.get(name, {}))
        suffix = [TASK, *(arg for key, val in args.items() for arg in (f"--{key}", val))]
        outputs, normalized = [], []
        for cmd, env in commands:
            restore(state, base_state)
            kwargs = dict(cwd=repo, env=dict(env, OAH_WORKER="1") if worker else env)
            live = lease
            expected_state = base_state
            if lock_edit:
                live = dict(lease, **lock_edit)

                def mutate():
                    nonlocal expected_state
                    write_json(state / "leases.json", dict(version=1, leases=[unrelated, live]))
                    renewed = dict(started, event="lease_renewed", generation=live["generation"],
                                   design=live["design"], scope=live["scope"], gates=live["gates"])
                    (state / "events.jsonl").write_bytes(encode_events([*log, renewed]))
                    expected_state = snapshot(state)

                results = [run_locked(cmd + suffix, kwargs, oracle_env, state, mutate)]
            elif parallel:
                results = simultaneous(cmd + suffix, kwargs)
            else:
                results = [capture(cmd + suffix, **kwargs) for _ in range(attempts)]
            outputs.append(results)
            assert results[0][0] == code, (name, results)
            if error:
                assert results[0][2].startswith(error + ": "), (name, results)
            if not action:
                assert snapshot(state) == expected_state, name
                continue
            if attempts > 1 or parallel:
                assert sum("OAH_DESIGN_ALREADY_CURRENT" in result[1] for result in results) == 1, (name, results)
            written = (state / "events.jsonl").read_bytes()
            assert written.startswith(expected_state["events.jsonl"])
            event = json.loads(written.removeprefix(expected_state["events.jsonl"]))
            old = live["design"]
            assert isinstance(old, dict)
            assert event["design_action"] == action and event["old_design"] == old, (name, event)
            assert event["target"] == {
                "lease_id": live["id"],
                "closing_transaction_id": "a" * 32 if close else None,
                "expected_generation": live.get("generation") if close else live.get("generation", 0),
                "expected_design_record_digest": canonical_digest(old),
                "task_basis_digest": old["basis"],
            }, (name, event["target"])
            assert event["reason"] == args["reason"].strip()
            replay = checked([*PYTHON, "-c", REPLAY, str(state), TASK], cwd=repo, env=oracle_env)
            assert json.loads(replay) == event["design"], (name, replay)
            stored = json.loads((state / "leases.json").read_bytes())
            assert stored["leases"][0] == unrelated
            if close:
                assert snapshot(state)["leases.json"] == base_state["leases.json"]
                assert event["lease_id"] is None
            else:
                assert event["lease_id"] == live["id"]
                generation = live.get("generation", 0)
                assert isinstance(generation, int)
                assert stored["leases"][1] == dict(live, design=event["design"], generation=generation + 1)
            normalized.append(normalize_event(event))
        assert outputs[0] == outputs[1], (name, outputs)
        if normalized:
            assert normalized[0] == normalized[1], (name, normalized)
        (repo / PACKET).write_bytes(old_packet)
        print(name, flush=True)

    def seed(newest, accepted):
        fixture = json.loads(checked([*PYTHON, "-c", SEED, TASK, PACKET, packet(intent=TASK), str(newest),
                                      str(accepted)], cwd=repo, env=oracle_env))
        git_run(project, source, "add", ".")
        git_run(project, source, "commit", "-qm", "Pin synthetic task packet and design")
        return fixture

    overrides = {
        "wrong-agent": {"agent": "someone-else"},
        "closed-other-agent": {"agent": "someone-else"},
        "invalid-task-agent": {"agent": "has spaces"},
        "invalid-revision": {"revision": "0"},
        "invalid-digest": {"digest": "bad"},
        "invalid-reason": {"reason": "two\nlines"},
        "stale-digest": {"digest": DIGEST},
        "stale-revision": {"revision": "1"},
        "current-ignores-stale-reference": {"digest": DIGEST, "revision": "17"},
    }
    seeds = {
        "r1": (1, 1),
        "draft": (2, 1),
        "accepted": (2, 2),
        "accepted-draft": (3, 2),
    }
    for scenario, (latest, accepted) in seeds.items():
        project = root / scenario
        repo, state = project / "repo", project / "state"
        repo.mkdir(parents=True)
        state.mkdir()
        (project / "home").mkdir()
        (state / ".lock").touch()
        _, oracle_env, native_env = environments(project, source)
        git_run(project, source, "init", "-q", "-b", "main")
        git_run(project, source, "commit", "-q", "--allow-empty", "-m", "Initialize carry fixture")
        native_cmd = [native, "design", "carry"]
        commands = [(reads, oracle_env), (native_cmd, native_env)]
        fixture = seed(latest, accepted)
        digests = fixture["digests"]
        lease_base = dict(task=TASK, id="synthetic-epoch", agent=AGENT, note="", branch="main",
                          scope=fixture["scope"], gates=fixture["gates"], intent=fixture["intent"],
                          design=fixture["record"], worktree=str(repo), generation=GENERATION,
                          created_at="2026-01-01T00:00:00Z", expires_at="2099-01-01T00:00:00Z")
        unrelated = dict(lease_base, task="unrelated", id="unrelated")
        del unrelated["design"]
        start = dict(event="lease_started", task=TASK, agent=AGENT, lease_id=lease_base["id"],
                     design_schema=2, design=fixture["record"])
        if scenario == "r1":
            for arguments in (["--help"], [], ["--revision", "bad"]):
                assert capture(reads + arguments, cwd=repo, env=oracle_env) == capture(
                    native_cmd + arguments, cwd=repo, env=native_env), arguments
            diff_case("current-ignores-stale-reference")
            diff_case("finished-current", close="finished")
            diff_case("wrong-agent", code=1, error="OAH_LEASE_NOT_YOURS")
            diff_case("open-expired", override={"expires_at": "2026-01-02T00:00:00Z"},
                      code=1, error="OAH_LEASE_EXPIRED")
            for name, error in (("invalid-task-agent", "OAH_AGENT_INVALID"),
                                ("invalid-revision", "OAH_DESIGN_ID_INVALID"),
                                ("invalid-digest", "OAH_DESIGN_ID_INVALID"),
                                ("invalid-reason", "OAH_DESIGN_INPUT_INVALID")):
                diff_case(name, code=1, error=error)
            diff_case("worker", code=1, error="OAH_DESIGN_WORKER_REFUSED", worker=True)
            for close in ("never", "released", "expired", "unbound-finished"):
                diff_case(close, close=close, code=1, error="OAH_DESIGN_BINDING_REQUIRED")
            diff_case("worker-intent-edited", code=1, error="OAH_INTENT_NOT_CURRENT",
                      alter_packet=lambda text: text.replace(b"Revision: 1", b"Revision: 2"))
            diff_case("open-source-mismatch", code=1, error="OAH_DESIGN_SOURCE_MISMATCH",
                      alter_packet=lambda text: text.replace(b"## Design\n", b"## Unrelated\n"))
            diff_case("finished-uses-committed-design", close="finished",
                      alter_packet=lambda text: text.replace(b"## Design\n", b"## Unrelated\n"))
            diff_case("open-binding-invalid", code=1, error="OAH_DESIGN_ORIGIN_INVALID",
                      override={"design": {"version": 1}})
        elif scenario == "draft":
            diff_case("open-draft", action="draft-acknowledged", attempts=2)
            diff_case("finished-draft", close="finished", action="draft-acknowledged", attempts=2)
        elif scenario == "accepted":
            diff_case("open-accepted", action="carried", attempts=2)
            diff_case("open-legacy-generation", action="carried", legacy=True)
            diff_case("closed-other-agent", close="finished", action="carried", attempts=2)
            diff_case("stale-digest", code=1, error="OAH_DESIGN_CHANGED")
            diff_case("stale-revision", code=1, error="OAH_DESIGN_CHANGED")
            diff_case("changed-basis", override={"scope": ["changed"]}, code=1,
                      error="OAH_DESIGN_TASK_INPUTS_CHANGED")
            diff_case("locked-basis-edit", lock_edit={"scope": ["changed"], "generation": GENERATION + 1},
                      code=1, error="OAH_DESIGN_TASK_INPUTS_CHANGED")
            diff_case("locked-generation-edit", lock_edit={"generation": GENERATION + 1}, action="carried")
            old = fixture["record"]
            reference = {key: old["binding"][key] for key in ("revision", "digest")}
            ack = {"kind": "draft", "to": reference, "from": None, "basis": old["basis"],
                   "viewed": {"accepted": reference, "working": {"revision": 2, "digest": DIGEST}},
                   "reason": "Earlier draft", "actor": AGENT, "at": "2026-01-01T00:00:00Z",
                   "decision_id": "b" * 16, "authority": None}
            diff_case("locked-record-edit", lock_edit={"generation": GENERATION + 1,
                      "design": dict(old, draft_ack=ack)}, action="carried")
            diff_case("simultaneous-carry", parallel=True, action="carried")
        else:
            diff_case("open-accepted-and-draft", action="carried", attempts=2)
            diff_case("finished-accepted-and-draft", close="finished", action="carried", attempts=2)

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--native", type=Path, required=True)
    args = parser.parse_args()
    source, native = args.reference.resolve(), args.native.resolve()
    assert sys.version_info[:2] == (3, 14), sys.version
    rev = checked(["git", "-C", str(source), "rev-parse", "HEAD"]).strip()
    assert rev == RELEASE, rev
    with tempfile.TemporaryDirectory(prefix="oah-carry-", dir=Path.cwd()) as root:
        run_fixtures(Path(root), source, str(native))
    print("design carry parity passed")


if __name__ == "__main__":
    main()
