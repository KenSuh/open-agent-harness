# 호출 위치 조회에 사용할 Git 커밋의 파일과 신뢰할 수 있는 도구 경로를 찾는다.
from __future__ import annotations

import os
from dataclasses import dataclass
from pathlib import Path
from typing import NotRequired, TypedDict

from oah.engines.proc import UnsupportedBatchShim, resolve_command, run_command
from oah.impact.errors import ImpactError, EXIT_USAGE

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


def source_path(raw: str, root: Path, cwd: Path) -> str:
    absolute = Path(os.path.abspath(cwd / raw))
    path = absolute.relative_to(root).as_posix() if absolute.is_relative_to(root) else ""
    if (
        not valid_path(path)
        or not path.endswith(TS_EXTENSIONS)
        or path.endswith(DECLARATION_EXTENSIONS)
    ):
        raise ImpactError(
            "OAH_IMPACT_CALL_PATH",
            "pass a TypeScript implementation path inside this repository, such as src/format.ts",
            EXIT_USAGE,
        )
    return path


def external_path(path: Path, root: Path) -> Path | None:
    try:
        physical = path.resolve(strict=True)
        root_stat = root.stat()
        if any(os.path.samestat(root_stat, entry.stat()) for entry in (physical, *physical.parents)):
            return None
        return physical
    except (OSError, RuntimeError):
        return None


def external_search_path(root: Path) -> str:
    directories = (
        Path(value.strip('"')) for value in os.environ.get("PATH", os.defpath).split(os.pathsep)
    )
    return os.pathsep.join(
        str(directory) for directory in directories
        if directory.is_absolute() and external_path(directory, root) is not None
    )


def tool_environment() -> dict[str, str]:
    return {key: os.environ[key] for key in ("SystemRoot", "WINDIR", "TMPDIR", "TEMP", "TMP") if key in os.environ}


def repository(cwd: Path) -> tuple[Path, Path]:
    root = next((entry for entry in (cwd, *cwd.parents) if (entry / ".git").exists()), None)
    if root is None:
        raise ImpactError("OAH_IMPACT_CALL_REPO", "run this query inside a Git worktree")
    message = "install Git on an absolute PATH entry outside this worktree"
    try:
        command = resolve_command("git", external_search_path(root))
    except UnsupportedBatchShim as exc:
        raise ImpactError("OAH_IMPACT_CALL_GIT_MISSING", message) from exc
    executable = external_path(Path(command.argv[0]), root) if command and command.kind == "native" else None
    if executable is None:
        raise ImpactError("OAH_IMPACT_CALL_GIT_MISSING", message)
    reported = Path(git(root, executable, "rev-parse", "--show-toplevel", encoding="utf-8").rstrip("\n"))
    if not reported.is_absolute() or not reported.samefile(root):
        raise ImpactError("OAH_IMPACT_CALL_REPO", "Git returned a different worktree root")
    return root, executable


def valid_path(path: str) -> bool:
    return (
        path.isprintable()
        and "\\" not in path
        and ":" not in path
        and all(part.lower() not in ("", ".", "..", ".git", "node_modules") for part in path.split("/"))
    )


def git(
    root: Path, executable: Path, *args: str, input_text: str | None = None, encoding: str = "latin-1",
) -> str:
    env = dict(tool_environment(), GIT_NO_LAZY_FETCH="1", GIT_NO_REPLACE_OBJECTS="1", GIT_ALLOW_PROTOCOL="")
    result = run_command(
        (str(executable), "--no-optional-locks", "-C", str(root), *args),
        encoding=encoding,
        stdin_text=input_text,
        env=env,
        timeout=30.0,
    )
    if result.timed_out:
        raise ImpactError("OAH_IMPACT_CALL_GIT_TIMEOUT", f"git {args[0]} exceeded 30 seconds", 75)
    if result.returncode:
        if args[:2] == ("rev-parse", "--verify"):
            raise ImpactError("OAH_IMPACT_BAD_REF", "the requested revision is not a local Git commit", EXIT_USAGE)
        raise ImpactError("OAH_IMPACT_CALL_GIT_FAILED", f"git {args[0]} could not read the local revision")
    return result.stdout


def read_snapshot(root: Path, executable: Path, rev: str, definition: str) -> Snapshot:
    commit = git(root, executable, "rev-parse", "--verify", "--end-of-options", rev + "^{commit}").strip()
    tree = git(root, executable, "ls-tree", "-rlz", "--full-tree", commit)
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
        blob_data = git(root, executable, "cat-file", "--batch", input_text="".join(oid + "\n" for _, oid in inputs))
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
