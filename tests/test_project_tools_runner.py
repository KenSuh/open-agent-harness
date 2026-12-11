# 프로젝트 도구 실행기 검사 — 실제 자식 프로세스로 인자 문법·JSON 한 줄·고정 종료 코드·오프라인 구조를 보고, 빌드된 독립 실행 파일이 주어지면 그 버전과 지도 신원이 파이썬 소스와 같은지 본다.
"""Run: python -m unittest tests.test_project_tools_runner

BinaryTest needs a really built sidecar: OAH_PROJECT_TOOLS_BIN=<path to oah-project-tools[.exe]>. Without it those
tests are reported as skipped, never as passed.
"""
from __future__ import annotations

import contextlib
import io
import json
import os
import pathlib
import signal
import subprocess
import sys
import time
import unittest
from typing import Any, Mapping
from unittest import mock

from oah import __version__
from oah import project_tools_impact as impact
from oah import project_tools_runner as runner
from oah.impact import mapstore
from oah.project_tools_database_graph import DATA_LIMIT, EDGE_LIMIT, NODE_LIMIT, StoredDatabase, database_graph
from tests.helpers import git_commit, git_env, make_git_repo, make_tmp_dir

SRC = str(pathlib.Path(__file__).resolve().parent.parent / "src")
BINARY = os.path.abspath(os.environ["OAH_PROJECT_TOOLS_BIN"]) if os.environ.get("OAH_PROJECT_TOOLS_BIN") else None
NO_BINARY = "OAH_PROJECT_TOOLS_BIN is not set to a built oah-project-tools binary"
BASE = {"src/app.py": "from lib import util\n", "src/lib/util.py": "VALUE = 1\n", "docs/guide.md": "See src/app.py.\n"}
DATABASE = {"db/001_init.sql": "CREATE TABLE widget (id int);\n"
                             "CREATE TABLE item (ref int REFERENCES widget(id));\n"
                             "CREATE VIEW widget_ids AS SELECT id FROM widget;\n"
                             "CREATE TABLE spare (id int);\n",
            "db/002_other.sql": "SELECT 1;\n"}
DOCUMENT = ["schema", "tool", "action", "ok", "state", "reason", "performed", "changed", "root", "branch", "head",
            "store", "map", "graph", "runner", "git", "error", "warnings"]
NETWORK = ("socket", "_socket", "ssl", "_ssl", "http.client", "urllib.request", "ftplib", "smtplib", "asyncio")


def child_env(**extra: str) -> dict[str, str]:
    env = dict(os.environ, PYTHONPATH=SRC, **extra)
    env.pop("OAH_STATE_DIR", None)
    return env


def run_source(*args: str) -> subprocess.CompletedProcess[bytes]:
    """The runner as a real child process, from this checkout's sources."""
    return subprocess.run([sys.executable, "-m", "oah.project_tools_runner", *args], capture_output=True,
                          env=child_env(), timeout=180)


