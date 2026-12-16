import hashlib
import json


def sha(value):
    data = json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return "sha256:" + hashlib.sha256(data.encode()).hexdigest()


def origin(lease, operation, run="run with spaces", retirement=False, **changes):
    identity = lease["design"]["task_identity"]
    basis = lease["design"]["basis"]
    manifest = "a" * 64
    record = dict(version=1, repo_common_identity=identity["repo_common_identity"], root_digest=sha("root"),
                  task_identity=identity, task_basis_digest=basis, run=run, epoch={}, profile={"operation": operation},
                  h0={}, index={"roster_absent": True}, view={}, manifest=manifest, data_dir=".oah-design-data",
                  roster=[dict(name=manifest, kind="managed-design-transport-index", bytes=None,
                               sha256="sha256:" + manifest, obligation="available")],
                  policy_sha256=None, nonce="b" * 64, continuity={}, boot={}, live_root=sha("identity"))
    roles = ["holder-worktree", "git-common-dir", "state-dir", "receiving-root"]
    if retirement:
        roles += ["snapshot-parent", "receiving-git-common"]
        descriptor = {"allocation": {"run": run, "task_identity": identity, "task_basis_digest": basis}}
        record["retirement"] = dict(descriptor=descriptor, sha256=sha(descriptor)[7:],
                                    pages_relative=["design-retirement", "not-read"])
    record["live_roots"] = {"version": 1, "profile": "windows-no-reparse-handles-v1",
                            "roots": [dict(roles=roles, path_digest=sha("path"), anchor_digest=sha("anchor"))]}
    record.update(changes)
    return dict(event="design_transport_origin", task=lease["task"], design_schema=2,
                transport=dict(version=1, origin=sha(record), record=record))


def observe(registration, previous, kind, fact):
    identifier = registration["transport"]["origin"]
    pred = {"sequence": 0, "record_digest": identifier}
    if previous:
        pred = {key: previous["transport"][key] for key in pred}
    fact_digest = dict(origin=identifier, sequence=pred["sequence"] + 1, predecessor=pred, kind=kind, fact=fact)
    return dict(event="design_transport_observation", task=registration["task"], ts="2026-01-01T00:00:00Z",
                design_schema=2, transport=dict(version=1, record_digest=sha(fact_digest), **fact_digest))


