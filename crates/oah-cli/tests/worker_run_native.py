from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import time
import unittest
import venv
from functools import cached_property
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / "src"))

from tests import test_launcher_orca as fixture
from tests.helpers import make_tmp_dir

PRODUCT = ROOT / "target/debug/oah"
RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
CAPTURE = r'''
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "--version")) {
        puts("codex 0.166.0");
        return 0;
    }
    const char *path = getenv("FAKE_RECORD");
    int fd = open(path, O_WRONLY | O_CREAT | O_EXCL, 0600);
    if (fd < 0) return 20;
    FILE *out = fdopen(fd, "wb");
    for (int i = 0; i < argc; ++i) fwrite(argv[i], 1, strlen(argv[i]) + 1, out);
    for (const char **key = (const char *[]){"OAH_WORKER", "OAH_TASK", "OAH_RUN_ID", NULL}; *key; ++key) {
        const char *value = getenv(*key);
        if (!value) return 21;
        fwrite(value, 1, strlen(value) + 1, out);
    }
    fclose(out);
    out = fopen(getenv("CAPTURE_STDIN"), "wb");
    char data[4096];
    size_t count;
    while ((count = fread(data, 1, sizeof data, stdin))) fwrite(data, 1, count, out);
    fclose(out);
    for (int i = 1; i + 1 < argc; ++i) {
        if (!strcmp(argv[i], "-o")) {
            out = fopen(argv[i + 1], "w");
            if (!out) return 22;
            fputs("fixture last message\n", out);
            fclose(out);
        }
    }
    fprintf(stderr, "model: %s\nreasoning effort: high\n",
            getenv("WRONG_MODEL") ? "other-fixture-model" : "gpt-test-a");
    puts("fixture stdout");
    fflush(stdout);
    if (getenv("SLOW_CHILD")) {
        signal(SIGTERM, SIG_IGN);
        pid_t child = fork();
        if (child < 0) return 23;
        if (child == 0) for (;;) pause();
        out = fopen(getenv("SLOW_CHILD"), "w");
        fprintf(out, "%d\n", child);
        fclose(out);
        for (;;) pause();
    }
    return 0;
}
'''


