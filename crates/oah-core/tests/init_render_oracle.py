import contextlib
import io
import pathlib
import subprocess
from unittest.mock import patch


def run_render_case(init, case):
    from oah import init_cli
    from oah.setup.tools import SignIn

    def as_bytes(value):
        if value is None:
            return None
        return value.encode("utf-8") if isinstance(value, str) else bytes(value)

    def file(row):
        action, group, path, target, before, data, note = row
        return init.FileChange(path, action, group, as_bytes(data), as_bytes(before), note, target)

    def hook(row):
        action, kind, path, target, before, data, note, diff = row
        return init.HookStep(kind, action, diff, path, note, as_bytes(before), as_bytes(data), target=target)

    def tool(name, requirement, purpose, check=(), login=None):
        sign_in = None if login is None else SignIn(tuple(check[1:]), login)
        return init.Tool(name, requirement == "required", purpose, tuple(check), (), {}, "",
                         optional=requirement == "optional", sign_in=sign_in)

    answers = {key: init.Answer(value, source) for key, value, source in case["answers"]}
    root_type = pathlib.PureWindowsPath if case.get("windows") else pathlib.PurePosixPath
    root = root_type(case["root"])
    branch, how = case["branch"]
    agents, claude = case["rules"]
    planned = init._RulesPlan("ko", as_bytes(agents[2]), as_bytes(agents[3]) or b"",
                              as_bytes(claude[2]), as_bytes(claude[3]) or b"", 42, agents[1], claude[1])
    rules = init.RulesStep("ko", agents[0], claude[0], 42, planned)
    aside = case.get("aside")
    unlazy = case.get("unlazy")
    ci_step = case.get("ci")
    if ci_step:
        action, target, before, text, note = ci_step
        found = None if not target else init.ci.CiPlan(root, root / target, (), None, (), False, text, before)
        ci_step = init.CiStep(action, text, note=note, plan=found)
    steps = tuple(
        init.companions.CompanionStep(
            key, app, title, None if display is None else ("fixture", "--project", project or ""),
            display or "", source, global_write, instruction, skip_if=None if check is None else tuple(check),
        )
        for key, app, title, global_write, display, instruction, source, check, project in case.get("companions", [])
    )
    plan = init.Plan(
        root=root, state=root / "state", answers=answers, notes=tuple(case.get("notes", [])),
        branch=branch, how=how, wiki=init.WikiSettings.from_mapping(init.WIKI_DEFAULTS),
        tools=tuple(tool(name, "required", "", check, login) for name, check, login in case.get("sign_ins", [])),
        tool_steps=tuple(
            init.guide.Step(tool(name, requirement, purpose), None if manual else ("fixture",), display, url, note)
            for name, requirement, purpose, display, url, note, manual in case.get("tools", [])
        ),
        files=tuple(map(file, case.get("files", []))), rules=rules, hooks=tuple(map(hook, case.get("hooks", []))),
        unlazy=None if unlazy is None else init.UnlazyStep(unlazy[0], note=unlazy[1], backup=unlazy[2], digest=unlazy[3]),
        unlazy_runs=() if unlazy is None else tuple(unlazy[4]), ci=ci_step, apps=tuple(case.get("apps", [])),
        companion_steps=steps, map=tuple(case["map"]), aside_local=None if aside is None else file(aside[0]),
        aside_rules=None if aside is None else init.RulesStep("ko", aside[1], aside[2], aside[3]),
    )
    forbidden = AssertionError("rendering must stay offline")
    with patch.object(subprocess, "Popen", side_effect=forbidden):
        lines = init.render_plan(plan)
        outcomes = []
        for changed, pending, impact in case.get("outcomes", []):
            output = io.StringIO()
            with contextlib.redirect_stdout(output):
                code = init_cli._summary(init.Outcome(changed=changed, pending=pending, impact=impact))
            outcomes.append([output.getvalue().split("\n")[:-1], code])
    return {"lines": lines, "changes": plan.changes, "map_action": plan.map_action, "outcomes": outcomes}
