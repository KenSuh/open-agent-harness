# 리스 명령 검사 — 임시 저장소에서 python -m oah 로 start/status/renew/finish/release/log, 종료 코드, JSON, 워크트리 공유를 본다.
from __future__ import annotations

import contextlib
import datetime as dt
import errno
import io
import json
import os
import pathlib
import shutil
import subprocess
import sys
import unittest
from unittest.mock import patch

from oah import lease_changes, lease_cli
from oah.cli import build_parser
from tests.helpers import ToolUpdateTestCase, directory_alias, git_commit, make_git_repo, make_tmp_dir

SRC = str(pathlib.Path(__file__).resolve().parent.parent / "src")


def oah(cwd: pathlib.Path, *args: str, env_extra: dict | None = None) -> subprocess.CompletedProcess:
    env = dict(os.environ, PYTHONPATH=SRC)
    env.update(env_extra or {})
    return subprocess.run([sys.executable, "-m", "oah", *args], cwd=cwd, capture_output=True, text=True,
                          encoding="utf-8", env=env, timeout=60)


class LeaseCliTest(unittest.TestCase):
    def setUp(self):
        self.repo = make_git_repo(self)
        git_commit(self.repo, {"src/a.py": "a = 1\n", "docs/readme.md": "hi\n"})

    def start(self, task="t1", agent="claude", *scope: str, extra: tuple = ()) -> subprocess.CompletedProcess:
        args = ["start", "--task", task, "--agent", agent]
        for entry in scope or ("src",):
            args += ["--scope", entry]
        return oah(self.repo, *args, *extra)

    def test_worker_lifecycle_refuses_before_creating_state(self):
        for command, extra in (("start", ("--scope", "src")), ("renew", ()),
                               ("finish", ("--summary", "done")),
                               ("release", ("--reason", "done")),
                               ("release", ("--reason", "done", "--force")),
                               ("log", ("--message", "worker note"))):
            with self.subTest(command=command):
                refused = oah(self.repo, command, "--task", "t1", "--agent", "claude", *extra,
                              env_extra={"OAH_WORKER": "1"})
                self.assertEqual(refused.returncode, 1, refused.stderr)
                self.assertTrue(refused.stderr.startswith("OAH_WORKER_LEASE_REFUSED"), refused.stderr)
                self.assertIn("dispatcher", refused.stderr)
                self.assertFalse((self.repo / ".git" / "oah").exists())

    def test_worker_lifecycle_preserves_lease_through_real_cli_entry_points(self):
        self.assertEqual(self.start().returncode, 0)
        state = self.repo / ".git" / "oah"
        before = {path.relative_to(state): path.read_bytes() for path in state.rglob("*") if path.is_file()}
        entries = (("-m", "oah"), (str(pathlib.Path(SRC) / "oah" / "__main__.py"),),
                   ("-c", "from oah.cli import main; raise SystemExit(main())"))
        for entry in entries:
            for command, extra in (("start", ("--scope", "src")),
                                   ("start", ("--packet", "missing.md")),
                                   ("renew", ("--scope", "repo")),
                                   ("finish", ("--summary", "done", "--return", "missing.md")),
                                   ("release", ("--reason", "done")),
                                   ("release", ("--reason", "done", "--agent", "codex", "--force")),
                                   ("log", ("--message", "worker note"))):
                with self.subTest(entry=entry, command=command, extra=extra):
                    refused = subprocess.run([sys.executable, *entry, command, "--task", "t1", "--agent",
                                              "claude", *extra], cwd=self.repo, capture_output=True, text=True,
                                             encoding="utf-8", timeout=60,
                                             env=dict(os.environ, PYTHONPATH=SRC, OAH_WORKER="1"))
                    self.assertEqual(refused.returncode, 1, refused.stderr)
                    self.assertTrue(refused.stderr.startswith("OAH_WORKER_LEASE_REFUSED"), refused.stderr)
                    self.assertEqual({path.relative_to(state): path.read_bytes() for path in state.rglob("*")
                                      if path.is_file()}, before)
        status = oah(self.repo, "status", "--json", env_extra={"OAH_WORKER": "1"})
        self.assertEqual(status.returncode, 0, status.stderr)
        self.assertEqual(len(json.loads(status.stdout)["leases"]), 1)

    def test_start_status_finish_round_trip(self):
        started = self.start("t1", "claude", "src")
        self.assertEqual(started.returncode, 0, started.stderr)
        self.assertIn("OAH_LEASE_STARTED task=t1", started.stdout)
        status = oah(self.repo, "status")
        self.assertIn("t1", status.stdout)
        self.assertIn("claude", status.stdout)
        (self.repo / "src" / "a.py").write_text("a = 2\n", encoding="utf-8")
        finished = oah(self.repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "done")
        self.assertEqual(finished.returncode, 0, finished.stderr)
        self.assertIn("OAH_LEASE_FINISHED task=t1", finished.stdout)
        self.assertIn("no leases", oah(self.repo, "status").stdout)

    def test_conflict_exits_1_with_code(self):
        self.assertEqual(self.start("t1", "claude", "src").returncode, 0)
        refused = self.start("t2", "codex", "src/a.py")
        self.assertEqual(refused.returncode, 1)
        self.assertTrue(refused.stderr.startswith("OAH_LEASE_CONFLICT"), refused.stderr)

    def test_status_creates_nothing(self):
        status = oah(self.repo, "status")
        self.assertEqual(status.returncode, 0, status.stderr)
        self.assertIn("no leases", status.stdout)
        self.assertFalse((self.repo / ".git" / "oah").exists())

    def test_second_worktree_sees_leases(self):
        self.assertEqual(self.start("t1", "claude", "src").returncode, 0)
        other = self.repo.parent / "other"
        subprocess.run(["git", "-C", str(self.repo), "worktree", "add", "-q", "-b", "side", str(other)], check=True)
        status = oah(other, "status", "--json")
        self.assertEqual([lease["task"] for lease in json.loads(status.stdout)["leases"]], ["t1"])
        refused = oah(other, "start", "--task", "t2", "--agent", "codex", "--scope", "src/a.py")
        self.assertEqual(refused.returncode, 1)

    def test_finish_scope_exceeded_exit_1(self):
        self.assertEqual(self.start("t1", "claude", "src").returncode, 0)
        (self.repo / "docs" / "new.md").write_text("new\n", encoding="utf-8")
        refused = oah(self.repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "done")
        self.assertEqual(refused.returncode, 1)
        self.assertTrue(refused.stderr.startswith("OAH_SCOPE_EXCEEDED"), refused.stderr)
        self.assertIn("docs/new.md", refused.stderr)
        allowed = oah(self.repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "done",
                      "--allow-out-of-scope")
        self.assertEqual(allowed.returncode, 0, allowed.stderr)
        self.assertIn("out_of_scope=docs/new.md", allowed.stdout)

    def test_finish_ignores_older_staged_unstaged_and_untracked_changes(self):
        git_commit(self.repo, {".gitignore": "*.tmp\n", "CLAUDE.md": "@AGENTS.md\n"})
        (self.repo / ".gitignore").write_text("*.bak\n", encoding="utf-8")
        subprocess.run(["git", "-C", str(self.repo), "add", ".gitignore"], check=True)
        (self.repo / "CLAUDE.md").write_text("My existing edit\n", encoding="utf-8")
        draft = self.repo / ".claude" / "notes.md"
        draft.parent.mkdir()
        draft.write_text("An existing draft\n", encoding="utf-8")
        self.assertEqual(self.start().returncode, 0)
        (self.repo / "src" / "a.py").write_text("a = 2\n", encoding="utf-8")
        result = oah(self.repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "done")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_finish_compares_large_preexisting_file_contents(self):
        binary = self.repo / "docs" / "draft.bin"
        with binary.open("wb") as handle:
            handle.truncate((64 << 20) + 1)
        args = ("finish", "--task", "t1", "--agent", "claude", "--summary", "done")

        started = self.start()
        self.assertEqual(started.returncode, 0, started.stderr)
        (self.repo / "src" / "a.py").write_text("a = 2\n", encoding="utf-8")
        result = oah(self.repo, *args)
        self.assertEqual(result.returncode, 0, result.stderr)

        started = self.start()
        self.assertEqual(started.returncode, 0, started.stderr)
        previous = binary.stat()
        with binary.open("r+b") as handle:
            handle.seek(-1, os.SEEK_END)
            handle.write(b"1")
        os.utime(binary, ns=(previous.st_atime_ns, previous.st_mtime_ns))
        result = oah(self.repo, *args)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertTrue(result.stderr.startswith("OAH_SCOPE_EXCEEDED"), result.stderr)
        self.assertIn("docs/draft.bin", result.stderr)

    def test_snapshot_checks_a_small_file_before_a_slow_large_file(self):
        large = self.repo / "a-large.bin"
        with large.open("wb") as handle:
            handle.truncate(2 << 20)
        (self.repo / "docs" / "draft.txt").write_text("earlier draft\n", encoding="utf-8")
        read_file = os.read
        now = 0.0

        def read(fd: int, count: int) -> bytes:
            nonlocal now
            if os.fstat(fd).st_size == (2 << 20):
                now = 10.0
            return read_file(fd, count)

        with patch.object(lease_changes, "time") as clock, patch.object(os, "read", read):
            clock.monotonic.side_effect = lambda: now
            candidates, fingerprints = lease_changes.snapshot_paths(self.repo)
        self.assertIn("a-large.bin", candidates)
        self.assertIn("docs/draft.txt", fingerprints)
        self.assertNotIn("a-large.bin", fingerprints)

    def test_finish_checks_outside_scope_before_a_slow_allowed_submodule(self):
        module = make_git_repo(self)
        git_commit(module, {"module.py": "a = 1\n"})
        subprocess.run(["git", "-C", str(self.repo), "-c", "protocol.file.allow=always", "submodule", "add",
                        "--quiet", str(module), "assets"], check=True, capture_output=True)
        git_commit(self.repo, {}, "Commit the assets submodule")
        with (self.repo / "assets" / "wide.bin").open("wb") as handle:
            handle.truncate(2 << 20)
        (self.repo / "docs" / "draft.txt").write_text("earlier draft\n", encoding="utf-8")
        read_file = os.read
        now = 0.0

        def read(fd: int, count: int) -> bytes:
            nonlocal now
            if os.fstat(fd).st_size == (2 << 20):
                now = 10.0
            return read_file(fd, count)

        args = build_parser().parse_args(["start", "--task", "t1", "--agent", "claude",
                                          "--scope", "src", "--scope", "assets"])
        stderr = io.StringIO()
        with patch.object(lease_changes, "time") as clock, patch.object(os, "read", read), \
                contextlib.chdir(self.repo), contextlib.redirect_stderr(stderr), \
                contextlib.redirect_stdout(io.StringIO()):
            clock.monotonic.side_effect = lambda: now
            self.assertEqual(lease_cli.run(args), 0, stderr.getvalue())

        (self.repo / "src" / "a.py").write_text("a = 2\n", encoding="utf-8")
        result = oah(self.repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "done")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_finish_preserves_clean_submodules_after_slow_git_discovery(self):
        module = make_git_repo(self)
        git_commit(module, {"module.py": "a = 1\n"})
        for number in range(3):
            subprocess.run(["git", "-C", str(self.repo), "-c", "protocol.file.allow=always", "submodule", "add",
                            "--quiet", str(module), f"docs/vendor-{number}"], check=True, capture_output=True)
        git_commit(self.repo, {}, "Commit the submodules")
        run_git = lease_changes.run_git
        now = 0.0

        def probe(cwd, *args, **options):
            nonlocal now
            result = run_git(cwd, *args, **options)
            if cwd.name.startswith("vendor-"):
                now += 3.0
            return result

        args = build_parser().parse_args(["start", "--task", "t1", "--agent", "claude", "--scope", "src"])
        stderr = io.StringIO()
        with patch.object(lease_changes, "time") as clock, patch.object(lease_changes, "run_git", probe), \
                contextlib.chdir(self.repo), contextlib.redirect_stderr(stderr), \
                contextlib.redirect_stdout(io.StringIO()):
            clock.monotonic.side_effect = lambda: now
            self.assertEqual(lease_cli.run(args), 0, stderr.getvalue())

        (self.repo / "src" / "a.py").write_text("a = 2\n", encoding="utf-8")
        result = oah(self.repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "done")
        self.assertEqual(result.returncode, 0, result.stderr)

    @unittest.skipUnless(os.name == "posix", "POSIX file permissions")
    def test_finish_refuses_deleting_a_preexisting_unreadable_file(self):
        locked = self.repo / "docs" / "locked.txt"
        locked.write_text("earlier work\n", encoding="utf-8")
        locked.chmod(0)
        try:
            locked.read_bytes()
        except PermissionError:
            pass
        else:
            self.skipTest("test runner may read files with no permissions")

        started = self.start()
        self.assertEqual(started.returncode, 0, started.stderr)
        locked.unlink()
        result = oah(self.repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "done")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertTrue(result.stderr.startswith("OAH_SCOPE_EXCEEDED"), result.stderr)
        self.assertIn("docs/locked.txt", result.stderr)

    def test_start_refuses_an_inventory_it_cannot_record_completely(self):
        folder = self.repo / "drafts"
        folder.mkdir()
        for number in range(lease_changes.MAX_BASELINE_PATHS + 1):
            (folder / f"{number:04}.txt").touch()

        refused = self.start()
        self.assertEqual(refused.returncode, 1, refused.stderr)
        self.assertTrue(refused.stderr.startswith("OAH_LEASE_BASELINE_LIMIT"), refused.stderr)
        status = oah(self.repo, "status", "--json")
        self.assertEqual(json.loads(status.stdout)["leases"], [])

    def test_finish_distinguishes_staged_submodule_from_later_worktree_changes(self):
        module = make_git_repo(self)
        git_commit(module, {"module.py": "a = 1\n"})
        subprocess.run(["git", "-C", str(self.repo), "-c", "protocol.file.allow=always", "submodule", "add",
                        "--quiet", str(module), "docs/vendor"], check=True, capture_output=True)
        args = ("finish", "--task", "t1", "--agent", "claude", "--summary", "done")

        started = self.start()
        self.assertEqual(started.returncode, 0, started.stderr)
        (self.repo / "src" / "a.py").write_text("a = 2\n", encoding="utf-8")
        result = oah(self.repo, *args)
        self.assertEqual(result.returncode, 0, result.stderr)

        started = self.start()
        self.assertEqual(started.returncode, 0, started.stderr)
        subprocess.run(["git", "-C", str(self.repo), "config", "diff.ignoreSubmodules", "all"], check=True)
        (self.repo / "docs" / "vendor" / "module.py").write_text("a = 2\n", encoding="utf-8")
        result = oah(self.repo, *args)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertTrue(result.stderr.startswith("OAH_SCOPE_EXCEEDED"), result.stderr)
        self.assertIn("docs/vendor", result.stderr)

        vendor = self.repo / "docs" / "vendor"
        subprocess.run(["git", "-C", str(vendor), "restore", "--", "module.py"], check=True)
        subprocess.run(["git", "-C", str(vendor), "config", "status.showUntrackedFiles", "no"], check=True)
        (vendor / "draft.txt").write_text("new work\n", encoding="utf-8")
        result = oah(self.repo, *args)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertTrue(result.stderr.startswith("OAH_SCOPE_EXCEEDED"), result.stderr)
        self.assertIn("docs/vendor", result.stderr)

    def test_finish_compares_an_empty_deinitialized_submodule(self):
        module = make_git_repo(self)
        git_commit(module, {"module.py": "a = 1\n"})
        subprocess.run(["git", "-C", str(self.repo), "-c", "protocol.file.allow=always", "submodule", "add",
                        "--quiet", str(module), "docs/vendor"], check=True, capture_output=True)
        subprocess.run(["git", "-C", str(self.repo), "submodule", "deinit", "--force", "--", "docs/vendor"],
                       check=True, capture_output=True)
        vendor = self.repo / "docs" / "vendor"
        self.assertEqual(list(vendor.iterdir()), [])
        args = ("finish", "--task", "t1", "--agent", "claude", "--summary", "done")

        started = self.start()
        self.assertEqual(started.returncode, 0, started.stderr)
        (self.repo / "src" / "a.py").write_text("a = 2\n", encoding="utf-8")
        result = oah(self.repo, *args)
        self.assertEqual(result.returncode, 0, result.stderr)

        started = self.start()
        self.assertEqual(started.returncode, 0, started.stderr)
        (vendor / "draft.txt").write_text("new work\n", encoding="utf-8")
        result = oah(self.repo, *args)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertTrue(result.stderr.startswith("OAH_SCOPE_EXCEEDED"), result.stderr)
        self.assertIn("docs/vendor", result.stderr)

    def test_finish_compares_older_changes_inside_an_initialized_submodule(self):
        module = make_git_repo(self)
        git_commit(module, {"module.py": "a = 1\n"})
        subprocess.run(["git", "-C", str(self.repo), "-c", "protocol.file.allow=always", "submodule", "add",
                        "--quiet", str(module), "docs/vendor"], check=True, capture_output=True)
        git_commit(self.repo, {}, "Commit the submodule")
        vendor = self.repo / "docs" / "vendor"
        (vendor / "module.py").write_text("a = 2\n", encoding="utf-8")
        draft = vendor / "draft.txt"
        draft.write_text("older draft\n", encoding="utf-8")
        args = ("finish", "--task", "t1", "--agent", "claude", "--summary", "done")

        started = self.start()
        self.assertEqual(started.returncode, 0, started.stderr)
        (self.repo / "src" / "a.py").write_text("a = 2\n", encoding="utf-8")
        result = oah(self.repo, *args)
        self.assertEqual(result.returncode, 0, result.stderr)

        started = self.start()
        self.assertEqual(started.returncode, 0, started.stderr)
        draft.write_text("later draft\n", encoding="utf-8")
        result = oah(self.repo, *args)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertTrue(result.stderr.startswith("OAH_SCOPE_EXCEEDED"), result.stderr)
        self.assertIn("docs/vendor", result.stderr)

    def test_finish_checks_committed_deinitialized_submodule_directories(self):
        leaf = make_git_repo(self)
        git_commit(leaf, {"module.py": "a = 1\n"})
        middle = make_git_repo(self)
        subprocess.run(["git", "-C", str(middle), "-c", "protocol.file.allow=always", "submodule", "add",
                        "--quiet", str(leaf), "child"], check=True, capture_output=True)
        git_commit(middle, {}, "Commit the nested submodule")

        for module, parent, name in ((leaf, ".", "docs/vendor"), (middle, "docs/vendor", "child")):
            with self.subTest(name=name):
                repo = make_git_repo(self)
                git_commit(repo, {"src/a.py": "a = 1\n", "docs/readme.md": "hi\n"})
                subprocess.run(["git", "-C", str(repo), "-c", "protocol.file.allow=always", "submodule", "add",
                                "--quiet", str(module), "docs/vendor"], check=True, capture_output=True)
                git_commit(repo, {}, "Commit the submodule")
                subprocess.run(["git", "-C", str(repo), "-c", "protocol.file.allow=always", "submodule", "update",
                                "--init", "--recursive"], check=True, capture_output=True)
                subprocess.run(["git", "-C", str(repo / parent), "submodule", "deinit", "--force", "--", name],
                               check=True, capture_output=True)
                folder = repo / parent / name
                self.assertEqual(list(folder.iterdir()), [])
                opts = ("--task", "t1", "--agent", "claude")
                start = (*opts, "--scope", "src")
                finish = (*opts, "--summary", "done")

                started = oah(repo, "start", *start)
                self.assertEqual(started.returncode, 0, started.stderr)
                (repo / "src" / "a.py").write_text("a = 2\n", encoding="utf-8")
                result = oah(repo, "finish", *finish)
                self.assertEqual(result.returncode, 0, result.stderr)

                started = oah(repo, "start", *start)
                self.assertEqual(started.returncode, 0, started.stderr)
                (folder / "draft.txt").write_text("new work\n", encoding="utf-8")
                result = oah(repo, "finish", *finish)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertTrue(result.stderr.startswith("OAH_SCOPE_EXCEEDED"), result.stderr)
                self.assertIn("docs/vendor", result.stderr)

    def test_finish_detects_changes_to_the_initially_dirty_paths_after_renew(self):
        doc = self.repo / "docs" / "readme.md"
        doc.write_text("earlier\n", encoding="utf-8")
        draft = self.repo / "docs" / "draft.md"
        draft.write_text("draft 1\n", encoding="utf-8")
        self.assertEqual(self.start().returncode, 0)
        subprocess.run(["git", "-C", str(self.repo), "add", "docs/readme.md"], check=True)
        draft.unlink()
        self.assertEqual(oah(self.repo, "renew", "--task", "t1", "--agent", "claude").returncode, 0)
        refused = oah(self.repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "done")
        self.assertEqual(refused.returncode, 1, refused.stderr)
        self.assertIn("OAH_SCOPE_EXCEEDED", refused.stderr)
        self.assertIn("docs/readme.md", refused.stderr)
        self.assertIn("docs/draft.md", refused.stderr)

    def test_finish_keeps_acquired_scope_when_directory_is_retargeted(self):
        self.assertEqual(self.start("t1", "claude", "src").returncode, 0)
        self.assertEqual(self.start("t2", "codex", "docs").returncode, 0)
        (self.repo / "src" / "a.py").unlink()
        (self.repo / "src").rmdir()
        directory_alias(self.repo / "docs", self.repo / "src")
        (self.repo / "docs" / "readme.md").write_text("another lease holds this\n", encoding="utf-8")

        refused = oah(self.repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "retargeted")
        self.assertEqual(refused.returncode, 1, refused.stderr)
        self.assertTrue(refused.stderr.startswith("OAH_SCOPE_EXCEEDED"), refused.stderr)
        self.assertIn("docs/readme.md", refused.stderr)
        renewed = oah(self.repo, "renew", "--task", "t1", "--agent", "claude")
        self.assertEqual(renewed.returncode, 0, renewed.stderr)
        conflict = oah(self.repo, "renew", "--task", "t1", "--agent", "claude", "--scope", "src")
        self.assertEqual(conflict.returncode, 1, conflict.stderr)
        self.assertTrue(conflict.stderr.startswith("OAH_LEASE_CONFLICT"), conflict.stderr)
        leases = json.loads(oah(self.repo, "status", "--json").stdout)["leases"]
        self.assertEqual([(lease["task"], lease["scope"]) for lease in leases],
                         [("t1", ["src"]), ("t2", ["docs"])])

        allowed = oah(self.repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "override",
                      "--allow-out-of-scope")
        self.assertEqual(allowed.returncode, 0, allowed.stderr)
        event = json.loads((self.repo / ".git" / "oah" / "events.jsonl").read_text(encoding="utf-8").splitlines()[-1])
        self.assertEqual(event["out_of_scope"], ["docs/readme.md"])
        self.assertTrue(event["allowed_out_of_scope"])

    @unittest.skipUnless(os.name == "posix", "POSIX Git symlink entries")
    def test_finish_compares_inward_outward_and_dangling_symlink_entries_literally(self):
        outside_file = make_tmp_dir(self) / "outside.py"
        outside_file.write_text("outside\n", encoding="utf-8")
        for target in ("../src/a.py", str(outside_file), "missing.py"):
            for scope in ("src", "docs", "repo"):
                with self.subTest(target=target, scope=scope):
                    repo = make_git_repo(self)
                    git_commit(repo, {"src/a.py": "a = 1\n", "docs/readme.md": "hi\n"})
                    started = oah(repo, "start", "--task", "t1", "--agent", "claude", "--scope", scope)
                    self.assertEqual(started.returncode, 0, started.stderr)
                    (repo / "docs" / "link").symlink_to(target)
                    args = ("finish", "--task", "t1", "--agent", "claude", "--summary", "symlink")
                    result = oah(repo, *args)
                    if scope == "src":
                        self.assertEqual(result.returncode, 1, result.stderr)
                        self.assertTrue(result.stderr.startswith("OAH_SCOPE_EXCEEDED"), result.stderr)
                        self.assertIn("docs/link", result.stderr)
                        result = oah(repo, *args, "--allow-out-of-scope")
                    self.assertEqual(result.returncode, 0, result.stderr)
                    event = json.loads((repo / ".git" / "oah" / "events.jsonl").read_text(
                        encoding="utf-8").splitlines()[-1])
                    self.assertEqual(event["out_of_scope"], ["docs/link"] if scope == "src" else [])
                    self.assertEqual(event["allowed_out_of_scope"], scope == "src")

    @unittest.skipUnless(os.name == "posix", "POSIX directory symlink entries")
    def test_finish_keeps_deleted_paths_in_scope_after_directory_becomes_symlink(self):
        for target in ("docs", str(make_tmp_dir(self)), "missing"):
            with self.subTest(target=target):
                repo = make_git_repo(self)
                git_commit(repo, {"src/a.py": "a = 1\n", "docs/readme.md": "hi\n"})
                started = oah(repo, "start", "--task", "t1", "--agent", "claude", "--scope", "src")
                self.assertEqual(started.returncode, 0, started.stderr)
                (repo / "src" / "a.py").unlink()
                (repo / "src").rmdir()
                (repo / "src").symlink_to(target, target_is_directory=True)
                result = oah(repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "replaced")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("changed=2", result.stdout)

    @unittest.skipUnless(os.name == "posix", "POSIX literal backslash filenames")
    def test_finish_refuses_literal_backslash_filename_outside_src(self):
        self.assertEqual(self.start().returncode, 0)
        (self.repo / "src\\a.py").write_text("root file\n", encoding="utf-8")
        args = ("finish", "--task", "t1", "--agent", "claude", "--summary", "literal filename")
        refused = oah(self.repo, *args)
        self.assertEqual(refused.returncode, 1, refused.stderr)
        self.assertTrue(refused.stderr.startswith("OAH_SCOPE_EXCEEDED"), refused.stderr)
        self.assertIn("src\\a.py", refused.stderr)
        allowed = oah(self.repo, *args, "--allow-out-of-scope")
        self.assertEqual(allowed.returncode, 0, allowed.stderr)
        event = json.loads((self.repo / ".git" / "oah" / "events.jsonl").read_text(encoding="utf-8").splitlines()[-1])
        self.assertEqual(event["out_of_scope"], ["src\\a.py"])

    def test_finish_counts_committed_changes(self):
        self.assertEqual(self.start("t1", "claude", "src").returncode, 0)
        git_commit(self.repo, {"docs/readme.md": "changed\n"})
        refused = oah(self.repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "done")
        self.assertEqual(refused.returncode, 1)
        self.assertIn("docs/readme.md", refused.stderr)

    def test_finish_cannot_close_replacement_created_during_scan(self):
        original = json.loads(self.start(extra=("--json",)).stdout)
        real_scan = lease_cli._changed_files
        replacement = {}

        def replace_during_scan(lease, info):
            changed = real_scan(lease, info)
            released = oah(self.repo, "release", "--task", "t1", "--agent", "claude", "--reason", "replaced")
            self.assertEqual(released.returncode, 0, released.stderr)
            started = self.start(extra=("--json",))
            self.assertEqual(started.returncode, 0, started.stderr)
            replacement.update(json.loads(started.stdout))
            self.assertNotEqual(replacement["id"], original["id"])
            return changed

        args = build_parser().parse_args(["finish", "--task", "t1", "--agent", "claude", "--summary", "old work"])
        stderr = io.StringIO()
        with patch("oah.lease_cli.pathlib.Path.cwd", return_value=self.repo), \
                patch("oah.lease_cli._changed_files", side_effect=replace_during_scan), \
                contextlib.redirect_stderr(stderr), contextlib.redirect_stdout(io.StringIO()):
            result = lease_cli.run(args)
        self.assertEqual(result, 1, stderr.getvalue())
        self.assertIn("OAH_LEASE_CHANGED", stderr.getvalue())
        remaining = json.loads(oah(self.repo, "status", "--json").stdout)["leases"]
        self.assertEqual([lease["id"] for lease in remaining], [replacement["id"]])

    def test_alias_scopes_cannot_acquire_the_same_file_twice(self):
        directory_alias(self.repo / "src", self.repo / "link")
        self.assertEqual(self.start("t1", "claude", "src/a.py").returncode, 0)
        for scope in ("link/a.py", str(self.repo / "link" / "a.py")):
            with self.subTest(scope=scope):
                result = self.start("t2", "codex", scope)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertIn("OAH_LEASE_CONFLICT", result.stderr)

    def test_start_records_alias_in_json_and_status(self):
        directory_alias(self.repo / "src", self.repo / "link")
        started = self.start("t1", "claude", "link/a.py", extra=("--json",))
        self.assertEqual(started.returncode, 0, started.stderr)
        self.assertEqual(json.loads(started.stdout)["scope"], ["src/a.py", "link/a.py"])
        status = oah(self.repo, "status")
        self.assertEqual(status.returncode, 0, status.stderr)
        self.assertIn("scope=src/a.py,link/a.py", status.stdout)
        status = oah(self.repo, "status", "--json")
        self.assertEqual(json.loads(status.stdout)["leases"][0]["scope"], ["src/a.py", "link/a.py"])

    def test_finish_refuses_unrelated_changes_with_repo_alias(self):
        for absolute in (False, True):
            with self.subTest(absolute=absolute):
                repo = make_git_repo(self)
                (repo / "src").mkdir()
                directory_alias(repo / "src", repo / "repo")
                git_commit(repo, {"src/a.py": "a = 1\n", "docs/readme.md": "hi\n"})
                scope = str(repo / "repo") if absolute else "./repo"
                started = oah(repo, "start", "--task", "t1", "--agent", "claude", "--scope", scope, "--json")
                self.assertEqual(started.returncode, 0, started.stderr)
                (repo / "docs" / "other.md").write_text("unrelated\n", encoding="utf-8")
                refused = oah(repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "done")
                self.assertEqual(refused.returncode, 1, refused.stderr)
                self.assertTrue(refused.stderr.startswith("OAH_SCOPE_EXCEEDED"), refused.stderr)
                self.assertIn("docs/other.md", refused.stderr)
                self.assertEqual(json.loads(started.stdout)["scope"], ["src"])

    def test_start_refuses_canonical_repo_path_with_hint(self):
        (self.repo / "repo" / "src").mkdir(parents=True)
        directory_alias(self.repo / "repo", self.repo / "link")
        for scope in ("./repo", "repo/", str(self.repo / "repo"), "link"):
            with self.subTest(scope=scope):
                refused = self.start("t1", "claude", scope)
                self.assertEqual(refused.returncode, 1, refused.stderr)
                self.assertTrue(refused.stderr.startswith("OAH_SCOPE_INVALID"), refused.stderr)
                self.assertIn("repo/src", refused.stderr)
                self.assertIn("use 'repo' for the whole repository", refused.stderr)

    def test_renew_records_alias_created_after_start(self):
        self.assertEqual(self.start("t1", "claude", "src/a.py").returncode, 0)
        directory_alias(self.repo / "src", self.repo / "link")
        renewed = oah(self.repo, "renew", "--task", "t1", "--agent", "claude", "--scope", "src/a.py",
                      "--scope", "link/a.py")
        self.assertEqual(renewed.returncode, 0, renewed.stderr)
        self.assertIn("scope=src/a.py,link/a.py", renewed.stdout)
        status = oah(self.repo, "status", "--json")
        self.assertEqual(json.loads(status.stdout)["leases"][0]["scope"], ["src/a.py", "link/a.py"])

    @unittest.skipUnless(os.name == "nt", "native Windows Git junction replacement")
    def test_finish_refuses_tracked_directory_replaced_by_junction(self):
        started = self.start("t1", "claude", "src")
        self.assertEqual(started.returncode, 0, started.stderr)
        (self.repo / "docs" / "readme.md").unlink()
        (self.repo / "docs").rmdir()
        directory_alias(self.repo / "src", self.repo / "docs")
        refused = oah(self.repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "replaced")
        self.assertEqual(refused.returncode, 1, refused.stderr)
        self.assertTrue(refused.stderr.startswith("OAH_SCOPE_EXCEEDED"), refused.stderr)
        self.assertIn("docs/readme.md", refused.stderr)
        self.assertIn("docs/a.py", refused.stderr)

    @unittest.skipUnless(os.name == "nt", "native Windows Git junction descendants")
    def test_finish_accepts_tracked_junction_alias_declared_at_start(self):
        directory_alias(self.repo / "src", self.repo / "link")
        git_commit(self.repo, {"src/a.py": "a = 1\n"})
        tracked = subprocess.run(["git", "-C", str(self.repo), "ls-files", "-z"], check=True,
                                 capture_output=True).stdout.split(b"\0")
        self.assertIn(b"link/a.py", tracked)
        self.assertIn(b"src/a.py", tracked)
        started = self.start("t1", "claude", "link/a.py", extra=("--json",))
        self.assertEqual(started.returncode, 0, started.stderr)
        self.assertEqual(json.loads(started.stdout)["scope"], ["src/a.py", "link/a.py"])
        (self.repo / "link" / "a.py").write_text("a = 2\n", encoding="utf-8")
        args = ("finish", "--task", "t1", "--agent", "claude", "--summary", "junction")
        finished = oah(self.repo, *args)
        self.assertEqual(finished.returncode, 0, finished.stderr)

    @unittest.skipUnless(os.name == "nt", "native Windows Git junction descendants")
    def test_finish_refuses_undeclared_junction_alias_until_renewal(self):
        directory_alias(self.repo / "src", self.repo / "link")
        git_commit(self.repo, {"src/a.py": "a = 1\n"})
        tracked = subprocess.run(["git", "-C", str(self.repo), "ls-files", "-z"], check=True,
                                 capture_output=True).stdout.split(b"\0")
        self.assertIn(b"link/a.py", tracked)
        started = self.start("t1", "claude", "src/a.py", extra=("--json",))
        self.assertEqual(started.returncode, 0, started.stderr)
        self.assertEqual(json.loads(started.stdout)["scope"], ["src/a.py"])
        (self.repo / "link" / "a.py").write_text("a = 2\n", encoding="utf-8")
        args = ("finish", "--task", "t1", "--agent", "claude", "--summary", "junction")
        refused = oah(self.repo, *args)
        self.assertEqual(refused.returncode, 1, refused.stderr)
        self.assertTrue(refused.stderr.startswith("OAH_SCOPE_EXCEEDED"), refused.stderr)
        self.assertIn("link/a.py", refused.stderr)
        renewed = oah(self.repo, "renew", "--task", "t1", "--agent", "claude", "--scope", "src/a.py",
                      "--scope", "link/a.py")
        self.assertEqual(renewed.returncode, 0, renewed.stderr)
        status = oah(self.repo, "status", "--json")
        self.assertEqual(json.loads(status.stdout)["leases"][0]["scope"], ["src/a.py", "link/a.py"])
        finished = oah(self.repo, *args)
        self.assertEqual(finished.returncode, 0, finished.stderr)

    @unittest.skipUnless(os.name == "nt", "native Windows Git junction double deletion")
    def test_finish_refuses_both_deletions_after_other_leases_directory_becomes_junction(self):
        repo = make_git_repo(self)
        git_commit(repo, {"src/readme.md": "source\n", "docs/readme.md": "docs\n"})
        for task, agent, scope in (("t1", "claude", "src"), ("t2", "codex", "docs")):
            started = oah(repo, "start", "--task", task, "--agent", agent, "--scope", scope)
            self.assertEqual(started.returncode, 0, started.stderr)
        for name in ("src", "docs"):
            (repo / name / "readme.md").unlink()
        (repo / "docs").rmdir()
        directory_alias(repo / "src", repo / "docs")
        changed = subprocess.run(["git", "-C", str(repo), "diff", "--name-only", "-z"], check=True,
                                 capture_output=True).stdout.split(b"\0")
        self.assertEqual(set(filter(None, changed)), {b"src/readme.md", b"docs/readme.md"})
        refused = oah(repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "deleted")
        self.assertEqual(refused.returncode, 1, refused.stderr)
        self.assertTrue(refused.stderr.startswith("OAH_SCOPE_EXCEEDED"), refused.stderr)
        self.assertIn("docs/readme.md", refused.stderr)
        status = oah(repo, "status", "--json")
        self.assertEqual([(lease["task"], lease["scope"]) for lease in json.loads(status.stdout)["leases"]],
                         [("t1", ["src"]), ("t2", ["docs"])])

    @unittest.skipUnless(os.name == "nt", "native Windows path aliases")
    def test_windows_alias_scope_is_refused(self):
        self.assertEqual(self.start("t1", "claude", "src/a.py").returncode, 0)
        for scope in ("src/a.py.", "src/a.py ", "src./a.py"):
            with self.subTest(scope=scope):
                result = self.start("t2", "codex", scope)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertIn("OAH_SCOPE_INVALID", result.stderr)

    def test_finish_counts_both_sides_of_rename_into_scope(self):
        self.assertEqual(self.start("t1", "claude", "docs").returncode, 0)
        subprocess.run(["git", "-C", str(self.repo), "mv", "src/a.py", "docs/a.py"], check=True)
        result = oah(self.repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "renamed")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("src/a.py", result.stderr)

    def test_finish_counts_staged_change_restored_in_worktree(self):
        self.assertEqual(self.start().returncode, 0)
        target = self.repo / "docs" / "readme.md"
        target.write_text("staged violation\n", encoding="utf-8")
        subprocess.run(["git", "-C", str(self.repo), "add", "docs/readme.md"], check=True)
        target.write_text("hi\n", encoding="utf-8")
        result = oah(self.repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "done")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("docs/readme.md", result.stderr)

    def test_finish_counts_committed_change_restored_in_worktree(self):
        self.assertEqual(self.start().returncode, 0)
        git_commit(self.repo, {"docs/readme.md": "committed violation\n"})
        (self.repo / "docs" / "readme.md").write_text("hi\n", encoding="utf-8")
        result = oah(self.repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "done")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("docs/readme.md", result.stderr)

    def test_unborn_start_counts_committed_paths_restored_and_removed_from_index(self):
        repo = make_git_repo(self)
        started = oah(repo, "start", "--task", "t1", "--agent", "claude", "--scope", "src")
        self.assertEqual(started.returncode, 0, started.stderr)
        git_commit(repo, {"docs/a.md": "first commit\n"})
        subprocess.run(["git", "-C", str(repo), "rm", "docs/a.md"], check=True, capture_output=True)
        result = oah(repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "done")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("docs/a.md", result.stderr)

    def test_finish_with_staged_changes_on_still_unborn_branch(self):
        repo = make_git_repo(self)
        started = oah(repo, "start", "--task", "t1", "--agent", "claude", "--scope", "src")
        self.assertEqual(started.returncode, 0, started.stderr)
        (repo / "src").mkdir()
        (repo / "src" / "a.py").write_text("a = 1\n", encoding="utf-8")
        subprocess.run(["git", "-C", str(repo), "add", "src/a.py"], check=True)
        result = oah(repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "done")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_finish_refuses_missing_recorded_worktree(self):
        other = self.repo.parent / "other"
        subprocess.run(["git", "-C", str(self.repo), "worktree", "add", "-q", "-b", "side", str(other)], check=True)
        started = oah(other, "start", "--task", "t1", "--agent", "claude", "--scope", "src")
        self.assertEqual(started.returncode, 0, started.stderr)
        git_commit(other, {"docs/readme.md": "out of scope\n"})
        subprocess.run(["git", "-C", str(self.repo), "worktree", "remove", str(other)], check=True)
        result = oah(self.repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "done")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("OAH_LEASE_WORKTREE_INVALID", result.stderr)
        self.assertIn(str(other), result.stderr)
        self.assertEqual(len(json.loads(oah(self.repo, "status", "--json").stdout)["leases"]), 1)

    def test_finish_refuses_recorded_path_replaced_by_another_repository(self):
        other = self.repo.parent / "other"
        subprocess.run(["git", "-C", str(self.repo), "worktree", "add", "-q", "-b", "side", str(other)], check=True)
        started = oah(other, "start", "--task", "t1", "--agent", "claude", "--scope", "src")
        self.assertEqual(started.returncode, 0, started.stderr)
        git_commit(other, {"docs/readme.md": "out of scope\n"})
        subprocess.run(["git", "-C", str(self.repo), "worktree", "remove", str(other)], check=True)
        replacement = make_git_repo(self)
        git_commit(replacement, {"src/a.py": "a = 1\n", "docs/readme.md": "hi\n"})
        replacement.rename(other)
        result = oah(self.repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "done")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("OAH_LEASE_WORKTREE_INVALID", result.stderr)

    def test_finish_refuses_removed_worktree_aliased_to_clean_checkout(self):
        other = self.repo.parent / "other"
        subprocess.run(["git", "-C", str(self.repo), "worktree", "add", "-q", "-b", "side", str(other)], check=True)
        started = oah(other, "start", "--task", "t1", "--agent", "claude", "--scope", "src")
        self.assertEqual(started.returncode, 0, started.stderr)
        git_commit(other, {"docs/readme.md": "out of scope\n"})
        subprocess.run(["git", "-C", str(self.repo), "worktree", "remove", str(other)], check=True)
        directory_alias(self.repo, other)
        result = oah(self.repo, "finish", "--task", "t1", "--agent", "claude", "--summary", "done")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("OAH_LEASE_WORKTREE_INVALID", result.stderr)

    def test_naive_timestamp_exits_69(self):
        self.assertEqual(self.start().returncode, 0)
        path = self.repo / ".git" / "oah" / "leases.json"
        data = json.loads(path.read_text(encoding="utf-8"))
        data["leases"][0]["expires_at"] = "2026-10-23T10:00:00"
        path.write_text(json.dumps(data), encoding="utf-8")
        result = oah(self.repo, "status")
        self.assertEqual(result.returncode, 69, result.stderr)
        self.assertTrue(result.stderr.startswith("OAH_STATE_CORRUPT"), result.stderr)

    def test_storage_failure_exits_69_and_names_path(self):
        # A real, portable storage error: the override's parent is a regular file.
        blocker = self.repo.parent / "not-a-folder"
        blocker.write_text("blocked", encoding="utf-8")
        state = blocker / "state"
        result = oah(self.repo, "start", "--task", "t1", "--agent", "claude", "--scope", "src",
                     env_extra={"OAH_STATE_DIR": str(state)})
        self.assertEqual(result.returncode, 69, result.stderr)
        self.assertTrue(result.stderr.startswith("OAH_STATE_IO"), result.stderr)
        self.assertIn(str(state), result.stderr)
        self.assertNotIn("Traceback", result.stderr)

    def test_injected_storage_failures_exit_69(self):
        state = self.repo.parent / "state"
        state.mkdir()
        real_open = open
        real_replace = os.replace
        real_read = pathlib.Path.read_bytes
        commands = {
            "read": ["status"],
            "read_journal": ["status"],
            "replace": ["start", "--task", "t1", "--agent", "claude", "--scope", "src"],
            "append": ["log", "--task", "t1", "--agent", "claude", "--message", "note"],
        }
        for boundary, command in commands.items():
            with self.subTest(boundary=boundary):
                target = state / ("leases.json" if boundary == "read" else
                                  "events.jsonl" if boundary == "append" else "transaction.json")
                error = PermissionError(errno.EACCES, "denied", str(target)) if boundary != "append" else \
                    OSError(errno.ENOSPC, "disk full", str(target))

                def replace(src, dst):
                    if boundary == "replace" and pathlib.Path(dst) == target:
                        raise error
                    return real_replace(src, dst)

                def read(path):
                    if boundary in ("read", "read_journal") and path == target:
                        raise error
                    return real_read(path)

                def open_file(path, mode="r", *args, **kwargs):
                    if boundary == "append" and pathlib.Path(path) == target and "a" in mode:
                        raise error
                    return real_open(path, mode, *args, **kwargs)

                args = build_parser().parse_args(command)
                stderr = io.StringIO()
                with patch("oah.lease_cli.pathlib.Path.cwd", return_value=self.repo), \
                        patch.dict(os.environ, {"OAH_STATE_DIR": str(state)}), \
                        patch("oah.atomic.RETRY_SECONDS", 0), \
                        patch("oah.atomic.os.replace", side_effect=replace), \
                        patch("pathlib.Path.read_bytes", autospec=True, side_effect=read), \
                        patch("builtins.open", side_effect=open_file), \
                        contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(stderr):
                    result = lease_cli.run(args)
                self.assertEqual(result, 69, stderr.getvalue())
                self.assertTrue(stderr.getvalue().startswith(f"OAH_STATE_IO: cannot access {target}:"),
                                stderr.getvalue())

    def test_renew_release_and_log(self):
        self.assertEqual(self.start("t1", "claude", "src").returncode, 0)
        renewed = oah(self.repo, "renew", "--task", "t1", "--agent", "claude", "--ttl-hours", "1", "--scope", "src",
                      "--scope", "docs")
        self.assertEqual(renewed.returncode, 0, renewed.stderr)
        self.assertEqual(oah(self.repo, "log", "--task", "t1", "--agent", "claude", "--message", "halfway").returncode, 0)
        not_yours = oah(self.repo, "release", "--task", "t1", "--agent", "codex", "--reason", "stuck")
        self.assertEqual(not_yours.returncode, 1)
        self.assertTrue(not_yours.stderr.startswith("OAH_LEASE_NOT_YOURS"))
        forced = oah(self.repo, "release", "--task", "t1", "--agent", "codex", "--reason", "stuck", "--force")
        self.assertEqual(forced.returncode, 0, forced.stderr)
        events = (self.repo / ".git" / "oah" / "events.jsonl").read_text(encoding="utf-8").splitlines()
        self.assertEqual([json.loads(line)["event"] for line in events],
                         ["lease_started", "lease_renewed", "note", "lease_released"])

    def test_scope_is_normalized(self):
        started = self.start("t1", "claude", "src\\a.py", str(self.repo / "docs"), extra=("--json",))
        self.assertEqual(started.returncode, 0, started.stderr)
        self.assertEqual(json.loads(started.stdout)["scope"], ["src/a.py", "docs"])
        refused = self.start("t2", "claude", "../outside")
        self.assertEqual(refused.returncode, 1)
        self.assertTrue(refused.stderr.startswith("OAH_SCOPE_INVALID"))

    def test_json_output(self):
        started = self.start("t1", "claude", "src", extra=("--json",))
        lease = json.loads(started.stdout)
        self.assertEqual((lease["task"], lease["agent"], lease["scope"]), ("t1", "claude", ["src"]))
        status = json.loads(oah(self.repo, "status", "--json").stdout)
        self.assertEqual(status["leases"][0]["stale"], False)

    def test_not_a_repo_exits_69(self):
        plain = make_tmp_dir(self)
        result = oah(plain, "status", env_extra={"GIT_CEILING_DIRECTORIES": str(plain.parent)})
        self.assertEqual(result.returncode, 69)
        self.assertTrue(result.stderr.startswith("OAH_NOT_A_REPO"), result.stderr)

    def test_corrupt_state_exits_69(self):
        state = self.repo / ".git" / "oah"
        state.mkdir()
        (state / "leases.json").write_text("{broken", encoding="utf-8")
        result = oah(self.repo, "status")
        self.assertEqual(result.returncode, 69)
        self.assertTrue(result.stderr.startswith("OAH_STATE_CORRUPT"), result.stderr)
        self.assertEqual((state / "leases.json").read_text(encoding="utf-8"), "{broken")


