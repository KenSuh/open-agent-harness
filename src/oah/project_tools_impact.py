# 프로젝트 도구의 영향 지도 연산 — 선택한 작업 트리 하나의 지도 상태를 읽거나 갱신한다. 앱이 고른 대상은 루트·Git 메타데이터·저장 경로·자식 환경을 검증한 안전 프로필 안에서만 git 을 부른다.
"""The Impact Map operation behind Team Workflow (project tools).

Two entries, `status` (read only) and `refresh` (build the first map, then keep it fresh), each for exactly one
worktree and entirely offline. A third, `query`, is read only too: it answers one bounded neighbourhood (a file or
a `db_table:`/`db_routine:` entity) from the stored map, one page at a time, and never builds or refreshes it. Both call the existing map store (`oah.impact.mapstore.status` and
`ensure_fresh`), so the map file, its lock and its freshness rules are the ones `oah impact` already uses:
`<state>/impact/maps/<worktree key>.json`, where `<state>` is `OAH_STATE_DIR` or else `<git common dir>/oah`.

Source mode (`selected=False`) is the old behaviour for a project nobody selected in the app: the ambient
environment, the git found on PATH and the repository's own configuration are trusted, exactly as in the CLI.

App-selected mode (`selected=True`) treats the folder's contents, `.git/config` included, as untrusted:

- Root. An absolute, real folder that directly holds `.git`: a real folder (main worktree), or the pointer file of
  a standard linked worktree whose `<common>/worktrees/<id>` points back at it. A symlink or junction, a subfolder
  of a repository, a submodule or separate git dir and a bare-looking folder are refused. git must then report the
  same worktree root and common dir.
- Git. One explicit executable outside the project (`--git`, or the first `git` on an absolute PATH entry),
  version 2.31 or newer, pinned for the whole operation.
- Child configuration. Every git child gets `-c` overrides, which no repository, user or system file can outrank:
  fsmonitor off, hooks path at the null device, pager `cat`, signature display off, no credential helper, no
  transport, no submodule recursion, no automatic maintenance, and every configured filter driver emptied.
- Child environment. Every `GIT_*` variable is dropped except the user's own config selectors
  (`GIT_CONFIG_GLOBAL`, `GIT_CONFIG_SYSTEM`, `GIT_CONFIG_NOSYSTEM`); discovery stops at the root's parent, optional
  locks, prompts, lazy fetches, tracing and every transport protocol are off. The user's global and system git
  configuration still applies, so ignore rules and line-ending settings match the source CLI.
- Variables that still steer a run: `OAH_STATE_DIR` (honoured when absolute, refused when relative), `PATH` (only to
  find git when `--git` is absent), the home and config variables git reads, and the temporary folder.
- Store. `oah`, `oah/impact`, `oah/impact/maps`, the map file and the lock must not be symlinks or junctions.
- Repository settings. `.oah/config.toml` cannot raise the time limits or name paths outside the project.

Nothing here runs a repository script, hook, filter, fsmonitor, pager, shell or network transport. A caller that
needs a wall-clock limit ends the process: the map is replaced atomically and the operating system releases the lock.
"""
from __future__ import annotations

import contextlib
import hashlib
import os
import pathlib
import re
import stat
import sys
import unicodedata
from dataclasses import dataclass, field
from typing import Iterable, Iterator, Mapping, Sequence

import oah
from oah import paths
from oah.config import CONFIG_RELATIVE_PATH
from oah.engines.proc import Resolved, is_batch, run_command
from oah.impact import mapstore
from oah.impact import query as query_module
from oah.impact.errors import ImpactError
from oah.impact.defaults import configured
from oah.project_tools_database_graph import DatabaseGraph, database_graph

RUNNER_NAME = "oah-project-tools"
SCHEMA = 1
STATES = ("fresh", "stale", "missing", "no_commit", "not_a_repository", "unavailable")
GRAPH_STATES = ("absent", "available", "stale", "unproven")
MIN_GIT = (2, 31)
MAX_GIT_TIMEOUT = 900.0   # seconds one git call may take, whatever the repository's settings ask for
MAX_LOCK_TIMEOUT = 120.0
PROBE_TIMEOUT = 30.0
POINTER_LIMIT = 4096      # bytes of a .git pointer file
CONFIG_LIMIT = 1 << 20    # bytes of .oah/config.toml
GRAPH_LIMIT = 64 << 20    # bytes of the graph file
DATABASE_MAP_LIMIT = 64 << 20
FILTER_LIMIT = 64         # filter drivers one run will neutralise
LIST_LIMIT = 100
WARNING_LIMIT = 20
TEXT_LIMIT = 2000
QUERY_PAGE = 50           # rows of one neighbourhood page
QUERY_TARGET_LIMIT = 1024  # characters of a query target
QUERY_DETAIL_LIMIT = 300  # characters of one row's detail
QUERY_AMBIGUOUS_LIMIT = 10
# Which bindings each evidence group holds: confirmed bindings stay apart from uncertain mentions.
QUERY_GROUPS = {"confirmed": ("pin", "exec"), "linked": ("link",), "possible": ("mention",)}
KEPT_GIT_ENV = frozenset({"GIT_CONFIG_GLOBAL", "GIT_CONFIG_SYSTEM", "GIT_CONFIG_NOSYSTEM"})
SAFE_GIT_ENV = {
    "GIT_OPTIONAL_LOCKS": "0", "GIT_TERMINAL_PROMPT": "0", "GIT_NO_LAZY_FETCH": "1", "GIT_PAGER": "cat",
    # An allow-list that names no protocol, so it denies every transport and outranks protocol.*.allow. A lone
    # colon rather than "": Windows drops a variable that is set to the empty string.
    "GIT_ALLOW_PROTOCOL": ":",
    "GIT_TRACE": "0", "GIT_TRACE2": "0", "GIT_TRACE2_EVENT": "0", "GIT_TRACE2_PERF": "0",
}
SAFE_GIT_CONFIG = (
    ("core.fsmonitor", "false"),
    ("core.hooksPath", os.devnull),
    ("core.pager", "cat"),
    ("core.virtualFilesystem", ""),
    ("credential.helper", ""),
    ("gc.auto", "0"),
    ("log.showSignature", "false"),
    ("maintenance.auto", "false"),
    ("protocol.allow", "never"),
    ("status.submoduleSummary", "false"),
    ("submodule.recurse", "false"),
)
FILTER_SETTINGS = (("clean", ""), ("smudge", ""), ("process", ""), ("required", "false"))
NOT_A_REPOSITORY = "this folder is not a Git repository; run git init here and make a first commit"
NO_COMMIT = "this repository has no commits yet; make a first commit"