def pid_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def stopped_by_term(test: unittest.TestCase, argv: list[str], env: dict[str, str]) -> tuple[int, bytes, float]:
    """Start a refresh whose git never answers, stop it the way the desktop app does (TERM to the runner's own
    process group) and return (exit status, standard output, seconds until the runner was gone).

    The stand-in git answers --version, then starts a child of its own and waits; both must be gone afterwards.
    """
    folder = make_tmp_dir(test)
    pids, tool = folder / "pids", folder / "git"
    tool.write_text("#!/bin/sh\n"
                    "case \"$1\" in --version) echo 'git version 2.50.0'; exit 0;; esac\n"
                    "sleep 600 &\n"
                    f"echo \"$$ $!\" > '{pids}.tmp' && mv '{pids}.tmp' '{pids}'\n"
                    "wait\n", encoding="utf-8")
    tool.chmod(0o755)
    repo = make_git_repo(test)
    git_commit(repo, BASE)
    runner = subprocess.Popen([*argv, "impact", "refresh", "--root", str(repo), "--git", str(tool)],
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env, start_new_session=True)

    def sweep() -> None:
        for pid in [runner.pid, *(int(text) for text in (pids.read_text().split() if pids.exists() else []))]:
            with contextlib.suppress(OSError):
                os.kill(pid, signal.SIGKILL)
        runner.communicate()

    test.addCleanup(sweep)
    deadline = time.monotonic() + 60
    while not pids.exists() and runner.poll() is None and time.monotonic() < deadline:
        time.sleep(0.05)
    test.assertTrue(pids.exists(), "the runner never reached its first git call")
    children = [int(text) for text in pids.read_text().split()]
    test.assertEqual([pid_alive(pid) for pid in children], [True, True])
    started = time.monotonic()
    os.killpg(runner.pid, signal.SIGTERM)
    out, _err = runner.communicate(timeout=60)
    seconds = time.monotonic() - started
    deadline = time.monotonic() + 10
    while any(pid_alive(pid) for pid in children) and time.monotonic() < deadline:
        time.sleep(0.05)
    test.assertEqual([pid_alive(pid) for pid in children], [False, False], "git outlived the stopped runner")
    test.assertFalse((repo / ".git" / "oah").exists(), "a stopped run wrote to the store")
    return runner.returncode, out, seconds


def document(done: subprocess.CompletedProcess[bytes]) -> dict[str, Any]:
    """The one JSON line a run printed; anything else on standard output fails the test."""
    assert done.stdout.isascii() and done.stdout.endswith(b"\n") and done.stdout.count(b"\n") == 1, done.stdout
    return json.loads(done.stdout)


