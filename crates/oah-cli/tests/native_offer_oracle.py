import datetime as dt
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
from concurrent.futures import ThreadPoolExecutor

from .capabilities_plan_oracle import PACKET, RELEASE, ROOT, TREE, capture, checked, snapshot


def digest(record):
    encoded = json.dumps(record, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()
    return "sha256:" + hashlib.sha256(encoded).hexdigest()


def fixture_output(args, cwd, env):
    return subprocess.check_output(args, cwd=cwd, env=env, timeout=30)


def release_source(folder, git, env):
    tree = fixture_output([git, "rev-parse", f"{RELEASE}:src/oah"], ROOT, env).decode("ascii")
    assert tree in (f"{TREE}\n", f"{TREE}\r\n"), tree
    archive = fixture_output([git, "archive", RELEASE, "src/oah"], ROOT, env)
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(folder / "release", filter="data")
    return folder / "release/src"


def replay_worker_routing(folder, native):
    work, home, state, template = (folder / name for name in ("work", "home", "state", "empty-template"))
    for path in (work, home, state, template):
        path.mkdir()
    git_path = shutil.which("git")
    assert git_path, "Git is required for the isolated fixture"
    git = Path(git_path).absolute()
    env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT") if name in os.environ}
    env.update(PATH=str(git.parent), HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"),
               OAH_STATE_DIR=str(state), APPDATA=str(home / "appdata"), LOCALAPPDATA=str(home / "local"),
               XDG_CONFIG_HOME=str(home / "xdg"), TMPDIR=str(folder), TEMP=str(folder), TMP=str(folder),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_TEMPLATE_DIR=str(template),
               GIT_NO_LAZY_FETCH="1", GIT_ALLOW_PROTOCOL="file", PYTHONUTF8="1", PYTHONIOENCODING="utf-8",
               OAH_WORKER="1")
    source = release_source(folder, git, env)
    fixture_output([git, "init", "-q"], work, env)
    windows = os.name == "nt"
    poisoned = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(folder / ("python.exe" if windows else "python3")))
    candidate_env = poisoned
    if windows:
        venv = folder / "reference-venv"
        fixture_output([sys.executable, "-B", "-m", "venv", "--without-pip", venv], work, env)
        python = venv / "Scripts/python.exe"
        packages = Path(fixture_output([python, "-B", "-c", "import sysconfig; print(sysconfig.get_path('purelib'))"],
                                       work, env).decode().strip())
        assert packages.is_relative_to(venv)
        (packages / "oah-fixture.pth").write_text(f"{source}\n", encoding="utf-8")
        candidate_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(python))

    args = ["call", "settle", "--run", "r20261217T000000Z-00000000", "--offer-digest", "0" * 64,
            "--host-child-id", "local-fixture", "--outcome", "succeeded",
            "--result-file", str(folder / "missing-reply.txt"), "--json"]
    before = snapshot(work), snapshot(state)

    def run(command, environ):
        result = subprocess.run([*command, *args], cwd=work, env=environ, capture_output=True, timeout=30)
        assert (snapshot(work), snapshot(state)) == before, command
        return result.returncode, result.stdout, result.stderr

    reference = run([sys.executable, "-B", "-S", "-m", "oah"], dict(env, PYTHONPATH=str(source)))
    newline = b"\r\n" if windows else b"\n"
    assert reference == (1, b"", b"OAH_SKILLS_WORKER_REFUSED: a dispatched worker cannot settle a native offer; "
                         b"the lead settles it after the subagent returns" + newline), reference
    candidate = run([native], candidate_env)
    assert candidate == reference, (candidate, reference)
    if windows:
        code, out, err = run([native], poisoned)
        assert (code, out) == (69, b"") and err.startswith(b"OAH_SOURCE_PYTHON_INVALID:"), (code, out, err)
    print(f"PASS worker settlement byte parity (exit 1), {sys.platform} routing, and unchanged project and state")