class ProjectToolsError(Exception):
    """A refusal with a stable code; the operation turns it into a failed Outcome."""

    def __init__(self, code: str, message: str) -> None:
        self.code = code
        self.message = message
        super().__init__(f"{code}: {message}")


@dataclass(frozen=True)
class GraphAttachment:
    """What an existing graphify graph file is worth for this commit. Never an input of the map."""

    state: str   # absent, available, stale or unproven
    detail: str
    file: str
    commit: str | None = None  # the full commit id the graph records, when it records one
    nodes: int = 0
    edges: int = 0
    # {"files": {node: path}, "edges": [[a, b, relation]]} for query.query(graph=...), only when available. Its
    # neighbours become mention rows; they never replace or reorder a pin or exec row.
    graph: dict | None = field(default=None, compare=False, repr=False)

    def to_json(self) -> dict:
        return {"state": self.state, "detail": _clip(self.detail), "file": _clip(self.file), "commit": self.commit,
                "nodes": self.nodes, "edges": self.edges}


@dataclass(frozen=True)
class Outcome:
    action: str | None
    ok: bool
    state: str
    reason: str = ""
    performed: str = "none"   # none, built or refreshed
    changed: int = 0
    root: str = ""
    branch: str | None = None
    head: str | None = None
    store: dict | None = None
    map: dict | None = None
    graph: GraphAttachment | None = None
    git: dict | None = None
    error: dict | None = None
    warnings: tuple[str, ...] = ()
    tool: str | None = "impact"
    query: dict | None = None
    database_graph: DatabaseGraph | None = None

    def to_json(self) -> dict:
        document = self._json()
        if self.action == "query":
            document["query"] = self.query
        if self.action == "database-graph":
            document["database_graph"] = self.database_graph
        return document

    def _json(self) -> dict:
        return {"schema": SCHEMA, "tool": self.tool, "action": self.action, "ok": self.ok, "state": self.state,
                "reason": _clip(self.reason), "performed": self.performed, "changed": self.changed,
                "root": self.root, "branch": self.branch, "head": self.head, "store": self.store, "map": self.map,
                "graph": self.graph.to_json() if self.graph is not None else None,
                "runner": {"name": RUNNER_NAME, "version": oah.__version__,
                           "frozen": bool(getattr(sys, "frozen", False))},
                "git": self.git, "error": self.error,
                "warnings": [_clip(text, 500) for text in self.warnings[:WARNING_LIMIT]]}


@dataclass
class _Facts:
    """What a run has learned so far, so a refusal still reports it."""

    action: str | None
    root: str
    branch: str | None = None
    head: str | None = None
    store: dict | None = None
    git: dict | None = None
    request: "QueryRequest | None" = None

    def outcome(self, *, ok: bool, state: str, **fields: object) -> Outcome:
        return Outcome(action=self.action, ok=ok, state=state, root=self.root, branch=self.branch, head=self.head,
                       store=self.store, git=self.git, **fields)

    def failed(self, code: str, message: str, state: str = "unavailable") -> Outcome:
        return self.outcome(ok=False, state=state, reason=message,
                            error={"code": code, "message": _clip(message)})

    def prerequisite(self, state: str, code: str, message: str) -> Outcome:
        """Something the user has to do first: a state for status and query, a refusal for refresh."""
        if self.action in ("status", "query", "database-graph"):
            return self.outcome(ok=True, state=state, reason=message)
        return self.failed(code, message, state)


@dataclass(frozen=True)
class _Layout:
    common: pathlib.Path  # the git common dir this root proves to belong to
    linked: bool


def status(root: str | os.PathLike, *, selected: bool = False, git: str | None = None) -> Outcome:
    """Read only: where the worktree's map stands. Creates nothing, locks nothing, never raises a refusal."""
    return _operate("status", root, selected, git)


def refresh(root: str | os.PathLike, *, selected: bool = False, git: str | None = None) -> Outcome:
    """Build the first map or bring the stored one up to date. A fresh map is left untouched."""
    return _operate("refresh", root, selected, git)


def read_database_graph(root: str | os.PathLike, *, git: str | None = None) -> Outcome:
    return _operate("database-graph", root, True, git)


@dataclass(frozen=True)
class QueryRequest:
    """One neighbourhood to read: a file path relative to the worktree or a db_* entity, a page and a group."""

    target: str
    offset: int = 0
    group: str | None = None  # confirmed, linked, possible or None for every row


def query(root: str | os.PathLike, *, target: str, offset: int = 0, group: str | None = None,
          selected: bool = False, git: str | None = None) -> Outcome:
    """Read only: one page of the stored map's rows for one target. Never builds, refreshes or locks the map."""
    problem = query_problem(target, offset, group)
    if problem:
        return failure("query", os.fspath(root), "OAH_IMPACT_TARGET_INVALID", problem)
    return _operate("query", root, selected, git, QueryRequest(target, offset, group))


