import argparse
import contextlib
import datetime
import io
import os
import pathlib
import re
from types import SimpleNamespace
from unittest.mock import patch


def run_case(init, case):
    from oah import init_cli

    root = pathlib.Path(case["root"])
    parser = argparse.ArgumentParser()
    init_cli.register(parser.add_subparsers())
    flags = [question.flag_yes if question.key == "hooks" else question.flag_no
             for question in init.QUESTIONS]
    args = parser.parse_args(["init", "--dry-run", *flags, *(["--force"] if case["force"] else [])])
    captured = []

    def capture_plan(real_root, *, force):
        captured.extend(real_plan(real_root, force=force))
        return captured

    real_plan = init.plan_hooks
    output = io.StringIO()
    env = dict(os.environ, **case["git_env"])
    forbidden = AssertionError("dry-run must not ask or apply")
    machine = SimpleNamespace(
        interactive=False, ask=lambda _: (_ for _ in ()).throw(forbidden),
        today=datetime.date(2026, 1, 1), which=lambda _: None,
        home=pathlib.Path(env["HOME"]), env=env, os_name="macos", companion_os="macos",
    )
    with (
        contextlib.chdir(root), contextlib.redirect_stdout(output),
        patch.dict(os.environ, env, clear=True),
        patch.object(init, "catalog", return_value=()),
        patch.object(init, "map_state", return_value=("unavailable", "")),
        patch.object(init, "plan_hooks", side_effect=capture_plan),
        patch.object(init, "apply_plan", side_effect=forbidden),
        patch.object(init_cli, "make_machine", return_value=machine),
    ):
        assert init_cli.run(args) == 0
    lines = output.getvalue().split("\n")
    assert lines[-2].startswith("OAH_INIT_DRY_RUN ")
    sections = lines[lines.index("Hooks:"):lines.index("unlazy:")]
    runs = set()
    rows = []
    for step in captured:
        backup = None
        if step.backup:
            run, pos = step.backup.split("/")
            assert re.fullmatch("[0-9a-f]{32}", run), "malformed backup run id"
            runs.add(run)
            backup = int(pos)
        rows.append([step.kind, step.action, step.path, step.target, step.note, step.diff,
                     backup, None if step.before is None else list(step.before),
                     None if step.data is None else list(step.data)])
    assert len(runs) <= 1, "proposed backups must share the same run"
    return {"steps": rows, "preview": sections}
