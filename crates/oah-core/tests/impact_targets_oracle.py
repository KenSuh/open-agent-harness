import argparse
import contextlib
import json
import os
import pathlib
import sys
from hashlib import sha256
from types import SimpleNamespace
from unittest.mock import patch

source = pathlib.Path(sys.argv[1])
assert sha256((source / "oah/impact_cli.py").read_bytes()).hexdigest() == (
    "3767276888bb29a5688fd023d0045cc12153e76b87c742b5429acf66102684cc"
)
sys.path.insert(0, str(source))
from oah import __version__, impact_cli

assert __version__ == "1.7.14", __version__
root = pathlib.Path(sys.argv[2])
fixtures = json.load(sys.stdin)
released_changed = impact_cli._changed


class Selected(Exception):
    def __init__(self, targets, warnings):
        super().__init__()
        self.targets = targets
        self.warnings = warnings


results = {}
for case in fixtures["cases"]:
    if case["state_override"]:
        os.environ["OAH_STATE_DIR"] = case["state_override"]
    else:
        os.environ.pop("OAH_STATE_DIR", None)
    args = argparse.Namespace(**{key: case[key] for key in ("targets", "task", "kind", "changed_since", "ref")},
                              json=True, no_refresh=True, offline=True)
    info = SimpleNamespace(commit=case["commit"], warnings=lambda **_: [])
    primary = info, {"files": fixtures["primary"]}
    branch = SimpleNamespace(data={"files": fixtures["branch"]} if case["two_maps"] else None,
                             info=None, warning=lambda: None)
    changed = {"since": None, "changed": []}

    def record_changed(root, since, ref):
        changed.update(since=since, changed=released_changed(root, since, ref))
        return changed["changed"]

    def capture(_root, _data, _branch, targets, _gates, _settings, *, graph, warnings):
        raise Selected(targets, warnings)

    with (patch.object(impact_cli.mapstore, "snapshot", return_value=primary),
          patch.object(impact_cli.mapstore, "fresh_map", return_value=primary),
          patch.object(impact_cli.defaultbranch, "_query_context", return_value=contextlib.nullcontext(branch)),
          patch.object(impact_cli, "_with_live_hits", side_effect=lambda _, data, *_args: data),
          patch.object(impact_cli.gatebind, "discover", return_value=([], "")),
          patch.object(impact_cli.query, "read_graph", return_value=(None, "", "")),
          patch.object(impact_cli, "_changed", side_effect=record_changed),
          patch.object(impact_cli, "_both_maps", side_effect=capture)):
        try:
            impact_cli._query(args, root, {})
        except Selected as selected:
            results[case["name"]] = dict(changed, targets=selected.targets, warnings=selected.warnings)
        except impact_cli.ImpactError as error:
            results[case["name"]] = {"code": error.code, "exit": error.exit_code,
                                     "message": str(error).removeprefix(f"{error.code}: ")}
        except impact_cli.StateCorrupt as error:
            results[case["name"]] = {"code": error.code, "exit": 69,
                                     "message": str(error).removeprefix(f"{error.code}: ")}
        else:
            raise AssertionError(f"selection not observed for {case['name']}")

print(json.dumps(results))
