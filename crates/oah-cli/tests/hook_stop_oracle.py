from __future__ import annotations

import argparse
from collections.abc import Mapping
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
import hashlib
from importlib import import_module
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

prefix = f"{__package__}." if __package__ else ""
gate = import_module(prefix + "gates_oracle")
oracle = import_module(prefix + "impact_actions_oracle")

ROOT = Path(__file__).resolve().parents[3]
LEDGER = "project/.oah/tasks/trial/GATES.md"
CONFIG = "project/.oah/config.toml"
LEASES = "state/leases.json"
BINDINGS = "state/gates/trial/bindings.json"
OPEN = b"- [ ] G1: inspect the fixture\n"
MET = b"- [x] G1: inspect the fixture\n  EVIDENCE: synthetic review\n"
HANDOFF = OPEN + b"ABANDON: G1 deferred for a fixture\n"
NODE_MOCK = (
    b"const fs = require('node:fs');\n"
    b"const path = require('node:path');\n"
    b"const [script, ...args] = process.argv.slice(2);\n"
    b"if (path.dirname(script) === path.join(process.env.OAH_UNLAZY_DIR, 'scripts')) process.exit(97);\n"
    b"if (path.basename(script) === 'stop-hook.mjs') {\n"
    b"  const input = JSON.parse(fs.readFileSync(0, 'utf8'));\n"
    b"  if (args.length || process.cwd() !== path.resolve(input.cwd || process.cwd())) process.exit(98);\n"
    b"  process.stdout.write(process.env.FIXTURE_DECISION || JSON.stringify({\n"
    b"    suppressOutput: false, systemMessage: `fixture ${input.token || 'default'}`,\n"
    b"    continue: true, reason: {z: '\\ud55c', a: [0.000001, null, true]}\n"
    b"  }));\n"
    b"  process.exitCode = Number(process.env.FIXTURE_EXIT || '0');\n"
    b"} else if (path.basename(script) === 'gate-check.mjs' && args[0] === '--status' && args.length === 5) {\n"
    b"  const verdict = process.env.FIXTURE_STATUS || 'ALL MET (1 met)';\n"
    b"  console.log(verdict);\n"
    b"  process.exitCode = verdict.startsWith('ALL MET') ? 0 : 1;\n"
    b"} else {\n"
    b"  process.exit(99);\n"
    b"}\n"
)


def counter(session):
    return "state/hooks/stop-" + hashlib.sha256(session.encode()).hexdigest()[:24] + ".json"


def files(root):
    return {path.relative_to(root).as_posix(): path.read_bytes() for path in root.rglob("*") if path.is_file()}


@dataclass
class Step:
    payload: bytes = b'{"session_id":"fixture"}'
    has: bytes = b""
    env: dict[str, str] = field(default_factory=dict)
    changes: Mapping[str, bytes | None] = field(default_factory=dict)
    counters: dict[str, int | None] = field(default_factory=dict)
    outside: bool = False


