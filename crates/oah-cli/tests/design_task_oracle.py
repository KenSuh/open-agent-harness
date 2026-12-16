import argparse
from difflib import unified_diff
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import venv

from .design_carry_oracle import AGENT, GENERATION, PACKET, SEED, TASK, encode_events, write_json
from .design_read_oracle import RELEASE, SOURCE_TREE, inventory
from .design_recovery_oracle import capture, checked, environments, git_run
from .design_task_argument_cases import ORDERED_OPTION_CASES
from .design_task_blob_oracle import recorded_blobs
from .design_task_run_oracle import draft_run, recorded_runs
from .lease_start_oracle import packet
from .lease_start_readout import canonical, framed, materials

PYTHON = [sys.executable, "-S", "-B"]


def replay(fixtures, source, native, *, arguments_only=False, hfs_blob_only=False):
    repo, state, home = (fixtures / folder for folder in ("repo", "state", "home"))
    for directory in (repo, state, home):
        directory.mkdir(parents=True)
    _, reference, blocked = environments(fixtures, source)
    blocked["OPEN_AGENT_HARNESS_PYTHON"] = str(home / "unavailable" / "python3")
    native_env = dict(blocked)
    del native_env["OPEN_AGENT_HARNESS_PYTHON"]
    oracle = [*PYTHON, "-m", "oah"]
    assert checked([*oracle, "--version"], cwd=home, env=reference).strip() == "oah 1.7.14"
    git_run(fixtures, source, "init", "-qb", "main")
    git_run(fixtures, source, "commit", "--allow-empty", "-qm", "Fixture")
    cases = []

    environment = fixtures.parent / "legacy-runtime"
    venv.EnvBuilder(with_pip=False).create(environment)
    interpreter = environment / ("Scripts/python.exe" if sys.platform == "win32" else "bin/python3")
    purelib = Path(checked([interpreter, "-B", "-c", "import sysconfig; print(sysconfig.get_path('purelib'))"],
                           cwd=home, env=reference).strip())
    (purelib / "fixture-source.pth").write_text(str(source / "src") + "\n", encoding="utf-8")
    legacy_reference = dict(reference, OAH_WORKER="1")
    legacy_env = dict(legacy_reference, OPEN_AGENT_HARNESS_PYTHON=str(interpreter))

    def observe(label, *suffix, cwd=repo, code: int | None = 0, contains="", compatibility: bool = False,
                checked_boundary: str | None = None, boundary_code: int = 69):
        args = ("design", "task", *suffix)
        before = inventory(fixtures)
        expect = capture([*oracle, *args], cwd=cwd, env=legacy_reference if compatibility else reference)
        assert inventory(fixtures) == before, (label, "pinned source changed the fixture")
        actual = capture([native, *args], cwd=cwd, env=legacy_env if compatibility else native_env)
        assert inventory(fixtures) == before, (label, "native read changed the fixture")
        explicit = capture([native, *args], cwd=cwd, env=blocked)
        assert inventory(fixtures) == before, (label, "native read with explicit interpreter changed the fixture")
        assert (code is None or expect[0] == code) and contains in expect[1] + expect[2], (label, expect[0], expect[2], expect[1][:900])
        if checked_boundary:
            assert actual[:2] == (boundary_code, "") and actual[2].startswith(checked_boundary), (label, actual)
        else:
            assert actual[:1] == expect[:1] and actual[2] == expect[2], (label, expect[:1], actual[:1], expect[2], actual[2])
            wanted, found = expect[1], actual[1]
            assert wanted == found, (label, "".join(unified_diff(wanted.splitlines(True), found.splitlines(True)))[:8000])
        case: dict[str, str | int | tuple[str, ...]] = dict(
            name=label, args=args, inventory="unchanged", code=actual[0],
            stdout=actual[1], stderr=actual[2], oracle_code=expect[0], oracle_stdout=expect[1], oracle_stderr=expect[2],
        )
        if checked_boundary:
            case["checked_boundary"] = checked_boundary
        if compatibility:
            assert explicit[0] == 69 and explicit[2].startswith("OAH_SOURCE_PYTHON_INVALID:"), (label, explicit)
            case.update(blocked_code=explicit[0], blocked_stderr=explicit[2])
        else:
            assert explicit == actual, (label, explicit[0], explicit[2])
        cases.append(case)
        return actual[1]

    def task(label, *flags, **kwargs):
        return observe(label, TASK, *flags, **kwargs)

    if hfs_blob_only:
        recorded_blobs(task, observe, repo, home, hfs_blob_only=True)
        return cases

    observe("help", "--help", cwd=home, contains="--restore-gate-history")
    observe("help-after-unknown", "--wat", "--help", cwd=home, contains="usage: oah design task")
    observe("missing-positional", "--wat", code=2, contains="required: task")
    task("unknown-options", "--wat", "extra", code=2, contains="unrecognized arguments: --wat extra")
    task("ambiguous-switch", "--re", code=2, contains="ambiguous option")
    task("flag-value", "--json=false", code=2, contains="ignored explicit argument 'false'")
    task("missing-number", "--length", code=2, contains="expected one argument")
    task("invalid-number", "--offset=oops", code=2, contains="invalid int value: 'oops'")
    observe("negative-prefix-task", "-1x", code=1, contains="OAH_TASK_INVALID")
    task("negative-prefix-evidence-plan", "--evidence-plan", "-1x", code=1, contains="OAH_LEASE_NOT_FOUND")
    task("negative-prefix-offset", "--offset", "-1e5", code=2, contains="invalid int value: '-1e5'")
    task("negative-prefix-length", "--length", "-.5x", code=2, contains="invalid int value: '-.5x'")
    task("invalid-choice", "--settle", "ok", code=2, contains="invalid choice: 'ok'")
    observe("invalid-outside-repo", "not/a/task", cwd=home, code=69, contains="OAH_NOT_A_REPO")
    observe("invalid-task", "not/a/task", code=1, contains="OAH_TASK_INVALID")
    observe("end-of-options", "--", "--gate-history", code=1, contains="OAH_TASK_INVALID")
    task("end-of-options-after-option", "--json", "--", code=2, contains="unrecognized arguments: --")
    task("never-leased", "--check", code=1, contains="OAH_LEASE_NOT_FOUND")
    task("history-companions-alone", "--page=fixture", "--expect-current=absent", code=1,
         contains="OAH_LEASE_NOT_FOUND")
    for label, suffix, code, message in ORDERED_OPTION_CASES:
        observe(label, *suffix, code=code, contains=message)
    for spelling in ("--run", "--ru"):
        task(f"inline-run-{spelling[2:]}", f"{spelling}=some run", contains="run=some run origins=0")
    task("empty-run-value", "--run=", "--json", contains='"run": ""')
    task("run-last-value-wins", "--run=first", "--ru=second", "--check", contains="run=second origins=0")
    if arguments_only:
        return cases

    data = json.loads(checked([*PYTHON, "-c", SEED, TASK, PACKET, packet(), "1", "1"], cwd=repo, env=reference))
    packet_path = repo / PACKET
    packet_bytes = packet_path.read_bytes()
    record = data["record"]
    lease = dict(task=TASK, id="synthetic-epoch", agent=AGENT, note="", branch="main", scope=data["scope"],
                 gates=data["gates"], intent=data["intent"], design=record, worktree=str(repo), generation=GENERATION,
                 created_at="2026-01-01T00:00:00Z", expires_at="2099-01-01T00:00:00Z")
    started = dict(event="lease_started", task=TASK, agent=AGENT, lease_id=lease["id"], design_schema=2,
                   worktree=str(repo), scope=lease["scope"], gates=lease["gates"], intent=lease["intent"], design=record)
    git_run(fixtures, source, "add", ".")
    git_run(fixtures, source, "commit", "-qm", "Bind fixture design")
    task("packet-without-lease", "--json", "--check", code=1, contains="its packet has a ## Design section")
    packet_path.write_bytes(packet_bytes.replace(b"## Design", b"## Removed"))
    task("packet-in-head-only", "--check", code=1, contains="packet committed at HEAD")
    packet_path.write_bytes(packet_bytes)

    def write(rows, events):
        write_json(state / "leases.json", dict(version=1, leases=rows))
        (state / "events.jsonl").write_bytes(encode_events(events))

    legacy = {key: value for key, value in lease.items() if key not in ("design", "intent")}
    write([dict(legacy, task="legacy")], [])
    observe("legacy-unbound", "--j", "legacy", "--check", contains='"state": "unbound"')
    write([lease], [started])
    task("current-text", "--check", contains="state=current")
    task("current-json", "--json", "--check", contains='"state": "current"')
    task("current-abbreviated-help", "--he", contains="usage: oah design task")
    task("current-abbreviated-flag-value", "--j=true", code=2, contains="ignored explicit argument 'true'")
    task("ordinary-ignores-run-companions", "--evidence-plan", "unused", "--retain", "--transport-cleanup", contains="state=current")
    recorded_runs(task, observe, repo, state, write, lease, started)
    write([dict(lease, expires_at="2020-01-01T00:00:00Z")], [started])
    task("expired-open", "--json", "--check", code=1, contains="OAH_DESIGN_CHANGED")
    write([dict(lease, scope=["other"])], [started])
    task("changed-scope", "--json", "--check", code=1, contains="OAH_DESIGN_TASK_INPUTS_CHANGED")
    write([dict(lease, gates=["other"])], [started])
    task("changed-gates", "--check", code=1, contains="the task's intent, scope or gates")
    write([lease], [started])
    packet_path.write_bytes(packet_bytes.replace(b"Revision: 1", b"Revision: 2"))
    task("stale-intent", "--json", "--check", code=1, contains="the actual task intent is stale")
    packet_path.write_bytes(packet_bytes)
    write([dict(lease, design={"version": 1})], [started])
    task("invalid-record", "--json", "--check", code=1, contains="OAH_DESIGN_RECORD_INVALID")
    invalid = dict(record, binding=dict(record["binding"], uid="b" * 32))
    write([dict(lease, design=invalid)], [started])
    task("invalid-project-binding", "--json", "--check", code=1, contains="another project with the same ID")
    missing = dict(record, binding=dict(record["binding"], design="absent"))
    write([dict(lease, design=missing)], [started])
    task("missing-bound-design", "--json", "--check", code=1, contains="OAH_DESIGN_NOT_FOUND")
    write([lease], [started, dict(event="design_carried", task=TASK)])
    task("invalid-origin", "--json", "--check", code=1, contains="OAH_DESIGN_ORIGIN_INVALID")
    (state / "events.jsonl").write_bytes(b"{\n")
    task("unreadable-log", "--json", "--check", code=69, contains="OAH_DESIGN_ORIGIN_UNKNOWN")

    closed = dict(event="lease_finished", task=TASK, lease_id=lease["id"], transaction_id="a" * 32,
                  worktree=str(repo), scope=lease["scope"], declared_gates=lease["gates"], bound_intent=lease["intent"],
                  design_schema=2, design=record)
    for kind in ("finished", "released", "expired"):
        end = closed if kind == "finished" else dict(event=f"lease_{kind}", task=TASK, lease_id=lease["id"])
        write([], [started, end])
        task(f"closed-{kind}", "--json", "--check", contains=f"closed ({kind})")

    write([lease], [started])
    package = """
import sys
from pathlib import Path
from oah.design.store import open_store
store = open_store()
old = store.context('sample', 'plan').current
part = Path(sys.argv[1]).read_text(encoding='utf-8')
new = store.save('sample', 'plan', expect_revision=old.revision, expect_digest=old.digest,
                 reason=sys.argv[2], parts={'design': part}, event=f'fixture-{old.revision}')
if '--accept' in sys.argv:
    store.accept('sample', 'plan', revision=new.revision, digest=new.digest, reason='Approved',
                 event=f'approval-{new.revision}')
print(new.digest)
"""

    def advance(text, reason, accept=False):
        part = home / "design.txt"
        part.write_text(text, encoding="utf-8")
        args = [str(part), reason, *(["--accept"] if accept else [])]
        digest = checked([*PYTHON, "-c", package, *args], cwd=repo, env=reference).strip()
        git_run(fixtures, source, "add", ".")
        git_run(fixtures, source, "commit", "-qm", "Advance fixture design")
        return digest

    side = fixtures / "side"
    git_run(fixtures, source, "worktree", "add", "-qb", "task-copy", str(side))
    digest = advance("Revised 계획 🚀\n\n```text\nfixture\n```\n", "Review wording")
    task("newer-draft", "--check", code=1, contains="since r1: r2")
    task("newer-draft-json", "--json", contains="OAH_DESIGN_NEEDS_REVIEW")
    draft_run(task, write, lease, started)
    write([dict(lease, worktree=str(side))], [started])
    task("holder-worktree-authority", "--json", contains='"source": "authority"')
    write([lease], [started])
    ref = {key: record["binding"][key] for key in ("revision", "digest")}
    ref2 = dict(revision=2, digest=digest)
    ack = {"kind": "draft", "to": ref, "from": None, "basis": record["basis"],
           "viewed": {"accepted": ref, "working": ref2}, "reason": "Read the newer draft", "actor": AGENT,
           "at": "2026-01-01T00:00:00Z", "decision_id": "b" * 16, "authority": None}
    write([dict(lease, design=dict(record, draft_ack=ack))], [started])
    task("acknowledged-draft", "--check", contains="draft acknowledged r2")
    private_path = "/" + "/".join(("Users", "fixture", "notes"))
    private = dict(record, draft_ack=dict(ack, reason=f"Read {private_path} locally"))
    write([dict(lease, design=private)], [started])
    task("private-path-in-readout", "--json", code=1, contains="privacy rule home-path")

    write([lease], [started])
    accept = "from oah.design.store import open_store; s=open_store(); cur=s.context('sample','plan').current; s.accept('sample','plan',revision=cur.revision,digest=cur.digest,reason='Approved')"
    checked([*PYTHON, "-c", accept], cwd=repo, env=reference)
    git_run(fixtures, source, "add", ".")
    git_run(fixtures, source, "commit", "-qm", "Accept revision two")
    task("accepted-moved", "--check", code=1, contains="the task is still bound to r1")
    task("accepted-moved-json", "--json", "--check", code=1, contains="OAH_DESIGN_CONTEXT_STALE")
    carried = dict(ack, kind="carry", to=ref2, viewed=dict(accepted=ref2, working=ref2), reason="Task scope is unchanged")
    carried["from"] = ref
    updated = dict(record, binding=dict(record["binding"], **ref2), carried=[carried])
    write([dict(lease, design=updated)], [started])
    task("carried-json", "--json", "--check", contains="Task scope is unchanged")
    task("carried-text", "--check", contains="carried r1 -> r2")

    page = repo / "docs/wiki/designs/sample/sample--plan.md"
    page.write_bytes(page.read_bytes().replace(b"Revised", b"Edited"))
    task("edited-page", "--json", "--check", code=1, contains="OAH_DESIGN_UNREGISTERED_EDIT")
    git_run(fixtures, source, "restore", str(page))

    write([lease], [started])
    advance("Large design paragraph.\n" * 12000, "Budget test")
    task("over-budget", "--check", code=1, contains="Reference delivery is not possible either")
    original = b"Synthetic public catalog entry.\n" * 6500
    advance(framed(canonical(materials(original))), "Reference preview")
    task("reference-preview", "--json", contains="### Design data")
    private_assignment = " = ".join(("Synthetic example: PASSWORD", "example-fixture-value\n"))
    advance(private_assignment, "Privacy test")
    task("privacy-refusal", "--json", code=1, contains="privacy rule env-secret")

    task("gate-history-abbreviation", "--gate-h", contains="page=live entries=0")
    task("gate-history-invalid-page", "--gate-history", "--page", "fixture", code=1, contains="64-hex sha256")
    task("gate-history-missing-current", "--restore-gate-history=fixture", code=1, contains="needs --expect-current")
    task("run-before-history", "--gate-history", "--restore-gate-history=fixture", "--run=fixture", contains="origins=0")
    task("cleanup-handoff", "--run", "some run", "--transport-c", "--json",
         code=1, contains="dispatched workers do not clean design transport data", compatibility=True)
    recorded_blobs(task, observe, repo, home)
    return cases


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--native", type=Path, required=True)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--arguments-only", action="store_true")
    mode.add_argument("--hfs-blob-only", action="store_true", help="run the compatibility chunk on a macOS HFS+ TMPDIR")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    repo = Path(__file__).resolve().parents[3]
    git = ["git", "-C", str(repo)]
    assert checked([*git, "rev-parse", f"{RELEASE}:src/oah"]).strip() == SOURCE_TREE
    archive = subprocess.check_output([*git, "-c", "core.autocrlf=false", "-c", "core.eol=lf",
                                       "archive", "--format=tar", RELEASE, "src/oah"])
    with tempfile.TemporaryDirectory(prefix="oah-design-task-") as temp:
        root = Path(temp).resolve()
        source = root / "source"
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(source, filter="data")
        cases = replay(root / "fixtures", source, args.native.resolve(),
                       arguments_only=args.arguments_only, hfs_blob_only=args.hfs_blob_only)
    if args.output:
        artifact = dict(release=RELEASE, source_tree=SOURCE_TREE, platform=sys.platform,
                        python_version=sys.version, cases=cases)
        args.output.write_text(json.dumps(artifact, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"{len(cases)} task design cases passed with unchanged fixture inventories")


if __name__ == "__main__":
    main()
