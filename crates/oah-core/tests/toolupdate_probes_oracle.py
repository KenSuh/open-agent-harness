import json
import os
import pathlib
import sys

source, checked_at, deadline_ms = sys.argv[1:]
sys.path.insert(0, source)

from oah.toolupdate import probes, records, steps

root = pathlib.Path(os.environ["FIXTURE_ROOT"])
records.home = lambda: root / "home"
env = dict(os.environ)
cwd = root / "work"
timeout = int(deadline_ms) / 1000
context = steps.Context(
    env=env,
    checked_at=checked_at,
    claude=probes.Cli("claude", "Claude Code", env=env, cwd=cwd, timeout=timeout),
    codex=probes.Cli("codex", "Codex", env=env, cwd=cwd, timeout=timeout),
)
components = {}
components.update(steps.cli_update(context, context.claude))
components.update(steps.cli_update(context, context.codex))
components.update(steps.claude_marketplaces(context))
components.update(steps.claude_plugins(context))
trace = root / "trace"
missing = steps.missing(context)
print(json.dumps({
    "components": components,
    "trace": trace.read_text().splitlines() if trace.is_file() else [],
    "codex_plugins": probes.codex_plugins_installed(env),
    "missing": {key: missing[key] for key in ("status", "next_step")},
}))