def query_problem(target: str, offset: int, group: str | None) -> str | None:
    """Why a query request cannot be read, or None. A path must stay inside the worktree."""
    if group is not None and group not in QUERY_GROUPS:
        return f"group must be one of {', '.join(QUERY_GROUPS)}"
    if not isinstance(offset, int) or offset < 0 or offset > 1_000_000:
        return "offset must be a whole number from 0"
    if not target or len(target) > QUERY_TARGET_LIMIT or any(ord(c) < 32 or ord(c) == 127 for c in target):
        return f"the target must be 1 to {QUERY_TARGET_LIMIT} printable characters"
    if query_module.normalize_entity(target):
        return None
    problem = _unsafe_relative(target)
    if problem:
        return f"the file {problem}; name a file relative to the project, written with /"
    return None


def failure(action: str | None, root: str, code: str, message: str, *, tool: str | None = "impact") -> Outcome:
    """A failed Outcome for a caller that could not start the operation at all."""
    return Outcome(action=action, ok=False, state="unavailable", reason=message, root=root, tool=tool,
                   error={"code": code, "message": _clip(message)})


def _operate(action: str, root: str | os.PathLike, selected: bool, git: str | None,
             request: QueryRequest | None = None) -> Outcome:
    facts = _Facts(action, os.fspath(root), request=request)
    try:
        if selected:
            return _selected_run(facts, git)
        return _source_run(facts)
    except ProjectToolsError as exc:
        return facts.failed(exc.code, exc.message)
    except Exception as exc:
        code = getattr(exc, "code", None)
        if isinstance(code, str) and code.startswith("OAH_"):  # the typed errors of the map store and its helpers
            return facts.failed(code, str(exc).removeprefix(f"{code}: "))
        if isinstance(exc, OSError):
            return facts.failed("OAH_PROJECT_TOOLS_IO", f"{exc.filename or 'a file'}: {exc.strerror or exc}")
        raise


def _source_run(facts: _Facts) -> Outcome:
    try:
        info = paths.repo_info(pathlib.Path(facts.root))
    except paths.NotARepo:
        return facts.prerequisite("not_a_repository", paths.NotARepo.code, NOT_A_REPOSITORY)
    facts.root = str(info.root)
    return _map_step(facts, info, None, None, strict=False)


def _selected_run(facts: _Facts, git: str | None) -> Outcome:
    root = _bind_root(facts.root)
    facts.root = str(root)
    layout = _git_layout(root)
    if layout is None:
        return facts.prerequisite("not_a_repository", paths.NotARepo.code, NOT_A_REPOSITORY)
    with selected_repository(root, layout, facts, git) as info:
        env = _store_env()
        state = paths.state_dir(info, env)
        _verify_store(state, mapstore.map_path(state, info.root), default=not env)
        return _map_step(facts, info, env, _bounded_settings(root), strict=True)


@contextlib.contextmanager
def selected_repository(root: pathlib.Path, layout: _Layout, facts: _Facts,
                        git: str | None = None) -> Iterator[paths.RepoInfo]:
    if mapstore._bare(root):  # the store would take such a folder for a bare mirror and run git differently
        raise ProjectToolsError("OAH_PROJECT_TOOLS_GIT_LAYOUT", f"{root} holds a HEAD file and an objects folder "
                                "at its top, like a bare repository; open the project folder that holds .git")
    with _safe_git(root, layout, git, facts) as argv:
        try:
            info = paths.repo_info(root)
        except paths.NotARepo:
            probe = run_command((*argv, "-C", str(root), "rev-parse", "--show-toplevel"), timeout=PROBE_TIMEOUT)
            detail = _first_line(probe.stderr)
            raise ProjectToolsError(paths.NotARepo.code, f"git does not accept {root} as a repository"
                                    + (f": {detail}" if detail else "")) from None
        if not _same(info.root, root) or not _same(info.common_dir, layout.common):
            raise ProjectToolsError("OAH_PROJECT_TOOLS_ROOT_MISMATCH", f"git reports worktree {info.root} and "
                                    f"common dir {info.common_dir}, not the selected {root} and {layout.common}; "
                                    "open the folder that holds this project's .git")
        yield info


def _map_step(facts: _Facts, info: paths.RepoInfo, env: Mapping[str, str] | None,
              settings: dict | None, *, strict: bool) -> Outcome:
    where = os.environ if env is None else env
    facts.branch, facts.head = info.branch, info.head
    facts.store = {"path": str(mapstore.map_path(paths.state_dir(info, where), info.root)),
                   "source": paths.STATE_ENV if where.get(paths.STATE_ENV) else "git-common-dir"}
    if info.head is None:
        return facts.prerequisite("no_commit", "OAH_IMPACT_NO_COMMIT", NO_COMMIT)
    if facts.action == "query" and facts.request is not None:
        return _query_step(facts, info, env, settings, strict=strict)
    if facts.action == "database-graph":
        path = mapstore.map_path(paths.state_dir(info, where), info.root)
        return _database_step(facts, path, configured(info.root, settings), info.root)
    if facts.action == "status":
        found, reason = mapstore.status(info.root, env=env, settings=settings)
        state, performed, changed = ("missing" if found is None else found.action), "none", 0
        reason = "" if state == "fresh" else reason
    else:
        found = mapstore.ensure_fresh(info.root, refresh=True, env=env, settings=settings)
        state, changed, reason = "fresh", found.changed, found.reason
        performed = "none" if found.action == "fresh" else found.action
    graph = graph_attachment(info.root, configured(info.root) if settings is None else settings, info.head,
                             strict=strict)
    return facts.outcome(ok=True, state=state, reason=reason, performed=performed, changed=changed,
                         map=_map_summary(found) if found is not None else None, graph=graph)