class FinishStartsToolUpdatesTest(ToolUpdateTestCase):
    """AC3: a finish that leaves nothing in flight starts the detached tool-update pass, and changes nothing else."""

    def setUp(self):
        from oah.toolupdate import records
        from oah.toolupdate import run as passes

        super().setUp()
        self.records, self.passes = records, passes
        self.repo = make_git_repo(self)
        git_commit(self.repo, {"src/a.py": "a = 1\n", "docs/readme.md": "hi\n",
                               ".oah/config.toml": "[updates]\nafter_finish = true\n"})
        self.enterContext(patch.object(records, "home", return_value=self.home))
        self.popen = self.enterContext(patch.object(passes, "_popen"))
        self.enterContext(patch.dict(os.environ))
        for name in ("OAH_WORKER", "OAH_STATE_DIR"):
            os.environ.pop(name, None)
        self.state = self.repo / ".git" / "oah"

    def oah(self, *args: str, cwd: pathlib.Path | None = None) -> tuple[int, str, str]:
        from oah.cli import main

        out, err = io.StringIO(), io.StringIO()
        with contextlib.chdir(cwd or self.repo), contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = main(list(args))
        return code, out.getvalue(), err.getvalue()

    def start(self, task="t1", agent="claude", scope="src"):
        code, _out, err = self.oah("start", "--task", task, "--agent", agent, "--scope", scope)
        self.assertEqual(code, 0, err)

    def finish(self, task="t1", agent="claude"):
        return self.oah("finish", "--task", task, "--agent", agent, "--summary", "done")

    def test_all_clear_starts_one_detached_pass_after_the_existing_lines(self):
        self.start()
        code, out, err = self.finish()
        self.assertEqual(code, 0, err)
        lines = out.splitlines()
        self.assertEqual(len(lines), 2, out)
        self.assertTrue(lines[0].startswith("OAH_LEASE_FINISHED task=t1 agent=claude changed=0 gates="), lines)
        self.assertEqual(lines[1], self.passes.STARTED)
        options = self.passes.detach_options(os.name)
        self.popen.assert_called_once_with(
            [sys.executable, "-m", "oah", "update", "--after-finish", "--repo", str(self.repo)],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, cwd=str(self.repo),
            env=dict(os.environ, OAH_STATE_DIR=str(self.state.resolve())), close_fds=True, **options)

    def test_relative_state_from_a_subdirectory_is_preserved_for_the_child_readiness_check(self):
        from oah.cli import main
        from tests.test_toolupdate import write_lease

        subdir = self.repo / "subdir"
        subdir.mkdir()
        os.environ["OAH_STATE_DIR"] = "../../lease-store"
        store = self.repo.parent / "lease-store"
        code, _out, err = self.oah("start", "--task", "t1", "--agent", "claude", "--scope", "src", cwd=subdir)
        self.assertEqual(code, 0, err)
        child_output = io.StringIO()

        def child_starts(argv, **options):
            # The lease arrives after the parent's readiness check, before the child checks again.
            write_lease(store, expires=self.records.stamp(self.records.utc_now() + dt.timedelta(hours=1)))
            child_env = options.get("env", dict(os.environ))
            with patch.dict(os.environ, child_env, clear=True), contextlib.chdir(options["cwd"]), \
                    contextlib.redirect_stdout(child_output), \
                    patch.object(self.passes, "Cli", side_effect=AssertionError("an update step started")):
                self.assertEqual(main(argv[3:]), 0)

        self.popen.side_effect = child_starts
        code, out, err = self.oah("finish", "--task", "t1", "--agent", "claude", "--summary", "done", cwd=subdir)
        self.assertEqual(code, 0, err)
        self.assertIn(self.passes.STARTED, out)
        self.assertIn("OAH_UPDATE_DEFERRED: task other holds a lease", child_output.getvalue())
        self.assertFalse(self.records.state_path().exists())
        self.assertEqual(os.environ["OAH_STATE_DIR"], "../../lease-store")

    def test_switch_off_keeps_finish_exactly_as_it_was(self):
        git_commit(self.repo, {".oah/config.toml": "[updates]\nafter_finish = false\n"})
        self.start()
        code, out, err = self.finish()
        self.assertEqual(code, 0, err)
        self.assertEqual(len(out.splitlines()), 1, out)
        self.popen.assert_not_called()
        self.assertFalse((self.home / ".oah").exists())

    def test_another_active_lease_starts_nothing(self):
        self.start()
        self.start("t2", "codex", "docs")
        code, out, err = self.finish()
        self.assertEqual(code, 0, err)
        self.popen.assert_not_called()
        self.assertNotIn("OAH_UPDATE", out)

    def test_a_run_in_flight_or_unreadable_starts_nothing(self):
        for case, text in (("running", '{"status": "running"}'), ("queued", '{"status": "queued"}'),
                           ("unreadable", "{torn")):
            with self.subTest(case=case):
                run = self.state / "runs" / "t9" / "r20261103T000000Z-0a1b2c3d"
                shutil.rmtree(self.state / "runs", ignore_errors=True)
                run.mkdir(parents=True)
                (run / "result.json").write_text(text, encoding="utf-8")
                self.start()
                code, out, err = self.finish()
                self.assertEqual(code, 0, err)
                self.popen.assert_not_called()

    def test_not_due_starts_nothing(self):
        updates = self.home / ".oah" / "updates"
        updates.mkdir(parents=True)
        now = self.records.stamp(self.records.utc_now())
        (updates / "state.json").write_text(json.dumps({
            "version": 1, "last_started": now, "trigger": "manual", "last_finished": now, "outcome": "complete",
            "components": {name: self.records.component("current", "1", "1", "", now)
                           for name in self.records.COMPONENTS}, "models_refresh": []}), encoding="utf-8")
        self.start()
        code, _out, err = self.finish()
        self.assertEqual(code, 0, err)
        self.popen.assert_not_called()

    def test_failed_start_prints_one_line_and_finish_still_exits_0(self):
        self.popen.side_effect = OSError("cannot start")
        self.start()
        code, out, err = self.finish()
        self.assertEqual(code, 0, err)
        lines = out.splitlines()
        self.assertEqual(len(lines), 2, out)
        self.assertTrue(lines[1].startswith("OAH_UPDATE_SKIPPED: the background update pass could not start"))

    def test_worker_finish_is_refused_and_starts_nothing(self):
        self.start()
        os.environ["OAH_WORKER"] = "1"
        code, _out, err = self.finish()
        self.assertEqual(code, 1)
        self.assertTrue(err.startswith("OAH_WORKER_LEASE_REFUSED"), err)
        self.popen.assert_not_called()


