from __future__ import annotations

import ast
import hashlib
import json
from pathlib import Path
from typing import Any, Sequence, cast

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "src/oah/land.py"
RELEASE = "v1.7.14"


def oracle():
    tree = ast.parse(SOURCE.read_text(encoding="utf-8"))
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
    exec(compile(ast.Module(body=body, type_ignores=[]), str(SOURCE), "exec"), namespace)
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
        ("check-runs", {"id": 0, "name": "invalid-id", "head_sha": "head", "status": "completed", "conclusion": "success"}),
    ]
    results = []
    for position, (kind, row) in enumerate(samples, 1):
        parsed = pinned["_ci_item"](kind, row, "head")
        if parsed is not None:
            results.append({"position": position, "kind": kind, "id": row["id"], **parsed})
    latest = pinned["_latest"](results)
    assert [item["position"] for item in latest] == [2, 3, 4, 5, 6, 11]
    duplicate_ids = [dict(results[0]), dict(results[1])]
    duplicate_ids[1]["id"] = duplicate_ids[0]["id"]
    duplicate_ids[1]["name"] = None
    assert len(pinned["_latest"](duplicate_ids)) == 2
    missing_id = {**results[0], "id": None}
    assert len(pinned["_latest"]([missing_id])) == 1
    assert pinned["_ci_counts"](latest, "pending", "head123456789", "are pending") == [
        "1 CI check run(s) are pending for HEAD head12345678 at positions 3",
        "1 commit status(es) are pending for HEAD head12345678 at positions 5",
    ]
    assert pinned["_ci_digest"](results) == pinned["_ci_digest"](list(reversed(results)))
    print(f"{RELEASE}: synthetic CI item/latest/count/digest differential cases passed")


if __name__ == "__main__":
    check()