def _database_step(facts: _Facts, path: pathlib.Path, settings: Mapping[str, object],
                   root: pathlib.Path) -> Outcome:
    try:
        if path.stat().st_size > DATABASE_MAP_LIMIT:
            data = database_graph(None, stale=True)
            data["truncated"] = True
            return facts.outcome(ok=True, state="stale", reason="stored map exceeds the graph read limit",
                                 database_graph=data)
    except FileNotFoundError:
        return facts.outcome(ok=True, state="missing")
    manifest, _inputs = mapstore.take_manifest(root, settings, mapstore._state(path))
    stored, reason, _incremental = mapstore._judge(path, manifest)
    if reason == "missing":
        return facts.outcome(ok=True, state="missing")
    db = stored["data"].get("db") if stored is not None and reason not in UNUSABLE_REASONS else None
    data = database_graph(db, stale=bool(reason))
    return facts.outcome(ok=True, state="stale" if reason else "fresh", reason=reason,
                         database_graph=data)


def _map_summary(info: mapstore.MapInfo, stored: dict | None = None) -> dict[str, object]:
    """The stored map in a bounded shape: its identity, and whether uncommitted work went into it."""
    summary: dict[str, object] = {"commit": info.commit, "updated_at": None, "files": None, "manifest": info.manifest_digest,
               "tool": info.tool_digest, "result": info.result_digest, "dirty": 0, "untracked": 0,
               "includes_uncommitted": False, "excluded_paths": list(info.excluded_paths[:LIST_LIMIT]),
               "excluded_total": len(info.excluded_paths), "sql_unparsed": len(info.sql_unparsed),
               "warnings": [_clip(text, 500) for text in info.warnings()[:WARNING_LIMIT]]}
    try:
        stored = mapstore.load(info.path) if stored is None else stored
    except (OSError, ValueError):
        return summary
    if (stored.get("commit"), stored.get("result"), stored.get("manifest_digest")) != (
        info.commit, info.result_digest, info.manifest_digest
    ):
        return summary
    manifest = stored.get("manifest")
    if not isinstance(manifest, dict):
        manifest = {}
    dirty, untracked = (len(values) if isinstance(values, (dict, list)) else 0
                        for values in (manifest.get("dirty"), manifest.get("untracked")))
    updated = stored.get("updated_at")
    files = stored["data"].get("files")
    summary.update(updated_at=updated if isinstance(updated, str) else None,
                   files=len(files) if isinstance(files, dict) else None, dirty=dirty, untracked=untracked,
                   includes_uncommitted=bool(dirty or untracked))
    return summary


# --- one neighbourhood ----------------------------------------------------------------------------------

def _query_step(facts: _Facts, info: paths.RepoInfo, env: Mapping[str, str] | None,
                settings: dict | None, *, strict: bool) -> Outcome:
    """Answer one page of the stored map. A stale map still answers, labelled stale; a missing one answers nothing."""
    request = facts.request
    assert request is not None
    current = configured(info.root) if settings is None else settings
    top, path, current = mapstore._context(info.root, env, current)
    manifest, _inputs = mapstore.take_manifest(top, current, mapstore._state(path))
    stored, reason, _incremental = mapstore._judge(path, manifest)
    graph = graph_attachment(info.root, current, info.head, strict=strict)
    # _judge already checked the result and manifest digests of every map it returns with a usable reason. A map
    # made for another worktree (a cache slot copied or swapped) holds another checkout's rows: it never answers.
    usable = stored is not None and reason not in UNUSABLE_REASONS
    if stored is None or not usable:
        state = "missing" if stored is None else "stale"
        answer = neighborhood(None, request, settings=current, graph=None)
        answer["coverage"].update(map=state, graph=graph.state, map_reason=_map_reason(stored, reason))
        return facts.outcome(ok=True, state=state, reason=reason, graph=graph, query=answer)
    found = mapstore._info(stored, path, "stale" if reason else "fresh", reason=reason)
    gates, gate_state = _gates(info.root, current)
    answer = neighborhood(stored["data"], request, settings=current, gates=gates,
                          graph=graph.graph if graph.state == "available" else None, stored=stored)
    answer["coverage"].update(map=found.action, map_reason=_map_reason(stored, reason) if reason else None,
                              graph=graph.state, gates=gate_state, gate_count=len(gates),
                              excluded_total=len(found.excluded_paths), sql_unparsed=len(found.sql_unparsed))
    answer["coverage"]["complete"] = (found.action == "fresh" and gate_state != "invalid"
                                      and not found.excluded_paths and not found.sql_unparsed
                                      and answer["coverage"]["ambiguous_total"] == 0)
    return facts.outcome(ok=True, state=found.action, reason="" if found.action == "fresh" else reason,
                         map=_map_summary(found, stored), graph=graph, query=answer)


def page_identity(stored: Mapping, rows: Iterable[query_module.Row]) -> str:
    """One opaque id for the ordered list a page was cut from: the stored map's result and manifest digests, both
    already verified by the store, then every row in order. Gate ledgers and the graph are read live, so the map
    alone cannot say whether two pages cut the same list; a change to the map or to any row gives a new id."""
    found = hashlib.sha256(f"{stored['result']}\0{stored['manifest_digest']}".encode("utf-8"))
    for row in rows:  # one row at a time: a large answer is never copied into one document
        found.update(repr(row).encode("utf-8", "backslashreplace"))
    return "sha256:" + found.hexdigest()


