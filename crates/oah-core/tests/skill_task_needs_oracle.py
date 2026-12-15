import dataclasses
import hashlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile


REFERENCE = "a02ace8a61a86562eced2d32a093739584f47150"
TASKS_SHA256 = "b70b2d09be4e286564828613a9db6cf2e2b24a6930bb5f7c865f2b426899c89e"
POLICY = "sha256:" + "a" * 64
INTENT = {"id": "demo", "revision": 1, "digest": "sha256:" + "b" * 64}
REF = {"project": "fiction", "design": "demo", "revision": 2, "digest": "sha256:" + "c" * 64}
TEXT = ("머리🧪\u2028next\r\n<!-- OAH_INTENT:BEGIN -->\r\n"
        "요구🧪\r\n<!-- OAH_INTENT:END -->\r\n작업🧪\r\n")
AXES = {"initial": ("implementation", "normal"), "review": ("review", "high")}


def obligation(coverage, stage, check, **changes):
    need = dict(version=1, id=None, design_stage=stage, check=check, condition="always",
                required=False, required_by=[], scope=[], dispatch_stages=["initial"],
                resolution="unresolved", review=None, gap=None, auxiliary=[], host=["codex"], invocation="model")
    need.update(changes)
    need["id"] = coverage.need_id(need)
    return need


def design_record(coverage):
    record = coverage.empty("ko")
    record["tech"] = {
        label: dict(value=value, decision=None, note=None)
        for label, value in (("database", "postgresql"), ("auth", "none"), ("platform", "supabase"),
                             ("runtime", "other:private-engine"), ("ui", "cli"))
    }
    by_stage = {row["id"]: row for row in record["stages"]}
    needs = [
        obligation(coverage, "purpose", "terms", dispatch_stages=["review"]),
        obligation(coverage, "data", "integrity"),
        obligation(coverage, "data", "entities", invocation="user-only"),
        obligation(coverage, "data", "lifetime", condition="tech:database=sqlite"),
        obligation(coverage, "data", "integrity", required=True, required_by=["fixture"]),
        obligation(coverage, "access", "rules", condition="applies:access"),
        obligation(coverage, "quality", "accessibility", condition="tech:ui=web,mobile,desktop"),
        obligation(coverage, "materials", "stack-options"),
        obligation(coverage, "confirm", None),
    ]
    for item in needs:
        by_stage[item["design_stage"]]["needs"].append(item)
    return record


