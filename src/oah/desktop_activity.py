from __future__ import annotations

import itertools
import json
import os
import pathlib
import re
import stat
from collections.abc import Iterable, Mapping, Sequence
from contextlib import ExitStack
from dataclasses import replace

from oah import paths, project_tools_impact as impact
from oah.atomic import StateCorrupt, StorageError
from oah.gates import activity as gate_activity
from oah.gates.context import default_ledger
from oah.gates.ledger import gate_state, parse_text
from oah.impact import mapstore, query as impact_query
from oah.impact.errors import ImpactError
from oah.journal import PendingTransaction
from oah.lease import DOCUMENT_LIMIT, TASK_RE, Lease, LeaseError, read_lease_document, utc_now
from oah.lease_changes import _identity, _reparse, _worktree_target, paths_output
from oah.lease_cli import _changed_files
from oah.lockfile import _try_lock, _unlock
from oah.scope import outside, overlaps

SESSION_LIMIT = 24
LEDGER_LIMIT = 64
TASK_SCAN_LIMIT = 1024
GATE_LIMIT = 120
CHANGED_LIMIT = 24
FIRST_LIMIT = 18
SECOND_LIMIT = 24
PATH_LIMIT = 400
COMMIT = re.compile(r"(?:[0-9a-f]{40}|[0-9a-f]{64})")
SESSION = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,95}")
RESULT_BYTES = 180 * 1024


def _plain(value: str, limit: int = 200) -> str:
    return "".join(char if char.isprintable() else " " for char in value[:limit])


def _read_regular(root: pathlib.Path, relative: str, limit: int) -> bytes | None:
    if impact._unsafe_relative(relative):
        raise ValueError("invalid project-relative path")
    flags = os.O_RDONLY | getattr(os, "O_BINARY", 0) | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
    try:
        with ExitStack() as stack:
            location = _worktree_target(root, relative, stack)
            if location is None:
                raise ValueError("unsafe project path")
            name, parent = location
            before = os.stat(name, dir_fd=parent, follow_symlinks=False)
            if not stat.S_ISREG(before.st_mode) or _reparse(before) or before.st_size > limit:
                raise ValueError("not a bounded regular file")
            with os.fdopen(os.open(name, flags, dir_fd=parent), "rb") as stream:
                if _identity(before) != _identity(os.fstat(stream.fileno())):
                    raise ValueError("file changed before reading")
                raw = stream.read(limit + 1)
                if len(raw) > limit or _identity(before) != _identity(os.fstat(stream.fileno())):
                    raise ValueError("file changed during reading")
                return raw
    except FileNotFoundError:
        return None


def _leases(info: paths.RepoInfo) -> list[tuple[Lease, bool]]:
    state = paths.state_dir(info, impact._store_env())
    journal = state.name + "/transaction.json"
    if _read_regular(state.parent, journal, DOCUMENT_LIMIT) is not None:
        raise PendingTransaction("a lease transaction is still pending")
    raw = _read_regular(state.parent, state.name + "/leases.json", DOCUMENT_LIMIT)
    leases = read_lease_document(raw, state / "leases.json").leases()
    if _read_regular(state.parent, journal, DOCUMENT_LIMIT) is not None:
        raise PendingTransaction("a lease transaction is still pending")
    now = utc_now()
    return [(lease, lease.expired(now)) for lease in leases]


def _registered(info: paths.RepoInfo) -> set[pathlib.Path]:
    rows = paths_output(info.root, "worktree", "list", "--porcelain", "-z").split("\0")
    return {_canonical(row[9:]) for row in rows if row.startswith("worktree ") and os.path.isabs(row[9:])}


def _canonical(path: str | pathlib.Path) -> pathlib.Path:
    return pathlib.Path(os.path.realpath(path))


def _bound_worktree(root: pathlib.Path, common: pathlib.Path,
                    registered: set[pathlib.Path]) -> tuple[pathlib.Path, impact._Layout] | None:
    if not root.is_absolute() or root not in registered:
        return None
    try:
        folder = impact._bind_root(str(root))
        layout = impact._git_layout(folder)
        if layout is not None and impact._same(layout.common, common):
            return folder, layout
    except (OSError, impact.ProjectToolsError):
        pass
    return None


