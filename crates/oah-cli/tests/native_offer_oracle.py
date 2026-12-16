import datetime as dt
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

from .capabilities_plan_oracle import PACKET, RELEASE, ROOT, TREE, capture, checked, snapshot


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
    assert checked([git, "rev-parse", f"{RELEASE}:src/oah"], ROOT, env).decode().strip() == TREE
    archive = subprocess.check_output([git, "archive", RELEASE, "src/oah"], cwd=ROOT, env=env, timeout=30)
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(folder / "release", filter="data")
    reference = [sys.executable, "-B", "-S", "-m", "oah"]
    source_env = dict(env, PYTHONPATH=str(folder / "release/src"))
    assert checked([*reference, "--version"], work, source_env).strip() == b"oah 1.7.14"

    def git_run(*args):
        return checked([git, *args], work, env)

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
    match = re.search(rb"oah-canary: (OAH-NATIVE-[0-9a-f]{16})", prompt)
    assert match
    canary = match[1].decode()
    settlement = json.loads(checked([*reference, "call", "settle", "--run", native_offer["run"], "--offer-digest",
                      native_offer["message"]["sha256"], "--host-child-id", "local-fixture", "--outcome", "succeeded",
                      "--result-file", reply, "--canary", canary, "--json"], work, source_env))
    assert settlement["settlement"]["counted"] is False
    assert json.loads((run / "native-offer.json").read_bytes())["state"] == "settled-succeeded"
    assert (state / "events.jsonl").read_bytes() == prior_events and (state / "leases.json").read_bytes() == prior_lease
    print("PASS v1.7.14 public settle accepted the fabricated reply without counting a review")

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

    def handed_off(args):
        before = snapshot(state)
        code, out, err = capture([native, *args], work, probe_env)
        assert (code, out, err) == (27, b"\0".join(os.fsencode(value) for value in ["1.7.14", *args]) + b"\0", b""), (args, code, out, err)
        assert snapshot(state) == before

    handed_off(["call", "codex", "--stage=review", "--launcher", "process", "--tier", "medium", "--message", "x  café\ny"])
    print("PASS unmatched process route hands off the original argv byte for byte")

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
    checked([sys.executable, "-B", "-S", "-c", build_need, state, need_file], work, source_env)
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


if __name__ == "__main__":
    if sys.platform not in ("linux", "darwin"):
        raise SystemExit("The native offer oracle requires macOS or Linux")
    with tempfile.TemporaryDirectory(prefix="oah-native-offer-") as folder:
        replay(Path(folder).resolve(), Path(sys.argv[1]).resolve())