def fixture(tasks, basis):
    cases = []

    def project(needs):
        return dict(file=tasks.needs_file(basis.task, needs),
                    queries=[tasks.queries(item) for item in needs],
                    answerable=[tasks.answerable(item) for item in needs],
                    terms=tasks.installed_terms(needs))

    def add(name, operation, input, run):
        try:
            expected = run()
        except tasks.NeedsInvalid as exc:
            expected = dict(code=exc.code, reason=exc.reason)
        cases.append(dict(name=name, operation=operation, input=input, expected=expected))

    def derive(stage):
        add("derive " + stage, "derive", stage, lambda: project(
            tasks.derive(basis, dispatch_stage=stage, policy=POLICY)))

    def parse(name, raw, policy=POLICY):
        add(name, "parse", [list(raw) if isinstance(raw, bytes) else raw, policy],
            lambda: project(tasks.parse_needs(
                raw if isinstance(raw, bytes) else raw.encode("utf-8"), basis, policy=policy)))

    def dump(value):
        return json.dumps(value, ensure_ascii=False, separators=(",", ":"))

    derive("initial")
    derive("review")
    if basis.text.count("OAH_INTENT:BEGIN") != 1 or basis.bound and basis.design is None:
        return cases
    current = tasks.derive(basis, dispatch_stage="initial", policy=POLICY)
    for source in tasks.SOURCES:
        start, length = basis.section(source)
        for offset, size in [(None, None), (start + 1, 2), (start - 1, length), (start, 0)]:
            add(f"{source} {offset}+{size}", "requirement", [source, offset, size],
                lambda: basis.requirement(source, offset, size))
    if basis.design is None:
        tech = [("runtime", "rust"), ("database", "postgresql"), ("auth", "other:fixture")]
        constraints = ["한글🧪", "local", "한글🧪"]
        scope = ["문서//./요구.md", "src/lib.rs", "src/lib.rs"]
        span = ("packet-instructions", basis.section("packet-instructions")[0] + 1, 1)
        opts = dict(tech=tech, constraints=constraints, scope=scope, required=True, subtask="Demo_2",
                    requirement=span)
        args = {**opts, "requirement": basis.requirement(*span)}
        add("explicit need with local tech and partial Unicode bytes", "need", opts,
            lambda: project([tasks.need(basis, dispatch_stage="initial", policy=POLICY, **args)]))
        current.append(tasks.need(basis, dispatch_stage="initial", policy=POLICY, **args))
        for name, options in [
            ("scope sibling", dict(scope=["src-other/file"])),
            ("empty scope", dict(scope=[])),
            ("unknown label", dict(tech=[("unknown", "rust")])),
            ("duplicate label", dict(tech=[("runtime", "rust"), ("runtime", "go")])),
            ("invalid local token", dict(tech=[("runtime", "other:Upper")])),
            ("invalid subtask", dict(subtask="-invalid")),
            ("unknown dispatch stage", dict(dispatch_stage="release")),
            ("unbound stage", dict(stage="data", check="integrity")),
        ]:
            add(name, "need", options, lambda: project([tasks.need(
                basis, policy=POLICY, **({"dispatch_stage": "initial"} | options))]))
    else:
        opts = dict(stage="quality", check="accessibility", tech=[("ui", "web")])
        add("explicit conditional catalog check", "need", opts,
            lambda: project([tasks.need(basis, dispatch_stage="initial", policy=POLICY, **opts)]))
        add("check belongs to another stage", "need", dict(stage="data", check="api-contract"),
            lambda: tasks.need(basis, dispatch_stage="initial", policy=POLICY, stage="data", check="api-contract"))

    file = tasks.needs_file(basis.task, current)
    parse("valid needs file", dump(file))
    parse("policy changed", dump(file), "sha256:" + "d" * 64)
    parse("ambiguous needs file", dump(tasks.needs_file(basis.task, [current[0], current[0]])))
    parse("nested duplicate JSON key",
          dump(file).replace('"source_digest":', '"source_digest":null,"source_dig\\u0065st":', 1))
    parse("nonfinite JSON", dump(file).replace('"version":1', '"version":NaN', 1))
    parse("foreign file", dump({**file, "task": "foreign"}))
    parse("empty needs file", dump({**file, "needs": []}))
    parse("too many needs", dump({**file, "needs": [None] * 65}))
    parse("invalid UTF-8", b"\xff")

    item = current[-1]
    changes: list[tuple[str, dict[str, object]]] = [
        ("packet changed", dict(packet={**item["packet"], "source_digest": POLICY})),
        ("intent changed", dict(packet={**item["packet"], "intent": {**basis.intent, "revision": 8}})),
        ("requirement hash changed", dict(requirement={**item["requirement"], "sha256": POLICY})),
        ("negative offset", dict(requirement={**item["requirement"], "offset": -1})),
        ("numeric requirement offset", dict(requirement={**item["requirement"], "offset": True})),
        ("platform changed", dict(platform="windows")),
        ("kind changed", dict(kind="research")),
        ("id changed", dict(id=POLICY)),
        ("scope widened", dict(scope=["outside"])),
        ("version token", dict(tech=[dict(label="runtime", value="rust", public_token="rust", version_token="1")])),
        ("equivalent version number", dict(version=1.0)),
        ("foreign need", dict(task="foreign")),
        ("unexpected key", dict(extra=True)),
    ]
    if item["design"] is not None:
        changes.append(("coverage changed", dict(design={**item["design"], "coverage_basis": POLICY})))
        changes.append(("design ref changed", dict(design={**item["design"], "ref": {**REF, "revision": 3}})))
        changes.append(("design binding omitted", dict(design=None)))
    for name, change in changes:
        modified = {**item, **change}
        add(name, "verify", modified, lambda: project([tasks.verify(modified, basis, policy=POLICY)]))
    return cases


def main():
    root = Path(__file__).resolve().parents[3]
    archive = subprocess.run(["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf",
                              "archive", "--format=tar", REFERENCE, "src/oah"],
                             cwd=root, check=True, stdout=subprocess.PIPE).stdout
    with tempfile.TemporaryDirectory(prefix="oah-task-needs-") as tmp:
        with tarfile.open(fileobj=io.BytesIO(archive)) as files:
            files.extractall(tmp, filter="data")
        source = Path(tmp) / "src"
        assert hashlib.sha256((source / "oah/discovery/tasks.py").read_bytes()).hexdigest() == TASKS_SHA256
        sys.path.insert(0, str(source))
        from oah.design import coverage
        from oah.discovery import tasks

        record = design_record(coverage)
        text = coverage.render(record).replace("\n", "\r\n")
        design = dict(ref=REF, coverage_basis=tasks._sha(text.encode("utf-8")), record=coverage.parse(text))
        basis = tasks.TaskBasis("demo", TEXT, INTENT, ("src", "문서"), AXES, ("fixture", 1), platform="linux")
        variants = [
            ("unbound", basis, None),
            ("accepted design", dataclasses.replace(basis, bound=True, design=design), text),
            ("bound without coverage", dataclasses.replace(basis, bound=True), None),
            ("ambiguous packet", dataclasses.replace(basis, text=TEXT + TEXT), None),
        ]
        for name, current, coverage_text in variants:
            print(json.dumps(dict(name=name, text=current.text, intent=INTENT, scope=current.scope, axes=AXES,
                                  task=current.task, policy=POLICY, platform=current.platform, bound=current.bound,
                                  design_ref=REF if coverage_text else None, coverage=coverage_text,
                                  cases=fixture(tasks, current)), ensure_ascii=True))


if __name__ == "__main__":
    main()
