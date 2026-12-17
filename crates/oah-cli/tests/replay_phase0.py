"""Run with a disposable venv's python -I -B after pip install . and cargo build -p oah-cli --locked."""
from __future__ import annotations

from contextlib import ExitStack
from functools import cached_property
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import sysconfig
import tempfile
import time
import tomllib
import unittest
from unittest.mock import patch
import venv

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT))
from tools.conformance import rust_port_phase0 as phase

WINDOWS = os.name == "nt"
NAME = "oah.exe" if WINDOWS else "oah"
PRODUCT = ROOT / "target/debug" / NAME
SOURCE = Path(sys.executable).with_name(NAME)
ROUTE = "OPEN_AGENT_HARNESS_PYTHON"
with (ROOT / "Cargo.toml").open("rb") as manifest:
    RELEASE_VERSION = tomllib.load(manifest)["workspace"]["package"]["version"]
PROBE_VERSION = f'__version__ = "{RELEASE_VERSION}"\n'.encode("ascii")


def invoke(program, *args, cwd, env, data=b""):
    result = subprocess.run([program, *args], cwd=cwd, env=env, input=data,
                            capture_output=True, timeout=30)
    return result.returncode, result.stdout, result.stderr


class Product(unittest.TestCase):
    @cached_property
    def work(self) -> Path:
        work = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        phase.require_clean_ancestors(work)
        return work

    @cached_property
    def env(self) -> dict[str, str]:
        home = self.work / "home"
        home.mkdir()
        return dict(os.environ, HOME=str(home), USERPROFILE=str(home),
                    OAH_HOME=str(home / "Desktop CLI"), **{ROUTE: sys.executable})

    def observe(self, program, case, name) -> dict[str, object]:
        cwd = self.work / name
        subprocess.run(["git", "init", "-q", "-b", "main", "--separate-git-dir", self.work / (name + "-git"),
                        cwd], env=self.env, check=True, capture_output=True, timeout=10)
        for file, text in case.get("files", {}).items():
            path = cwd / file
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(text.encode())
            path.chmod(0o644)
        before = phase.snapshot(self.work, cwd)
        status, stdout, stderr = invoke(program, *case["args"], cwd=cwd, env=self.env)
        after = phase.snapshot(self.work, cwd)
        return {"status": status, "stdout": stdout, "stderr": stderr,
                "created": {k: v for k, v in after.items() if k not in before},
                "modified": {k: v for k, v in after.items() if k in before and v != before[k]},
                "deleted": sorted(before.keys() - after.keys())}

    def test_pinned_app(self):
        cases = phase.cases()
        contract = json.loads(phase.pinned(phase.FIXTURES / "contract.json",
                              "184b3a2df559e455d433fed927448e37448bf75a964a8b81d665b634f374ec4f"))["app"]
        self.assertEqual(cases.keys(), contract.keys())
        for name, case in cases.items():
            with self.subTest(case=name):
                baseline = self.observe(SOURCE, case, name + "-python")
                actual = self.observe(PRODUCT, case, name + "-product")
                expected = contract[name]
                if name == "version":
                    expected["stdout"] = f"oah {RELEASE_VERSION}\n"
                for stream in ("stdout", "stderr"):
                    expected[stream] = expected[stream].encode()
                for key in expected:
                    self.assertTrue(actual[key] == baseline[key], f"installed CLI mismatch in {key}")
                    if sys.platform == "darwin" or key in ("status", "deleted"):
                        self.assertTrue(actual[key] == expected[key], f"pinned mismatch in {key}")
                for key in ("created", "modified"):
                    files = actual[key]
                    self.assertTrue(isinstance(files, dict) and files.keys() == expected[key].keys())
                if sys.platform != "darwin":
                    differences = [key for key in expected if baseline[key] != expected[key]]
                    print(f"{sys.platform} {name} fields differing from macOS: {differences}")

    def test_source_parser_and_overlapping_commands(self):
        from tests.helpers import make_git_repo

        repo = make_git_repo(self)
        for args in ([], ["--help"], ["-h"], ["--version"], ["no-such-command", "--json"],
                     ["--help", "bridge"], ["hook"], ["rules", "check", "--lang", "ko"],
                     ["skills", "install", "--help"], ["worker-run", "--help"]):
            with self.subTest(args=args):
                source = invoke(SOURCE, *args, cwd=repo, env=self.env)
                actual = invoke(PRODUCT, *args, cwd=repo, env=self.env)
                self.assertTrue(source == actual, "parser status or byte mismatch")
                self.assertIn(actual[0], (0, 1, 2))
        for args in (["doctor", "--help"], ["help", "doctor"]):
            native = invoke(PRODUCT, *args, cwd=repo, env=self.env)
            self.assertEqual(native[0], 0)
            self.assertIn(b"--json", native[1])
            self.assertIn(b"--agents", native[1])

    def test_native_routes_and_bridge_forwarding(self):
        from tests.helpers import make_git_repo

        repo = make_git_repo(self)
        native = self.env.copy()
        del native[ROUTE]
        invalid = dict(self.env, **{ROUTE: str(self.work / "absent")})
        status, _, err = invoke(PRODUCT, "hook", "unknown", cwd=repo, env=native)
        self.assertEqual(status, 2)
        self.assertTrue(err.startswith(b"OAH_HOOK_UNKNOWN:"))
        desktop = Path(self.env["OAH_HOME"]) / "bin" / NAME
        desktop.parent.mkdir(parents=True)
        missing = invoke(SOURCE, "bridge", "status", cwd=repo, env=self.env)
        self.assertEqual(missing[0], 1)
        self.assertTrue(missing[2].startswith(b"OAH_BRIDGE_CLI_MISSING"))
        if not WINDOWS:
            desktop.symlink_to(SOURCE)
            self.assertTrue(invoke(SOURCE, "bridge", "status", cwd=repo, env=self.env) == missing)
            desktop.unlink()
        shutil.copy2(PRODUCT, desktop)
        for args, code in ((["sections", "show", "--json"], 0), (["project-tools", "status", "--json"], 0),
                           (["bridge", "status", "--json"], 0), (["bridge", "unknown"], 2),
                           (["project-tools", "apply", "--invalid"], 2),
                           (["project-tools", "apply", "stale", "--wiki-dir", "docs", "--json"], 1)):
            with self.subTest(args=args):
                expected = invoke(PRODUCT, *args, cwd=repo, env=native)
                self.assertEqual(expected[0], code)
                actual = invoke(PRODUCT, *args, cwd=repo, env=invalid)
                self.assertTrue(actual == expected, "native route changed or retried")
                if args[0] == "bridge":
                    forwarded = invoke(SOURCE, *args, cwd=repo, env=invalid)
                    self.assertTrue(forwarded == expected, "Desktop handoff changed")
        self.assertFalse((repo / ".oah").exists())

    def test_doctor_from_desktop_path_keeps_source_bridge_diagnostics(self) -> None:
        from tests.helpers import make_git_repo

        repo = make_git_repo(self)
        desktop = Path(self.env["OAH_HOME"]) / "bin" / NAME
        desktop.parent.mkdir(parents=True)
        shutil.copy2(PRODUCT, desktop)
        env = dict(self.env, PATH=str(SOURCE.parent))
        if WINDOWS:
            # shutil.which spells the source suffix from PATHEXT; Rust uses the on-disk name.
            env["PATHEXT"] = ".exe"
        source = invoke(SOURCE, "doctor", "--json", cwd=repo, env=env)
        self.assertTrue(source[1].startswith(b"{"), "source doctor did not return JSON")
        source_report = json.loads(source[1])
        bridge = source_report["bridge"]
        self.assertTrue(bridge and "warning" in bridge, "source doctor omitted Bridge diagnostics")
        self.assertTrue(Path(bridge["native_cli"]).samefile(desktop), "source found the wrong Desktop CLI")
        native = invoke(desktop, "doctor", "--json", cwd=repo, env=env)
        self.assertEqual((native[0], native[2]), (source[0], source[2]))
        native_report = json.loads(native[1])
        self.assertEqual(native_report["bridge"], bridge)
        self.assertEqual(native_report["tools"], [row for row in source_report["tools"] if row["name"] != "python"])
        self.assertEqual(native_report["ok"], source_report["ok"])

    def test_git_hook_dry_run_refusal_and_restoration(self):
        from tests.test_launcher_orca import OrcaProject

        project = OrcaProject(self)
        self.install_product(project)
        hook = project.repo / ".git/hooks/pre-push"
        hook.parent.mkdir(exist_ok=True)
        original = b"#!/bin/sh\nexit 8\n"
        hook.write_bytes(original)
        hook.chmod(0o755)
        args = ["hooks", "install", "pre-push", "--force"]
        dry = invoke(PRODUCT, *args, "--dry-run", cwd=project.repo, env=project.env)
        self.assertEqual(dry[0], 0)
        self.assertEqual(hook.read_bytes(), original)
        backup = hook.with_name("pre-push.oah.bak")
        self.assertFalse(backup.exists())
        installed = invoke(PRODUCT, *args, cwd=project.repo, env=project.env)
        self.assertEqual(installed[0], 0)
        self.assertEqual(backup.read_bytes(), original)
        self.assertIn(b"oah hook pre-push", hook.read_bytes())
        if WINDOWS:
            result = invoke(PRODUCT, "hook", "pre-push", "origin", cwd=project.repo, env=project.env)
        else:
            self.assertEqual(hook.stat().st_mode & 0o111, 0o111)
            result = invoke(hook, "origin", cwd=project.repo, env=project.env)
        self.assertEqual(result[0], 1)
        self.assertTrue(result[2].startswith(b"OAH_PUSH_REFUSED"))
        removed = invoke(PRODUCT, "hooks", "uninstall", "pre-push", cwd=project.repo, env=project.env)
        self.assertEqual(removed[0], 0)
        self.assertEqual(hook.read_bytes(), original)
        self.assertFalse(backup.exists())
        if not WINDOWS:
            self.assertEqual(hook.stat().st_mode & 0o111, 0o111)

    def install_product(self, project):
        shutil.copy2(PRODUCT, project.bin / NAME)
        project.env["PATH"] = os.pathsep.join((str(project.bin), self.env["PATH"]))
        project.env[ROUTE] = sys.executable

    def test_orca_terminal_finds_product_and_claims_once_in_linked_worktree(self):
        from tests import test_launcher_orca as fixture

        engine = self.work / "engine.py"
        engine.write_text(NESTED_WORKER, encoding="utf-8")
        with patch.object(fixture, "FAKE_CODEX", [sys.executable, str(engine), *fixture.FAKE_CODEX]):
            project = fixture.OrcaProject(self)
        self.install_product(project)
        linked = self.work / "linked tree"
        fixture.add_worktree(project.repo, linked, "topic")
        project.bind(root=linked)
        project.repo = linked
        queued = project.queued()
        claim = queued.run.path / "worker.claim"
        runner = ["worker-run", queued.run_id, "--stage"]
        wrong = invoke(PRODUCT, *runner, "initial", cwd=linked, env=project.env)
        self.assertEqual(wrong[0], 1)
        self.assertTrue(wrong[2].startswith(b"OAH_RUN_LAUNCH_INVALID"))
        self.assertFalse(claim.exists() or project.record.exists())
        self.assertEqual(queued.run.read()["status"], "queued")
        # The ordinary test host substitutes python -m oah. Leave FAKE_ORCA_OAH unset to exercise PATH.
        host = Path(sys.base_prefix) / "python.exe" if WINDOWS else sys.executable
        project.host = subprocess.Popen([host, fixture.FAKE_ORCA[1], "__host"], cwd=linked,
                                        env=project.env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                        stderr=subprocess.DEVNULL)
        self.addCleanup(project.stop_host)
        terminal = queued.run.read()["launcher"]["terminal"]
        exited = project.orca_state / "terminals" / f"{terminal}.exit"
        wait_for(exited)
        self.assertEqual(exited.read_bytes(), b"0")
        self.assertEqual(queued.run.read()["status"], "finished")
        self.assertTrue(claim.is_file())
        self.assertEqual((self.work / "nested").read_bytes(), b"x")
        worker = project.recorded()
        self.assertTrue(Path(worker["cwd"]).samefile(linked))
        self.assertTrue(worker["stdin"].encode() == queued.run.prompt_path.read_bytes())
        self.assertIn("read-only", worker["argv"])
        self.assertEqual(worker["env"], {"OAH_WORKER": "1", "OAH_TASK": "t1", "OAH_RUN_ID": queued.run_id})
        project.record.unlink()
        again = invoke(PRODUCT, *runner, "review", cwd=linked, env=project.env)
        self.assertEqual(again[0], 1)
        self.assertTrue(again[2].startswith(b"OAH_RUN_NOT_QUEUED"))
        self.assertFalse(project.record.exists())
        self.assertEqual((self.work / "nested").read_bytes(), b"x")

    @unittest.skipIf(WINDOWS, "POSIX SIGINT and process groups")
    def test_worker_interrupt_stops_fake_engine_and_descendant(self):
        from tests.test_launcher_orca import OrcaProject

        project = OrcaProject(self)
        self.install_product(project)
        queued = project.queued()
        pidfile = self.work / "child"
        env = dict(project.env, FAKE_CHILD_PIDFILE=str(pidfile), FAKE_SLEEP="20")
        process = subprocess.Popen([PRODUCT, "worker-run", queued.run_id, "--stage", "review"],
                                   cwd=project.repo, env=env, start_new_session=True,
                                   stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            wait_for(pidfile)
            pid = int(pidfile.read_text())
            process.send_signal(signal.SIGINT)
            self.assertNotEqual(process.wait(timeout=15), 0)
            result = queued.run.read()
            self.assertEqual(result["status"], "failed")
            self.assertTrue(result["error"].startswith("OAH_RUN_INTERRUPTED"))
            deadline = time.monotonic() + 5
            while time.monotonic() < deadline:
                try:
                    os.kill(pid, 0)
                except ProcessLookupError:
                    return
                time.sleep(0.05)
            self.fail("engine descendant survived worker cancellation")
        finally:
            if process.poll() is None:
                phase.stop_processes(process)

    def isolated_python(self, *, system_site_packages: bool = False) -> tuple[Path, Path]:
        root = self.work / "test interpreter"
        venv.EnvBuilder(symlinks=not WINDOWS, system_site_packages=system_site_packages).create(root)
        python = root / ("Scripts/python.exe" if WINDOWS else "bin/python")
        package = root / ("Lib" if WINDOWS else f"lib/python{sys.version_info.major}.{sys.version_info.minor}")
        package = package / "site-packages/oah"
        package.mkdir()
        return python, package

    def test_invalid_interpreters_never_run_business_logic(self):
        python, package = self.isolated_python()
        dispatcher = self.work / NAME
        shutil.copy2(PRODUCT, dispatcher)
        alias = self.work / python.name
        os.link(dispatcher, alias)
        directory = self.work / "directory" / python.name
        directory.mkdir(parents=True)
        targets = {"empty": "", "relative": python.name, "missing": self.work / "missing" / python.name,
                   "directory": directory, "dispatcher": dispatcher, "hard link": alias,
                   "missing package": python, "installed console script": SOURCE}
        if not WINDOWS:
            link = self.work / "python3.90"
            link.symlink_to(dispatcher)
            non_executable = self.work / "python3.91"
            non_executable.write_bytes(b"exit 0\n")
            misnamed = self.work / "interpreter-alias"
            misnamed.symlink_to(sys.executable)
            misleading = self.work / "python3.92"
            misleading.symlink_to("/usr/bin/true")
            targets.update({"symlink to dispatcher": link, "non-executable": non_executable,
                            "non-Python alias": misnamed, "symlink to unrelated program": misleading,
                            "unrelated program": "/usr/bin/true"})
        else:
            gui = SOURCE.with_name("pythonw.exe")
            self.assertTrue(gui.is_file(), "Windows venv is missing its GUI launcher")
            invalid_exe = self.work / "python3.91.exe"
            invalid_exe.write_bytes(b"not a Windows image\n")
            targets.update({"unrelated program": os.environ["COMSPEC"], "GUI launcher": gui,
                            "invalid image": invalid_exe})
            for ext in (".CmD", ".BAT"):
                batch = self.work / ("python" + ext)
                batch.write_bytes(b"@echo ran>>effect\r\n")
                targets[ext] = batch

        def refused(target):
            result = invoke(dispatcher, "worker-run", "--help", cwd=self.work,
                            env=dict(self.env, **{ROUTE: str(target)}))
            self.assertTrue(result[:2] == (69, b""), "invalid interpreter changed status or stdout")
            self.assertTrue(result[2].startswith(b"OAH_SOURCE_PYTHON_INVALID"))
            self.assertEqual(len(result[2].splitlines()), 1, "invalid interpreter printed extra diagnostics")
            self.assertFalse((self.work / "effect").exists())

        for case, target in targets.items():
            with self.subTest(case=case):
                refused(target)
        alias.unlink()
        shutil.copy2(PRODUCT, alias)
        refused(alias)
        (package / "__init__.py").write_bytes(b'__version__ = "0.0.0"\n')
        (package / "cli.py").write_bytes(b'open("effect", "w").close()\ndef main(): return 0\n')
        refused(python)
        (package / "__init__.py").write_bytes(PROBE_VERSION)
        (package / "cli.py").write_bytes(b'main = None\n')
        refused(python)
        version = invoke(SOURCE, "--version", cwd=self.work, env=self.env)
        self.assertEqual(version, (0, f"oah {RELEASE_VERSION}{os.linesep}".encode("ascii"), b""))
        self.assertTrue(invoke(dispatcher, "--version", cwd=self.work, env=self.env) == version,
                        "valid venv failed to resolve its installed package")

    def test_checkout_and_python_environment_cannot_replace_install(self):
        package = self.work / "oah"
        package.mkdir()
        for target in (package / "__init__.py", self.work / "sitecustomize.py"):
            target.write_bytes(b'open("shadow", "w").close()\nraise SystemExit(7)\n')
        shutil.copy2(sys.executable, self.work / NAME)
        env = dict(self.env, PATH=str(self.work), PYTHONPATH=str(self.work), PYTHONHOME=str(self.work),
                   PYTHONEXECUTABLE=str(self.work / "fake"), __PYVENV_LAUNCHER__=str(self.work / "fake"))
        args = ("land", "--check")
        actual = invoke(PRODUCT, *args, cwd=self.work, env=env)
        self.assertTrue(actual == invoke(SOURCE, *args, cwd=self.work, env=self.env))
        self.assertEqual(actual[0], 2)
        invalid = dict(env, **{ROUTE: str(self.work / "absent")})
        refused = invoke(PRODUCT, *args, cwd=self.work, env=invalid)
        self.assertEqual(refused[:2], (69, b""))
        self.assertTrue(refused[2].startswith(b"OAH_SOURCE_PYTHON_INVALID:"))
        self.assertFalse((self.work / "shadow").exists())

    def probe(self, *, system_site_packages: bool = False) -> dict[str, str]:
        python, package = self.isolated_python(system_site_packages=system_site_packages)
        (package / "__init__.py").write_bytes(PROBE_VERSION)
        (package / "cli.py").write_text(PROBE, encoding="utf-8")
        return dict(self.env, **{ROUTE: str(python)})

    def test_installed_cli_preserves_runtime_stream_bytes(self) -> None:
        for mode in ("0", "1"):
            with self.subTest(utf8_mode=mode):
                env = dict(self.env, PYTHONIOENCODING="ascii", PYTHONUTF8=mode,
                           PYTHONUNBUFFERED="1", PYTHONWARNINGS="ignore::RuntimeWarning")
                args = ("skills", "read", "--run", "fixture", "--item", "한글")
                expected = invoke(SOURCE, *args, cwd=self.work, env=env)
                self.assertTrue(expected[0] == 2 and b"\\ud55c\\uae00" in expected[2],
                                "source did not exercise the encoding")
                self.assertTrue(invoke(PRODUCT, *args, cwd=self.work, env=env) == expected,
                                "configured Python streams changed status or bytes")

    def test_python_runtime_settings_and_descendant_environment(self) -> None:
        env = dict(self.probe(system_site_packages=True), PYTHONIOENCODING="latin-1", PYTHONUTF8="0",
                   PYTHONUNBUFFERED="1", PYTHONWARNINGS="ignore::RuntimeWarning")
        expected = invoke(env[ROUTE], "-c", PROBE_ENTRY, "runtime", cwd=self.work, env=env)
        self.assertEqual(expected, (0, b"caf\xe9 0 True 0" + os.linesep.encode(), b""))
        self.assertTrue(invoke(PRODUCT, "runtime", cwd=self.work, env=env) == expected,
                        "Python runtime settings differed from the venv interpreter")
        user_base = self.work / "user site"
        user_site = Path(sysconfig.get_path("purelib", scheme=sysconfig.get_preferred_scheme("user"),
                                           vars={"userbase": str(user_base)}))
        user_site.mkdir(parents=True)
        (user_site / "usercustomize.py").write_bytes(b'open("shadow", "w").close()\n')
        env.update(PYTHONHOME="synthetic home", PYTHONPATH="synthetic path", PYTHONSAFEPATH="",
                   PYTHONUSERBASE=str(user_base), PYTHONPLATLIBDIR="synthetic lib",
                   PYTHONPYCACHEPREFIX="synthetic cache",
                   _OAH_SOURCE_PYTHONHOME="discard this value")
        status, out, err = invoke(PRODUCT, "descendant", cwd=self.work, env=env)
        self.assertTrue((status, out, err) == (0, b"", b""), "descendant environment differed")
        self.assertFalse((self.work / "shadow").exists(), "a user site influenced the validated interpreter")

    @unittest.skipUnless(WINDOWS, "Windows process owner")
    def test_windows_killing_front_door_stops_delegated_write(self) -> None:
        self.observe_windows_write(cancel=True)

    @unittest.skipUnless(WINDOWS, "Windows process owner")
    def test_windows_completed_handoff_keeps_background_write(self) -> None:
        self.observe_windows_write(cancel=False)

    @unittest.skipUnless(WINDOWS, "Windows process owner")
    def test_windows_killing_front_door_keeps_python_children(self) -> None:
        env = self.probe()
        source = [env[ROUTE], "-c", PROBE_ENTRY]
        product = [str(PRODUCT)]
        for mode in ("plain", "detach", "relay", "nested"):
            with self.subTest(mode=mode):
                baseline = self.observe_windows_child(source, mode, env)
                started, wrote = baseline
                if mode == "plain":
                    self.assertTrue(started)
                self.assertEqual(wrote, started)
                self.assertEqual(self.observe_windows_child(product, mode, env), baseline)

    def observe_windows_child(self, launcher: list[str], mode: str,
                              env: dict[str, str]) -> tuple[bool, bool]:
        import _winapi

        cwd = self.work / f"child-{mode}-{Path(launcher[0]).stem}"
        cwd.mkdir()
        env = dict(env, OAH_PROBE_FRONT=json.dumps(launcher))
        handles = {}
        with (ExitStack() as stack,
              subprocess.Popen([*launcher, "windows-children", mode], cwd=cwd, env=env,
                               stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                               stderr=subprocess.DEVNULL) as front):
            try:
                wait_for(cwd / "owner")
                processes = ["owner"]
                if not (cwd / "denied").exists():
                    processes.extend(["writer", "writer-launcher"])
                process_terminate = 0x0001
                for name in processes:
                    pid = int((cwd / name).read_text(encoding="ascii"))
                    handle = _winapi.OpenProcess(_winapi.SYNCHRONIZE | process_terminate, False, pid)
                    stack.callback(_winapi.CloseHandle, handle)
                    handles[name] = handle
                front.kill()
                self.assertEqual(front.wait(timeout=5), 1)
            finally:
                if front.poll() is None:
                    front.kill()
                    front.wait(timeout=5)
                (cwd / "release").touch()
                timed_out = []
                for name, handle in handles.items():
                    if _winapi.WaitForSingleObject(handle, 5_000) == _winapi.WAIT_TIMEOUT:
                        _winapi.TerminateProcess(handle, 1)
                        _winapi.WaitForSingleObject(handle, 5_000)
                        timed_out.append(name)
                self.assertEqual(timed_out, [], "released Windows processes timed out")
        return "writer" in handles, (cwd / "late").exists()

    def observe_windows_write(self, *, cancel: bool) -> None:
        env = self.probe()
        mode = "cancel" if cancel else "background"
        for name, argv in (("source", [env[ROUTE], "-c", PROBE_ENTRY, mode]),
                           ("product", [PRODUCT, mode])):
            with self.subTest(launcher=name):
                cwd = self.work / name
                cwd.mkdir()
                with subprocess.Popen(argv, cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                                      stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as front:
                    try:
                        wait_for(cwd / "started")
                        if cancel:
                            front.kill()
                        else:
                            (cwd / "finish").touch()
                        self.assertEqual(front.wait(timeout=5), 1 if cancel else 37)
                    finally:
                        if front.poll() is None:
                            front.kill()
                        (cwd / "release").touch()
                    out, _ = front.communicate(timeout=10)
                # The writer owns the inherited pipe. Its EOF makes the late-write assertion conclusive.
                self.assertEqual(out, b"started\n")
                self.assertEqual((cwd / "late").exists(), not cancel, "Windows write differed from source lifetime")

    def test_failed_write_runs_once_raw_arguments_pipes_and_status(self):
        env = self.probe()
        args = ["", "literal space", '"quoted"', "한글", "a\\\"b", "tail \\", "--", "--flag", "x&echo %PATH%"]
        args.append("\ud800" if WINDOWS else os.fsdecode(b"raw-\xff"))
        data = b"stdin\x00\xff\r\n"
        for count, code in enumerate([1, 2, 69, 75, 0x1234 if WINDOWS else 255], 1):
            status, stdout, stderr = invoke(PRODUCT, "land", str(code), *args, cwd=self.work, env=env, data=data)
            self.assertEqual(status, code)
            self.assertEqual(stderr, b"stderr\x00\xfe\r\n")
            self.assertEqual(stdout, json.dumps(args).encode() + b"\n" + data)
            self.assertEqual((self.work / "effect").read_bytes(), b"x" * count)

    @unittest.skipIf(WINDOWS, "POSIX pty and exec")
    def test_exec_keeps_pid_tty_and_signal_status(self):
        import pty
        import select

        env = self.probe()
        master, slave = pty.openpty()
        self.addCleanup(os.close, master)
        self.addCleanup(os.close, slave)
        process = subprocess.Popen([PRODUCT, "terminal"], cwd=self.work, env=env, stdin=slave,
                                   stdout=slave, stderr=slave, start_new_session=True)
        try:
            self.assertTrue(select.select([master], [], [], 10)[0])
            self.assertEqual(os.read(master, 128).strip(), str(process.pid).encode())
            process.terminate()
            self.assertEqual(process.wait(timeout=5), -signal.SIGTERM)
        finally:
            if process.poll() is None:
                phase.stop_processes(process)


def wait_for(path):
    deadline = time.monotonic() + 25
    while not path.is_file() or not path.stat().st_size:
        if time.monotonic() > deadline:
            raise TimeoutError("fake engine or terminal did not report")
        time.sleep(0.05)


NESTED_WORKER = """
import os, pathlib, shutil, subprocess, sys
if os.environ.get("OAH_WORKER") == "1":
    child = subprocess.run([shutil.which("oah"), "hook", "unknown"], capture_output=True, timeout=10)
    if child.returncode != 2 or not child.stderr.startswith(b"OAH_HOOK_UNKNOWN"):
        raise SystemExit(7)
    with pathlib.Path(__file__).with_name("nested").open("ab") as log:
        log.write(b"x")
raise SystemExit(subprocess.call(sys.argv[1:]))
"""


PROBE_ENTRY = "from oah.cli import main; raise SystemExit(main())"

PROBE = r"""
import json, os, sys, time
from pathlib import Path

def await_file(name):
    deadline = time.monotonic() + 30
    while not Path(name).exists():
        if time.monotonic() > deadline:
            raise SystemExit(3)
        time.sleep(0.02)

def pending_write():
    sys.stdout.buffer.write(b"started\n")
    sys.stdout.buffer.flush()
    Path("started").write_bytes(b"1")
    await_file("release")
    Path("late").touch()

def publish_pid(name, pid=None):
    pending = Path(name + ".tmp")
    pending.write_text(str(os.getpid() if pid is None else pid), encoding="ascii")
    pending.replace(name)

def launch_windows_writer(mode):
    import subprocess
    flags = 0
    if mode == "detach":
        flags = (subprocess.DETACHED_PROCESS | subprocess.CREATE_NEW_PROCESS_GROUP |
                 subprocess.CREATE_BREAKAWAY_FROM_JOB)
    command = [sys.executable, "-I", "-c", "from oah.cli import main; raise SystemExit(main())", "windows-write"]
    try:
        process = subprocess.Popen(command, creationflags=flags, close_fds=True, stdin=subprocess.DEVNULL,
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    except OSError as error:
        if not flags or error.winerror != 5:
            raise
        Path("denied").touch()
    else:
        publish_pid("writer-launcher", process.pid)
        await_file("writer")

def windows_children(mode):
    import subprocess
    if mode in ("relay", "nested"):
        launcher = (json.loads(os.environ["OAH_PROBE_FRONT"]) if mode == "nested" else
                    [sys.executable, "-I", "-c", "from oah.cli import main; raise SystemExit(main())"])
        subprocess.run([*launcher, "launch-writer"], check=True, timeout=15)
    else:
        launch_windows_writer(mode)
    publish_pid("owner")
    await_file("finish")

def main():
    if sys.argv[1] == "windows-write":
        publish_pid("writer")
        await_file("release")
        Path("late").touch()
        return 0
    if sys.argv[1] == "launch-writer":
        launch_windows_writer("detach")
        return 0
    if sys.argv[1] == "windows-children":
        windows_children(sys.argv[2])
        return 0
    if sys.argv[1] == "cancel":
        pending_write()
        return 0
    if sys.argv[1] == "background":
        import subprocess
        subprocess.Popen([sys.executable, "-I", "-c", "from oah.cli import pending_write; pending_write()"])
        await_file("started")
        await_file("finish")
        return 37
    if sys.argv[1] == "runtime":
        import warnings
        with warnings.catch_warnings(record=True) as received:
            warnings.warn("synthetic warning", RuntimeWarning)
        print("caf\u00e9", sys.flags.utf8_mode, sys.stdout.write_through, len(received))
        return 0
    if sys.argv[1] == "descendant":
        import subprocess
        check = (
            "import os; "
            "assert os.environ['PYTHONHOME'] == 'synthetic home'; "
            "assert os.environ['PYTHONPATH'] == 'synthetic path'; "
            "assert os.environ['PYTHONPLATLIBDIR'] == 'synthetic lib'; "
            "assert os.environ['PYTHONPYCACHEPREFIX'] == 'synthetic cache'; "
            "assert os.environ['PYTHONSAFEPATH'] == ''; "
            "assert '_OAH_PYTHON_HANDOFF' not in os.environ; "
            "assert not any(k.startswith('_OAH_SOURCE_') for k in os.environ)"
        )
        return subprocess.run([sys.executable, "-I", "-c", check], capture_output=True, timeout=10).returncode
    if sys.argv[1] == "terminal":
        if all(os.isatty(fd) for fd in (0, 1, 2)):
            print(os.getpid(), flush=True)
        time.sleep(15)
    with open("effect", "ab") as file:
        file.write(b"x")
    sys.stdout.buffer.write(json.dumps(sys.argv[3:]).encode() + b"\n" + sys.stdin.buffer.read())
    sys.stderr.buffer.write(b"stderr\x00\xfe\r\n")
    return int(sys.argv[2])
"""


def setUpModule():
    if not sys.flags.isolated or sys.prefix == sys.base_prefix or not SOURCE.is_file() or not PRODUCT.is_file():
        raise RuntimeError("Build oah-cli and use the isolated Python of a venv containing the installed CLI.")
    git = shutil.which("git")
    if not git:
        raise RuntimeError("Git is required.")
    environment = {k: os.environ[k] for k in ("SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT") if k in os.environ}
    scratch = unittest.enterModuleContext(tempfile.TemporaryDirectory(
        dir=os.environ.get("RUNNER_TEMP") if WINDOWS else None))
    phase.require_clean_ancestors(Path(scratch).resolve())
    unittest.enterModuleContext(patch.object(tempfile, "tempdir", scratch))
    git_dir = Path(git).parent
    if not WINDOWS:
        git_dir = Path(scratch) / "bin"
        git_dir.mkdir()
        (git_dir / "git").symlink_to(git)
        unittest.addModuleCleanup(os.umask, os.umask(0o022))
    environment.update(phase.NO_CONFIG, HOME=scratch, USERPROFILE=scratch, PATH=str(git_dir),
                       TMPDIR=scratch, TMP=scratch, TEMP=scratch, APPDATA=scratch, LOCALAPPDATA=scratch,
                       XDG_CACHE_HOME=scratch, LANG="C", TZ="UTC")
    unittest.enterModuleContext(patch.dict(os.environ, environment, clear=True))


if __name__ == "__main__":
    unittest.main(verbosity=2)