def replay(root, native, git, node, unlazy_source):
    sand = root / "sandbox"
    home, repo, state = (sand / name for name in ("home", "project", "state"))
    local_appdata = home / "AppData" / "Local" if os.name == "nt" else home
    appdata_acl = None
    if os.name == "nt":
        system = Path(os.environ["SYSTEMROOT"]) / "System32"
        account = subprocess.check_output([system / "whoami.exe", "/user", "/fo", "csv", "/nh"], timeout=30)
        sid = account.strip().rsplit(b",", 1)[-1].strip(b'"')
        assert re.fullmatch(rb"S-1-(?:[0-9]+-)+[0-9]+", sid), account
        appdata_acl = [system / "icacls.exe", local_appdata, "/grant:r",
                       f"*{sid.decode('ascii')}:(OI)(CI)F", "/inheritance:r"]

    def make_home():
        local_appdata.mkdir(parents=True)
        if appdata_acl is not None:
            subprocess.run(appdata_acl, check=True, capture_output=True, timeout=30)

    make_home()
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR", "PATHEXT") if key in os.environ}
    env.update(PATH=str(git.parent), HOME=str(home), USERPROFILE=str(home), XDG_CONFIG_HOME=str(home),
               OAH_HOME=str(home / "oah"), OAH_STATE_DIR=str(state), TEMP=str(home), TMP=str(home), TMPDIR=str(home),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_SYSTEM=os.devnull,
               GIT_ALLOW_PROTOCOL="", GIT_TERMINAL_PROMPT="0", PYTHONUTF8="1", PYTHONIOENCODING="utf-8",
               PYTHONNOUSERSITE="1", LC_ALL="C", OAH_UNLAZY_DIR=str(root / "missing-unlazy"))
    if os.name == "nt":
        env["LOCALAPPDATA"] = str(local_appdata)
    reference, ref_env = oracle.pinned_reference(root, ROOT, git, env)
    native_env = {key: value for key, value in env.items() if not key.startswith("PYTHON")}
    native_env["OPEN_AGENT_HARNESS_PYTHON"] = str(home / "absent-python")
    if os.name != "nt":
        programs = root / "git-only"
        programs.mkdir()
        (programs / "git").symlink_to(git)
        native_env["PATH"] = str(programs)
    mock = oracle.write(root, "mock-node.cjs", NODE_MOCK)

    def git_run(where, *args, options=None):
        return oracle.checked([git, *args], where, env if options is None else options)

    approved = root / "approved-unlazy"
    approved.mkdir()
    git_run(approved, "init", "-q", "--template=")
    git_run(approved, "fetch", "--no-tags", "--depth=1", str(unlazy_source), gate.UNLAZY,
            options=dict(env, GIT_ALLOW_PROTOCOL="file"))
    git_run(approved, "-c", "core.autocrlf=false", "checkout", "--quiet", "--detach", "FETCH_HEAD")
    assert git_run(approved, "rev-parse", "HEAD").strip().decode() == gate.UNLAZY
    tools = dict(OAH_UNLAZY_DIR=str(approved), OAH_NODE=json.dumps([str(node), str(mock)]))
    unpinned = root / "unpinned-unlazy"
    oracle.write(unpinned, "scripts/gate-check.mjs", (approved / "scripts/gate-check.mjs").read_bytes())

    def leases(*records):
        return {LEASES: json.dumps({"version": 1, "leases": records}).encode()}

    def seed(inputs):
        shutil.rmtree(sand)
        make_home()
        (repo / "nested").mkdir(parents=True)
        git_run(repo, "init", "-q", "-b", "main", "--template=")
        for path, data in inputs.items():
            oracle.write(sand, path, data)

    def invoke(command, process_env, step, name):
        for path, data in step.changes.items():
            if data is None:
                (sand / path).unlink()
            else:
                oracle.write(sand, path, data)
        before = files(sand)
        result = subprocess.run([*command, "hook", "stop", "--ignored"], input=step.payload,
                                cwd=home if step.outside else repo, env=dict(process_env, **step.env),
                                capture_output=True, timeout=40)
        assert (result.returncode, result.stderr) == (0, b""), (name, result)
        assert step.has in result.stdout if step.has else not result.stdout, (name, step, result)
        if os.name == "nt":
            leftover = sorted(local_appdata.iterdir())
            assert not leftover, (name, "private scratch was not cleaned up", leftover)
        after = files(sand)
        changed = {path for path in before.keys() | after.keys() if before.get(path) != after.get(path)}
        assert changed == {counter(session) for session in step.counters}, (name, sorted(changed))
        for session, count in step.counters.items():
            raw = after.get(counter(session))
            if count is None:
                assert raw is None, (name, session)
            else:
                assert raw is not None, (name, session)
                record = json.loads(raw)
                assert record["blocks"] == count and len(record["progress"]) == 64, (name, record)
        return result.returncode, result.stdout, result.stderr, {path: after.get(path) for path in changed}

    cases = steps = 0

    def compare(name, inputs, *schedule):
        nonlocal cases, steps
        seed(inputs)
        expected = [invoke(reference, ref_env, step, name) for step in schedule]
        seed(inputs)
        for index, (step, want) in enumerate(zip(schedule, expected, strict=True), 1):
            actual = invoke([native], native_env, step, name)
            assert actual == want, (name, index, want, actual)
            steps += 1
        cases += 1
        print(f"PASS {name}", flush=True)

    trial = gate.lease_for(repo)
    active = leases(trial)
    compare("no lease, outside Git and malformed stdin", {}, Step(), Step(outside=True),
            *(Step(payload=value) for value in (b"", b"{bad", b"[]", b"null", b"\xff", b"\xef\xbb\xbf{}")),
            Step(payload=b'{"cwd":"missing"}'), Step(payload=b'{"cwd":true}', has=b"TypeError:"))
    compare("no ledger, expired lease and different worktree", active, Step(),
            Step(changes={LEDGER: OPEN, **leases(dict(trial, expires_at="2000-01-01T00:00:00Z"))}),
            Step(changes=leases(dict(trial, worktree=str(home)))))
    compare("worker still checks, session aliases, exhaustion, reset and clear",
            {**active, LEDGER: OPEN, CONFIG: b"[gates]\nstop_max_blocks=2\n"},
            Step(has=b'"decision": "block"', env={"OAH_WORKER": "1"}, counters={"fixture": 1}),
            Step(payload=b'{"sessionId":"fixture","cwd":"nested","ignored":NaN}', has=b'"decision": "block"',
                 counters={"fixture": 2}),
            Step(has=b"releasing after 2 blocks", counters={"fixture": 3}),
            Step(payload=b'{"session_id":0,"sessionId":["a",true]}', has=b'"decision": "block"',
                 counters={"['a', True]": 1}),
            Step(has=b'"decision": "block"', changes={LEDGER: OPEN + b"- [ ] G2: another fixture\n"},
                 counters={"fixture": 1}),
            Step(has=b"met on structural only grounds", changes={LEDGER: MET}, counters={"fixture": None}),
            Step(payload=b"{bad", has=b'"decision": "block"', changes={LEDGER: OPEN}, counters={"anonymous": 1}))
    compare("declared Unicode ledger missing, invalid, then abandoned",
            leases(dict(trial, gates=["게이트.md"])),
            Step(has=b"OAH_GATES_MISSING:", counters={"fixture": 1}),
            Step(has=b"invalid", changes={"project/게이트.md": b"no gates here\n"}, counters={"fixture": 1}),
            Step(has=b"HANDOFF REQUIRED:", changes={"project/게이트.md": HANDOFF}, counters={"fixture": None}))
    compare("exact agent filter and invalid setting", {**active, LEDGER: OPEN},
            Step(has=b"stop_agents does not name that agent", changes={CONFIG: b'[gates]\nstop_agents=["Codex"]\n'}),
            Step(has=b"ConfigError:", changes={CONFIG: b"[gates]\nstop_agents=[1]\n"}),
            Step(has=b"G1 need work", changes={CONFIG: b'[gates]\nstop_agents=["codex"]\n'}, counters={"fixture": 1}))
    compare("corrupt counter fails open and is preserved", {**active, LEDGER: OPEN, counter("fixture"): b"{"},
            Step(has=b"StateCorrupt: OAH_STATE_CORRUPT:"))
    compare("approved delegate JSON, cwd, nonzero exit, unknown keys and malformed result", {},
            Step(payload=json.dumps({"cwd": str(repo), "token": "한"}).encode(), env=tools, outside=True,
                 has=b'"suppressOutput": false, "systemMessage": "fixture '),
            Step(payload=json.dumps({"transcript": "x" * (160 * 1024)}).encode(), env=tools, has=b"fixture default"),
            Step(env=dict(tools, FIXTURE_DECISION='{"continue":false,"stopReason":"done"}', FIXTURE_EXIT="1"),
                 has=b'{"continue": false, "stopReason": "done"}'),
            *(Step(env=dict(tools, FIXTURE_DECISION=value)) for value in ("{broken", "{}", "null", "[]", '{"bad":0}')))
    configured = b'{"hooks":{"Stop":[{"hooks":[{"command":"node stop-hook.mjs"}]}]}}'
    for settings_path in ("project/.claude/settings.local.json", "project/.claude/settings.json", "home/.claude/settings.json"):
        compare(f"already configured {settings_path}", {settings_path: configured}, Step(env=tools),
                Step(env=tools, changes={settings_path: b"{bad"}, has=b"fixture default"))
    compare("configured unlazy with an unrelated nonfinite field", {
        "project/.claude/settings.local.json": b'{"other":NaN,' + configured[1:],
    }, Step(env=tools))
    compare("unapproved tooling is refused before delegation", {},
            Step(env=dict(tools, OAH_UNLAZY_DIR=str(unpinned)), has=b"OAH_UNLAZY_UNPINNED:"))
    compare("approved tooling rejects NODE_OPTIONS without running it", {},
            Step(env=dict(tools, NODE_OPTIONS="--no-warnings"), has=b"OAH_NODE_OPTIONS_REFUSED"))
    stale_binding = json.dumps({"version": 1, "ledgers": {LEDGER.removeprefix("project/"): {"G1": {}}}}).encode()
    compare("verified gate status, missing and stale bindings, and handoff", {**active, LEDGER: MET},
            Step(env=tools, has=b"G1 (missing) need work", counters={"fixture": 1}),
            Step(env=tools, has=b"G1 (stale) need work", counters={"fixture": 1},
                 changes={BINDINGS: stale_binding}),
            Step(env=tools, has=b"StateCorrupt: OAH_STATE_CORRUPT:", changes={BINDINGS: b"{}"}),
            Step(env=dict(tools, FIXTURE_STATUS="HANDOFF REQUIRED: 1 abandoned"), has=b"HANDOFF REQUIRED:",
                 changes={LEDGER: HANDOFF, BINDINGS: stale_binding}, counters={"fixture": None}))

    seed({**active, LEDGER: OPEN, CONFIG: b"[gates]\nstop_max_blocks=2\n"})
    with ThreadPoolExecutor(max_workers=4) as pool:
        results = list(pool.map(lambda _: subprocess.run([native, "hook", "stop"], cwd=repo, env=native_env,
                                input=Step().payload, capture_output=True, timeout=40), range(4)))
    decisions = [json.loads(result.stdout) for result in results if (result.returncode, result.stderr) == (0, b"")]
    assert len(decisions) == 4 and sum(item.get("decision") == "block" for item in decisions) == 2, results
    assert json.loads((sand / counter("fixture")).read_bytes())["blocks"] == 4
    assert {path.name for path in (state / "hooks").iterdir()} == {Path(counter("fixture")).name}
    print(f"HOOK_STOP_ORACLE cases={cases} exact={steps} concurrent=4 pinned={oracle.RELEASE}")


def main():
    parser = argparse.ArgumentParser(description="Compare native Stop to pinned Python in disposable repositories.")
    parser.add_argument("--native", type=Path, required=True)
    parser.add_argument("--unlazy", type=Path, required=True, help="local Git source for the pinned public unlazy commit")
    options = parser.parse_args()
    git, node = (shutil.which(name) for name in ("git", "node"))
    if not git or not node:
        parser.error("Git and Node are required")
    with tempfile.TemporaryDirectory(prefix="oah-hook-stop-") as temp:
        replay(Path(temp).resolve(), options.native.resolve(strict=True), Path(git).absolute(),
               Path(node).resolve(), options.unlazy.resolve(strict=True))


if __name__ == "__main__":
    main()
