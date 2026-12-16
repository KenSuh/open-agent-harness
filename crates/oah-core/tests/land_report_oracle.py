import io
import json
import os
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path
from types import SimpleNamespace


def load_pinned(repo):
    archive = subprocess.run(
        ["git", "-C", str(repo), "archive", "v1.7.14", "src/oah"],
        check=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env={**os.environ, "GIT_NO_LAZY_FETCH": "1"},
    ).stdout
    root = tempfile.TemporaryDirectory(prefix="oah-land-report-oracle-")
    tarfile.open(fileobj=io.BytesIO(archive)).extractall(root.name)
    sys.path.insert(0, str(Path(root.name) / "src"))
    from oah import land, land_cli

    return root, land, land_cli


def check(row, land):
    return land.Check(
        row["name"],
        row["state"],
        row.get("code"),
        row["message"],
        row.get("detail", {}),
    )


def assess(row, land):
    result = land.Assessment(row["task"], row["head"])
    for key in (
        "remote", "branch", "fetched", "base", "changed", "commits", "impact",
        "required", "warnings", "ci_exception",
    ):
        if key in row:
            setattr(result, key, row[key])
    result.checks = [check(item, land) for item in row.get("checks", [])]
    result.land_policy = row.get("land_policy")
    if row.get("transport") is not None:
        result._git = SimpleNamespace(transport=row["transport"])
    if row.get("push_refusal"):
        result._push_refusal = check(row["push_refusal"], land)
    return result


def main(repo):
    _temp, land, land_cli = load_pinned(Path(repo))
    cases = json.load(sys.stdin)
    output = []
    for row in cases:
        result = assess(row, land)
        deferred = [
            land._Deferred(
                item["gate"], item["ledger"], tuple(item["names"]), item.get("label", "")
            )
            for item in row.get("deferred", [])
        ]
        deferred_entries = [item.entry(index) for index, item in enumerate(deferred, 1)]
        output.append({
            "assessment": result.to_json(),
            "check_lines": land_cli._check_lines(result),
            "where": land_cli._where(result),
            "ci_note": land_cli._ci_note(result),
            "ready_message": land_cli._ready_message(result),
            "listed": land._listed(row.get("listed", [])),
            "deferred_entries": deferred_entries,
            "deferred": [
                land._deferred_text(entry, len(deferred) > 1)
                for entry in deferred_entries
            ],
        })
    json.dump(output, sys.stdout, ensure_ascii=False, separators=(",", ":"))


if __name__ == "__main__":
    main(sys.argv[1])
