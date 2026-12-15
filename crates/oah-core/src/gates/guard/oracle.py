import json
import os
from pathlib import Path
import re
import sys

from oah.config import load_config
from oah.gates import check, guard
from oah.gates.bindings import BindingStore
from oah.gates.context import DEFAULTS, GateTools, find_tools
from oah.gates.ledger import parse_ledger
from oah.unlazy import UnlazyError


root = Path.cwd()
task = "trial"
state, action = Path(sys.argv[1]), sys.argv[2]
declared, allow = json.loads(sys.argv[3])

try:
    settings = load_config(root).section("gates", DEFAULTS)
    ledgers = guard.resolve_ledgers(root, task, declared)
    tools = find_tools(root, os.environ, Path.home()) if ledgers else GateTools(None, None, "no ledger")
    if action == "bind":
        store = BindingStore(state, task)
        manifest = check.collect_inputs(
            root, ledgers, store, env_names=settings["input_env"], env=os.environ,
            tools=check.tool_versions(tools.unlazy_dir), node=tools.node,
        )
        for path in ledgers:
            ledger = parse_ledger(path)
            store.replace(check.ledger_key(root, path), {
                gate.id: dict(check._gate_digests(gate), kind="run" if gate.runnable else "attest",
                              inputs=manifest.digest_for(gate.inputs))
                for gate in ledger.gates if gate.id not in ledger.abandoned
            })
        result = None
    else:
        report = guard.evaluate(root, task, declared, state, tools=tools, allow_structural=allow,
                                env=os.environ, env_names=settings["input_env"],
                                commit_ledgers=settings["commit_ledgers"])
        if report.summary_text is not None and action == "verify":
            guard.verify_summary(root, task, report.summary_text)
        result = report.event(len(ledgers))
        if report.summary_text is not None:
            result["summary"] = re.sub(r"inputs=[a-f0-9]{64}\b", "inputs=<digest>", report.summary_text)
except (check.GateRefused, UnlazyError) as error:
    result = {"error": error.code}

print(json.dumps(result))
