from __future__ import annotations

import json
import os
import pathlib
import subprocess
import sys
import unittest
from collections.abc import Mapping
from typing import Any

from tests.helpers import git_commit, make_git_repo, make_tmp_dir

SRC = str(pathlib.Path(__file__).resolve().parents[1] / "src")
LEDGER = ".oah/tasks/desk/GATES.md"
CHECK = "- [ ] G1: Output comes from the program\n  CHECK: python -c \"print('actual')\"\n  EXPECT: correct\n"


class WorkflowActivityTest(unittest.TestCase):
    def __init__(self, methodName: str = "runTest") -> None:
        super().__init__(methodName)
        self.root = pathlib.Path()
        self.env: dict[str, str] = {}

    def setUp(self) -> None:
        self.root = make_git_repo(self)
        self.env = dict(os.environ, PYTHONPATH=SRC, OAH_HOME=str(make_tmp_dir(self)))
        self.env.pop("OAH_STATE_DIR", None)
        git_commit(self.root, {
            LEDGER: CHECK,
            "src/base.py": "MEASURED_SIGNAL = 1\n",
            "src/use.py": "from base import MEASURED_SIGNAL\nDISPLAY_VALUE = MEASURED_SIGNAL\n",
        })
        git_commit(self.root, {"src/screen.py": "from use import DISPLAY_VALUE\nprint(DISPLAY_VALUE)\n"})

    def runner(self, group: str, action: str, *, root: pathlib.Path | None = None,
               request: Mapping[str, object] | None = None) -> dict[str, Any]:
        target = self.root if root is None else root
        binary = self.env.get("OAH_PROJECT_TOOLS_BIN")
        argv = [binary] if binary else [sys.executable, "-m", "oah.project_tools_runner"]
        result = subprocess.run([*argv, group, action, "--root", str(target)],
                                input=json.dumps(request).encode() if request is not None else b"",
                                capture_output=True, check=True, env=self.env, timeout=60)
        return json.loads(result.stdout)

    def start(self) -> str:
        start = subprocess.run(
            [sys.executable, "-m", "oah", "start", "--task", "desk", "--agent", "codex",
             "--scope", "src/base.py", "--gates", LEDGER, "--json"],
            cwd=self.root, env=self.env, capture_output=True, text=True, check=True, timeout=45,
        )
        return json.loads(start.stdout)["id"]

    def test_snapshot_and_impact_follow_one_actual_lease(self):
        session = self.start()
        snapshot = self.runner("activity", "snapshot")["result"]["report"]
        self.assertEqual([(row["id"], row["scope"]) for row in snapshot["sessions"]], [(session, ["src/base.py"])])
        self.assertEqual([(row["session_id"], row["state"], row["ledger"]) for row in snapshot["gates"]],
                         [(session, "pending", LEDGER)])

        (self.root / "src/base.py").write_text("MEASURED_SIGNAL = 2\n", encoding="utf-8")
        request = {"session_id": session, "secondary": False}
        self.assertEqual(self.runner("activity", "impact", request=request)["result"]["report"]["state"], "unavailable")
        self.runner("impact", "refresh")
        first = self.runner("activity", "impact", request=request)["result"]["report"]
        self.assertEqual(first["state"], "ready")
        self.assertEqual(first["changed"], ["src/base.py"])
        self.assertIn(("src/base.py", "src/use.py"), [(edge["from"], edge["to"]) for edge in first["first"]])
        self.assertEqual(first["second"], [])
        second = self.runner("activity", "impact", request=dict(request, secondary=True))["result"]["report"]
        self.assertIn(("src/use.py", "src/screen.py"), [(edge["from"], edge["to"]) for edge in second["second"]])
        (self.root / "src/base.py").write_text("MEASURED_SIGNAL = 3\n", encoding="utf-8")
        self.assertEqual(self.runner("activity", "impact", request=request)["result"]["report"]["state"], "stale")

    def test_gate_run_observation_attributes_failure_and_expires_on_ledger_change(self):
        from oah.gates.activity import record_run

        session = self.start()
        gate = self.root / LEDGER
        state = self.root / ".git" / "oah"
        with record_run(self.root, gate, state, "desk", approved=True) as finish:
            active = self.runner("activity", "snapshot")["result"]["report"]["gates"]
            self.assertEqual([(row["state"], row["session_id"]) for row in active], [("running", session)])
            finish({"G1": "failed"})
        failed = self.runner("activity", "snapshot")["result"]["report"]["gates"]
        self.assertEqual([(row["state"], row["session_id"]) for row in failed], [("failed", session)])
        with record_run(self.root, gate, state, "desk", approved=False) as preview:
            preview({})
        with self.assertRaises(InterruptedError):
            with record_run(self.root, gate, state, "desk", approved=True):
                raise InterruptedError("a check did not finish")
        after = self.runner("activity", "snapshot")["result"]["report"]["gates"]
        self.assertEqual([(row["state"], row["session_id"]) for row in after], [("failed", session)])
        gate.write_text(CHECK.replace("EXPECT: correct", "EXPECT: actual"), encoding="utf-8")
        pending = self.runner("activity", "snapshot")["result"]["report"]["gates"]
        self.assertEqual([row["state"] for row in pending], ["pending"])

    def test_linked_ledger_does_not_disclose_external_text(self):
        other = make_tmp_dir(self) / "outside.md"
        other.write_text("- [x] G1: outside\n  EVIDENCE: outside text\n", encoding="utf-8")
        try:
            (self.root / "GATES.md").symlink_to(other)
        except OSError as exc:
            if os.name == "nt" and getattr(exc, "winerror", None) == 1314:
                self.skipTest("Windows account cannot create file symlinks")
            raise
        result = self.runner("activity", "snapshot")["result"]["report"]["gates"]
        self.assertEqual([row["state"] for row in result if row["ledger"] == "GATES.md"], ["unavailable"])
        self.assertNotIn("outside text", json.dumps(result))

    def test_gate_record_from_an_aliased_root_is_visible_from_the_real_root(self) -> None:
        alias = make_tmp_dir(self) / "project alias"
        try:
            alias.symlink_to(self.root, target_is_directory=True)
        except OSError as exc:
            if os.name == "nt" and getattr(exc, "winerror", None) == 1314:
                self.skipTest("Windows account cannot create directory symlinks")
            raise
        from oah.gates.activity import record_run

        session = self.start()
        state = self.root / ".git/oah"
        with record_run(alias, alias / LEDGER, state, "desk", approved=True) as finish:
            finish({"G1": "failed"})
        rows = self.runner("activity", "snapshot")["result"]["report"]["gates"]
        self.assertEqual([(row["state"], row["session_id"]) for row in rows], [("failed", session)])

    def test_removed_worktree_keeps_its_active_lease(self) -> None:
        path = make_tmp_dir(self) / "linked worktree"
        subprocess.run(["git", "-C", str(self.root), "worktree", "add", "--detach", str(path)],
                       check=True, capture_output=True)
        started = subprocess.run(
            [sys.executable, "-m", "oah", "start", "--task", "desk", "--agent", "codex",
             "--scope", "src/base.py", "--gates", LEDGER, "--json"],
            cwd=path, env=self.env, capture_output=True, text=True, check=True, timeout=45,
        )
        session = json.loads(started.stdout)["id"]
        subprocess.run(["git", "-C", str(self.root), "worktree", "remove", str(path)],
                       check=True, capture_output=True)
        report = self.runner("activity", "snapshot")["result"]["report"]
        self.assertEqual([(row["id"], row["state"], row["worktree_available"]) for row in report["sessions"]],
                         [(session, "active", False)])
        impact = self.runner("activity", "impact", request={"session_id": session, "secondary": True})
        self.assertEqual(impact["result"]["report"]["reason"], "worktree-unavailable")

    def test_linked_lease_transaction_is_not_opened(self) -> None:
        state = self.root / ".git/oah"
        state.mkdir(exist_ok=True)
        target = make_tmp_dir(self) / "transaction.json"
        target.write_text("{}", encoding="utf-8")
        try:
            (state / "transaction.json").symlink_to(target)
        except OSError as exc:
            if os.name == "nt" and getattr(exc, "winerror", None) == 1314:
                self.skipTest("Windows account cannot create file symlinks")
            raise
        report = self.runner("activity", "snapshot")["result"]["report"]
        self.assertEqual((report["state"], report["reason"]), ("unavailable", "activity-unreadable"))

    def test_an_assigned_ledger_does_not_claim_who_ran_existing_evidence(self) -> None:
        self.start()
        (self.root / LEDGER).write_text(
            "- [x] G1: Earlier manual verification\n  EVIDENCE: Checked by earlier maintainer\n"
            "- [x] G2: Missing result\n"
            "- [ ] G3: Already skipped\n\nABANDON: G3 no longer relevant\n",
            encoding="utf-8",
        )
        rows = {row["id"]: row for row in self.runner("activity", "snapshot")["result"]["report"]["gates"]}
        self.assertEqual((rows["G1"]["state"], rows["G1"]["session_id"]), ("passed", None))
        self.assertEqual(rows["G2"]["state"], "missing-evidence")
        self.assertEqual((rows["G3"]["state"], rows["G3"]["evidence"]), ("abandoned", "no longer relevant"))
