# TypeScript 직접 호출 위치를 읽고 범위와 근거를 CLI로 출력한다.
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Literal, TypedDict

from oah.engines.proc import UnsupportedBatchShim, resolve_command, run_command
from oah.impact.call_site_snapshot import (
    Diagnostic,
    Snapshot,
    external_path,
    external_search_path,
    read_snapshot,
    repository,
    source_path,
    tool_environment,
)
from oah.impact.errors import ImpactError, EXIT_ENVIRONMENT, EXIT_USAGE

ENGINE = Path(__file__).with_name("ts_call_sites.cjs")
SCOPE = (
    "Direct calls in tracked TypeScript. Tracked JavaScript is used for module resolution. "
    "Installed dependencies, submodules, JSX tags, constructors, tagged templates and calls "
    "through runtime values are outside the query."
)


class Position(TypedDict):
    path: str
    line: int
    column: int


class Call(Position):
    evidence: Literal["typescript-symbol"]


class Analysis(TypedDict):
    state: Literal["ok", "incomplete", "not-found", "ambiguous"]
    typescript_version: str
    definitions: list[Position]
    calls: list[Call]
    total_calls: int
    total_files: int
    diagnostics: list[Diagnostic]
    diagnostic_count: int


def register(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("--call-sites", metavar="FUNCTION", help="find direct TypeScript calls to the definition in TARGET")
    parser.add_argument("--typescript", metavar="ABSOLUTE_PATH", help="trusted lib/typescript.js outside the queried repository")
    parser.add_argument("--top", type=int, metavar="COUNT", help="with --call-sites: show up to COUNT locations (default 40; 0 for all)")


def run(args: argparse.Namespace, cwd: Path) -> int:
    if len(args.targets) != 1 or not args.call_sites.strip():
        raise ImpactError("OAH_IMPACT_CALL_USAGE", "give one definition path and one function name", EXIT_USAGE)
    if args.changed_since or args.strong_only or args.no_refresh or args.offline or args.no_rerank or args.task or args.kind:
        raise ImpactError(
            "OAH_IMPACT_CALL_USAGE",
            "--call-sites accepts one definition path, --ref, --top, --typescript and --json",
            EXIT_USAGE,
        )
    if args.top is not None and args.top < 0:
        raise ImpactError("OAH_IMPACT_CALL_USAGE", "--top must be zero or a positive count", EXIT_USAGE)

    try:
        root, git = repository(cwd)
        definition = source_path(args.targets[0], root, cwd)
        environment = compiler(root, args.typescript)
        snapshot = read_snapshot(root, git, args.ref or "HEAD", definition)
        result = analyze(environment, snapshot, definition, args.call_sites, 40 if args.top is None else args.top)
    except ImpactError as exc:
        if not args.json:
            raise
        state = {75: "timeout", EXIT_ENVIRONMENT: "unavailable"}.get(exc.exit_code, "invalid")
        print(json.dumps({"state": state, "code": exc.code, "message": str(exc)}))
        return exc.exit_code
    if args.json:
        output = {
            **result,
            "commit": snapshot.commit,
            "name": args.call_sites,
            "path": definition,
            "scope": SCOPE,
        }
        if result["state"] in ("ambiguous", "not-found"):
            del output["total_calls"], output["total_files"]
        else:
            output.update(
                calls_are_lower_bound=result["state"] == "incomplete",
                shown_calls=len(result["calls"]),
                truncated=len(result["calls"]) < result["total_calls"],
            )
        print(json.dumps(output, indent=2))
    else:
        print_text(result, snapshot.commit, definition, args.call_sites)
    return 0 if result["state"] == "ok" else EXIT_USAGE


def compiler(root: Path, explicit: str | None) -> tuple[Path, Path]:
    search_path = external_search_path(root)
    compiler_error = (
        "install Node.js and TypeScript 5.9 or newer on your PATH, or pass --typescript with a trusted "
        "absolute lib/typescript.js path outside this repository"
    )
    try:
        node = resolve_command("node", search_path)
        tsc = resolve_command("tsc", search_path) if explicit is None else None
    except UnsupportedBatchShim as exc:
        raise ImpactError("OAH_IMPACT_CALL_RUNTIME", compiler_error) from exc
    if node is None or node.kind != "native":
        raise ImpactError("OAH_IMPACT_CALL_RUNTIME", compiler_error)
    executable = external_path(Path(node.argv[0]), root)
    if executable is None:
        raise ImpactError("OAH_IMPACT_CALL_RUNTIME", compiler_error)
    if explicit is not None:
        module = Path(explicit)
    elif tsc is not None:
        script = Path(tsc.argv[-1]).resolve()
        module = script.parent.parent / "lib" / "typescript.js" if script.name == "tsc" and script.parent.name == "bin" else Path()
    else:
        module = Path()
    trusted_module = external_path(module, root) if module.is_absolute() and module.name == "typescript.js" else None
    if trusted_module is None or not trusted_module.is_file():
        raise ImpactError("OAH_IMPACT_CALL_RUNTIME", compiler_error)
    return executable, trusted_module


def analyze(
    runtime: tuple[Path, Path],
    snapshot: Snapshot,
    definition: str,
    name: str,
    top: int,
) -> Analysis:
    executable, module = runtime
    result = run_command(
        (str(executable), "--max-old-space-size=768", str(ENGINE), str(module)),
        env=tool_environment(),
        cwd=str(ENGINE.parent),
        timeout=30.0,
        stdin_text=json.dumps({
            "files": snapshot.files,
            "diagnostics": snapshot.diagnostics,
            "definition": definition,
            "name": name,
            "top": top,
        }, ensure_ascii=False),
    )
    if result.timed_out:
        raise ImpactError("OAH_IMPACT_CALL_TIMEOUT", "TypeScript analysis exceeded 30 seconds", 75)
    if result.returncode:
        raise ImpactError("OAH_IMPACT_CALL_RUNTIME", "could not analyze this revision with the trusted TypeScript installation")
    try:
        return json.loads(result.stdout)
    except json.JSONDecodeError as exc:
        raise ImpactError("OAH_IMPACT_CALL_RUNTIME", "the TypeScript analyzer returned invalid output") from exc


def print_text(result: Analysis, commit: str, path: str, name: str) -> None:
    state = result["state"]
    print(f"TypeScript direct calls ({state}) at {commit}")
    print(f"{path!r} {name!r}")
    for definition in result["definitions"]:
        print(f"  definition {definition['path']!r}:{definition['line']}:{definition['column']}")
    if result["definitions"] and state != "ambiguous":
        print(f"{result['total_calls']} confirmed calls in {result['total_files']} files")
        for call in result["calls"]:
            print(f"  {call['path']!r}:{call['line']}:{call['column']}")
        omitted = result["total_calls"] - len(result["calls"])
        if omitted:
            print(f"  {omitted} more calls (--top 0 to show all)")
    if state == "incomplete":
        print("Coverage is incomplete. Any confirmed count is a lower bound.")
    if state == "ambiguous":
        print("The file contains several implementations with this name.")
    if state == "not-found":
        print("No named function implementation was found in the requested file.")
    if result["diagnostic_count"]:
        print(f"{result['diagnostic_count']} analysis diagnostics", file=sys.stderr)
        for row in result["diagnostics"][:10]:
            path = row.get("path", "snapshot")
            coordinate = f":{row['line']}:{row['column']}" if "line" in row and "column" in row else ""
            code = f" TS{row['code']}" if "code" in row else ""
            print(f"  {path!r}{coordinate} {row['reason']}{code}", file=sys.stderr)
        if result["diagnostic_count"] > 10:
            print("  See --json for additional diagnostics.", file=sys.stderr)
    print(SCOPE)