UNUSABLE_REASONS = ("tool changed", "result digest mismatch", "worktree changed")


def _map_reason(stored: dict | None, reason: str) -> str:
    """Why the stored map cannot answer as current, in one fixed word: missing, unreadable, older-format,
    tool-changed (another OAH version or settings made it), digest-mismatch, other-worktree (made for another
    checkout), or changed (this checkout moved on)."""
    if stored is None:
        return {"missing": "missing", "older map format": "older-format"}.get(reason, "unreadable")
    return {"tool changed": "tool-changed", "result digest mismatch": "digest-mismatch",
            "worktree changed": "other-worktree"}.get(reason, "changed")


def _gates(root: pathlib.Path, settings: Mapping) -> tuple[list, str]:
    """The worktree's gate ledgers, read with the run's own settings; (gates, available|none|invalid). A broken
    ledger leaves the gate layer out instead of failing the whole answer."""
    from oah.gates import parse_ledger
    from oah.impact.gatebind import GateRef

    try:
        relatives = mapstore._ledgers(root, settings)
        gates = []
        for relative in relatives:
            if not mapstore._safe_worktree_path(root, relative):
                return [], "invalid"
            ledger = parse_ledger(root / pathlib.PurePosixPath(relative))
            if ledger.errors:
                return [], "invalid"
            gates.extend(GateRef(relative, gate.id, gate.check or "", gate.expect or "") for gate in ledger.gates)
    except (OSError, ValueError, ImpactError):
        return [], "invalid"
    return gates, "available" if relatives else "none"


def _map_path(files: Mapping[str, str], target: str) -> str | None:
    """The map's own spelling of target: the same text, else the one path equal to it in NFC."""
    if target in files:
        return target
    wanted = unicodedata.normalize("NFC", target)
    found = [path for path in files if unicodedata.normalize("NFC", path) == wanted]
    return found[0] if len(found) == 1 else None


ENTITY_IN_DETAIL = re.compile(r"db_(?:table|routine|grant):[^\s,()]+")


def _entity_in(detail: str, target: str) -> str | None:
    """The first db_* entity a row's detail names other than the target, so the next neighbourhood is one step away."""
    for found in ENTITY_IN_DETAIL.findall(detail):
        entity = query_module.normalize_entity(found)
        if entity and entity != target and len(entity) <= QUERY_TARGET_LIMIT:
            return entity
    return None


def _row_id(row: query_module.Row) -> str:
    """A row's stable identity, the key merge_maps uses: binding, layer, source and line (the target is fixed)."""
    return f"{row.binding}|{row.layer}|{row.source}|{'' if row.line is None else row.line}"


def neighborhood(data: Mapping | None, request: QueryRequest, *, settings: Mapping, gates: Sequence = (),
                 graph: Mapping | None = None, stored: Mapping | None = None) -> dict:
    """One bounded page of the rows for request.target, deduplicated by stable id, with counts per binding and
    layer and what the answer could not cover. data None is a map that cannot be read: nothing is known."""
    entity = query_module.normalize_entity(request.target)
    files = data["files"] if data is not None else {}
    refusal = None
    rows: list[query_module.Row] = []
    if entity:
        # The wire word of the bridge and the screen is db-table/db-routine/db-grant; target keeps its db_*: prefix.
        target, kind, file_kind = entity, entity.split(":", 1)[0].replace("_", "-"), None
        if data is not None:
            try:
                rows = query_module.query(data, [entity], settings=settings)
            except ImpactError as exc:
                refusal = exc.code
        known = data is not None and refusal is None
    else:
        spelled = _map_path(files, request.target)
        target, kind = spelled or request.target, "file"
        known = spelled is not None
        file_kind = files.get(target)
        if known:
            rows = query_module.query(data, [target], gates=gates, graph=graph, settings=settings)
    unique: dict[str, query_module.Row] = {}
    for row in rows:
        unique.setdefault(_row_id(row), row)
    counts = {binding: 0 for binding in query_module.BINDINGS}
    layers: dict[str, int] = {}
    for row in unique.values():
        counts[row.binding] += 1
        layers[row.layer] = layers.get(row.layer, 0) + 1
    wanted = QUERY_GROUPS.get(request.group or "")
    matched = [(key, row) for key, row in unique.items() if wanted is None or row.binding in wanted]
    page = matched[request.offset:request.offset + QUERY_PAGE]
    skipped = query_module.ambiguous(data, [target], settings) if data is not None and kind == "file" and known else []
    return {
        "target": target, "kind": kind, "known": known, "refusal": refusal, "file_kind": file_kind,
        "total": len(unique), "matched": len(matched), "offset": request.offset, "page": QUERY_PAGE,
        "group": request.group, "counts": counts, "layers": layers,
        "map_id": None if stored is None else page_identity(stored, unique.values()),
        "rows": [{"id": _clip(key, QUERY_TARGET_LIMIT + 64), "binding": row.binding, "layer": row.layer,
                  "kind": row.kind, "source": row.source, "line": row.line,
                  "detail": _clip(row.detail, QUERY_DETAIL_LIMIT), "score": max(int(row.score), 0),
                  "entity": _entity_in(row.detail, target)}
                 for key, row in page],
        "coverage": {
            "map": "missing", "map_reason": "missing", "graph": "absent", "gates": "none", "gate_count": 0,
            "db": "available" if data is not None and data.get("db") else "unavailable",
            "history": len(data.get("history") or []) if data is not None else 0,
            "ambiguous": [{"name": _clip(item["name"], 200), "files": int(item["files"])}
                          for item in skipped[:QUERY_AMBIGUOUS_LIMIT]],
            "ambiguous_total": len(skipped), "excluded_total": 0, "sql_unparsed": 0,
            "complete": False,
        },
    }


