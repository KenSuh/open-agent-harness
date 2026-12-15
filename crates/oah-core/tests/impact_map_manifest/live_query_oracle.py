from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
from subprocess import check_output
import sys
from tarfile import open as tar_open
from tempfile import TemporaryDirectory
from unittest.mock import patch


def observe(fixture):
    from oah import impact_cli
    from oah.impact import defaultbranch, gatebind, query
    from oah.impact.errors import ImpactError

    root = Path(fixture["root"])
    recorded = fixture["branch"]
    branch = defaultbranch.DefaultBranch(
        recorded["state"], "", None, None, recorded["commit"], data=recorded["data"]
    )
    source = Path(recorded["source"]) if recorded["source"] else root / "missing-mirror"
    gates = [gatebind.GateRef(**gate) for gate in fixture["gates"]]
    targets, settings = fixture["targets"], fixture["settings"]
    warnings = []
    try:
        data = impact_cli._with_live_hits(root, fixture["data"], fixture["commit"], targets, settings)
        with patch.object(defaultbranch, "_snapshot_source", return_value=source):
            rows, origins = impact_cli._both_maps(
                root, data, branch, targets, gates, settings, graph=fixture["graph"], warnings=warnings
            )
        maps = [data] + ([branch.data] if branch.data is not None else [])
        return {
            "rows": [query.row_json(row, origins) for row in rows],
            "ambiguous": impact_cli._ambiguous(maps, targets, settings),
            "warnings": warnings,
        }
    except ImpactError as error:
        return {"error": [error.code, str(error).split(": ", 1)[1]]}


assert sys.version_info[:2] == (3, 14)
raw = check_output(
    ["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf", "archive", "--format=tar", sys.argv[1], "src"]
)
with TemporaryDirectory() as directory:
    with tar_open(fileobj=BytesIO(raw)) as archive:
        archive.extractall(directory, filter="data")
    source = Path(directory) / "src"
    assert sha256((source / "oah/impact_cli.py").read_bytes()).hexdigest() == (
        "3767276888bb29a5688fd023d0045cc12153e76b87c742b5429acf66102684cc"
    )
    sys.path.insert(0, str(source))
    print(json.dumps([observe(case) for case in json.load(sys.stdin.buffer)]))