class ContractTest(unittest.TestCase):
    def test_version_is_one_exact_line(self):
        done = run_source("--version")
        self.assertEqual((done.returncode, done.stdout.replace(b"\r\n", b"\n"), done.stderr),
                         (0, f"oah-project-tools {__version__}\n".encode(), b""))

    def test_an_impact_call_answers_one_ascii_json_line(self):
        repo = make_tmp_dir(self) / "프로젝트 저장소"
        subprocess.run(["git", "init", "-q", "-b", "main", str(repo)], check=True)
        head = git_commit(repo, BASE)
        seen = run_source("impact", "status", "--root", str(repo))
        answer = document(seen)
        self.assertEqual((seen.returncode, seen.stderr, list(answer)), (0, b"", DOCUMENT))
        self.assertEqual((answer["schema"], answer["tool"], answer["action"], answer["ok"], answer["state"]),
                         (1, "impact", "status", True, "missing"))
        self.assertEqual((answer["root"], answer["head"], answer["runner"]),
                         (str(repo), head, {"name": "oah-project-tools", "version": __version__, "frozen": False}))
        built = run_source("impact", "refresh", "--root", str(repo))
        self.assertEqual((built.returncode, document(built)["performed"]), (0, "built"))
        again = document(run_source("impact", "refresh", "--root", str(repo)))
        self.assertEqual((again["performed"], again["state"], again["map"]["commit"]), ("none", "fresh", head))

    def test_wrong_arguments_exit_1_with_a_usage_document(self):
        root = str(make_tmp_dir(self))
        for args in ([], ["impact"], ["impact", "build", "--root", root], ["status", "--root", root],
                     ["jev", "status", "--root", root, "--git", "git"], ["wiki-index", "refresh", "--root", root],
                     ["impact", "status"], ["impact", "status", "--root"], ["impact", "status", "--root", root, "x"],
                     ["impact", "status", "--root", root, "--root", root], ["impact", "status", "--root", root, "--json"],
                     ["--version", "extra"]):
            done = run_source(*args)
            answer = document(done)
            self.assertEqual((done.returncode, answer["ok"], answer["tool"], answer["error"]["code"]),
                             (1, False, None, "OAH_PROJECT_TOOLS_USAGE"), args)
            self.assertIn("usage: oah-project-tools", answer["error"]["message"])

    def test_database_graph_reads_stored_evidence_and_keeps_stale_results_labelled(self):
        repo = make_git_repo(self)
        git_commit(repo, BASE)

        def graph() -> dict[str, Any]:
            return document(run_source("impact", "database-graph", "--root", str(repo)))

        initial = graph()
        self.assertEqual((initial["state"], initial["performed"], initial["database_graph"]), ("missing", "none", None))
        self.assertFalse((repo / ".git" / "oah").exists())
        self.assertTrue(impact.refresh(repo, selected=True).ok)
        self.assertEqual(graph()["database_graph"]["state"], "empty")
        git_commit(repo, DATABASE)
        self.assertTrue(impact.refresh(repo, selected=True).ok)
        checked = graph()
        answer = checked["database_graph"]
        self.assertEqual((answer["state"], answer["unparsed_files"], answer["total_nodes"]), ("ready", 2, 4))
        self.assertIn(("spare", "table"), {(row["label"], row["kind"]) for row in answer["nodes"]})
        self.assertEqual(answer["edges"], [
            {"source": "db_table:item", "target": "db_table:widget", "relation": "foreign-key",
             "path": "db/001_init.sql", "line": 2},
            {"source": "db_table:widget_ids", "target": "db_table:widget", "relation": "view-source",
             "path": "db/001_init.sql", "line": 3},
        ])
        cache = pathlib.Path(checked["store"]["path"])
        original = cache.read_bytes()
        (repo / "db/001_init.sql").write_text("CREATE TABLE different (id int);\n", encoding="utf-8")
        stale = graph()["database_graph"]
        self.assertEqual((stale["state"], stale["edges"]), ("stale", answer["edges"]))
        self.assertEqual(cache.read_bytes(), original)
        tampered = json.loads(original)
        tampered["data"]["db"]["links"].clear()
        cache.write_text(json.dumps(tampered), encoding="utf-8")
        withheld = graph()
        self.assertEqual((withheld["state"], withheld["database_graph"]), ("missing", None))

        previous_version = json.loads(original)
        previous_version["tool"] = previous_version["manifest"]["tool"] = "earlier-oah-version"
        cache.write_text(json.dumps(previous_version), encoding="utf-8")
        withheld = graph()
        self.assertEqual((withheld["state"], withheld["database_graph"]), ("missing", None))

        with cache.open("wb") as file:
            file.truncate(impact.DATABASE_MAP_LIMIT + 1)
        limited = graph()
        self.assertEqual(limited["state"], "stale")
        self.assertEqual(limited["database_graph"], {
            "state": "stale", "nodes": [], "edges": [], "truncated": True
        })

    def test_database_graph_marks_dropped_and_renamed_objects_from_stored_sql(self):
        repo = make_git_repo(self)
        git_commit(repo, {
            "db/001_init.sql": "CREATE TABLE old_name (id int);\nCREATE TABLE retired (id int);\n",
            "db/002_change.sql": "ALTER TABLE old_name RENAME TO new_name;\nDROP TABLE retired;\n",
        })
        self.assertTrue(impact.refresh(repo, selected=True).ok)

        answer = document(run_source("impact", "database-graph", "--root", str(repo)))
        self.assertEqual({(row["label"], row["kind"], row["group"], row["path"])
                          for row in answer["database_graph"]["nodes"]}, {
            ("old_name", "table", "removed", "db/002_change.sql"),
            ("retired", "table", "removed", "db/002_change.sql"),
            ("new_name", "table", "table", "db/002_change.sql"),
        })

    def test_database_graph_keeps_rows_with_unavailable_provenance_without_truncation(self):
        fixture: StoredDatabase = {
            "entities": {"db_table:items": {"kind": "table", "name": "items", "events": [("/excluded.sql", 2, "create")]}},
            "links": [("db_table:items", "db_table:items", "foreign-key", "../excluded.sql", 3),
                      ("db_table:items", "db_table:items", "foreign-key", "db/schema.sql", 0)],
            "unparsed": [],
        }

        graph = database_graph(fixture, stale=False)
        self.assertFalse(graph["truncated"])
        self.assertEqual((graph["total_nodes"], graph["total_edges"]), (1, 2))
        self.assertNotIn("path", graph["nodes"][0])
        missing, partial = graph["edges"]
        self.assertNotIn("path", missing)
        self.assertNotIn("line", missing)
        self.assertEqual(partial["path"], "db/schema.sql")
        self.assertNotIn("line", partial)

    def test_database_graph_retains_totals_when_row_and_byte_budgets_cut_the_payload(self):
        fixture: StoredDatabase = {
            "entities": {f"db_table:t{i:05d}": {"kind": "table", "name": f"t{i:05d}", "events": []}
                         for i in range(NODE_LIMIT + 1)},
            "links": [("db_table:t00000", "db_table:t00001", "foreign-key", "db/init.sql", line)
                      for line in range(1, EDGE_LIMIT + 2)],
            "unparsed": [],
        }
        fixture["entities"]["db_grant:reader"] = {"kind": "grant", "name": "reader", "events": []}
        result = database_graph(fixture, stale=False)
        self.assertTrue(result["truncated"])
        self.assertEqual((len(result["nodes"]), len(result["edges"])), (NODE_LIMIT, EDGE_LIMIT))
        self.assertEqual((result["total_nodes"], result["total_edges"]), (NODE_LIMIT + 2, EDGE_LIMIT + 1))
        self.assertEqual({row["kind"] for row in result["nodes"]}, {"table"})
        long_path = "db/" + ("한" * 60 + "/") * 3 + "init.sql"
        fixture["links"] = [(source, target, relation, long_path, line)
                            for source, target, relation, _, line in fixture["links"]]
        result = database_graph(fixture, stale=False)
        self.assertLess(len(result["edges"]), EDGE_LIMIT)
        self.assertLessEqual(len(json.dumps(result, separators=(",", ":"))), DATA_LIMIT + 256)
        self.assertEqual(result["edges"][0]["path"], long_path)

    def test_refusals_exit_69_and_prerequisites_are_states(self):
        plain = make_tmp_dir(self)
        seen = run_source("impact", "status", "--root", str(plain))
        self.assertEqual((seen.returncode, document(seen)["state"]), (0, "not_a_repository"))
        tried = run_source("impact", "refresh", "--root", str(plain))
        self.assertEqual((tried.returncode, document(tried)["state"], document(tried)["error"]["code"]),
                         (69, "not_a_repository", "OAH_NOT_A_REPO"))
        relative = run_source("impact", "status", "--root", "some/folder")
        self.assertEqual((relative.returncode, document(relative)["error"]["code"]),
                         (69, "OAH_PROJECT_TOOLS_ROOT_INVALID"))
        untrusted = run_source("impact", "status", "--root", str(make_git_repo(self)), "--git", "git")
        self.assertEqual((untrusted.returncode, document(untrusted)["error"]["code"]),
                         (69, "OAH_PROJECT_TOOLS_GIT_UNTRUSTED"))

    @unittest.skipUnless(hasattr(os, "mkfifo"), "named pipes in a folder are a POSIX feature")
    def test_a_pipe_in_place_of_a_tracked_file_does_not_hold_the_run(self):
        repo = make_git_repo(self)
        git_commit(repo, {**BASE, "db/schema.sql": "CREATE TABLE notes (id integer);\n"})
        # Two reads: a changed path is hashed, and a path the index says not to look at is parsed as SQL as it is.
        subprocess.run(["git", "-C", str(repo), "update-index", "--assume-unchanged", "db/schema.sql"], check=True,
                       capture_output=True, env=git_env())
        for name in ("docs/guide.md", "db/schema.sql"):
            (repo / name).unlink()
            os.mkfifo(repo / name)  # reading it would wait for a writer forever
        done = subprocess.run([sys.executable, "-m", "oah.project_tools_runner", "impact", "refresh", "--root",
                               str(repo)], capture_output=True, env=child_env(), timeout=120)
        answer = document(done)
        self.assertEqual((done.returncode, answer["performed"], answer["map"]["dirty"]), (0, "built", 1), done.stderr)
        self.assertEqual(document(run_source("impact", "status", "--root", str(repo)))["state"], "fresh")

    @unittest.skipIf(os.name == "nt", "TERM is the POSIX stop; on Windows the caller ends its Job Object")
    def test_term_stops_the_run_and_its_git_without_an_answer(self):
        code, out, seconds = stopped_by_term(self, [sys.executable, "-m", "oah.project_tools_runner"], child_env())
        self.assertEqual((code, out), (128 + signal.SIGTERM, b""))
        self.assertLess(seconds, 10)

    @unittest.skipIf(os.name == "nt", "TERM is the POSIX stop; on Windows the caller ends its Job Object")
    def test_a_second_term_during_process_shutdown_keeps_the_orderly_exit(self) -> None:
        code = (
            "import atexit, os, signal, sys\n"
            "from oah import project_tools_runner as runner\n"
            "pid = os.getpid()\n"
            "atexit.register(os.kill, pid, signal.SIGTERM)\n"
            "runner.impact.status = lambda *args, **kwargs: os.kill(pid, signal.SIGTERM)\n"
            "sys.argv[1:] = ['impact', 'status', '--root', sys.argv[1]]\n"
            "raise SystemExit(runner.main())\n"
        )
        done = subprocess.run([sys.executable, "-c", code, str(make_tmp_dir(self))],
                              capture_output=True, env=child_env(), timeout=10)
        self.assertEqual((done.returncode, done.stdout, done.stderr), (128 + signal.SIGTERM, b"", b""))

    def test_a_run_loads_no_network_module(self):
        repo = make_git_repo(self)
        git_commit(repo, BASE)
        code = ("import contextlib, io, json, sys\n"
                "from oah import project_tools_runner as runner\n"
                "with contextlib.redirect_stdout(io.StringIO()):\n"
                "    codes = [runner.main(['impact', action, '--root', sys.argv[1]]) for action in ('refresh', 'status')]\n"
                "print(json.dumps({'codes': codes, 'modules': sorted(sys.modules)}))\n")
        done = subprocess.run([sys.executable, "-c", code, str(repo)], capture_output=True, text=True,
                              env=child_env(), timeout=180)
        seen = json.loads(done.stdout)
        self.assertEqual(seen["codes"], [0, 0], done.stderr)
        loaded = [name for name in seen["modules"] if name in NETWORK
                  or name.startswith(("oah.rerank", "oah.secrets", "oah.benchmarks", "oah.impact.defaultbranch"))]
        self.assertEqual(loaded, [])


