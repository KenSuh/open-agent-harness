import ast
import dataclasses
import datetime as dt
import hashlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
from typing import Callable, cast


RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"


def fixture_helpers(source):
    tree = ast.parse(source.read_bytes())
    names = {"NOW", "SCHEMA", "CLASS_NEED", "JUDGEMENT", "library", "public"}
    picked: list[ast.stmt] = [
        node for node in tree.body
        if isinstance(node, ast.FunctionDef) and node.name in names
        or isinstance(node, ast.Assign) and any(
            isinstance(target, ast.Name) and target.id in names for target in node.targets
        )
    ]
    scope: dict[str, object] = {"dt": dt, "hashlib": hashlib}
    exec(compile(ast.Module(body=picked, type_ignores=[]), str(source), "exec"), scope)
    return scope


def replay(release):
    sys.path.insert(0, str(release / "src"))
    from oah.capabilities import inventory, select
    from oah.rerank.judge import PublicSnapshotField

    fixture = fixture_helpers(release / "tests/test_capabilities.py")
    now, need, judgement = fixture["NOW"], fixture["CLASS_NEED"], fixture["JUDGEMENT"]
    assert isinstance(now, dt.datetime) and isinstance(need, dict) and isinstance(judgement, str)
    public = cast(Callable[[str], PublicSnapshotField], fixture["public"])

    def library(*args, **kwargs):
        make_entry = fixture["library"]
        assert callable(make_entry)
        entry = make_entry(*args, **kwargs)
        assert isinstance(entry, dict)
        return entry

    prep, inventory_digest = "sha256:" + "6" * 64, "sha256:" + "7" * 64
    own = library("own-z", effects=("write-local",))
    old = library("old", observed=now - dt.timedelta(seconds=400))
    expired = library("expired", observed=now - dt.timedelta(seconds=300))
    near = library("own-a")
    near.update(registered="unknown", installed="unknown", connection="not-applicable")
    near["schema"]["provenance"] = "verified-pin"
    near["source"]["expires_at"] = "2026-11-09Z04:00:00.000001-08:00"
    near["entry_digest"] = inventory.entry_digest(near)
    configured = inventory.entry("mcp:named/*", "mcp", adapter="configured.claude", observed=now,
                                 target="t", approval="allowed", cls=need["class"])
    blocked = []
    for field, value in (("enabled", "no"), ("connection", "disconnected"), ("approval", "denied"),
                         ("callability", "blocked")):
        entry = library(field)
        entry[field] = value
        entry["entry_digest"] = inventory.entry_digest(entry)
        blocked.append(entry)
    for name, section, field, value in (("unknown-permission", "permission", "known", False),
                                        ("unknown-provenance", "schema", "provenance", "unknown"),
                                        ("missing-schema", "schema", "sha256", None)):
        entry = library(name)
        entry[section][field] = value
        entry["entry_digest"] = inventory.entry_digest(entry)
        blocked.append(entry)
    child = [own, configured, old, near, expired, library("own-z"), *blocked]
    parent = [library("parent-z", effects=()), library("own-z"), library("writer", effects=("write-remote",)),
              library("other", cls="web-search"), library("parent-a", effects=("read-local", "read-network")),
              library("parent-z"), library("enabled"), old, *[library(f"e{i}") for i in range(6)]]
    linked = {entry["id"]: public(f"Documentation café for {entry['id']}.") for entry in child + parent}
    linked[near["id"]] = dataclasses.replace(linked[near["id"]], path_or_field="docs/café.md", offset=17)

    def answer(status=None, reason=None, *, applied=False, choice=None):
        return dict(status=status, reason=reason, applied=applied, choice=choice, judgement_ref=judgement)

    def case(name, reply, *, direct=child, lead=parent, missing=()):
        fields = {key: field for key, field in linked.items() if key not in missing}
        found = select.candidates(need["class"], {"entries": direct}, None if lead is None else {"entries": lead}, now)
        evidence_calls, requests = [], []

        def evidence(capability):
            evidence_calls.append(capability)
            return fields.get(capability)

        def advise(request):
            requests.append(dict(request, fields={key: dataclasses.asdict(field)
                                                  for key, field in request["fields"].items()}))
            return reply

        record, choice, deferred = select.select(need, found, prep=prep, inventory_digest=inventory_digest,
                                                  evidence=evidence, advise=None if reply is None else advise)
        return dict(name=name, child=direct, parent=lead, answer=reply,
                    evidence={key: dataclasses.asdict(field) for key, field in fields.items()},
                    expected=dict(candidates=found, choice=choice, record=record, deferred=deferred,
                                  evidence_calls=evidence_calls, requests=requests))

    cases = [
        case("selected shortlisted parent", answer("used", applied=True, choice="o7")),
        case("no match", answer("used", "no-match")),
        case("uncertain", answer("used", "uncertain")),
        case("stale", answer("used(cached)", "field-changed:o1:capability_excerpt")),
        case("malformed", answer("used", "bad-response")),
        case("out-of-range choice", answer("used", applied=True, choice="o8")),
        case("noncanonical option name", answer("used", applied=True, choice="o07")),
        case("missing applied choice", answer("used", applied=True)),
        case("provider error", answer("unused(error:timeout)")),
        case("not configured", answer("unused(not-configured)")),
        case("empty response mapping", {}),
        case("off without advisor", None),
        case("missing evidence", answer("used"), missing=(near["id"],)),
        case("missing evidence only on deferred entry", answer("used", applied=True, choice="o7"),
             missing=("mcp:e5/lookup",)),
        case("exact expiry and expired evidence", answer("used"), direct=[expired, old], lead=None),
        case("one fresh entry and no parent", answer("used"), direct=[expired, own], lead=None),
    ]
    qualification = [(entry, inventory.qualified(entry, now)) for entry in child + parent]
    return dict(now=now.isoformat(), need=need, prep=prep, inventory_digest=inventory_digest,
                qualification=qualification, cases=cases)


if __name__ == "__main__":
    assert subprocess.check_output(["git", "rev-parse", f"{RELEASE}:src/oah"]).decode().strip() == TREE
    archive = subprocess.check_output(["git", "archive", RELEASE, "src/oah", "tests/test_capabilities.py"])
    with tempfile.TemporaryDirectory(prefix="oah-capability-select-", dir=Path.cwd()) as folder:
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(folder, filter="data")
        print(json.dumps(replay(Path(folder)), ensure_ascii=False))
