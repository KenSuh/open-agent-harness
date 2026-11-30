from __future__ import annotations

import os
from dataclasses import dataclass
from pathlib import Path
from typing import NotRequired, TypedDict

from oah.engines.proc import run_command
from oah.impact.errors import ImpactError, EXIT_USAGE
from oah.paths import git_argv

TS_EXTENSIONS = (".ts", ".tsx", ".mts", ".cts")
DECLARATION_EXTENSIONS = (".d.ts", ".d.mts", ".d.cts")
INPUT_EXTENSIONS = (*TS_EXTENSIONS, ".js", ".jsx", ".mjs", ".cjs", ".json")
MAX_INPUT_BYTES = 64 * 1024 * 1024
MAX_INPUT_FILE_BYTES = 4 * 1024 * 1024
MAX_INPUT_FILES = 20_000


class Diagnostic(TypedDict):
    reason: str
    path: NotRequired[str]
    line: NotRequired[int]
    column: NotRequired[int]
    code: NotRequired[int]


@dataclass(frozen=True, slots=True)
class Snapshot:
    commit: str
    files: dict[str, str]
    diagnostics: list[Diagnostic]


def source_path(raw: str) -> str:
    path = raw.removeprefix("./")
    if (
        not valid_path(path)
        or not path.endswith(TS_EXTENSIONS)
        or path.endswith(DECLARATION_EXTENSIONS)
    ):
        raise ImpactError(
            "OAH_IMPACT_CALL_PATH",
            "pass a repository-relative TypeScript implementation path such as src/format.ts",
            EXIT_USAGE,
        )
    return path


def valid_path(path: str) -> bool:
    return (
        path.isprintable()
        and "\\" not in path
        and ":" not in path
        and all(part.lower() not in ("", ".", "..", ".git", "node_modules") for part in path.split("/"))
    )


def git(root: Path, *args: str, input_text: str | None = None) -> str:
    env = dict(os.environ, GIT_NO_LAZY_FETCH="1", GIT_NO_REPLACE_OBJECTS="1", GIT_ALLOW_PROTOCOL="")
    result = run_command(
        (*git_argv(), "--no-optional-locks", "-C", str(root), *args),
        encoding="latin-1",
        stdin_text=input_text,
        env=env,
        timeout=30.0,
    )
    if result.timed_out:
        raise ImpactError("OAH_IMPACT_CALL_GIT_TIMEOUT", f"git {args[0]} exceeded 30 seconds", 75)
    if result.returncode:
        if args[0] == "rev-parse":
            raise ImpactError("OAH_IMPACT_BAD_REF", "the requested revision is not a local Git commit", EXIT_USAGE)
        raise ImpactError("OAH_IMPACT_CALL_GIT_FAILED", f"git {args[0]} could not read the local revision")
    return result.stdout


def read_snapshot(root: Path, rev: str, definition: str) -> Snapshot:
    commit = git(root, "rev-parse", "--verify", "--end-of-options", rev + "^{commit}").strip()
    tree = git(root, "ls-tree", "-rlz", "--full-tree", commit)
    files: dict[str, str] = {}
    selected: list[tuple[str, str, int]] = []
    diagnostics: list[Diagnostic] = []
    for row in tree.split("\0"):
        header, _, encoded_path = row.partition("\t")
        if not encoded_path:
            continue
        mode, kind, oid, size = header.split()
        if not encoded_path.endswith(INPUT_EXTENSIONS):
            continue
        try:
            path = encoded_path.encode("latin-1").decode("utf-8")
        except UnicodeDecodeError:
            diagnostics.append({"reason": "non-utf8-path"})
            continue
        if "node_modules" in path.lower().split("/"):
            continue
        if not valid_path(path):
            diagnostics.append({"reason": "unsupported-path"})
        elif kind != "blob" or mode not in ("100644", "100755"):
            diagnostics.append({"reason": "non-regular-source", "path": path})
        else:
            selected.append((path, oid, int(size)))

    selected.sort(key=lambda entry: entry[0] != definition)
    inputs: list[tuple[str, str]] = []
    total_bytes = 0
    for path, oid, size in selected:
        if size > MAX_INPUT_FILE_BYTES or total_bytes + size > MAX_INPUT_BYTES or len(inputs) == MAX_INPUT_FILES:
            diagnostics.append({"reason": "snapshot-limit", "path": path})
            continue
        total_bytes += size
        inputs.append((path, oid))
    if inputs:
        blob_data = git(root, "cat-file", "--batch", input_text="".join(oid + "\n" for _, oid in inputs))
        pos = 0
        for path, oid in inputs:
            end = blob_data.index("\n", pos)
            header = blob_data[pos:end].split()
            pos = end + 1
            if len(header) != 3 or header[:2] != [oid, "blob"]:
                diagnostics.append({"reason": "missing-blob", "path": path})
                continue
            size = int(header[2])
            blob = blob_data[pos:pos + size]
            pos += size + 1
            try:
                files[path] = blob.encode("latin-1").decode("utf-8")
            except UnicodeDecodeError:
                diagnostics.append({"reason": "non-utf8-source", "path": path})
    return Snapshot(commit, files, diagnostics)
