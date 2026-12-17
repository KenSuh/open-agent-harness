import json
from pathlib import Path
import sys
import tarfile


if sys.argv[1] == "extract":
    with tarfile.open(fileobj=sys.stdin.buffer, mode="r|") as archive:
        archive.extractall("release", filter="data")
else:
    sys.path.insert(0, str(Path("../release/src").resolve()))
    from oah.lease import Lease, LeaseError
    from oah.lease_cli import _wiki_maintenance
    from oah.wiki import WikiError

    case = json.load(sys.stdin)
    lease = Lease(id="fixture", task="finish", agent="fixture", scope=["repo"], note="",
                  worktree=case["root"], branch=None, head_at_start=case["head"],
                  created_at="2025-01-01T00:00:00Z", expires_at="2025-01-02T00:00:00Z")
    try:
        exempt, report = _wiki_maintenance(Path(case["root"]), lease, case["allow_missing"])
        result = {"exempt": sorted(exempt), "report": report}
    except (LeaseError, WikiError) as error:
        result = {"code": error.code, "message": str(error).removeprefix(f"{error.code}: ")}
    print(json.dumps(result))