# --- the graphify attachment ---------------------------------------------------------------------------

def graph_attachment(root: pathlib.Path, settings: Mapping, head: str | None, *, strict: bool = True) -> GraphAttachment:
    """Read an existing graph file, never build one. Strict mode only reads a regular file inside the project."""
    name = str(settings["graph_file"])
    path = pathlib.Path(root) / name
    if strict:
        problem = _unsafe_relative(name)
        if problem:
            return GraphAttachment("unproven", f"graph_file {problem}, so it is not read", name)
        path = pathlib.Path(root).joinpath(*pathlib.PurePosixPath(name).parts)
        link = _linked_component(pathlib.Path(root), pathlib.PurePosixPath(name).parts)
        if link is not None:
            return GraphAttachment("unproven", f"{link} is a symlink or junction, so the graph is not read", name)
    try:
        found = os.stat(path)
    except (FileNotFoundError, NotADirectoryError):
        return GraphAttachment("absent", f"{name} does not exist", name)
    except OSError as exc:
        return GraphAttachment("unproven", f"{name} cannot be read ({exc.strerror or exc})", name)
    if not stat.S_ISREG(found.st_mode):
        return GraphAttachment("unproven", f"{name} is not a regular file", name)
    if found.st_size > GRAPH_LIMIT:
        return GraphAttachment("unproven", f"{name} is larger than {GRAPH_LIMIT} bytes, so it is not read", name)
    graph, verdict, reason, recorded = query_module.graph_identity(root, settings, head)
    if graph is None:
        return GraphAttachment("unproven", reason, name)
    files = {node: file for node, file in graph["files"].items() if _unsafe_relative(file) is None}
    counts = {"nodes": len(files), "edges": len(graph["edges"])}
    if verdict == "analysed" and head is not None:
        return GraphAttachment("available", reason, name, recorded, graph={"files": files, "edges": graph["edges"]},
                               **counts)
    if verdict == "stale":
        return GraphAttachment("stale", reason, name, recorded, **counts)
    return GraphAttachment("unproven", reason, name, recorded, **counts)


# --- the selected root ---------------------------------------------------------------------------------

def _bind_root(raw: str) -> pathlib.Path:
    if not _absolute(raw):
        raise ProjectToolsError("OAH_PROJECT_TOOLS_ROOT_INVALID", f"--root {raw!r} is not an absolute path")
    try:
        found = os.lstat(raw)
    except OSError as exc:
        raise ProjectToolsError("OAH_PROJECT_TOOLS_ROOT_INVALID",
                                f"{raw} cannot be opened ({exc.strerror or exc})") from None
    if _is_link(found):
        raise ProjectToolsError("OAH_PROJECT_TOOLS_ROOT_INVALID", f"{raw} is a symlink or junction; "
                                "open the real project folder")
    if not stat.S_ISDIR(found.st_mode):
        raise ProjectToolsError("OAH_PROJECT_TOOLS_ROOT_INVALID", f"{raw} is not a folder")
    return pathlib.Path(os.path.realpath(raw))


def _git_layout(root: pathlib.Path) -> _Layout | None:
    """Where this root's git metadata lives; None when the folder holds no .git at all."""
    dot = root / ".git"
    try:
        found = os.lstat(dot)
    except FileNotFoundError:
        return None
    if _is_link(found):
        raise ProjectToolsError("OAH_PROJECT_TOOLS_GIT_LAYOUT", f"{dot} is a symlink or junction; "
                                "open a project whose .git is a real folder or a worktree pointer file")
    if stat.S_ISDIR(found.st_mode):
        if os.path.lexists(dot / "commondir"):
            raise ProjectToolsError("OAH_PROJECT_TOOLS_GIT_LAYOUT",
                                    f"{dot} redirects its common dir elsewhere; this layout is not supported")
        return _Layout(dot, False)
    if not stat.S_ISREG(found.st_mode):
        raise ProjectToolsError("OAH_PROJECT_TOOLS_GIT_LAYOUT", f"{dot} is neither a folder nor a pointer file")
    pointer = _pointer(dot)
    if not pointer.startswith("gitdir: "):
        raise ProjectToolsError("OAH_PROJECT_TOOLS_GIT_LAYOUT", f"{dot} is not a git worktree pointer file")
    gitdir = _resolved(root, pointer.removeprefix("gitdir: "))
    common = gitdir.parent.parent
    unsupported = ProjectToolsError(
        "OAH_PROJECT_TOOLS_GIT_LAYOUT", f"{dot} points at {gitdir}, which is not a linked worktree of a "
        "repository that points back at this folder (a submodule or separate git dir is not supported); "
        "open the main project folder or a worktree made with git worktree add")
    if gitdir.parent.name != "worktrees" or not gitdir.is_dir() or not common.is_dir():
        raise unsupported
    try:
        mutual = (_same(_resolved(gitdir, _pointer(gitdir / "commondir")), common)
                  and _same(_resolved(gitdir, _pointer(gitdir / "gitdir")), dot))
    except ProjectToolsError:
        mutual = False
    if not mutual:
        raise unsupported
    return _Layout(common, True)


def _pointer(path: pathlib.Path) -> str:
    """The one line of a small pointer file (.git, commondir or gitdir)."""
    try:
        found = os.lstat(path)
        if _is_link(found) or not stat.S_ISREG(found.st_mode) or found.st_size > POINTER_LIMIT:
            raise ValueError("not a small regular file")
        text = path.read_bytes().decode("utf-8").rstrip("\r\n")
        if not text or "\n" in text or "\0" in text:
            raise ValueError("not one line")
    except (OSError, ValueError) as exc:
        raise ProjectToolsError("OAH_PROJECT_TOOLS_GIT_LAYOUT", f"{path} cannot be read as a git pointer "
                                f"({exc})") from None
    return text


