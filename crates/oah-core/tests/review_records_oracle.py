import dataclasses
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile

RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"


def main():
    request = json.loads(sys.stdin.buffer.read().decode("utf-8"))
    git_env = {key: value for key, value in os.environ.items() if not key.upper().startswith("GIT_")}
    git_env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_NO_LAZY_FETCH="1",
                   GIT_ALLOW_PROTOCOL="")
    git = ["git", "-C", sys.argv[1], "-c", "core.autocrlf=false", "-c", "core.eol=lf"]
    tree = subprocess.check_output([*git, "rev-parse", f"{RELEASE}:src/oah"], env=git_env, timeout=30)
    assert tree.decode("ascii").strip() == SOURCE_TREE
    archive = subprocess.check_output([*git, "archive", RELEASE, "src/oah"], env=git_env, timeout=30)
    with tempfile.TemporaryDirectory(prefix="pinned-review-", dir=Path.cwd()) as folder:
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(folder, filter="data")
        sys.path.insert(0, str(Path(folder) / "src"))
        from oah.review import ReviewError, receipts, rounds

        results = {}
        for case, task in request["cases"]:
            state = Path.cwd() / case
            try:
                records = receipts.load(state, task)
            except ReviewError as error:
                results[case] = {"code": error.code}
                continue
            try:
                log = receipts.read_round_log(state, task)
                log_broken = False
            except ReviewError:
                log, log_broken = [], True
            attempts = receipts.attempts(records)
            broken = log_broken or bool(records.problems) or any(a.problems for a in attempts)
            digest = None
            if not broken:
                series = rounds.series(records, log, request["base"], head=request["base"],
                                       is_ancestor=lambda _commit, _tip: True)
                digest = series.history_digest()
            results[case] = {"task": records.task, "entries": [dataclasses.asdict(e) for e in records.entries],
                             "receipts": [e.name for e in records.receipts()], "round_log": log,
                             "has_problems": broken, "history_digest": digest}
        sys.stdout.buffer.write(json.dumps(results, ensure_ascii=False).encode("utf-8"))


if __name__ == "__main__":
    main()
