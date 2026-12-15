import copy
import dataclasses
import datetime as dt
import io
import json
from pathlib import Path
import runpy
import subprocess
import sys
import tarfile


RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"


def replay(root, fixtures, helpers):
    sys.path.insert(0, str(root / "src"))
    from oah.capabilities import CapabilityRefused, canonical, inventory, plan

    data = helpers(root / "tests/test_capabilities.py")
    observed = data["NOW"]
    now = observed + dt.timedelta(microseconds=234567)
    library, public = data["library"], data["public"]
    first_class = data["CLASS_NEED"]
    second_class = dict(first_class, id=hash_id("6"), advice_ref=None)
    other_class = dict(first_class, id=hash_id("7"), **{"class": "database"})
    design = dict(project="project", design="feature", revision=3, digest=hash_id("2"))
    lease = dict(id="lease-1", generation=4)
    intent = dict(id="task", revision=5, digest=hash_id("3"))
    task = dict(task="task", lease=lease, intent=intent)

    home, project = fixtures / "home", fixtures / "project"
    home.mkdir()
    project.mkdir()
    (home / ".codex").mkdir()
    (home / ".codex/config.toml").write_text(
        '[mcp_servers.named]\ndisabled_tools = ["off"]\n[mcp_servers.idle]\nenabled = false\n',
        encoding="utf-8",
    )
    (home / ".claude").mkdir()
    (home / ".claude.json").write_text(json.dumps({"mcpServers": {"named": {}}}), encoding="utf-8")
    (project / ".mcp.json").write_text(json.dumps({"mcpServers": {"pending": {}}}), encoding="utf-8")
    plugins = home / ".claude/plugins"
    plugins.mkdir()
    enabled = {"good@synthetic": True, "good_extra@synthetic": True,
               "off@synthetic": False, "missing@synthetic": True}
    (home / ".claude/settings.json").write_text(json.dumps({"enabledPlugins": enabled}), encoding="utf-8")
    installed = {}
    for name in ("good", "good_extra", "off"):
        folder = plugins / name
        folder.mkdir()
        (folder / ".mcp.json").write_text(json.dumps({"mcpServers": {"docs": {}}}), encoding="utf-8")
        installed[f"{name}@synthetic"] = [{"scope": "user", "installPath": str(folder)}]
    (plugins / "installed_plugins.json").write_text(
        json.dumps({"version": 2, "plugins": installed}), encoding="utf-8",
    )

    def need(capability, required=False, by=("skill:café",)):
        return dict(capability_id=capability, required=required, **{"class": None}, origin="skill", by=list(by))

    old = library("old", observed=observed - dt.timedelta(seconds=300))
    near = library("near")
    near["source"]["expires_at"] = "2026-11-09Z04:00:01.088001-08:00"
    near["entry_digest"] = inventory.entry_digest(near)
    later = library("later", observed=observed + dt.timedelta(seconds=60))
    lead_entries = [
        library("a"), library("b"), library("named"), near, later, old, library("writer", effects=("write-remote",)),
        library("not-approved", cls=None), *[library(f"z{i}") for i in range(7)],
        inventory.parent_entry("mcp:plugin_good_docs/lookup", schema=data["SCHEMA"], observed=observed, effects=[]),
    ]
    lead_entries[7]["approval"] = "pending"
    lead_entries[7]["entry_digest"] = inventory.entry_digest(lead_entries[7])
    parent = inventory.parent_inventory(lead_entries, observed=observed - dt.timedelta(seconds=40))
    future_parent = inventory.parent_inventory([later], observed=observed + dt.timedelta(seconds=60))
    single_parent = inventory.parent_inventory([lead_entries[0]], observed=observed)
    linked = {entry["id"]: public(f"Public café documentation for {entry['id']}.") for entry in lead_entries}

    def answer(status="used", *, applied=False, choice=None, reason=None):
        return dict(status=status, applied=applied, choice=choice, reason=reason, judgement_ref=data["JUDGEMENT"])

    cases = []

    def case(name, needs=(), *, engine="codex", stage="initial", lead=parent, requires=None, results=(),
             classes=(), reply=None, rule_status=None, missing=(), when=now, frozen_prep=None,
             task_identity=task, design_identity=design, plugin_tie=None):
        child = inventory.child(engine, root=project, env={}, home=home, now=when, classes={})
        if lead is not None:
            lead = inventory.check_parent(lead, now=when)
        target = dict(engine=engine, stage=stage, route="process")
        needs, requires = list(needs), requires or {}
        advice_calls, evidence_calls = [], []

        def evidence(capability):
            evidence_calls.append(capability)
            return None if capability in missing else linked.get(capability)

        def advise(need, request):
            advice_calls.append([need["id"], dict(request, fields={
                key: dataclasses.asdict(field) for key, field in request["fields"].items()
            })])
            return reply

        try:
            expanded, _ = plan._dependencies(copy.deepcopy(needs), child, requires)
            prep = plan.prep_id(task=task_identity, design=design_identity, target=target,
                                needs=expanded, child=child, parent=lead)
        except CapabilityRefused:
            prep = None
        requests = ()
        try:
            value = plan.assess(task=task_identity, design=design_identity, engine=engine, stage=stage,
                                needs=copy.deepcopy(needs), child=child, parent=lead, results=results,
                                requires=requires, now=when, state_dir=fixtures, evidence=evidence,
                                advise=None if reply is None else advise, class_needs=classes,
                                class_status=rule_status, frozen_prep=frozen_prep)
            expected = dict(plan=value)
            records = [value]
        except CapabilityRefused as refused:
            requests = refused.requests
            records = requests
            expected = dict(refusal=dict(code=refused.code, reason=refused.reason, message=refused.message,
                                        requests=refused.requests), display=str(refused), exit_code=refused.exit_code)
        cases.append(dict(name=name, task=task_identity, design=design_identity, engine=engine, stage=stage,
                          needs=needs, child=child, parent=lead, results=results, requires=requires,
                          now=when.isoformat(), classes=classes, class_status=rule_status, reply=reply,
                          missing=missing, frozen_prep=frozen_prep, expected=expected, prep=prep,
                          advice_calls=advice_calls, evidence_calls=evidence_calls,
                          records=[canonical(record).decode("utf-8") for record in records],
                          plugin_tie=plugin_tie))
        return expected, requests

    direct = [need("mcp:named/get"), need("mcp:named/off"), need("mcp:idle/get"), need("mcp:absent/get")]
    case("exact disabled entry takes precedence over wildcard", direct, lead=None)
    case("stable prep across configured observations", direct, lead=None, when=now + dt.timedelta(seconds=2))
    case("pending approval in Claude including optional configured need", [need("mcp:pending/lookup")], engine="claude")
    case("required pending approval", [need("mcp:pending/lookup", True)], engine="claude")
    case("required wildcard has unknown schema", [need("mcp:named/get", True)], lead=None)
    case("required disabled", [need("mcp:named/off", True)], lead=None)
    case("required unavailable outranks unsupported", [need("mcp:named/get", True), need("mcp:z/get", True)])
    case("blocked, stale, and write-effect parent entries cannot relay",
         [need("mcp:writer/lookup"), need("mcp:old/lookup"), need("mcp:not-approved/lookup")])
    case("qualified parent outranks configured wildcard", [need("mcp:named/lookup")])
    case("review falls back to a configured child and isolates exact needs with a parent",
         [need("mcp:named/lookup"), need("mcp:a/lookup"), need("mcp:unknown/lookup")], stage="review")
    case("required exact parent need is isolated in review", [need("mcp:a/lookup", True)], stage="review")
    case("required named child review has no relay hint", [need("mcp:named/lookup", True)], stage="review")

    root_id = "mcp:root/get"
    a, b, c, d, e = (f"mcp:{name}/lookup" for name in "abcde")
    case("breadth-first dependency sources and sorted need rows", [need(root_id), need(b)],
         requires={root_id: [c, a], a: [d], c: [d], d: [e]})
    case("first cycle follows explicit rule order", [need(root_id)], requires={root_id: [b, a], a: [root_id], b: [root_id]})
    case("depth refusal keeps first frontier chain", [need(root_id)],
         requires={root_id: [b, a], b: [c], c: [d], d: [e]})
    case("implicit installed plugin dependency", [need("mcp:plugin_good_docs/lookup")], engine="claude")
    case("overlapping plugin prefixes retain both dependencies", [need("mcp:plugin_good_extra_docs/lookup")],
         engine="claude", plugin_tie={f"plugin:{name}": ["mcp:shared/lookup"] for name in ("good", "good_extra")})
    case("disabled and uninstalled plugins get different reasons", [need("plugin:off"), need("plugin:missing")],
         engine="claude")
    case("disabled dependency outranks availability and prints all sources",
         [need("plugin:off", True, ("skill:one", "skill:two")), need("mcp:000/get", True)], engine="claude")
    case("unknown installation refuses with dependency code", [need("plugin:missing", True)], engine="claude")

    needed = [need("mcp:near/lookup", True), need(a, True)]
    _, requested = case("all required requests and expiry minima", needed)
    assert len(requested) == 2
    case("request capped at assessment time plus 300 seconds", [need("mcp:later/lookup", True)], lead=future_parent)
    case("required refusal takes precedence over already gathered relay requests", [*needed, need("mcp:zero/get", True)])
    wide_task = dict(task, lease=dict(lease, generation=2**192 + 3), intent=dict(intent, revision=10**125 + 1))
    case("wide counters bind an exact plan identity", direct, task_identity=wide_task, design_identity=None)
    case("wide counters bind exact relay requests", needed, task_identity=wide_task)

    def result(request, digit):
        return {key: request[key] for key in ("prep_id", "need_id", "capability_id", "entry_digest", "schema_digest")} | {
            "id": hash_id(digit)
        }

    answer_a, answer_b = (result(request, digit) for request, digit in zip(requested, "ab"))
    competing = dict(answer_a, id=hash_id("c"))
    stale = dict(answer_b, id=hash_id("d"), prep_id=hash_id("0"))
    answered = case("full plan with accepted results and duplicate ref", needed, results=[answer_b, answer_a, answer_b])
    reordered = case("accepted results ignore input order", needed, results=[answer_a, answer_b])
    assert answered == reordered
    case("accepted result leaves only the outstanding need in the refusal", needed, results=[answer_b])
    conflict = case("conflicting results are reported in sorted digest order", needed, results=[competing, answer_b, answer_a])
    assert conflict == case("conflict is independent of flag order", needed, results=[answer_a, answer_b, competing])
    case("stale beats conflict", needed, results=[competing, answer_a, stale])
    case("review isolation precedes stale checks", needed, stage="review", results=[stale])
    case("staleness after task changes", needed, task_identity=dict(task, task="changed"), results=[answer_a, answer_b])
    case("staleness after lease generation changes", needed, task_identity=dict(task, lease=dict(lease, generation=5)),
         results=[answer_a, answer_b])
    case("staleness after intent revision changes", needed, task_identity=dict(task, intent=dict(intent, revision=6)),
         results=[answer_a, answer_b])
    case("staleness after design changes", needed, design_identity=dict(design, revision=4), results=[answer_a, answer_b])
    case("staleness after dependency changes", needed, requires={a: [b]}, results=[answer_a, answer_b])
    case("staleness after parent snapshot changes", needed, lead=single_parent, results=[answer_a, answer_b])
    case("frozen prep accepts results against an older identity", needed, stage="correction",
         results=[answer_a, answer_b], frozen_prep=answer_a["prep_id"])
    case("dependency failure precedes supplied relay validation", [need(root_id)], stage="review",
         requires={root_id: [root_id]}, results=[stale])
    promotion = [need(a), need(b, True)]
    edges = {a: [c], b: [c], c: [d]}
    promotion_parent = inventory.parent_inventory([*lead_entries, library("c")], observed=observed)
    _, promoted = case("promotion creates a required relay for an earlier optional dependency", promotion,
                       lead=promotion_parent, requires=edges)
    assert len(promoted) == 2
    case("expansion keeps the original frontier requirement for deeper edges", promotion,
         lead=promotion_parent, requires=edges, results=[result(request, digit) for request, digit in zip(promoted, "ab")])

    case("qualified classes collect full requests, deduplicated picks and deferred options", [need(a)],
         classes=[first_class, second_class, other_class], reply=answer(applied=True, choice="o7"))
    case("an exact need suppresses a duplicate class pick", [need(a)], classes=[first_class],
         reply=answer(applied=True, choice="o0"))
    case("missing public evidence never calls advice", classes=[first_class], reply=answer(), missing=[b])
    case("off without advisor", classes=[first_class])
    case("no-match uses first configured qualified option", classes=[first_class], reply=answer(reason="no-match"))
    case("empty class status falls back to stale advice", classes=[second_class], rule_status="",
         reply=answer(reason="field-changed:o1:capability_excerpt"))
    case("explicit class inference status", classes=[other_class], rule_status="used")
    case("single class reference and optional review recommendation", stage="review", lead=single_parent, classes=[first_class])
    case("class advice still runs before an exact availability refusal", [need("mcp:absent/get", True)],
         classes=[first_class], reply=answer(applied=True, choice="o0"))
    return dict(cases=cases, fields={key: dataclasses.asdict(field) for key, field in linked.items()})


def hash_id(digit):
    return "sha256:" + digit * 64


if __name__ == "__main__":
    reference = runpy.run_path(str(Path(__file__).with_name("capabilities_select_oracle.py")))
    assert subprocess.check_output(["git", "rev-parse", f"{RELEASE}:src/oah"]).decode().strip() == SOURCE_TREE
    folders = Path(sys.argv[1])
    archive = subprocess.check_output(["git", "archive", RELEASE, "src/oah", "tests/test_capabilities.py"])
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(folders / "release", filter="data")
    print(json.dumps(replay(folders / "release", folders, reference["fixture_helpers"]), ensure_ascii=False))