@unittest.skipUnless(sys.platform == "darwin", "macOS native worker slice")
class NativeWorker(unittest.TestCase):
    @cached_property
    def tmp(self) -> Path:
        return make_tmp_dir(self)

    @property
    def program(self) -> Path:
        return self.tmp / "capture worker 한국어"

    @property
    def native_path(self) -> Path:
        return self.tmp / "worker-path"

    def setUp(self):
        source = self.tmp / "capture.c"
        source.write_text(CAPTURE, encoding="utf-8")
        subprocess.run(["/usr/bin/cc", "-Wall", "-Werror", source, "-o", self.program], check=True, timeout=30)
        path = self.native_path
        path.mkdir()
        git = shutil.which("git")
        assert git is not None
        (path / "git").symlink_to(git)

    def queue(self, seconds: float = 12, *, project=None, review_settings=""):
        if project is None:
            with patch.object(fixture, "FAKE_CODEX", [str(self.program)]):
                project = fixture.OrcaProject(self, "\n[models]\nfetch_scores = false\n" + review_settings)
            project.env = {key: value for key, value in project.env.items() if key in {
                "HOME", "USERPROFILE", "PATH", "CODEX_HOME", "FAKE_RECORD", "FAKE_ORCA_STATE",
            }}
        previous = set(project.runs())
        prompt = self.tmp / "round.md"
        prompt.write_bytes(f"fixture 한국어\r\nbackticks ```\r\nlast line {len(previous)}".encode())
        project.orca_state.mkdir(exist_ok=True)
        (project.orca_state / "controls.json").write_text('{"FAKE_ORCA_HOLD": "1"}\n')
        queued_cli = subprocess.run([
            sys.executable, "-B", "-m", "oah", "call", "codex", "--stage", "review", "--task", "t1", "--tier", "high",
            "--worktree", str(project.repo), "--timeout-seconds", str(seconds),
            "--prompt-file", str(prompt), "--launcher", "orca", "--background", "--no-rerank",
        ], cwd=project.repo, env=dict(project.env, PYTHONPATH=str(ROOT / "src")), capture_output=True, timeout=15)
        self.assertEqual(queued_cli.returncode, 0, queued_cli.stderr)
        self.assertIn(b"OAH_RUN_STARTED", queued_cli.stdout)
        run, = set(project.runs()) - previous
        from oah.runs import Run
        queued = Run(run.name, "t1", run)
        authority = queued.read()["launcher"].get("worker_authorization")
        self.assertIsNotNone(authority, f"no authorization for actual queue output: {queued.read()}")
        self.assertEqual(authority["version"], 1)
        env = {key: value for key, value in project.env.items()
               if not key.startswith(("PYTHON", "OPEN_AGENT_HARNESS_PYTHON", "GIT_"))}
        env.update(PATH=str(self.native_path), CAPTURE_STDIN=str(run / "captured"), OAH_WORKER="0",
                   OAH_RUN_ID="wrong", OAH_TASK="wrong")
        self.assertIsNone(shutil.which("python", path=env["PATH"]))
        self.assertIsNone(shutil.which("python3", path=env["PATH"]))
        return project, queued, env

    def worker(self, project, run, env, stage="review"):
        return subprocess.run([PRODUCT, "worker-run", run.id, "--stage", stage], cwd=project.repo,
                              env=env, capture_output=True, timeout=15)

    def test_exact_capture_and_exclusive_claim(self):
        project, run, env = self.queue()
        fixture.Store(project.state).renew(task="adhoc", agent="codex", ttl_hours=1)
        queued_bytes = run.result_path.read_bytes()
        wrong = self.worker(project, run, env, stage="initial")
        self.assertTrue(wrong.stderr.startswith(b"OAH_RUN_LAUNCH_INVALID"), wrong)
        self.assertEqual(run.result_path.read_bytes(), queued_bytes)
        self.assertFalse(run.file_path("worker.claim").exists() or project.record.exists())
        argv = [PRODUCT, "worker-run", run.id, "--stage", "review"]
        with (subprocess.Popen(argv, cwd=project.repo, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as one,
              subprocess.Popen(argv, cwd=project.repo, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as two):
            results = [(child.communicate(timeout=15), child.returncode) for child in (one, two)]
        self.assertEqual(sorted(code for _, code in results), [0, 1], results)
        loser = next(streams[1] for streams, code in results if code)
        self.assertTrue(loser.startswith((b"OAH_RUN_NOT_QUEUED", b"OAH_REVIEW_SERIES_BUSY")), loser)
        result = run.read()
        self.assertEqual((result["status"], result["exit_code"], result["timed_out"], result["header_check"]),
                         ("finished", 0, False, "match"))
        self.assertEqual(run.stdout_path.read_bytes(), b"fixture stdout\n")
        self.assertEqual(run.file_path("last-message.md").read_bytes(), b"fixture last message\n")
        self.assertEqual(Path(env["CAPTURE_STDIN"]).read_bytes(), run.prompt_path.read_bytes())
        args = [self.program, "exec", "-C", project.repo, "-s", "read-only", "-m", result["resolved_model"],
                "-c", 'model_reasoning_effort="high"', "-o", run.file_path("last-message.md"), "-", "1", "t1", run.id]
        self.assertEqual(project.record.read_bytes(), b"".join(os.fsencode(arg) + b"\0" for arg in args))
        history = (project.state / "reviews/t1/rounds.jsonl").read_text().splitlines()
        self.assertEqual([json.loads(line)["event"] for line in history], ["reservation", "dispatch"])
        project.record.unlink()
        run.result_path.write_bytes(queued_bytes)
        replay = self.worker(project, run, env)
        self.assertTrue(replay.stderr.startswith(b"OAH_RUN_NOT_QUEUED"), replay)
        self.assertFalse(project.record.exists())

    def test_changed_inputs_refuse_without_fallback(self):
        project, run, env = self.queue()
        env["OPEN_AGENT_HARNESS_PYTHON"] = str(self.tmp / "python-absent")
        cases = [
            (run.launch_path, b" ", b"OAH_RUN_LAUNCH_INVALID"),
            (run.prompt_path, b"changed", b"OAH_RUN_LAUNCH_INVALID"),
            (run.file_path("lease.json"), b" ", b"OAH_LEASE_CHANGED"),
            (project.repo / ".oah/tasks/t1/PACKET.md", b"\nchanged", b"OAH_INTENT_NOT_CURRENT"),
            (project.state / "reviews/t1/rounds.jsonl", b"\n", b"OAH_REVIEW_STATE_INVALID"),
        ]
        for path, delta, diagnostic in cases:
            with self.subTest(path=path.name):
                queued = run.result_path.read_bytes()
                raw = path.read_bytes()
                path.write_bytes(raw + delta)
                refused = self.worker(project, run, env)
                self.assertEqual(refused.returncode, 1, refused)
                self.assertTrue(refused.stderr.startswith(diagnostic), refused)
                self.assertFalse(run.file_path("worker.claim").exists() or project.record.exists())
                self.assertEqual(run.read()["status"], "queued" if path == run.launch_path else "refused")
                run.result_path.write_bytes(queued)
                path.write_bytes(raw)
        shadow = project.state / "skills/task-selections/index.json"
        shadow.parent.mkdir(parents=True)
        shadow.write_text("{}\n")
        refused = self.worker(project, run, env)
        self.assertTrue(refused.stderr.startswith(b"OAH_SKILL_NOT_DELIVERABLE"), refused)
        self.assertFalse(project.record.exists())
        self.assertEqual(run.read()["status"], "refused")

    def test_renewal_refuses_before_process_start(self):
        for change in ("scope", "renewal", "expiry"):
            with self.subTest(change=change):
                project, run, env = self.queue()
                if change == "renewal":
                    fixture.Store(project.state).renew(task="t1", agent="codex", ttl_hours=1)
                else:
                    leases = project.state / "leases.json"
                    document = json.loads(leases.read_bytes())
                    lease = next(lease for lease in document["leases"] if lease["task"] == "t1")
                    if change == "scope":
                        lease["scope"] = ["README.md"]
                    else:
                        lease["expires_at"] = "2000-01-01T00:00:00Z"
                    leases.write_text(json.dumps(document))
                queued = run.result_path.read_bytes()
                rounds = project.state / "reviews/t1/rounds.jsonl"
                reservation = rounds.read_bytes()
                refused = self.worker(project, run, env)
                self.assertEqual(refused.returncode, 1, refused)
                self.assertTrue(refused.stderr.startswith(b"OAH_LEASE_CHANGED"), refused)
                result = run.read()
                self.assertEqual(result["status"], "refused")
                self.assertEqual(result["error"], refused.stderr.decode().strip())
                self.assertFalse(run.file_path("worker.claim").exists() or project.record.exists())
                self.assertEqual(rounds.read_bytes(), reservation)
                waited = subprocess.run([PRODUCT, "wait", run.id, "--json"], cwd=project.repo,
                                        env=env, capture_output=True, timeout=10)
                self.assertNotEqual(waited.returncode, 0, waited)
                self.assertEqual(json.loads(waited.stdout)["error"], result["error"])
                replay = self.worker(project, run, env)
                self.assertTrue(replay.stderr.startswith(b"OAH_RUN_NOT_QUEUED"), replay)
                self.assertEqual(run.read(), result)

                run.result_path.write_bytes(queued)
                claim = run.file_path("worker.claim")
                claim.touch()
                claimed = self.worker(project, run, env)
                self.assertTrue(claimed.stderr.startswith(b"OAH_RUN_NOT_QUEUED"), claimed)
                self.assertEqual(run.result_path.read_bytes(), queued)
                self.assertTrue(claim.exists())
                self.assertFalse(project.record.exists())
                if change == "renewal":
                    claim.unlink()
                    released = self.released_worker(project, run, env)
                    self.assertEqual(released.returncode, 1, released)
                    self.assertTrue(released.stderr.startswith(b"OAH_LEASE_CHANGED"), released)
                    self.assertEqual(run.read()["status"], result["status"])
                    self.assertEqual(run.read()["error"].split(":", 1)[0], result["error"].split(":", 1)[0])

    def test_deadline_runs_during_state_lock_wait(self):
        import fcntl

        project, run, env = self.queue(seconds=0.5)
        with (project.state / ".lock").open("rb") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            started = time.monotonic()
            refused = self.worker(project, run, env)
        self.assertLess(time.monotonic() - started, 2)
        self.assertTrue(refused.stderr.startswith(b"OAH_RUN_TIMEOUT"), refused)
        self.assertFalse(run.file_path("worker.claim").exists() or project.record.exists())

    @cached_property
    def source_python(self):
        interpreter = self.tmp / "source-python"
        venv.EnvBuilder(with_pip=False).create(interpreter)
        python = interpreter / "bin/python3"
        packages = Path(subprocess.check_output(
            [python, "-I", "-B", "-c", "import sysconfig; print(sysconfig.get_path('purelib'))"],
            text=True, timeout=10).strip())
        release = self.tmp / "released-source"
        release.mkdir()
        archive = subprocess.check_output(["git", "archive", RELEASE, "src/oah"], cwd=ROOT, timeout=10)
        subprocess.run(["/usr/bin/tar", "-xf", "-", "-C", release], input=archive, check=True, timeout=10)
        (packages / "oah-fixture.pth").write_text(str(release / "src") + "\n", encoding="utf-8")
        return str(python)

    def released_worker(self, project, run, env):
        launcher = run.read()["launcher"]
        launcher.pop("worker_authorization")
        run.result(launcher=launcher)
        return self.worker(project, run, dict(env, OPEN_AGENT_HARNESS_PYTHON=self.source_python))

    def test_public_compatibility_and_native_result_parity(self):
        project, old, env = self.queue()
        launcher = old.read()["launcher"]
        authorization = launcher.pop("worker_authorization")
        old.result(launcher=launcher)
        unsupported = self.worker(project, old, env)
        self.assertTrue(unsupported.stderr.startswith(b"OAH_WORKER_COMPAT_REQUIRED"), unsupported)
        self.assertFalse(old.file_path("worker.claim").exists())
        launcher["worker_authorization"] = authorization
        old.result(launcher=launcher)
        source = self.released_worker(project, old, dict(env, WRONG_MODEL="1"))
        self.assertEqual(source.returncode, 1, source)
        self.assertIn(b"OAH_MODEL_MISMATCH", source.stderr)
        native_project, new, native_env = self.queue()
        native = self.worker(native_project, new, dict(native_env, WRONG_MODEL="1"))
        self.assertEqual(native.returncode, 1, native)
        self.assertIn(b"OAH_MODEL_MISMATCH", native.stderr)
        fields = ("status", "exit_code", "timed_out", "header_model", "header_effort", "header_check", "header_code",
                  "resolved_inference_effort", "effort_verified", "effort_observable")
        self.assertEqual({key: new.read()[key] for key in fields}, {key: old.read()[key] for key in fields})
        self.assertEqual(new.stdout_path.read_bytes(), old.stdout_path.read_bytes())
        self.assertEqual(new.stderr_path.read_bytes(), old.stderr_path.read_bytes())

    def test_two_queued_reviews_keep_both_exact_inputs(self):
        for released in (True, False):
            with self.subTest(released=released):
                project, first, first_env = self.queue(review_settings="\n[review]\nmax_rounds = 2\n")
                _, second, second_env = self.queue(project=project)
                first_bytes, second_bytes = first.prompt_path.read_bytes(), second.prompt_path.read_bytes()
                self.assertNotEqual(first_bytes, second_bytes)
                second_result = second.result_path.read_bytes()
                launch = self.released_worker if released else self.worker
                for run, env, expected in ((first, first_env, first_bytes), (second, second_env, second_bytes)):
                    result = launch(project, run, env)
                    self.assertEqual(result.returncode, 0, result)
                    self.assertEqual(run.read()["status"], "finished")
                    self.assertEqual(Path(env["CAPTURE_STDIN"]).read_bytes(), expected)
                    self.assertEqual(project.record.read_bytes().split(b"\0")[-2], run.id.encode())
                    if run == first:
                        self.assertEqual(second.result_path.read_bytes(), second_result)
                        self.assertFalse(second.file_path("worker.claim").exists())
                    project.record.unlink()
                journal = (project.state / "reviews/t1/rounds.jsonl").read_text().splitlines()
                events = [(row["event"], row["run_id"]) for line in journal
                          if (row := json.loads(line))["event"] != "limit"]
                self.assertEqual(events, [("reservation", first.id), ("reservation", second.id),
                                          ("dispatch", first.id), ("dispatch", second.id)])

    def test_round_appends_preserve_the_sealed_prefix_and_current_limit(self):
        project, first, env = self.queue(review_settings="\n[review]\nmax_rounds = 2\n")
        _, second, _ = self.queue(project=project)
        rounds = project.state / "reviews/t1/rounds.jsonl"
        journal = rounds.read_bytes()
        queued = first.result_path.read_bytes()
        other = second.result_path.read_bytes()
        for contents, code in (
            (b" " + journal, b"OAH_REVIEW_STATE_INVALID"),
            (journal + b'{"event":"limit","max_rounds":1,"task":"t1"}\n', b"OAH_REVIEW_ROUNDS_EXHAUSTED"),
        ):
            with self.subTest(code=code):
                rounds.write_bytes(contents)
                refused = self.worker(project, first, env)
                self.assertEqual(refused.returncode, 1, refused)
                self.assertTrue(refused.stderr.startswith(code), refused)
                self.assertEqual(first.read()["status"], "refused")
                self.assertEqual(second.result_path.read_bytes(), other)
                self.assertEqual(rounds.read_bytes(), contents)
                self.assertFalse(project.record.exists() or first.file_path("worker.claim").exists())
                first.result_path.write_bytes(queued)

    def test_unrelated_event_text_does_not_change_task_binding(self):
        unrelated = b'{"task":"adhoc","note":"\\ud800"}\n'
        for released in (True, False):
            with self.subTest(released=released):
                project, _, _ = self.queue()
                events = project.state / "events.jsonl"
                with events.open("ab") as log:
                    log.write(unrelated)
                _, run, env = self.queue(project=project)
                original = events.read_bytes()
                launch = self.released_worker if released else self.worker
                result = launch(project, run, env)
                self.assertEqual(result.returncode, 0, result)
                self.assertEqual(run.read()["status"], "finished")
                self.assertEqual(Path(env["CAPTURE_STDIN"]).read_bytes(), run.prompt_path.read_bytes())
                self.assertEqual(events.read_bytes(), original)
                if not released:
                    project.record.unlink()
                    _, bound, env = self.queue(project=project)
                    with events.open("ab") as log:
                        log.write(unrelated.replace(b'"adhoc"', b'"t1"'))
                    refused = self.worker(project, bound, env)
                    self.assertEqual(refused.returncode, 1, refused)
                    self.assertTrue(refused.stderr.startswith(b"OAH_INTENT_NOT_CURRENT"), refused)
                    self.assertFalse(project.record.exists() or bound.file_path("worker.claim").exists())

    def test_tree_cleanup_for_timeout_and_cancel(self):
        for interrupt in (False, True):
            with self.subTest(interrupt=interrupt):
                project, run, env = self.queue(seconds=8 if interrupt else 2)
                child_file = run.path / "child-pid"
                env["SLOW_CHILD"] = str(child_file)
                with subprocess.Popen([PRODUCT, "worker-run", run.id, "--stage", "review"],
                                      cwd=project.repo, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as parent:
                    started = time.monotonic()
                    try:
                        self.wait_for(lambda: child_file.exists() and child_file.stat().st_size > 0)
                        child = int(child_file.read_text())
                        if interrupt:
                            parent.send_signal(signal.SIGINT)
                        out, err = parent.communicate(timeout=7)
                        self.assertEqual(parent.returncode, 1, (out, err))
                        self.assertLess(time.monotonic() - started, 6)
                        expected = "OAH_RUN_INTERRUPTED" if interrupt else "OAH_RUN_TIMEOUT"
                        self.assertTrue(run.read()["error"].startswith(expected), (out, err))
                        self.wait_for(lambda: self.exited(child))
                    finally:
                        if parent.poll() is None:
                            parent.send_signal(signal.SIGTERM)
                            parent.wait(timeout=4)

    @staticmethod
    def exited(pid):
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return True
        return False

    def wait_for(self, predicate):
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            if predicate():
                return
            time.sleep(0.025)
        self.fail("worker fixture did not reach expected state")


if __name__ == "__main__":
    unittest.main()
