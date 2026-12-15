from copy import deepcopy
import datetime as dt
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile

RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"


def replay(release, fixtures):
    sys.path.insert(0, str(release / "src"))
    from oah.capabilities import CapabilityRefused, inventory, select

    now = dt.datetime(2026, 11, 9, 12, tzinfo=dt.timezone.utc)
    cls = "library-docs"

    def entry(name, effects=("read-network",), observed=now, **kwargs):
        return inventory.parent_entry(f"mcp:{name}/lookup", schema={"description": "Synthetic café 🧪"},
                                      effects=list(effects), observed=observed, cls=kwargs.pop("cls", cls),
                                      session="synthetic-session", **kwargs)

    direct = [entry("child"), entry("shared"), entry("expired", observed=now - dt.timedelta(seconds=300))]
    parent = inventory.parent_inventory([], observed=now)
    parent["entries"] = [
        entry("zeta", ("read-network", "read-local", "read-local")), entry("shared"),
        entry("writer", ("write-local", "write-remote", "message", "payment")), entry("alpha", ()),
        entry("zeta"), entry("blocked", callability="blocked"), entry("other", cls="web-search"),
        deepcopy(direct[-1]), entry("fraction"),
    ]
    parent["entries"][-1]["source"]["expires_at"] = "2026-11-09Z04:00:00.000001-08:00"
    parent["entries"][-1]["source"]["observed_at"] = "2026-W46-1💡04:00-08:00"
    parent["entries"][-1]["schema"]["provenance"] = "verified-pin"

    def sealed(data):
        for row in data["entries"]:
            row["entry_digest"] = inventory.entry_digest(row)
        data["digest"] = inventory.inventory_digest(data)
        return data

    def encoded(value):
        return json.dumps(value, ensure_ascii=False, allow_nan=False).encode()

    rows = []

    def add(name, data, *, check_at=now, limit=False):
        path = fixtures / f"{len(rows)}-parent café.json"
        if data is DIRECTORY:
            path.mkdir()
        elif data is not MISSING:
            path.write_bytes(data if isinstance(data, bytes) else encoded(data))
        row: dict[str, object] = dict(name=name, file=path.name, now=check_at.isoformat())
        try:
            value = inventory.read_parent(path, now=check_at)
        except CapabilityRefused as exc:
            row.update(code=exc.code, exit_code=exc.exit_code, detail=exc.message.split(f"{path}: ", 1)[1])
        else:
            found = select.candidates(cls, {"entries": direct}, value, check_at)
            row.update(digest=value["digest"], stable=inventory.stable_digest(value),
                       expires_at=value["expires_at"],
                       qualification=[inventory.qualified(e, check_at) for e in value["entries"]],
                       order=[e["id"] for e in value["entries"]],
                       candidates=[(e["id"], route) for e, route in found])
            if not limit:
                row["record"] = value
        rows.append(row)
        return row

    def changed(name, keys, value):
        case = deepcopy(parent)
        item = case
        for key in keys[:-1]:
            item = item[key]
        if value is MISSING:
            del item[keys[-1]]
        else:
            item[keys[-1]] = value
        add(name, case)

    MISSING, DIRECTORY = object(), object()
    sealed(parent)
    mixed = add("entry order, direct precedence, relay effects and entry expiry", parent)
    assert mixed["candidates"] == [("mcp:child/lookup", "direct"), ("mcp:shared/lookup", "direct"),
                                  ("mcp:zeta/lookup", "parent-relay"), ("mcp:alpha/lookup", "parent-relay"),
                                  ("mcp:fraction/lookup", "parent-relay")]
    moved = deepcopy(parent)
    moved["observed_at"], moved["expires_at"] = "2026-11-09T04:00:01-08:00", "2026-11-09T04:05:01-08:00"
    moved["entries"][1], moved["entries"][2] = moved["entries"][2], moved["entries"][1]
    for item in moved["entries"]:
        item["source"].update(host_session_digest="another-session", evidence_digest="new-evidence")
    shifted = add("stable digest excludes observation and evidence and sorts by ID", sealed(moved))
    assert shifted["stable"] == mixed["stable"] and shifted["digest"] != mixed["digest"]

    opaque = deepcopy(parent)
    opaque["version"], opaque["completeness"], opaque["target"] = True, "complete", {"café": [-0.0, 1.2345678901234567]}
    row = opaque["entries"][0]
    row.update(version=1.0, target_digest={"café": 18446744073709551615})
    row["source"].update(host_session_digest=False, evidence_digest=None)
    row["schema"].update(sha256={"opaque": 42}, metadata_digest=42)
    row["permission"].update(scope_digest=["café"], policy_digest={"opaque": True})
    add("opaque fields and Python version equality", sealed(opaque))
    empty = inventory.parent_inventory([], observed=now)
    add("empty inventory", empty)
    empty["completeness"] = "unobservable"
    empty["observed_at"] = empty["expires_at"]
    add("zero-length future inventory window", sealed(empty))
    add("inventory expires at equality", parent, check_at=now + dt.timedelta(seconds=300))
    add("inventory fresh one microsecond before expiry", parent, check_at=now + dt.timedelta(seconds=299, microseconds=999999))

    for name, keys, value in [
        ("inventory version", ["version"], "1"), ("inventory completeness", ["completeness"], "unknown"),
        ("unknown inventory field", ["unexpected"], True), ("missing inventory target", ["target"], MISSING),
        ("observed invalid ISO", ["observed_at"], "yesterday"), ("observed time without timezone", ["observed_at"], "20261109T120000"),
        ("Z inside the clock cannot stand for a date separator", ["observed_at"], "2026-11-09T12:00:00.123456Zsuffix+00:00"),
        ("numeric date without timezone", ["observed_at"], 20261109),
        ("observed time outside UTC years", ["observed_at"], "0001-01-01T00:00:00+01:00"),
        ("expiry before observation", ["expires_at"], "2026-11-09T11:59:59.999999+00:00"),
        ("evidence window over by one microsecond", ["expires_at"], "2026-11-09T12:05:00.000001Z"),
        ("entries must be a list", ["entries"], {}),
        ("unknown entry field", ["entries", 0, "unexpected"], None),
        ("missing source field", ["entries", 0, "source", "host_session_digest"], MISSING),
        ("entry source must be object", ["entries", 0, "source"], None),
        ("missing schema field", ["entries", 0, "schema", "metadata_digest"], MISSING),
        ("unknown permission field", ["entries", 0, "permission", "unexpected"], None),
        ("invalid ID", ["entries", 0, "id"], "mcp:foo"), ("invalid ID type", ["entries", 0, "id"], [False, None]),
        ("closed OAH command", ["entries", 0, "id"], "oah:other"),
        ("invalid effect", ["entries", 0, "permission", "effects"], ["other"]),
        ("effects must be a list", ["entries", 0, "permission", "effects"], "read-local"),
        ("permission known must be boolean", ["entries", 0, "permission", "known"], 1),
        ("source timestamp without timezone", ["entries", 0, "source", "expires_at"], "2026-11-09"),
        ("changed entry digest", ["entries", 0, "approval"], "pending"),
        ("changed inventory digest", ["target"], "other"),
    ]:
        changed(name, keys, value)
    for keys, value in [
        (["version"], 2), (["kind"], "skill"), (["source", "adapter"], "configured.codex"),
        (["schema", "kind"], "other"), (["schema", "provenance"], "other"), (["registered"], True),
        (["installed"], "other"), (["enabled"], "other"), (["connection"], "other"),
        (["approval"], "other"), (["callability"], "other"), (["class"], "other"),
    ]:
        changed(f"closed entry list {'.'.join(keys)}", ["entries", 0, *keys], value)

    for name, data in [
        ("missing file", MISSING), ("directory", DIRECTORY), ("JSON null", None), ("JSON list", []),
        ("malformed JSON", b'{'), ("extra JSON value", b'{}{}'), ("bad UTF-8", b'"\xff"'),
        ("UTF-8 BOM", b'\xef\xbb\xbf{}'), ("non-finite JSON constant", b'{"target":NaN}'),
        ("infinite JSON exponent", b'{"target":1e999}'), ("21-digit integer", b'{"target":100000000000000000000}'),
        ("duplicate escaped key", b'{"outer":{"x":0,"\\u0078":1}}'),
    ]:
        add(name, data)

    limit = inventory.parent_inventory([entry("repeat")] * 512, observed=now)
    add("512 entries", limit, limit=True)
    limit["entries"].append(entry("overflow"))
    add("513 entries", sealed(limit), limit=True)
    raw = encoded(parent).ljust(1 << 20, b" ")
    add("1 MiB file", raw, limit=True)
    add("1 MiB plus one byte", raw + b" ", limit=True)
    for levels in (32, 33):
        value = deepcopy(parent)
        value["target"] = "leaf"
        for _ in range(levels - 2):
            value["target"] = [value["target"]]
        add(f"{levels} JSON levels", sealed(value))

    return dict(direct=direct, cls=cls, rows=rows)


if __name__ == "__main__":
    assert subprocess.check_output(["git", "rev-parse", f"{RELEASE}:src/oah"]).decode().strip() == TREE
    archive = subprocess.check_output(["git", "archive", RELEASE, "src/oah"])
    with tempfile.TemporaryDirectory(prefix="release-", dir=sys.argv[1]) as folder:
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(folder, filter="data")
        print(json.dumps(replay(Path(folder), Path(sys.argv[1])), ensure_ascii=False))