class MainTest(unittest.TestCase):
    def call(self, *args: str) -> tuple[int, dict[str, Any]]:
        out = io.StringIO()
        with io.TextIOWrapper(io.BytesIO()) as stdin, mock.patch.object(sys, "stdin", stdin), contextlib.redirect_stdout(out):
            code = runner.main(list(args))
        return code, json.loads(out.getvalue())

    def test_every_call_is_an_app_selected_call(self):
        answer = impact.failure("refresh", "/x", "OAH_PROJECT_TOOLS_IO", "stand-in")
        with mock.patch.object(impact, "refresh", return_value=answer) as refresh:
            code, shown = self.call("impact", "refresh", "--root", "/x", "--git", "/usr/bin/git")
        refresh.assert_called_once_with("/x", selected=True, git="/usr/bin/git")
        self.assertEqual((code, shown["error"]["code"]), (69, "OAH_PROJECT_TOOLS_IO"))

    def test_an_unexpected_failure_exits_70_in_the_same_shape(self):
        with mock.patch.object(impact, "status", side_effect=RuntimeError("boom")):
            code, shown = self.call("impact", "status", "--root", "/x")
        self.assertEqual((code, shown["ok"], shown["state"], shown["error"]["code"]),
                         (70, False, "unavailable", "OAH_PROJECT_TOOLS_INTERNAL"))
        self.assertEqual((shown["error"]["message"], list(shown)), ("RuntimeError: boom", DOCUMENT))

    def test_desktop_approval_returns_no_preview_for_a_custom_jev_destination(self):
        repo = make_git_repo(self)
        git_commit(repo, {".oah/config.toml": '[rerank.typesafe]\nurl = "https://example.test/judge"\n'
                                            'key_name = "LOCAL_JEV_KEY"\n'})
        home = make_tmp_dir(self)
        with mock.patch.dict(os.environ, {"OAH_HOME": str(home)}):
            code, shown = self.call("jev", "prepare", "--root", str(repo))
        self.assertEqual((code, shown["result"]), (69, {"ok": False, "status": "destination"}))

    def test_an_answer_over_the_output_limit_is_replaced(self):
        huge = impact.failure("status", "/x", "OAH_PROJECT_TOOLS_IO", "m")
        object.__setattr__(huge, "store", {"path": "p" * 5000, "source": "git-common-dir"})
        with mock.patch.object(impact, "status", return_value=huge), mock.patch.object(runner, "OUTPUT_LIMIT", 4096):
            code, shown = self.call("impact", "status", "--root", "/x")
        self.assertEqual((code, shown["error"]["code"]), (69, "OAH_PROJECT_TOOLS_INTERNAL"))

    def test_the_stop_handlers_are_put_back(self):
        before = [signal.getsignal(getattr(signal, name)) for name in runner.STOP_SIGNALS if hasattr(signal, name)]
        seen = []
        with mock.patch.object(impact, "status", side_effect=lambda *a, **k: seen.append(
                signal.getsignal(signal.SIGTERM)) or impact.failure("status", "/x", "OAH_PROJECT_TOOLS_IO", "x")):
            self.call("impact", "status", "--root", "/x")
        self.assertNotIn(seen[0], (signal.SIG_DFL, signal.SIG_IGN, before[0]), "no stop handler during the run")
        self.assertEqual([signal.getsignal(getattr(signal, name)) for name in runner.STOP_SIGNALS
                          if hasattr(signal, name)], before)

    def test_an_incomplete_frozen_bundle_is_refused(self):
        with mock.patch.object(sys, "frozen", True, create=True), \
                mock.patch.object(mapstore, "__file__", str(make_tmp_dir(self) / "mapstore.pyc")):
            code, shown = self.call("impact", "status", "--root", "/x")
        self.assertEqual((code, shown["error"]["code"]), (70, "OAH_PROJECT_TOOLS_INTERNAL"))
        self.assertIn("incomplete", shown["error"]["message"])


