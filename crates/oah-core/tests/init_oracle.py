import dataclasses
import datetime
import importlib
import io
import json
import os
import pathlib
import subprocess
import sys
import tarfile
import tempfile
from types import SimpleNamespace
from unittest.mock import patch

PIN = "a02ace8a61a86562eced2d32a093739584f47150"
TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"


def run_file_plan_case(init, case, root):
    def as_bytes(data):
        return data.encode("utf-8") if isinstance(data, str) else bytes(data)

    def put(path, data):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)

    for name, data in case["files"].items():
        put(root / name, as_bytes(data))
    for name in case["directories"]:
        (root / name).mkdir(parents=True)
    for source, alias, *options in case["aliases"]:
        target, link = root / source, root / alias
        target.mkdir(parents=True, exist_ok=True)
        link.parent.mkdir(parents=True, exist_ok=True)
        if os.name == "nt":
            cmd = pathlib.Path(os.environ["SystemRoot"]) / "System32" / "cmd.exe"
            subprocess.run([str(cmd), "/d", "/c", "mklink", "/J", str(link), str(target)],
                           check=True, capture_output=True)
        else:
            link.symlink_to(target, target_is_directory=True)
        if options == ["dangling"]:
            target.rmdir()

    def snapshot(path):
        if init._is_link(path):
            return os.readlink(path)
        stamp = path.stat().st_mtime_ns
        if path.is_dir():
            return stamp, {child.name: snapshot(child) for child in path.iterdir()}
        return stamp, path.read_bytes()

    def plan():
        before = snapshot(root)
        try:
            with patch.object(subprocess, "Popen", side_effect=AssertionError("file planning must stay offline")):
                return init.plan_files(
                    root, config=as_bytes(case["config"]), wiki_dir=case["wiki_dir"],
                    agents={name: as_bytes(data) for name, data in case["agents"]},
                    graph=case["graph"], unlazy_copy=case["unlazy"], force=case["force"],
                    today=datetime.date.fromisoformat(case["date"]),
                )
        finally:
            assert snapshot(root) == before, "Python planning changed the fixture"

    try:
        first = plan()
    except init.InitError as error:
        return {"error": [error.code, error.exit_code, str(error)]}
    runs = [first]
    if case["repeat"]:
        for change in first:
            if change.action in init.WRITES:
                put(root / change.target, change.data)
        runs.append(plan())

    return [[{key: list(value) if isinstance(value, bytes) else value
              for key, value in dataclasses.asdict(change).items()}
             for change in changes] for changes in runs]


def run_agents_case(init, case, root):
    from oah import benchmarks, call, models

    op = case["op"]
    if op == "agent_text":
        return list(init.agent_text(case["tier"], case["model"], case["effort"]))
    if op == "agent_classify":
        data = bytes(case["data"])
        status, update = init.agent_check(case["tier"], data, bytes(case["expected"]))
        return [status, None if update is None else list(update), init.agent_values(data) if update else None]
    if op != "tier_agents":
        raise ValueError(op)

    config = init.parse_config(case["config"].encode("utf-8"))
    engines = config.section("engines", call.ENGINE_DEFAULTS)
    models_section = config.section("models", models.DEFAULTS)
    files = case["store"]
    state = None
    if files is not None:
        state = root / "state"
        (state / "models").mkdir(parents=True)
        for name, text in files.items():
            (state / "models" / name).write_bytes(text.encode("utf-8"))

    def snapshot():
        return {
            path.relative_to(root): path.read_bytes() if path.is_file() else None
            for path in root.rglob("*")
        }

    before = snapshot()
    forbidden = AssertionError("the tier file planner must stay offline")
    with (
        patch.object(subprocess, "Popen", side_effect=forbidden) as launch,
        patch.object(benchmarks, "_refresh", side_effect=forbidden) as refresh,
        patch.object(models.Catalog, "ensure_fresh", side_effect=forbidden) as discover,
    ):
        options = dict(profile=models_section["profile"], models_section=models_section, state_dir=state)
        plan = init.tier_agents(engines, **options)
        assert init.agent_files(engines, **options) == plan.files
    launch.assert_not_called()
    refresh.assert_not_called()
    discover.assert_not_called()
    assert snapshot() == before
    return {"files": [[path, list(data)] for path, data in plan.files.items()], "scores": plan.scores}