class TemporaryDirectoryTest(unittest.TestCase):
    def test_make_tmp_dir_returns_canonical_path(self):
        root = make_tmp_dir(self)
        actual = root / "actual"
        actual.mkdir()
        directory_alias(actual, root / "alias")
        folder = actual / "temp"
        folder.mkdir()
        with patch("tests.helpers.tempfile.mkdtemp", return_value=str(root / "alias" / "temp")):
            self.assertEqual(make_tmp_dir(self), folder.resolve())

    @unittest.skipUnless(os.name == "nt", "Windows 8.3 short paths")
    def test_make_tmp_dir_expands_windows_short_path(self):
        import ctypes
        from ctypes import wintypes

        folder = make_tmp_dir(self)
        short_path = ctypes.windll.kernel32.GetShortPathNameW
        short_path.argtypes = (wintypes.LPCWSTR, wintypes.LPWSTR, wintypes.DWORD)
        short_path.restype = wintypes.DWORD
        size = short_path(str(folder), None, 0)
        self.assertGreater(size, 0)
        buffer = ctypes.create_unicode_buffer(size)
        self.assertGreater(short_path(str(folder), buffer, size), 0)
        if buffer.value == str(folder.resolve()):
            self.skipTest("8.3 short names are not enabled on this volume")
        with patch("tests.helpers.tempfile.mkdtemp", return_value=buffer.value):
            self.assertEqual(make_tmp_dir(self), folder.resolve())


if __name__ == "__main__":
    unittest.main()