@unittest.skipUnless(BINARY, NO_BINARY)
class BinaryTest(unittest.TestCase):
    """The standalone sidecar itself. It must not need this checkout, PYTHONPATH or an installed Python."""

    def run_binary(self, *args: str, input: bytes | None = None,
                   overrides: Mapping[str, str] | None = None) -> subprocess.CompletedProcess[bytes]:
        env = {name: value for name, value in os.environ.items() if not name.upper().startswith("PYTHON")}
        env.pop("OAH_STATE_DIR", None)
        env.update(overrides or {})
        assert BINARY is not None
        return subprocess.run([BINARY, *args], input=input, capture_output=True, env=env, cwd=make_tmp_dir(self),
                              timeout=300)

    def test_version_is_the_package_version(self):
        done = self.run_binary("--version")
        self.assertEqual((done.returncode, done.stdout.replace(b"\r\n", b"\n")),
                         (0, f"oah-project-tools {__version__}\n".encode()))

    def test_jev_approval_uses_the_pipe_and_device_state_without_a_key(self):
        repo = make_git_repo(self)
        home = make_tmp_dir(self)
        git_commit(repo, BASE)

        def act(action: str, data: bytes | None = None):
            result = self.run_binary("jev", action, "--root", str(repo), input=data or b"", overrides={"OAH_HOME": str(home)})
            self.assertEqual(result.stderr, b"")
            answer = document(result)
            self.assertEqual((answer["schema"], answer["action"], answer["root"]), (1, action, str(repo)))
            return result.returncode, answer["result"]

        code, preview = act("prepare")
        self.assertEqual((code, preview["status"], preview["destination"]["kind"]), (0, "ready", "official"))
        token = preview["token"].encode("ascii")
        self.assertNotIn("project", preview)
        self.assertNotIn("key_name", preview["destination"])
        self.assertEqual(act("enable", b"not-the-decision")[:1], (69,))
        self.assertEqual(act("status")[1]["consent"], "none")
        impact_grant = [{"scope": "impact", "state": "granted"}]
        self.assertEqual(act("enable", token), (0, {"ok": True, "status": "enabled", "scopes": impact_grant}))
        self.assertEqual(act("status")[1]["scopes"], impact_grant)

        selected = ["skills", "difficulty"]
        code, preview = act("prepare", json.dumps({"scopes": selected}).encode("ascii"))
        self.assertEqual((code, [scope["scope"] for scope in preview["scopes"]]), (0, selected))
        self.assertEqual(act("status")[1]["scopes"], impact_grant)
        grants = [{"scope": scope, "state": "granted"} for scope in sorted(selected)]
        self.assertEqual(act("enable", preview["token"].encode("ascii")),
                         (0, {"ok": True, "status": "enabled", "scopes": grants}))
        self.assertEqual(act("status")[1]["scopes"], grants)
        self.assertEqual(act("disable"), (0, {"ok": True, "status": "disabled"}))
        self.assertEqual(act("status")[1]["consent"], "disabled")
        self.assertEqual(act("test", b"not-an-ack"), (69, {"ok": False, "status": "ack-required"}))

    def test_wiki_index_can_search_the_selected_folder_without_local_tools(self):
        repo = make_git_repo(self)
        home = make_tmp_dir(self)
        git_commit(repo, {"handbook/install.md": "# Install\n\nThe sample command is quartz-migrate.\n",
                          "docs/wiki/other.md": "# Other\n\nquartz-migrate\n"})
        request = {"wiki_dir": "handbook", "exclude": [], "model": "",
                   "device": {"gbrain": "", "bun_entry": "", "ollama_port": 11434},
                   "query": "quartz-migrate"}
        done = self.run_binary("wiki-index", "search", "--root", str(repo),
                               input=json.dumps(request).encode(), overrides={"OAH_HOME": str(home)})
        answer = document(done)["result"]
        self.assertEqual((done.returncode, answer["mode"], answer["state"]), (0, "text", "not_built"), done.stderr)
        self.assertEqual([row["file"] for row in answer["results"]], ["handbook/install.md"])

    def test_the_map_identity_equals_the_python_source(self):
        repo = make_tmp_dir(self) / "프로젝트"
        subprocess.run(["git", "init", "-q", "-b", "main", str(repo)], check=True)
        head = git_commit(repo, BASE | DATABASE)
        (repo / "untracked.md").write_text("src/lib/util.py\n", encoding="utf-8")
        done = self.run_binary("impact", "refresh", "--root", str(repo))
        built = document(done)
        self.assertEqual((done.returncode, built["performed"], built["runner"]["frozen"], built["map"]["commit"]),
                         (0, "built", True, head), done.stderr)
        source = mapstore.build(repo, env={"OAH_STATE_DIR": str(make_tmp_dir(self) / "state")})
        self.assertEqual((built["map"]["tool"], built["map"]["manifest"], built["map"]["result"]),
                         (source.tool_digest, source.manifest_digest, source.result_digest))
        checked, _ = mapstore.status(repo, env={})
        assert checked is not None
        self.assertEqual(checked.action, "fresh", "the source CLI accepts the sidecar's map")
        seen = document(self.run_binary("impact", "status", "--root", str(repo)))
        self.assertEqual((seen["state"], seen["performed"]), ("fresh", "none"))
        (repo / "src" / "app.py").write_text("from lib import util\nprint(util.VALUE)\n", encoding="utf-8")
        self.assertEqual(document(self.run_binary("impact", "status", "--root", str(repo)))["state"], "stale")
        self.assertEqual(impact.refresh(repo).performed, "refreshed")
        self.assertEqual(document(self.run_binary("impact", "status", "--root", str(repo)))["state"], "fresh",
                         "the sidecar accepts the source CLI's map")
        graph = document(self.run_binary("impact", "database-graph", "--root", str(repo)))["database_graph"]
        self.assertEqual((graph["state"], graph["unparsed_files"], graph["edges"][0]["relation"]),
                         ("ready", 2, "foreign-key"))

    @unittest.skipIf(os.name == "nt", "TERM is the POSIX stop; on Windows the caller ends its Job Object")
    def test_term_stops_the_binary_its_git_and_leaves_no_unpacked_folder(self):
        unpack = make_tmp_dir(self)
        env = {name: value for name, value in os.environ.items() if not name.upper().startswith("PYTHON")}
        env.pop("OAH_STATE_DIR", None)
        assert BINARY is not None
        code, out, seconds = stopped_by_term(self, [BINARY], dict(env, TMPDIR=str(unpack)))
        self.assertEqual((code, out), (128 + signal.SIGTERM, b""))
        self.assertLess(seconds, 10)
        self.assertEqual(sorted(unpack.iterdir()), [], "the one-file runner left its unpacked folder behind")

    def test_python_variables_and_repository_programs_do_not_run(self):
        marker = make_tmp_dir(self) / "ran"
        inject = make_tmp_dir(self)
        hostile = f"import pathlib\npathlib.Path({str(marker)!r}).write_text('ran')\n"
        for name in ("sitecustomize.py", "usercustomize.py", "startup.py"):
            (inject / name).write_text(hostile, encoding="utf-8")
        (inject / "oah").mkdir()
        (inject / "oah" / "__init__.py").write_text(hostile + "__version__ = '0.0.0'\n", encoding="utf-8")
        repo = make_git_repo(self)
        git_commit(repo, BASE)
        tool = make_tmp_dir(self) / "tool.sh"
        tool.write_text(f"#!/bin/sh\n: > '{marker.as_posix()}'\n", encoding="utf-8")
        tool.chmod(0o755)
        subprocess.run(["git", "-C", str(repo), "config", "core.fsmonitor", tool.as_posix()], check=True, env=git_env())
        variables = {"PYTHONPATH": str(inject), "PYTHONSTARTUP": str(inject / "startup.py"), "PYTHONINSPECT": "",
                     "PYTHONHOME": str(inject)}
        version = self.run_binary("--version", overrides=variables)
        self.assertEqual(version.stdout.replace(b"\r\n", b"\n"), f"oah-project-tools {__version__}\n".encode())
        done = self.run_binary("impact", "refresh", "--root", str(repo), overrides=variables)
        self.assertEqual((done.returncode, document(done)["performed"]), (0, "built"), done.stderr)
        self.assertFalse(marker.exists(), "an injected module or the repository's program ran")


if __name__ == "__main__":
    unittest.main()