def run_case(init, case, root):
    op = case["op"]
    if op == "questions":
        return [
            [q.key, q.title, q.what, q.prompt, q.default, q.recorded, q.flag_yes, q.flag_no]
            for q in init.QUESTIONS
        ]
    if op == "answers":
        events = []
        replies = iter(case["replies"])

        def ask(prompt):
            events.append(["ask", prompt])
            return next(replies, None)

        raw = case["config"]
        try:
            recorded = None if raw is None else init.recorded_answers(init.parse_config(raw.encode()))
        except init.ConfigError as error:
            return {"config_error": str(error)}
        try:
            answer = init.resolve_answers(
                case["given"], recorded=recorded, interactive=case["interactive"],
                dry_run=case["dry_run"], ask=ask, out=lambda line: events.append(["out", line]),
            )
            result = [[key, value.value, value.source] for key, value in answer.items()]
        except init.InitError as error:
            result = [error.code, error.exit_code, str(error)]
        return {"events": events, "result": result}
    if op == "config":
        return init.render_config(
            branch=case["branch"], how=case["how"], jev=case["jev"],
            skill_updates=case["skills"], tool_updates=case["tools"],
            today=datetime.date.fromisoformat(case["date"]),
        )
    if op == "branch":
        calls = []

        def git(_root, *args):
            command = " ".join(args)
            calls.append(command)
            value = case["outputs"].get(command)
            return SimpleNamespace(stdout=value or "", returncode=int(value is None))

        with patch.object(init, "run_git", git):
            return [init.default_branch(root), calls]
    if op == "ignore":
        data = None if case["bytes"] is None else bytes(case["bytes"])
        try:
            updated = init.add_gitignore_entries(data, unlazy_copy=case["unlazy"])
            again = init.add_gitignore_entries(
                updated if updated is not None else data, unlazy_copy=case["unlazy"]
            )
        except UnicodeDecodeError:
            return "invalid UTF-8"
        return [None if item is None else list(item) for item in (updated, again)]
    if op == "rules":
        files = {
            name: case[key].encode("utf-8")
            for name, key in [
                ("AGENTS.md", "agents"), ("CLAUDE.md", "claude"), (".oah/rules.local.md", "local"),
            ]
            if case.get(key) is not None
        }
        with (
            patch.object(init, "_resolved_path", lambda _root, name: name),
            patch.object(init, "_read_user", lambda _root, name: files.get(name)),
        ):
            plan = init._rules_plan(root, lang=case.get("lang"))
        return [plan.lang, list(plan.agents_after), list(plan.claude_after), plan.block_bytes]
    if op == "plan_files":
        return run_file_plan_case(init, case, root)
    if op == "render":
        return importlib.import_module("init_render_oracle").run_render_case(init, case)
    if op == "hook_plan":
        return importlib.import_module("init_hook_plan_oracle").run_case(init, case)
    return run_agents_case(init, case, root)


def main():
    git_env = {key: value for key, value in os.environ.items() if not key.upper().startswith("GIT_")}
    git_env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
    git = ["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf"]
    tree = subprocess.check_output([*git, "rev-parse", f"{PIN}:src/oah"], env=git_env)
    if tree.decode("ascii").strip() != TREE:
        raise RuntimeError(f"expected the pinned v1.7.14 source tree {TREE}")
    data = subprocess.check_output([*git, "archive", PIN, "src/oah"], env=git_env)
    with tempfile.TemporaryDirectory(prefix="oah-init-oracle-") as folder:
        root = pathlib.Path(folder)
        with tarfile.open(fileobj=io.BytesIO(data)) as archive:
            archive.extractall(root, filter="data")
        sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
        sys.path.insert(0, str(root / "src"))
        profile = str(root / "profile")
        env: dict[str, str] = dict.fromkeys(
            ("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "XDG_CONFIG_HOME",
             "XDG_CACHE_HOME", "XDG_DATA_HOME", "OAH_HOME"),
            profile,
        )
        if os.name == "nt":
            env["SystemRoot"] = os.environ["SystemRoot"]
        cases = json.loads(sys.stdin.buffer.read().decode("utf-8"))
        results = []
        with patch.dict(os.environ, env, clear=True):
            from oah import init

            for index, case in enumerate(cases):
                fixture = root / "fixtures" / str(index)
                fixture.mkdir(parents=True)
                results.append(run_case(init, case, fixture))
        sys.stdout.buffer.write(json.dumps(results, ensure_ascii=False).encode("utf-8"))


if __name__ == "__main__":
    main()
