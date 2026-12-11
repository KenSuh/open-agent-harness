from __future__ import annotations

import json
from pathlib import PurePosixPath
from typing import NotRequired, TypedDict

NODE_LIMIT = 6_000
EDGE_LIMIT = 12_000
DATA_LIMIT = 4 << 20
TEXT_LIMIT = 512

Row = dict[str, str | int]


class Entity(TypedDict):
    name: str
    kind: str
    events: list[tuple[str, int, str]]


class Region(TypedDict):
    file: str


class StoredDatabase(TypedDict):
    entities: dict[str, Entity]
    links: list[tuple[str, str, str, str, int]]
    unparsed: list[Region]


class DatabaseGraph(TypedDict):
    state: str
    nodes: list[Row]
    edges: list[Row]
    truncated: bool
    total_nodes: NotRequired[int]
    total_edges: NotRequired[int]
    unparsed_files: NotRequired[int]


def _text(value: object) -> bool:
    return isinstance(value, str) and 0 < len(value) <= TEXT_LIMIT and value.isprintable()


def _path(value: object) -> bool:
    return isinstance(value, str) and _text(value) and not (
        value.startswith("/") or "\\" in value or ":" in value or ".." in PurePosixPath(value).parts
    )


def _evidence(path: str, line: int) -> Row:
    if not _path(path):
        return {}
    row: Row = {"path": path}
    if type(line) is int and 0 < line < (1 << 32):
        row["line"] = line
    return row


def database_graph(db: StoredDatabase | None, *, stale: bool) -> DatabaseGraph:
    entities = db["entities"] if db is not None else {}
    links = db["links"] if db is not None else []
    ids = set(entities)
    ids.update(endpoint for link in links for endpoint in link[:2])
    unparsed = len({region["file"] for region in db["unparsed"]}) if db is not None else 0
    nodes: list[Row] = []
    edges: list[Row] = []
    budget = DATA_LIMIT

    def append(rows: list[Row], row: Row) -> bool:
        nonlocal budget
        length = len(json.dumps(row, ensure_ascii=True, separators=(",", ":"))) + 1
        if length > budget:
            return False
        budget -= length
        rows.append(row)
        return True

    for entity in sorted(ids, key=lambda entity: (not entity.startswith("db_table:"), entity)):
        if len(nodes) == NODE_LIMIT:
            break
        if not _text(entity) or ":" not in entity:
            continue
        record = entities.get(entity)
        kind = record["kind"] if record else "reference"
        name = record["name"] if record else entity.partition(":")[2]
        if not _text(kind) or not _text(name):
            continue
        node: Row = {"id": entity, "label": name, "kind": kind, "group": kind}
        events = record["events"] if record else []
        if events:
            last_event = events[-1]
            removed = last_event[2] == "drop" or last_event[2].startswith("rename-to:")
            if removed:
                node["group"] = "removed"
            source = last_event if removed else next((event for event in events if event[2] == "create"), events[0])
            if _path(source[0]):
                node["path"] = source[0]
        if not append(nodes, node):
            break

    visible = {node["id"] for node in nodes}
    for source, target, relation, path, line in links:
        if len(edges) == EDGE_LIMIT:
            break
        if source not in visible or target not in visible or not _text(relation):
            continue
        evidence = _evidence(path, line)
        if not append(edges, {"source": source, "target": target, "relation": relation, **evidence}):
            break

    state = "stale" if stale else "ready" if nodes else "empty"
    return {"state": state, "nodes": nodes, "edges": edges,
            "truncated": len(nodes) < len(ids) or len(edges) < len(links),
            "total_nodes": len(ids), "total_edges": len(links), "unparsed_files": unparsed}