def _sessions(leases: Sequence[tuple[Lease, bool]], available: set[str]) -> list[dict[str, object]]:
    return [{
        "id": lease.id, "task": _plain(lease.task), "agent": _plain(lease.agent, 64),
        "worktree": _plain(lease.worktree, PATH_LIMIT),
        "branch": _plain(lease.branch) if lease.branch is not None else None,
        "created_at": lease.created_at, "expires_at": lease.expires_at,
        "state": "expired" if expired else "active",
        "worktree_available": lease.id in available,
        "scope": [_plain(item, PATH_LIMIT) for item in lease.scope[:CHANGED_LIMIT]],
        "overlaps": [other.id for other, stale in leases
                     if other.id != lease.id and not stale and not expired and overlaps(lease.scope, other.scope)],
    } for lease, expired in leases]


def _default_paths(root: pathlib.Path) -> tuple[list[str], bool]:
    ledgers = ["GATES.md"] if os.path.lexists(root / "GATES.md") else []
    task_folder = root / ".oah" / "tasks"
    if not mapstore._safe_worktree_path(root, ".oah/tasks") or not task_folder.is_dir():
        return ledgers, False
    children = list(itertools.islice(task_folder.iterdir(), TASK_SCAN_LIMIT + 1))
    for child in sorted(children[:TASK_SCAN_LIMIT]):
        if not TASK_RE.fullmatch(child.name):
            continue
        relative = default_ledger(root, child.name).relative_to(root).as_posix()
        if _ledger_present(root, relative):
            ledgers.append(relative)
    return ledgers, len(children) > TASK_SCAN_LIMIT


def _ledger_present(root: pathlib.Path, relative: str) -> bool:
    path = pathlib.PurePosixPath(relative)
    if len(path.parts) > 1 and not mapstore._safe_worktree_path(root, path.parent.as_posix()):
        return True
    return os.path.lexists(root.joinpath(*path.parts))


def _live_lock(root: pathlib.Path, relative: str) -> bool:
    access = os.O_RDWR if os.name == "nt" else os.O_RDONLY
    flags = access | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
    with ExitStack() as stack:
        target = _worktree_target(root, relative, stack)
        if target is None:
            return False
        name, parent = target
        before = os.stat(name, dir_fd=parent, follow_symlinks=False)
        if not stat.S_ISREG(before.st_mode) or _reparse(before):
            return False
        fd = os.open(name, flags, dir_fd=parent)
        stack.callback(os.close, fd)
        if _identity(before) != _identity(os.fstat(fd)):
            return False
        if _try_lock(fd, shared=True):
            _unlock(fd)
            return False
        return True


def _gate_observation(state: pathlib.Path, root: pathlib.Path, relative: str, raw: bytes,
                      sessions: set[str]) -> tuple[str | None, bool, dict[str, object]]:
    path = gate_activity.record_path(state, root, relative)
    digest = gate_activity.digest(raw)
    try:
        marker = _observation_file(state, path.with_suffix(".running.json"), digest)
        if marker is not None and _live_lock(state, path.with_suffix(".lock").relative_to(state).as_posix()):
            return _observed_session(marker, sessions), True, {}
    except (OSError, ValueError, RecursionError):
        pass
    try:
        value = _observation_file(state, path, digest)
        if value is not None:
            actions = value.get("actions")
            if isinstance(actions, dict):
                return _observed_session(value, sessions), False, actions
    except (OSError, ValueError, RecursionError):
        pass
    return None, False, {}


def _observation_file(state: pathlib.Path, path: pathlib.Path, digest: str) -> dict[str, object] | None:
    data = _read_regular(state, path.relative_to(state).as_posix(), 16 * 1024)
    value = json.loads(data) if data is not None else None
    return value if isinstance(value, dict) and value.get("ledger") == digest else None


def _observed_session(value: Mapping[str, object], sessions: set[str]) -> str | None:
    owner = value.get("session")
    return owner if isinstance(owner, str) and owner in sessions else None