def replay(folder, native):
    work, home, state, tools = (folder / name for name in ("work café", "home", "state", "tools"))
    for path in (work, home, tools):
        path.mkdir()
    git_path = shutil.which("git")
    assert git_path, "Git is required for the isolated fixture"
    git = Path(git_path).absolute()
    (tools / "git").symlink_to(git)
    env = dict(PATH=str(tools), HOME=str(home), OAH_HOME=str(home / "oah"), OAH_STATE_DIR=str(state),
               TMPDIR=str(folder), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
               GIT_NO_LAZY_FETCH="1", GIT_ALLOW_PROTOCOL="file")
    source = release_source(folder, git, env)
    reference = [sys.executable, "-B", "-S", "-m", "oah"]
    source_env = dict(env, PYTHONPATH=str(source))
    assert checked([*reference, "--version"], work, source_env).strip() == b"oah 1.7.14"

    def git_run(*args):
        return fixture_output([git, *args], work, env)

    git_run("init", "-q")
    (work / ".oah").mkdir()
    (work / "src").mkdir()
    (work / "src/example.py").write_text("value = 1\n", encoding="utf-8")
    config = work / ".oah/config.toml"
    config.write_text('[engines.codex.tiers.medium]\nmodel = "fixture-model"\neffort = "high"\n', encoding="utf-8")
    packet = work / "PACKET.md"
    packet.write_text(PACKET.replace("### Constraints\n", "### Constraints\n- Disable the re-ranker.\n").replace(
        "## Acceptance", "- review: kind=review intensity=medium reasoning=high risk=normal → medium (advice=fixture)\n"
        "- review → codex → medium\n## Acceptance"), encoding="utf-8")
    git_run("add", ".oah", "src", "PACKET.md")
    git_run("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "fixture")
    checked([*reference, "start", "--task", "fixture", "--agent", "claude", "--packet", "PACKET.md"], work, source_env)

    base = ["call", "codex", "--stage", "review", "--launcher", "native", "--tier", "medium", "--task", "fixture",
            "--message", "Read the café fixture.\nUse the bound lease.", "--json"]
    poisoned = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(folder / "absent/python3"))
    prior_events = (state / "events.jsonl").read_bytes()
    prior_lease = (state / "leases.json").read_bytes()
    native_offer = json.loads(checked([native, *base, "--packet=PACKET.md"], work, poisoned))
    assert shutil.which("python3", path=env["PATH"]) is None
    assert not Path(poisoned["OPEN_AGENT_HARNESS_PYTHON"]).exists()
    assert (state / "events.jsonl").read_bytes() == prior_events and (state / "leases.json").read_bytes() == prior_lease
    run = state / "runs/fixture" / native_offer["run"]
    assert {path.name for path in run.iterdir()} == {"result.json", "skills.json", "prompt.md", "native-offer.json"}
    assert json.loads((run / "native-offer.json").read_bytes()) == native_offer["offer"]
    prompt = (run / "prompt.md").read_bytes()
    assert prompt.decode() == native_offer["host"]["params"]["message"]
    assert native_offer["offer"]["authority"] == "none" and native_offer["offer"]["counted"] is False
    assert native_offer["offer"]["target"]["model"] == "fixture-model"
    print("PASS public offer with Git-only PATH and an unusable source interpreter")

    released = json.loads(checked([*reference, *base], work, source_env))
    released_run = run.parent / released["run"]
    strip_offer = lambda value: {key: val for key, val in value.items() if key not in
                                 ("run", "id", "created_at", "expires_at", "pack_id", "message", "canary_sha256")}
    assert strip_offer(native_offer["offer"]) == strip_offer(released["offer"]), (native_offer["offer"], released["offer"])
    for name, varying in (("result.json", {"run_id", "created_at"}), ("skills.json", set())):
        stable = lambda path: {key: val for key, val in json.loads((path / name).read_bytes()).items() if key not in varying}
        assert stable(run) == stable(released_run), (name, stable(run), stable(released_run))
    scrub = lambda data: re.sub(rb"OAH-NATIVE-[0-9a-f]{16}", b"CANARY", re.sub(rb"r\d{8}T\d{6}Z-[0-9a-f]{8}", b"RUN", data))
    assert scrub(prompt) == scrub((released_run / "prompt.md").read_bytes()), (prompt.decode(), (released_run / "prompt.md").read_text())
    print("PASS v1.7.14 parity for offer identities, prepared result, skills and exact prompt template")

    wait_code, _, wait_err = capture([native, "wait", native_offer["run"]], work, poisoned)
    assert wait_code == 1 and b"OAH_RUN_NATIVE" in wait_err
    reply = folder / "reply.txt"
    reply.write_text("Fabricated local review reply.\n", encoding="utf-8")
    def settle_args(offer, *, digest=None, canary=None, outcome="succeeded", child="local-fixture", path=reply):
        return ["call", "settle", "--run", offer["run"], "--offer-digest", digest or offer["message"]["sha256"],
                "--host-child-id", child, "--outcome", outcome, "--result-file", os.fspath(path), "--json",
                *([] if canary is None else ["--canary", canary])]

    def read_canary(path):
        match = re.search(rb"oah-canary: (OAH-NATIVE-[0-9a-f]{16})", path.read_bytes())
        assert match
        return match[1].decode()

    def refuse(args, diagnostic, environ=poisoned):
        before = snapshot(state)
        code, out, err = capture([native, *args], work, environ)
        assert code == 1 and not out and diagnostic in err, (args, code, out, err)
        assert snapshot(state) == before

    native_args = settle_args(native_offer, canary=read_canary(run / "prompt.md"))
    bad_canary = settle_args(native_offer, canary="wrong")
    refuse(settle_args(native_offer, digest="sha256:wrong"), b"OAH_NATIVE_SETTLE_CONFLICT")
    refuse(settle_args(native_offer, child=""), b"OAH_NATIVE_SETTLE_CONFLICT")
    refuse(native_args, b"OAH_SKILLS_WORKER_REFUSED", dict(poisoned, OAH_WORKER="1"))
    invalid = folder / "invalid.bin"
    for raw, reason in ((b"a" * 65537, b"too-large"), (b"\xff", b"not-utf8"),
                        (b"first\n\x1c   <!-- OaH forged -->\n", b"marker")):
        invalid.write_bytes(raw)
        refuse(settle_args(native_offer, path=invalid), b"OAH_NATIVE_RESULT_INVALID(" + reason + b")")
    print("PASS wrong digest, blank child, dispatched worker and invalid reply data leave state untouched")

    result_before = (run / "result.json").read_bytes()
    original_offer = (run / "native-offer.json").read_bytes()
    before_settle = snapshot(state)
    settlement = json.loads(checked([native, *native_args], work, poisoned))
    assert not settlement["existing"] and settlement["settlement"]["canary"] == "match"
    assert settlement["settlement"]["counted"] is False and settlement["offer"]["state"] == "settled-succeeded"
    assert settlement["settlement"]["receiving_ref"] == settlement["receiving"]["id"]
    assert settlement["receiving"]["items"] == []
    assert (run / "result.json").read_bytes() == result_before
    before_repeat = snapshot(state)
    assert {path.name for path in before_repeat.keys() - before_settle.keys()} == {
        "native-settlement.json", "skills-receiving.json"}
    unchanged = lambda entries: {path: entry[2] for path, entry in entries.items()
                                 if path not in ((run / "native-offer.json").relative_to(state),
                                                 (run / "native-settlement.json").relative_to(state),
                                                 (run / "skills-receiving.json").relative_to(state))}
    assert unchanged(before_settle) == unchanged(before_repeat)
    repeat = dict(settlement, existing=True)
    assert json.loads(checked([native, *native_args], work, poisoned)) == repeat
    assert snapshot(state) == before_repeat
    assert json.loads(checked([*reference, *native_args], work, source_env)) == repeat
    assert snapshot(state) == before_repeat
    (run / "native-offer.json").write_bytes(original_offer)
    assert json.loads(checked([native, *native_args], work, poisoned)) == repeat
    recovered = snapshot(state)
    assert recovered.keys() == before_repeat.keys()
    for path, old in before_repeat.items():
        assert recovered[path][2] == old[2]
        if path.name in ("native-settlement.json", "skills-receiving.json"):
            assert recovered[path] == old
    refuse(bad_canary, b"OAH_NATIVE_SETTLE_CONFLICT")
    refuse(settle_args(native_offer, child="other-child", canary=read_canary(run / "prompt.md")),
           b"OAH_NATIVE_SETTLE_CONFLICT")
    previous_reply = reply.read_bytes()
    reply.write_bytes(b"changed reply\n")
    refuse(native_args, b"OAH_NATIVE_SETTLE_CONFLICT")
    reply.write_bytes(previous_reply)
    print("PASS Python-free native settlement, released receipt readback, identical retries and interrupted recovery")

    legacy_before = (released_run / "native-offer.json").read_bytes()
    legacy_args = settle_args(released, canary="wrong", outcome="failed")
    legacy = json.loads(checked([native, *legacy_args], work, poisoned))
    assert not legacy["existing"] and legacy["settlement"]["canary"] == "mismatch"
    assert legacy["offer"]["state"] == "settled-failed"
    assert json.loads(checked([*reference, *legacy_args], work, source_env)) == dict(legacy, existing=True)
    receiving = released_run / "skills-receiving.json"
    settle_record = released_run / "native-settlement.json"
    receiving.unlink()
    settle_record.unlink()
    (released_run / "native-offer.json").write_bytes(legacy_before)
    released_settled = json.loads(checked([*reference, *legacy_args], work, source_env))
    exclude_time = lambda record: {key: value for key, value in record.items() if key not in ("at", "id", "receiving_ref")}
    for key in ("receiving", "settlement"):
        assert exclude_time(legacy[key]) == exclude_time(released_settled[key])
    assert json.loads(checked([native, *legacy_args], work, poisoned)) == dict(released_settled, existing=True)
    assert (state / "events.jsonl").read_bytes() == prior_events and (state / "leases.json").read_bytes() == prior_lease
    print("PASS released offer settles natively with cooperative mismatch, and released first receipts replay natively")

    plain = checked([native, *base[:-1], "--no-rerank"], work, env)
    header, text = plain.split(b"----- BEGIN MESSAGE -----\n")
    plain_run = re.search(rb"OAH_NATIVE_OFFERED run=(\S+)", header)
    assert plain_run
    assert text.split(b"----- END MESSAGE -----\n")[0] == (run.parent / plain_run[1].decode() / "prompt.md").read_bytes()
    print("PASS text offer matches stored prompt with the source interpreter unset")

    probe = folder / "python3"
    probe.write_text('#!/bin/sh\nshift 4\nprintf "%s\\000" "$@"\nexit 27\n', encoding="utf-8")
    probe.chmod(0o700)
    probe_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(probe))

    def handed_off(args, cwd=work):
        before = snapshot(cwd), snapshot(state)
        code, out, err = capture([native, *args], cwd, probe_env)
        assert (code, out, err) == (27, b"\0".join(os.fsencode(value) for value in ["1.7.14", *args]) + b"\0", b""), (args, code, out, err)
        assert (snapshot(cwd), snapshot(state)) == before

    handed_off(["call", "codex", "--stage=review", "--launcher", "process", "--tier", "medium", "--message", "x  café\ny"])
    print("PASS unmatched process route hands off the original argv byte for byte")

    plain_state = run.parent / plain_run[1].decode()
    offer_file = plain_state / "native-offer.json"
    offer_bytes = offer_file.read_bytes()
    plain_offer = json.loads(offer_bytes)
    plain_args = settle_args({"run": plain_offer["run"], "message": plain_offer["message"]}, child="Hôte café 42")

    def update_offer(**changes):
        changed = dict(plain_offer, **changes)
        stated = {key: value for key, value in changed.items() if key not in ("id", "state", "settlement")}
        changed["id"] = digest(stated)
        offer_file.write_text(json.dumps(changed), encoding="utf-8")

    handbook = home / ".claude/agents/oah-medium.md"
    handbook.parent.mkdir(parents=True)
    fixture_output([sys.executable, "-B", "-S", "-c",
                    "from oah.init import agent_text; from pathlib import Path; import sys; "
                    "Path(sys.argv[1]).write_bytes(agent_text('medium', 'sonnet', 'medium'))", handbook], work, source_env)
    claude = json.loads(checked([*reference, "call", "claude", "--stage=initial", "--launcher=native",
                                "--tier=medium", "--task=fixture", "--json"], work, source_env))
    claude_args = settle_args(claude, child="Hôte café 42")
    handed_off(claude_args)
    assert json.loads(checked([*reference, *claude_args], work, source_env))["offer"]["state"] == "settled-succeeded"
    print("PASS unsupported settlement profile hands off the complete original argv before a write")

    old = (dt.datetime.now(dt.timezone.utc) - dt.timedelta(days=2)).replace(microsecond=0)
    iso = lambda at: at.isoformat().replace("+00:00", "Z")
    result_file = plain_state / "result.json"
    result_bytes = result_file.read_bytes()
    result_file.write_text(json.dumps(dict(json.loads(result_bytes), created_at=iso(old))), encoding="utf-8")
    update_offer(created_at=iso(old), expires_at=iso(old + dt.timedelta(hours=24)))
    refuse(plain_args, b"the offer expired")
    result_file.write_bytes(result_bytes)
    for key in ("budget_profile", "prep_id", "pack_id"):
        update_offer(**{key: "sha256:" + "f" * 64})
        refuse(plain_args, b"OAH_NATIVE_OFFER_STALE")
    for changed_task in (dict(plain_offer["task"], task="foreign-task"),
                         dict(plain_offer["task"], lease=dict(plain_offer["task"]["lease"], generation=0)),
                         dict(plain_offer["task"], lease=dict(plain_offer["task"]["lease"], generation=99))):
        update_offer(task=changed_task)
        refuse(plain_args, b"OAH_NATIVE_OFFER_STALE")
    offer_file.write_bytes(offer_bytes)
    for changes in ({"status": "finished"}, {"launcher": {"name": "process"}}):
        result_file.write_text(json.dumps(dict(json.loads(result_bytes), **changes)), encoding="utf-8")
        refuse(plain_args, b"OAH_NATIVE_OFFER_STALE")
    result_file.write_bytes(result_bytes)

    lease_path = state / "leases.json"
    lease_path.unlink()
    refuse(plain_args, b"OAH_NATIVE_OFFER_STALE")
    for fields in ({"generation": 0}, {"id": "replacement-lease"}, {"expires_at": iso(old)},
                   {"task": "foreign-task"}, {"worktree": str(folder / "other-worktree")}):
        changed = json.loads(prior_lease)
        changed["leases"][0].update(fields)
        lease_path.write_text(json.dumps(changed), encoding="utf-8")
        refuse(native_args, b"OAH_NATIVE_OFFER_STALE")
        refuse(plain_args, b"OAH_NATIVE_OFFER_STALE")
    lease_path.write_bytes(prior_lease)
    before_config = config.read_bytes()
    config.write_bytes(before_config.replace(b"fixture-model", b"changed-model"))
    refuse(native_args, b"OAH_NATIVE_OFFER_STALE")
    config.write_bytes(before_config)
    packet_before = packet.read_bytes()
    for changed_packet in (packet_before.replace(b"A fixture needs a lookup.", b"Changed packet intent."),
                           packet_before.replace(b"- `src`", b"- `different-scope`")):
        packet.write_bytes(changed_packet)
        refuse(native_args, b"OAH_NATIVE_OFFER_STALE")
    packet.write_bytes(packet_before)
    (run / "skills-reads.jsonl").write_bytes(b"{}\n")
    refuse(native_args, b"OAH_NATIVE_OFFER_STALE")
    (run / "skills-reads.jsonl").unlink()
    skills_file = run / "skills.json"
    skills_bytes = skills_file.read_bytes()
    skills_record = json.loads(skills_bytes)
    for changes in ({"warnings": []}, {"unavailable": []}, {"file_kinds": []},
                    {"prepared_e": {"digest": "sha256:" + "e" * 64}}):
        changed = dict(skills_record, **changes)
        assert changed != skills_record
        skills_file.write_text(json.dumps(changed), encoding="utf-8")
        refuse(native_args, b"OAH_NATIVE_OFFER_STALE")
    skills_file.write_bytes(skills_bytes)
    (run / "prompt.md").write_bytes(prompt + b"changed\n")
    refuse(native_args, b"OAH_NATIVE_OFFER_STALE")
    (run / "prompt.md").write_bytes(prompt)
    print("PASS expired offer, terminal run, invalid lease, model, intent, scope and saved-file drift preserve state")

    reply.write_bytes(b"a" * 65536)
    with ThreadPoolExecutor(max_workers=2) as pool:
        simultaneous = list(pool.map(lambda _: json.loads(checked([native, *plain_args], work, poisoned)), range(2)))
    first, retry = sorted(simultaneous, key=lambda result: result["existing"])
    assert not first["existing"] and first["settlement"]["canary"] == "absent"
    assert first["settlement"]["result"]["bytes"] == 65536
    assert retry == dict(first, existing=True)
    plain_report = checked([native, *plain_args[:-1]], work, poisoned)
    assert b"canary=absent (unverified) reads=0/0 (already settled; the first receipt is unchanged)" in plain_report
    assert (state / "events.jsonl").read_bytes() == prior_events and (state / "leases.json").read_bytes() == prior_lease
    print("PASS concurrent claims serialize with one first receipt and accept a 65536-byte reply without an echo")

    reply.write_bytes(previous_reply)
    selections = state / "skills/task-selections"
    check_skill = home / ".agents/skills/requesting-code-review/SKILL.md"
    check_skill.parent.mkdir(parents=True)
    policy = fixture_output([sys.executable, "-B", "-S", "-c",
                             "from oah import discovery, skillsel; from oah.discovery import providers; "
                             "from pathlib import Path; print(discovery.policy_digest("
                             "providers.settings_of(skillsel.settings_for(Path.cwd()))))"], work, source_env).decode().strip()

    def index_selection(offer, *, matching):
        task = offer["offer"]["task"]
        lease = task["lease"] if matching else dict(task["lease"], id="unrelated-lease")
        need_id = "sha256:" + "a" * 64
        selection = {"version": 1, "need_id": need_id, "lease": lease,
                     "packet_digest": "sha256:" + hashlib.sha256(packet_before).hexdigest(),
                     "intent_digest": task["intent"]["digest"], "policy_digest": policy,
                     "review_ids": ["sha256:" + "b" * 64], "selected_by": "lead"}
        selection["id"] = digest(selection)
        selections.mkdir(parents=True, exist_ok=True)
        (selections / f"{selection['id'][7:]}.json").write_text(json.dumps(selection), encoding="utf-8")
        (selections / "index.json").write_text(
            json.dumps({"version": 1, "needs": {need_id: selection["id"]}}), encoding="utf-8")

    for change in ("advisory skill install", "unrelated selection index", "same-holder lease renewal"):
        saved = json.loads(checked([native, *base], work, poisoned))
        saved_run = run.parent / saved["run"]
        args = settle_args(saved, canary=read_canary(saved_run / "prompt.md"))
        if change == "advisory skill install":
            saved_skills = json.loads((saved_run / "skills.json").read_bytes())
            assert "requesting-code-review" in saved_skills["unavailable"]
            check_skill.write_text("---\nname: requesting-code-review\ndescription: Review checklist.\n---\nCheck.\n",
                                   encoding="utf-8")
        elif change == "unrelated selection index":
            index_selection(saved, matching=False)
        else:
            old_lease = json.loads(lease_path.read_bytes())["leases"][0]
            checked([*reference, "renew", "--task", "fixture", "--agent", "claude"], work, source_env)
            live_lease = json.loads(lease_path.read_bytes())["leases"][0]
            assert live_lease["id"] == old_lease["id"] and live_lease["agent"] == old_lease["agent"]
            assert live_lease["generation"] == old_lease["generation"] + 1
            assert saved["offer"]["task"]["lease"]["generation"] == old_lease["generation"]
        initial = snapshot(state)
        native_first = json.loads(checked([native, *args], work, poisoned))
        assert not native_first["existing"] and native_first["offer"]["state"] == "settled-succeeded"
        assert native_first["offer"]["task"] == saved["offer"]["task"]
        assert native_first["settlement"]["task_fingerprint"] == digest(saved["offer"]["task"])
        assert json.loads(checked([*reference, *args], work, source_env)) == dict(native_first, existing=True)
        for name in ("native-settlement.json", "skills-receiving.json"):
            (saved_run / name).unlink()
        offer_path = saved_run / "native-offer.json"
        offer_path.write_bytes(initial[offer_path.relative_to(state)][2])
        release_first = json.loads(checked([*reference, *args], work, source_env))
        assert not release_first["existing"] and release_first["offer"]["state"] == "settled-succeeded"
        for key in ("receiving", "settlement"):
            assert exclude_time(native_first[key]) == exclude_time(release_first[key]), (change, key)
        assert json.loads(checked([native, *args], work, poisoned)) == dict(release_first, existing=True)
        published = {saved_run.relative_to(state) / name for name in
                     ("native-offer.json", "native-settlement.json", "skills-receiving.json")}
        after = snapshot(state)
        assert after.keys() - initial.keys() == published - initial.keys()
        assert {path: item[2] for path, item in after.items() if path not in published} == {
            path: item[2] for path, item in initial.items() if path not in published}
        if change == "advisory skill install":
            check_skill.unlink()
        elif change == "unrelated selection index":
            (selections / "index.json").unlink()
        print(f"PASS saved ordinary settlement matches v1.7.14 after {change}")

    managed = json.loads(checked([native, *base], work, poisoned))
    index_selection(managed, matching=True)
    managed_args = settle_args(managed)
    handed_off(managed_args)
    before = snapshot(state)
    code, out, err = capture([*reference, *managed_args], work, source_env)
    assert code == 1 and not out and b"current managed E inputs need a new preparation" in err, (code, out, err)
    assert snapshot(state) == before
    (selections / "index.json").unlink()
    print("PASS a matching managed selection hands off before writes and the release refuses absent preparation")

    skill = work / ".agents/skills/review-fixture/SKILL.md"
    skill.parent.mkdir(parents=True)
    skill.write_text("---\nname: review-fixture\ndescription: Local review fixture.\n---\nReview the sample.\n",
                     encoding="utf-8")
    with config.open("a", encoding="utf-8") as handle:
        handle.write('\n[skills]\nmode = "reference"\ntelemetry = false\n\n[[skills.extra_rules]]\n'
                     'skill = "review-fixture"\nkinds = ["review"]\n')
    skilled = json.loads(checked([*reference, *base], work, source_env))
    skilled_record = json.loads((run.parent / skilled["run"] / "skills.json").read_bytes())
    assert [item["id"] for item in skilled_record["skills"]] == ["review-fixture"]
    assert skilled["offer"]["bundle_id"] is None
    handed_off(settle_args(skilled))
    config.write_bytes(before_config)
    skill.unlink()
    print("PASS a released Codex review with an installed advisory skill keeps the compatibility route")

    with config.open("a", encoding="utf-8") as handle:
        handle.write("\n[skills]\ntelemetry = false\n")
    need_file = folder / "required.json"
    build_need = (
        "from pathlib import Path\n"
        "import sys, json\n"
        "from oah import call, discovery, skillsel\n"
        "from oah.config import load_config\n"
        "from oah.discovery import providers, tasks\n"
        "root, state = Path.cwd(), Path(sys.argv[1])\n"
        "request = call.CallRequest(engine='codex', stage='review', task='fixture')\n"
        "settings = call.Settings.from_config(load_config(root))\n"
        "basis = call._native_basis(request, settings, root=root, state_dir=state)\n"
        "facts = call.task_basis(basis.holder, basis.task_design, basis.packet, root=root)\n"
        "policy = discovery.policy_digest(providers.settings_of(skillsel.settings_for(root)))\n"
        "item = tasks.need(facts, dispatch_stage='review', policy=policy, required=True)\n"
        "Path(sys.argv[2]).write_text(json.dumps(tasks.needs_file('fixture', [item])), encoding='utf-8')\n"
    )
    fixture_output([sys.executable, "-B", "-S", "-c", build_need, state, need_file], work, source_env)
    with_need = [*base, "--skill-needs", str(need_file)]
    handed_off(with_need)
    before = snapshot(state)
    code, _, err = capture([*reference, *with_need], work, source_env)
    assert code == 1 and b"OAH_SKILL_MANDATORY_MISSING" in err, (code, err)
    assert snapshot(state) == before
    print("PASS ordinary required skill hands off untouched and v1.7.14 refuses missing selection")

    expiry = state / "leases.json"
    live = json.loads(expiry.read_bytes())
    past = (dt.datetime.now(dt.timezone.utc) - dt.timedelta(minutes=1)).isoformat()
    expired = json.loads(prior_lease)
    expired["leases"][0]["expires_at"] = past
    expiry.write_text(json.dumps(expired), encoding="utf-8")
    handed_off(base)
    code, _, err = capture([*reference, *base], work, source_env)
    assert code == 1 and b"OAH_INTENT_NOT_CURRENT" in err, (code, err)
    expiry.write_text(json.dumps(live), encoding="utf-8")
    packet.write_text(packet.read_text().replace("A fixture needs a lookup.", "The fixture has changed."), encoding="utf-8")
    handed_off(base)
    code, _, err = capture([*reference, *base], work, source_env)
    assert code == 1 and b"OAH_INTENT_NOT_CURRENT" in err, (code, err)
    print("PASS expired lease and stale packet leave state unchanged during native qualification and the release refuses both")
    packet.write_bytes(packet_before)

    venv = folder / "release-venv"
    fixture_output([sys.executable, "-B", "-m", "venv", "--without-pip", venv], work, env)
    python = venv / "bin/python3"
    packages = Path(fixture_output([python, "-B", "-c", "import sysconfig; print(sysconfig.get_path('purelib'))"],
                                   work, env).decode().strip())
    assert packages.is_relative_to(venv)
    (packages / "oah-fixture.pth").write_text(f"{source}\n", encoding="utf-8")
    compatibility_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(python))

    def handoff_before_lock(args, cwd):
        lock = state / ".lock"
        lock_backup = folder / "lock-backup"
        lock.rename(lock_backup)
        lock.mkdir()
        try:
            handed_off(args, cwd)
        finally:
            lock.rmdir()
            lock_backup.rename(lock)

    def released_profile(label, cwd=work):
        handed_off(base, cwd)
        offered = json.loads(checked([native, *base], cwd, compatibility_env))
        args = settle_args(offered, child="Hôte café 42")
        handoff_before_lock(args, cwd)
        before = snapshot(state)
        first = json.loads(checked([native, *args], cwd, compatibility_env))
        assert first["existing"] is False and first["offer"]["state"] == "settled-succeeded"
        assert json.loads(checked([*reference, *args], cwd, source_env)) == dict(first, existing=True)
        after = snapshot(state)
        changed = {path for path, entry in after.items() if path not in before or before[path][2] != entry[2]}
        assert changed == {Path("runs/fixture") / offered["run"] / name for name in
                           ("native-offer.json", "native-settlement.json", "skills-receiving.json")}
        assert before.keys() <= after.keys()
        print(f"PASS offer and settle delegate {label} before the native lock and v1.7.14 reads the first receipt")

    second_worktree = folder / "second worktree"
    git_run("worktree", "add", "-q", "--detach", second_worktree)
    released_profile("a second worktree", second_worktree)

    config_target = folder / "config.toml"
    config.rename(config_target)
    config.symlink_to(config_target)
    released_profile("a linked local config file")
    config.unlink()
    config_target.rename(config)

    config_dir = folder / "config-dir"
    config.parent.rename(config_dir)
    config.parent.symlink_to(config_dir, target_is_directory=True)
    released_profile("a linked local config directory")
    config.parent.unlink()
    config_dir.rename(config.parent)

    config.write_bytes(before_config + b"#" + b"c" * 1_048_576 + b"\n")
    released_profile("a config beyond the native read limit")
    config.write_bytes(before_config)

    packet.write_bytes(packet_before.replace(b"\n", b"\r\n"))
    released_profile("a CRLF packet")
    packet.write_bytes(packet_before + b"\n" + b"p" * 65_536 + b"\n")
    released_profile("a packet beyond the native brief limit")

    packet.write_bytes(packet_before.replace(b"Revision: 1", b"Revision: 18446744073709551616"))
    checked([*reference, "start", "--task", "fixture", "--agent", "claude", "--packet", "PACKET.md"], work, source_env)
    released_profile("a packet revision beyond native identity capacity")


if __name__ == "__main__":
    if sys.platform not in ("linux", "darwin", "win32"):
        raise SystemExit("The native offer oracle requires macOS, Linux, or Windows")
    native = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory(prefix="oah-settle-worker-") as folder:
        replay_worker_routing(Path(folder).resolve(), native)
    if os.name != "nt":
        with tempfile.TemporaryDirectory(prefix="oah-native-offer-") as folder:
            replay(Path(folder).resolve(), native)
