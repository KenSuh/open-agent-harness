import dataclasses
import io
import json
import os
import pathlib
import subprocess
import sys
import tarfile
import tomllib

assert sys.version_info[:2] == (3, 11), "use Python 3.11"
pin = "a02ace8a61a86562eced2d32a093739584f47150"
request = json.load(sys.stdin.buffer)
base = pathlib.Path(request["base"])
export = base / "pinned"
archive = subprocess.check_output(["git", "archive", pin, "src/oah"])
with tarfile.open(fileobj=io.BytesIO(archive)) as source:
    source.extractall(export, filter="data")

sys.path.insert(0, str(export / "src"))
from oah import skillsel

os.chdir(base)
repo, home, state = (base / leaf for leaf in ("repo", "home", "state"))
settings = tomllib.loads(request["rules"])["skills"]
kits = {"none": None, "folder": base / "legacy-kit", "all": skillsel.kit_roots(state),
        "pins": skillsel.kit_roots(state, pins=["ORCA-CLI"])}
for case in request["cases"]:
    roots = skillsel.default_roots(
        repo, home=home, env=case["env"], kit_cache=kits[case["kit"]],
        codex_plugin_cache=case["cache"], engine=case["engine"],
    )
    selected = skillsel.select("docs", "plan", "low", ["README.md"], roots=roots, settings=settings,
                               repo_root=repo)
    rows = []
    for root in roots:
        row = dataclasses.asdict(root)
        row["path"] = str(root.path)
        row["only"] = list(root.only)
        row["switches"] = [
            ["path" if isinstance(key, pathlib.Path) else "name", str(key), setting]
            for key, setting in root.switches
        ]
        rows.append(row)
    expected = {
        "roots": rows, "ids": list(skillsel.installed(roots).skills),
        "selection": [[item.id for item in selected.skills], [item.skill for item in selected.unavailable]],
    }
    for key, value in expected.items():
        assert case["actual"][key] == value, (case["name"], key, value, case["actual"][key])

print(f"{len(request['cases'])} pinned root replays passed")