def _gate_rows(root: pathlib.Path, relative: str, session: str | None, state_dir: pathlib.Path,
               sessions: set[str]) -> Iterable[dict[str, object]]:
    try:
        raw = _read_regular(root, relative, gate_activity.LEDGER_LIMIT)
    except (OSError, ValueError):
        yield _unavailable_gate(relative, session)
        return
    if raw is None:
        return
    try:
        parsed = parse_text(raw.decode("utf-8"))
    except UnicodeDecodeError:
        parsed = None
    if parsed is None or parsed.errors:
        yield {"id": "ledger", "title": "Gate ledger is invalid", "ledger": _plain(relative, PATH_LIMIT),
               "session_id": session, "state": "invalid", "evidence": None}
        return
    observed, running, actions = _gate_observation(state_dir, root, relative, raw, sessions)
    for gate in parsed.gates:
        recorded = gate_state(gate, parsed.abandoned)
        action = actions.get(gate.id)
        actor = session
        if gate.id in parsed.deferred:
            state = "landing"
            evidence = parsed.abandoned[gate.id]
        elif gate.id in parsed.abandoned:
            state, evidence = "abandoned", parsed.abandoned[gate.id]
        elif running and gate.runnable:
            state, evidence, actor = "running", None, observed
        elif action == "failed":
            state, evidence, actor = "failed", None, observed
        elif action in ("stale", "invalidated") or recorded == "stale-unmet":
            state, evidence = "stale", None
        elif recorded == "unmet-no-evidence":
            state, evidence = "missing-evidence", None
        elif recorded == "met":
            state, evidence, actor = "passed", gate.evidence, observed if action == "run" else None
        else:
            state, evidence = "pending", None
        yield {"id": _plain(gate.id, 96), "title": _plain(gate.title), "ledger": _plain(relative, PATH_LIMIT),
               "session_id": actor, "state": state, "evidence": _plain(evidence, 250) if evidence else None}


def _unavailable_gate(relative: str, session: str | None) -> dict[str, object]:
    return {"id": "ledger", "title": "Gate ledger unavailable", "ledger": _plain(relative, PATH_LIMIT),
            "session_id": session, "state": "unavailable", "evidence": None}


def _snapshot(info: paths.RepoInfo, entries: Sequence[tuple[Lease, bool]],
              registered: set[pathlib.Path]) -> dict[str, object]:
    held = sorted(entries, key=lambda pair: (pair[1], pair[0].created_at))
    leases = held[:SESSION_LIMIT]
    defaults, more_tasks = _default_paths(info.root)
    ledgers: dict[tuple[pathlib.Path, str], str | None] = {(info.root, name): None for name in defaults}
    owners: dict[tuple[pathlib.Path, str], tuple[bool, set[str]]] = {}
    available: set[str] = set()
    for lease, expired in leases:
        bound = _bound_worktree(_canonical(lease.worktree), info.common_dir, registered)
        if bound is None:
            continue
        root, _layout = bound
        available.add(lease.id)
        if not TASK_RE.fullmatch(lease.task):
            continue
        declared = lease.gates or [default_ledger(root, lease.task).relative_to(root).as_posix()]
        for name in declared[:LEDGER_LIMIT]:
            if impact._unsafe_relative(name) or not _ledger_present(root, name):
                continue
            key = root, name
            preferred, session_ids = owners.setdefault(key, (expired, set()))
            if preferred == expired:
                session_ids.add(lease.id)
            ledgers[key] = next(iter(session_ids)) if len(session_ids) == 1 else None
    state = paths.state_dir(info, impact._store_env())
    ids = {lease.id for lease, _ in leases}
    rows = (row for (root, relative), session in itertools.islice(ledgers.items(), LEDGER_LIMIT)
            for row in _gate_rows(root, relative, session, state, ids))
    gates = list(itertools.islice(rows, GATE_LIMIT + 1))
    sessions = _sessions(leases, available)
    return _bound_rows({"kind": "snapshot", "state": "ready", "reason": None, "sessions": sessions,
                        "gates": gates[:GATE_LIMIT],
                        "truncated": more_tasks or len(held) > SESSION_LIMIT or len(gates) > GATE_LIMIT
                        or len(ledgers) > LEDGER_LIMIT
                        or any(len(lease.scope) > CHANGED_LIMIT or len(lease.gates) > LEDGER_LIMIT
                               for lease, _ in leases)},
                       "gates", "sessions")


def _edges(data: Mapping[str, object], files: Mapping[str, str], settings: Mapping[str, object],
           origins: Sequence[str], excluded: set[str], limit: int, *,
           graph: Mapping[str, object] | None) -> tuple[list[dict[str, str]], bool]:
    edges: list[dict[str, str]] = []
    seen: set[tuple[str, str]] = set()
    ordered = {target: origin for origin in origins if (target := impact._map_path(files, origin)) is not None}
    for row in impact_query.query(data, list(ordered), settings=settings, graph=graph):
        origin, destination = ordered[row.target], row.source
        if destination in excluded or destination == row.target or destination not in files:
            continue
        if len(destination) > PATH_LIMIT or not destination.isprintable():
            continue
        key = origin, destination
        if key in seen:
            continue
        if len(edges) == limit:
            return edges, True
        seen.add(key)
        edges.append({"from": origin, "to": destination, "binding": row.binding})
    return edges, False