def recorded_runs(task, invoke, repo, state, write, lease, started):
    run = "run with spaces"
    log = state / "events.jsonl"
    leases = state / "leases.json"
    journal = state / "transaction.json"
    live = origin(lease, "execute")
    inspect = origin(lease, "inspect", retirement=True)
    other = origin(dict(lease, task="other"), "inspect", task_identity=dict(lease["design"]["task_identity"], task_id="other"))
    other_run = origin(lease, "inspect", "other-run")
    without_roots = origin(lease, "inspect", "old-origin")
    del without_roots["transport"]["record"]["live_roots"]
    without_roots["transport"]["origin"] = sha(without_roots["transport"]["record"])
    history = []
    for kind, fact in [
        ("spawn-intent", {}), ("running", {}), ("reads", {"private": "synthetic-private-fact", "count": 0.00001}),
        ("exposure", {"why": "확인 🚀", "state": "staged"}), ("exit-observed", {"quiescent": True}),
        ("delivery-complete", {}), ("cleanup-intent", {}), ("verified-cleaned", {}),
    ]:
        history.append(observe(live, history[-1] if history else None, kind, fact))
    settled = observe(inspect, None, "boot-settled", {"settle": "failed", "quiescent": True})
    checkpoint = observe(inspect, settled, "retirement-checkpoint", {"z": 0.00001, "a": "확인", "page": 1})
    retained = observe(inspect, checkpoint, "retirement-ack-retained", {})
    events = [started, other_run, live, other, inspect, without_roots, *history, settled, checkpoint, retained]

    def run_read(label, *flags, **kwargs):
        output = task(label, "--run", run, *flags, **kwargs)
        assert "synthetic-private-fact" not in output
        return output

    write([lease], events)
    output = json.loads(run_read("recorded-history-json", "--json"))
    rows = output["origins"]
    assert [row["origin"] for row in rows] == [live["transport"]["origin"], inspect["transport"]["origin"]]
    assert [row["state"] for row in rows] == ["VERIFIED_CLEANED", "FAILED"]
    assert rows[0]["eligibility"]["blocked_by"] == ["sticky exposure (staged)", "already VERIFIED_CLEANED"]
    assert rows[1]["eligibility"]["current_authority"] and rows[1]["retirement"]["ack_retained"]
    run_read("recorded-history-text", contains="확인 🚀 (sticky)")
    task("older-origin-without-live-roots", "--run=old-origin", "--json", contains='"state": "PREPARED"')
    task("run-is-a-selector", "--run=../../state", "--json", contains='"origins": []')
    inline = state / "runs" / lease["task"] / "inline" / "result.json"
    inline.parent.mkdir(parents=True)
    inline.write_bytes(b'{"design":{"delivery":"inline","text":"synthetic body"}}\n')
    task("stored-inline-result", "--run=inline", "--json", contains='"origins": []')

    for label, rows in [
        ("expired", [dict(lease, expires_at="2020-01-01T00:00:00Z")]), ("missing", []),
        ("malformed-design", [dict(lease, design={"version": 1})]),
        ("changed-basis", [dict(lease, scope=["other"])]),
    ]:
        write(rows, events)
        output = json.loads(run_read(f"recorded-{label}", "--json"))
        assert all(not item["eligibility"]["current_authority"] for item in output["origins"])

    write([lease], [started, live])
    run_read("prepared-run-text", contains="--settle aborted")
    write([lease], [started, live, history[1], *history])
    output = json.loads(run_read("broken-chain", "--json", contains="observation chain is broken"))
    assert len(output["origins"][0]["history"]) == len(history)
    write([lease], [started, live, live])
    run_read("duplicate-origin", "--json", contains="duplicate or invalid origin registration")
    write([lease], [started, dict(live, design_schema=1), history[0]])
    run_read("invalid-registration-and-orphan-observation", "--json", contains="no verified origin registration")
    bad = origin(lease, "inspect", data_dir="elsewhere")
    write([lease], [bad])
    run_read("digest-valid-invalid-registration", "--json", contains="invalid origin registration")

    write([lease], [live])
    leases.write_bytes(b"{")
    journal.write_bytes(b"{")
    task("absent-run-skips-authority", "--run=absent", contains="origins=0")
    log.write_bytes(b"{")
    run_read("torn-log-before-journal", code=69, contains="incomplete final event line")
    log.write_bytes(b"[]\n{\n")
    run_read("malformed-json-before-non-object", code=69, contains="Expecting property name")
    log.write_bytes(b"[]\n")
    run_read("non-object-event", code=69, contains="an event line is not a JSON object")
    log.write_bytes(b"\xff\n")
    run_read("non-utf8-event", code=69, contains="invalid start byte")
    invoke("invalid-task-before-state", "not/a/task", "--run", run, code=1, contains="OAH_TASK_INVALID")
    config = repo / ".oah" / "config.toml"
    original = config.read_bytes() if config.exists() else None
    config.write_bytes(b"[wiki\n")
    invoke("invalid-config-before-task", "not/a/task", "--run", run, code=69, contains="OAH_CONFIG_INVALID")
    if original is None:
        config.unlink()
    else:
        config.write_bytes(original)
    log.write_bytes((json.dumps(live) + "\n").encode())
    run_read("malformed-journal-before-leases", code=69, contains="malformed lease transaction")
    journal.unlink()
    run_read("recorded-malformed-leases", code=69, contains="not a readable version-1 lease file")
    leases.unlink()
    run_read("recorded-absent-leases", "--json", contains='"current_authority": false')
    write([lease], [started])
    log.unlink()
    run_read("missing-event-log", contains="origins=0")

    nonfinite = observe(live, None, "reads", {"counter": float("nan")})
    write([lease], [started, live, nonfinite])
    run_read("nonstandard-observation-json", "--json", contains='"kind": "reads"',
             checked_boundary="OAH_STATE_CORRUPT:")

    for path, label in [(log, "event-log"), (leases, "authority-document")]:
        write([lease], [started, live])
        target = path.with_suffix(".synthetic-backup")
        path.rename(target)
        try:
            path.symlink_to(target.name)
        except OSError:
            target.rename(path)
        else:
            run_read(f"redirected-{label}", "--json", contains='"current_authority": true',
                     checked_boundary="OAH_STATE_IO:")
            path.unlink()
            target.rename(path)
    write([lease], [started])


def draft_run(task, write, lease, started):
    inspect = origin(lease, "inspect")
    execute = origin(lease, "execute")
    write([lease], [started, inspect, execute])
    output = task("inspection-can-use-needs-review", "--run", "run with spaces", "--json")
    assert [row["eligibility"]["current_authority"] for row in json.loads(output)["origins"]] == [True, False]
    write([lease], [started])
