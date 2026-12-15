from __future__ import annotations

import ast
import hashlib
import json
import subprocess
from pathlib import Path
from typing import Any, Sequence, cast

ROOT = Path(__file__).resolve().parents[2]
RELEASE = "v1.7.14"
PIN = "a02ace8a61a86562eced2d32a093739584f47150"


def oracle():
    source = subprocess.run(
        ["git", "show", f"{PIN}:src/oah/land.py"], cwd=ROOT, check=True, capture_output=True, text=True,
    ).stdout
    tree = ast.parse(source)
    constants = {"CI_PASSING", "CI_STATUSES", "CI_CONCLUSIONS", "CI_STATUS_OUTCOMES"}
    functions = {"_ci_item", "_latest", "_ci_counts", "_ci_digest"}
    body = cast(
        list[ast.stmt],
        [node for node in tree.body if
         (isinstance(node, ast.Assign) and any(isinstance(target, ast.Name) and target.id in constants
                                               for target in node.targets)) or
         (isinstance(node, ast.FunctionDef) and node.name in functions)],
    )
    namespace = {"hashlib": hashlib, "json": json, "Sequence": Sequence,
                 "PASSED": "passed", "FAILED": "failed"}
    exec(compile(ast.Module(body=body, type_ignores=[]), f"{PIN}:src/oah/land.py", "exec"), namespace)
    return cast(dict[str, Any], namespace)


def check():
    pinned = oracle()
    samples = [
        ("check-runs", {"id": 1, "name": "build", "head_sha": "head", "status": "completed", "conclusion": "success"}),
        ("check-runs", {"id": 2, "name": "build", "head_sha": "head", "status": "completed", "conclusion": "failure"}),
        ("check-runs", {"id": 3, "name": None, "head_sha": "head", "status": "in_progress", "conclusion": None}),
        ("check-runs", {"id": 4, "name": "雪 🚀", "head_sha": "head", "status": "completed", "conclusion": "neutral"}),
        ("status", {"id": 5, "context": "lint", "state": "pending"}),
        ("status", {"id": 6, "context": "deploy", "state": "error"}),
        ("check-runs", {"id": 7, "name": "wrong-head", "head_sha": "other", "status": "completed", "conclusion": "success"}),
        ("status", {"id": 8, "context": "", "state": "success"}),
        ("check-runs", {"id": 9, "name": "bad", "head_sha": "head", "status": "completed", "conclusion": None}),
        ("check-runs", {"id": 10, "name": "bad", "head_sha": "head", "status": "unknown", "conclusion": None}),
        ("check-runs", {"id": 18446744073709551615, "name": "u64-max", "head_sha": "head", "status": "completed", "conclusion": "success"}),
        ("check-runs", {"id": 12, "name": "duplicate-id", "head_sha": "head", "status": "completed", "conclusion": "failure"}),
        ("check-runs", {"id": 12, "name": "duplicate-id", "head_sha": "head", "status": "completed", "conclusion": "success"}),
    ]
    results = []
    rust_rows = []
    for position, (kind, row) in enumerate(samples, 1):
        parsed = pinned["_ci_item"](kind, row, "head")
        rust_rows.append({"kind": kind, "item": row})
        if parsed is not None:
            results.append({"position": position, "kind": kind, "id": row["id"], **parsed})
    latest = pinned["_latest"](results)
    assert [item["position"] for item in latest] == [2, 3, 4, 5, 6, 11, 12]
    expected = {
        "normalized": [None if pinned["_ci_item"](kind, row, "head") is None else
                       {"position": position, "kind": kind, "id": row["id"],
                        **pinned["_ci_item"](kind, row, "head")}
                       for position, (kind, row) in enumerate(samples, 1)],
        "latest_positions": [item["position"] for item in latest],
        "pending_counts": pinned["_ci_counts"](latest, "pending", "head123456789", "are pending"),
        "failed_counts": pinned["_ci_counts"](latest, "failed", "head123456789", "failed"),
        "digest": pinned["_ci_digest"](results),
        "reversed_digest": pinned["_ci_digest"](list(reversed(results))),
    }
    process = subprocess.run(
        ["cargo", "run", "--offline", "--quiet", "-p", "oah-core", "--example", "land_ci_probe"],
        cwd=ROOT, input=json.dumps(rust_rows), text=True, capture_output=True, check=True,
    )
    actual = json.loads(process.stdout)
    assert actual == expected, f"pinned {RELEASE} outputs differ from Rust results"
    print(f"{RELEASE} ({PIN}): synthetic Python-to-Rust item/latest/count/digest differential cases passed")


if __name__ == "__main__":
    check()