def _session_map(info: paths.RepoInfo, lease: Lease, secondary: bool) -> dict[str, object]:
    env = impact._store_env()
    settings = impact._bounded_settings(info.root)
    state = paths.state_dir(info, env)
    impact._verify_store(state, mapstore.map_path(state, info.root), default=not env)
    changed_all = _changed_files(lease, info)
    changed = [name for name in changed_all if len(name) <= PATH_LIMIT and name.isprintable()
               and not impact._unsafe_relative(name) and not outside(lease.scope, (name,))]
    truncated = len(changed) > CHANGED_LIMIT
    changed = changed[:CHANGED_LIMIT]
    top, map_path, settings = mapstore._context(info.root, env, settings)
    manifest, _ = mapstore.take_manifest(top, settings, mapstore._state(map_path))
    stored, stale, _ = mapstore._judge(map_path, manifest)
    if stale or stored is None:
        return _impact_result(lease.id, "stale" if stored is not None else "unavailable",
                              impact._map_reason(stored, stale), info.head, changed, truncated=truncated)
    data = stored["data"]
    graph = impact.graph_attachment(info.root, settings, info.head, strict=True).graph
    first, more_first = _edges(data, data["files"], settings, changed, set(changed), FIRST_LIMIT, graph=graph)
    first_paths = list(dict.fromkeys(row["to"] for row in first))
    second, more_second = _edges(data, data["files"], settings, first_paths, set(changed) | set(first_paths),
                                 SECOND_LIMIT, graph=graph) if secondary else ([], False)
    return _impact_result(lease.id, "ready", None, info.head, changed, first, second,
                          truncated or more_first or more_second)


def _impact_result(session: str, state: str, reason: str | None, checkout: str | None = None,
                   changed: list[str] | None = None, first: list[dict[str, str]] | None = None,
                   second: list[dict[str, str]] | None = None, truncated: bool = False) -> dict[str, object]:
    return _bound_rows({"kind": "impact", "session_id": session, "state": state, "reason": reason,
                        "checkout": checkout, "changed": changed or [], "first": first or [], "second": second or [],
                        "truncated": truncated}, "second", "first")


def _bound_rows(result: dict[str, object], *keys: str) -> dict[str, object]:
    for key in keys:
        rows = result[key]
        if not isinstance(rows, list):
            continue
        while rows and len(json.dumps(result, ensure_ascii=True, separators=(",", ":"))) > RESULT_BYTES:
            rows.pop()
            result["truncated"] = True
    return result


def run(action: str, root: pathlib.Path, request: Mapping[str, object]) -> dict[str, object]:
    session = request.get("session_id")
    secondary = request.get("secondary")
    if action == "impact":
        if (set(request) != {"session_id", "secondary"} or not isinstance(session, str)
                or not SESSION.fullmatch(session) or not isinstance(secondary, bool)):
            raise ValueError("invalid session impact request")
    elif action != "snapshot" or request:
        raise ValueError("invalid activity request")

    unavailable: dict[str, object] = {
        "kind": "snapshot", "state": "unavailable", "sessions": [], "gates": [], "truncated": False
    }
    if isinstance(session, str):
        unavailable = _impact_result(session, "unavailable", None)
    try:
        selected = impact._bind_root(str(root))
        layout = impact._git_layout(selected)
        if layout is None:
            return dict(unavailable, reason="not-a-repository")
        with impact.selected_repository(selected, layout, impact._Facts(None, str(selected))) as info:
            entries = [(lease, expired) for lease, expired in _leases(info) if SESSION.fullmatch(lease.id)]
            registered = _registered(info)
            if action == "snapshot":
                return _snapshot(info, entries, registered)
        found = next(((lease, expired) for lease, expired in entries if lease.id == session), None)
        if found is None:
            return dict(unavailable, reason="session-missing")
        lease, expired = found
        if expired:
            return dict(unavailable, reason="session-expired")
        bound = _bound_worktree(_canonical(lease.worktree), layout.common, registered)
        if (bound is None or (lease.head_at_start is not None and not COMMIT.fullmatch(lease.head_at_start))):
            return dict(unavailable, reason="worktree-unavailable")
        folder, other = bound
        with impact.selected_repository(folder, other, impact._Facts(None, str(folder))) as info:
            if not impact._same(info.common_dir, layout.common):
                return dict(unavailable, reason="worktree-unavailable")
            return _session_map(info, replace(lease, worktree=str(info.root)), bool(secondary))
    except (OSError, ValueError, paths.GitMissing, paths.NotARepo, impact.ProjectToolsError, LeaseError,
            PendingTransaction,
            StateCorrupt, StorageError, ImpactError) as exc:
        return dict(unavailable, reason=getattr(exc, "code", "activity-unreadable"))
