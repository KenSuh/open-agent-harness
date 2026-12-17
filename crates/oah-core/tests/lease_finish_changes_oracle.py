import json
from pathlib import Path
import sys
import tarfile


def observe():
    sys.path.insert(0, str(Path("release/src").resolve()))
    from oah.lease import Lease, LeaseError
    from oah.lease_cli import _changed_files, _existed_at_start
    from oah.paths import GitMissing, repo_info

    fields = json.load(sys.stdin)
    worktree = Path(fields["worktree"])
    baseline = fields["baseline"]
    lease = Lease(id="fixture", task="finish", agent="fixture", scope=fields["scope"], note="",
                  worktree=str(worktree), branch=None, head_at_start=fields["head"],
                  created_at="2025-01-01T00:00:00Z", expires_at="2025-01-02T00:00:00Z",
                  dirty_at_start=None if baseline is None else dict(baseline))
    try:
        changed = _changed_files(lease, repo_info(Path("main").resolve()))
        existed = [_existed_at_start(worktree, lease, path) for path in fields["check_existed"]]
    except (LeaseError, GitMissing) as error:
        return {"code": error.code, "message": str(error).removeprefix(f"{error.code}: ")}
    return {"changed": changed, "existed": existed}


if sys.argv[1] == "extract":
    with tarfile.open(fileobj=sys.stdin.buffer, mode="r|") as archive:
        archive.extractall("release", filter="data")
else:
    print(json.dumps(observe()))