def _resolved(base: pathlib.Path, text: str) -> pathlib.Path:
    return pathlib.Path(os.path.realpath(base / text))


# --- the safe git profile ------------------------------------------------------------------------------

@contextlib.contextmanager
def _safe_git(root: pathlib.Path, layout: _Layout, git: str | None, facts: _Facts) -> Iterator[tuple[str, ...]]:
    """Pin one trusted git with its -c overrides and a scrubbed environment for every git call of this process;
    both are put back on exit."""
    saved_env, saved_pin = dict(os.environ), paths._git
    try:
        for name in list(os.environ):
            if name.upper().startswith("GIT_") and name.upper() not in KEPT_GIT_ENV:
                del os.environ[name]
        os.environ.update(SAFE_GIT_ENV)
        if root.parent != root:
            os.environ["GIT_CEILING_DIRECTORIES"] = str(root.parent)
        _frozen_child_fixes()
        program = _trusted_git(git, root, layout)
        facts.git = {"path": program, "version": _git_version(program)}
        base = _git_argv(program, SAFE_GIT_CONFIG)
        argv = _git_argv(program, SAFE_GIT_CONFIG + tuple(
            (f"filter.{driver}.{name}", value) for driver in _filter_drivers(base, root)
            for name, value in FILTER_SETTINGS))
        paths._git = Resolved(argv=argv, source=program, kind="native")
        if paths.git_argv() != argv:
            raise ProjectToolsError("OAH_PROJECT_TOOLS_INTERNAL", "the trusted git could not be pinned")
        yield argv
    finally:
        paths._git = saved_pin
        os.environ.clear()
        os.environ.update(saved_env)


def _git_argv(program: str, config: tuple[tuple[str, str], ...]) -> tuple[str, ...]:
    return (program, *(part for name, value in config for part in ("-c", f"{name}={value}")))


def _frozen_child_fixes() -> None:
    """A frozen runner must not hand its private library folder to the programs it starts."""
    if not getattr(sys, "frozen", False):
        return
    if sys.platform == "win32":
        import ctypes

        ctypes.windll.kernel32.SetDllDirectoryW(None)
    elif sys.platform.startswith("linux"):
        original = os.environ.pop("LD_LIBRARY_PATH_ORIG", None)
        os.environ.pop("LD_LIBRARY_PATH", None)
        if original is not None:
            os.environ["LD_LIBRARY_PATH"] = original


def _trusted_git(explicit: str | None, root: pathlib.Path, layout: _Layout) -> str:
    project = [root] + ([layout.common.parent] if layout.linked and layout.common.name == ".git" else [])

    def problem(candidate: str) -> str | None:
        if not _absolute(candidate):
            return "is not an absolute path"
        real = os.path.realpath(candidate)
        if is_batch(candidate) or is_batch(real) or (sys.platform == "win32" and not real.lower().endswith(".exe")):
            return "is not a native executable"
        if not os.path.isfile(real) or (sys.platform != "win32" and not os.access(real, os.X_OK)):
            return "is not an executable file"
        # Both the file itself and the path as written: a link inside the project could be pointed elsewhere later.
        if any(_inside(path, folder) for path in (real, os.path.abspath(candidate)) for folder in project):
            return "is inside the selected project"
        return None

    if explicit is not None:
        found = problem(explicit)
        if found:
            raise ProjectToolsError("OAH_PROJECT_TOOLS_GIT_UNTRUSTED", f"--git {explicit!r} {found}; pass the "
                                    "absolute path of an installed git")
        return explicit
    name = "git.exe" if sys.platform == "win32" else "git"
    for entry in os.environ.get("PATH", "").split(os.pathsep):
        entry = entry.strip('"')
        if entry and _absolute(entry) and problem(os.path.join(entry, name)) is None:
            return os.path.join(entry, name)
    raise ProjectToolsError(paths.GitMissing.code, "git was not found on an absolute PATH entry outside the "
                            "project; install git or pass --git")


def _git_version(program: str) -> str:
    try:
        result = run_command((program, "--version"), timeout=PROBE_TIMEOUT)
    except OSError as exc:
        raise ProjectToolsError("OAH_PROJECT_TOOLS_GIT_UNTRUSTED",
                                f"{program} could not be started ({exc.strerror or exc})") from None
    match = re.match(r"git version ((\d+)\.(\d+)\S*)", result.stdout) if result.returncode == 0 else None
    if match is None:
        raise ProjectToolsError("OAH_PROJECT_TOOLS_GIT_UNSUPPORTED", f"{program} did not answer --version like git")
    if (int(match.group(2)), int(match.group(3))) < MIN_GIT:
        raise ProjectToolsError("OAH_PROJECT_TOOLS_GIT_UNSUPPORTED", f"{program} is git {match.group(1)}; "
                                "git 2.31 or newer is required")
    return match.group(1)


