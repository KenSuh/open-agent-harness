import datetime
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
    raise ValueError(op)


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
        sys.path.insert(0, str(root / "src"))
        from oah import init

        json.dump([run_case(init, case, root) for case in json.load(sys.stdin)], sys.stdout)


if __name__ == "__main__":
    main()