def _filter_drivers(argv: tuple[str, ...], root: pathlib.Path) -> list[str]:
    """Every filter driver any configuration file defines here. Reading configuration runs nothing."""
    result = run_command((*argv, "-C", str(root), "config", "-z", "--name-only", "--get-regexp",
                          r"^filter\..*\.(clean|smudge|process|required)$"), timeout=PROBE_TIMEOUT)
    if result.timed_out or result.returncode not in (0, 1):
        raise ProjectToolsError("OAH_PROJECT_TOOLS_UNSAFE_CONFIG", "git could not read this repository's "
                                f"configuration: {_first_line(result.stderr) or 'no answer in time'}")
    drivers: list[str] = []
    for entry in result.stdout.split("\0"):
        driver = entry.removeprefix("filter.").rpartition(".")[0]
        if not entry.startswith("filter.") or not driver or driver in drivers:
            continue
        if "=" in driver or len(driver) > 200 or any(ord(char) < 32 or ord(char) == 127 for char in driver):
            raise ProjectToolsError("OAH_PROJECT_TOOLS_UNSAFE_CONFIG", f"the filter driver {driver[:80]!r} in "
                                    "this repository's git configuration cannot be switched off safely; "
                                    "remove or rename it")
        drivers.append(driver)
    if len(drivers) > FILTER_LIMIT:
        raise ProjectToolsError("OAH_PROJECT_TOOLS_UNSAFE_CONFIG", f"this repository's git configuration "
                                f"defines {len(drivers)} filter drivers; at most {FILTER_LIMIT} are handled")
    return drivers


# --- the store and the repository's settings -----------------------------------------------------------

def _store_env() -> dict[str, str]:
    """The explicit store choice handed to the map store: an absolute OAH_STATE_DIR, or nothing."""
    override = os.environ.get(paths.STATE_ENV)
    if not override:
        return {}
    if not _absolute(override):
        raise ProjectToolsError("OAH_PROJECT_TOOLS_UNSAFE_STORE", f"{paths.STATE_ENV}={override!r} is relative, "
                                "so the store would depend on the current folder; set an absolute path or unset it")
    return {paths.STATE_ENV: os.path.realpath(override)}


def _verify_store(state: pathlib.Path, map_file: pathlib.Path, *, default: bool) -> None:
    """Nothing the store reads or writes may be reached through a symlink or junction."""
    chain = [(state, True)] if default else []
    chain += [(state / "impact", True), (state / "impact" / "maps", True), (map_file, False),
              (state / "impact" / ".lock", False)]
    for path, folder in chain:
        try:
            found = os.lstat(path)
        except FileNotFoundError:
            continue
        if _is_link(found) or not (stat.S_ISDIR if folder else stat.S_ISREG)(found.st_mode):
            raise ProjectToolsError("OAH_PROJECT_TOOLS_UNSAFE_STORE", f"{path} is not a plain "
                                    f"{'folder' if folder else 'file'} (a symlink, junction or other kind); "
                                    "remove it and retry")


def _bounded_settings(root: pathlib.Path) -> dict:
    """The repository's [impact] settings, read only from a plain file and kept inside this run's limits."""
    parts = CONFIG_RELATIVE_PATH.parts
    for count in range(1, len(parts) + 1):
        path, last = root.joinpath(*parts[:count]), count == len(parts)
        try:
            found = os.lstat(path)
        except (FileNotFoundError, NotADirectoryError):
            break
        # A pipe or device in place of the file would never finish reading.
        if _is_link(found) or last and (not stat.S_ISREG(found.st_mode) or found.st_size > CONFIG_LIMIT):
            raise ProjectToolsError("OAH_PROJECT_TOOLS_UNSAFE_CONFIG", f"{path} is not a plain file or folder (a "
                                    f"symlink, junction or other kind), or is larger than {CONFIG_LIMIT} bytes; "
                                    "replace it with a plain file")
        if not stat.S_ISDIR(found.st_mode):
            break
    settings = configured(root)
    settings["git_timeout"] = min(float(settings["git_timeout"]), MAX_GIT_TIMEOUT)
    settings["lock_timeout"] = min(float(settings["lock_timeout"]), MAX_LOCK_TIMEOUT)
    for pattern in settings["ledger_globs"]:
        problem = _unsafe_relative(pattern)
        if problem:
            raise ProjectToolsError("OAH_PROJECT_TOOLS_UNSAFE_CONFIG", f"[impact] ledger_globs entry {pattern!r} "
                                    f"{problem}; keep ledger patterns inside the project")
    return settings


# --- small helpers -------------------------------------------------------------------------------------

def _is_link(found: os.stat_result) -> bool:
    """A symlink, or on Windows any reparse point (junctions included)."""
    return stat.S_ISLNK(found.st_mode) or bool(
        getattr(found, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT)


def _absolute(text: str) -> bool:
    if os.name == "nt":
        drive, tail = os.path.splitdrive(text)
        return bool(drive) and tail.startswith(("\\", "/"))
    return text.startswith("/")


def _same(first: os.PathLike | str, second: os.PathLike | str) -> bool:
    try:
        return os.path.samefile(first, second)
    except OSError:
        return False


def _inside(path: str, folder: pathlib.Path) -> bool:
    """Whether a parent folder of this path, as written, is the folder (compared by identity, not by name)."""
    return any(_same(parent, folder) for parent in pathlib.Path(path).parents)


def _unsafe_relative(text: str) -> str | None:
    """Why a repository-supplied path or pattern may not be used, or None when it stays inside the project."""
    if not text or "\0" in text:
        return "is empty or holds a NUL"
    if "\\" in text or text.startswith("/") or re.match(r"[A-Za-z]:", text):
        return "is absolute or uses a backslash"
    if ".." in pathlib.PurePosixPath(text).parts:
        return "leaves the project"
    return None


def _linked_component(root: pathlib.Path, parts: tuple[str, ...]) -> pathlib.Path | None:
    """The first existing component under root that is a symlink or junction."""
    path = root
    for part in parts:
        path = path / part
        try:
            if _is_link(os.lstat(path)):
                return path
        except OSError:
            return None
    return None


def _first_line(text: str) -> str:
    return _clip(next((line.strip() for line in text.splitlines() if line.strip()), ""), 300)


def _clip(text: str, limit: int = TEXT_LIMIT) -> str:
    text = str(text)
    return text if len(text) <= limit else text[:limit - 1] + "…"
