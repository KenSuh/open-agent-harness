from collections.abc import Sequence
import io
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest


REPO = Path(__file__).resolve().parents[1]
PIN = "a02ace8a61a86562eced2d32a093739584f47150"
NATIVE = os.environ.get("OAH_TEST_NATIVE_INIT", "")
DRY = ("init", "--dry-run")
APPLY = (
    "init", "--without-agents", "--without-hooks", "--without-unlazy",
    "--without-graph", "--without-ci", "--without-orca", "--without-aside",
    "--without-jev", "--without-skill-updates", "--without-tool-updates",
)
LOCAL_TOOLS = ("uv", "node", "claude", "codex", "graphify", "gh", "gitleaks", "jq", "rg")
WIN_SHIM = os.environ.get("OAH_TEST_INIT_WINDOWS_SHIM")


class InitFixture(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.scratch = Path(cls.enterClassContext(tempfile.TemporaryDirectory(prefix="oah-init-parity-"))).resolve()
        cls.native = Path(NATIVE).resolve(strict=True)
        git = shutil.which("git")
        if git is None:
            raise RuntimeError("Git is required to run the init parity suite")
        cls.git = git
        archive = subprocess.check_output([cls.git, "archive", PIN, "src/oah"], cwd=REPO)
        with tarfile.open(fileobj=io.BytesIO(archive)) as source:
            source.extractall(cls.scratch, filter="data")
        cls.oracle = [sys.executable, "-B", "-m", "oah"]

    def fixture(self, files=None, *, repository=True, commit=False, worktree=False, tools=(), git=True,
                signed_in=None):
        area = Path(self.enterContext(tempfile.TemporaryDirectory(dir=self.scratch))).resolve()
        main = area / "main project"
        home = area / "home"
        executables = area / "bin"
        for directory in (main, home, executables):
            directory.mkdir()
        if git and os.name != "nt":
            (executables / "git").symlink_to(self.git)
        for tool in tools:
            if os.name == "nt":
                assert WIN_SHIM is not None
                shutil.copy2(WIN_SHIM, executables / f"{tool}.exe")
            else:
                program = executables / tool
                checks = {
                    "claude": ("auth status", '{"loggedIn": true}' if signed_in else '{"loggedIn": false}'),
                    "codex": ("login status", "Logged in using a fixture"),
                }
                body = ""
                if signed_in is not None and tool in checks:
                    args, result = checks[tool]
                    body = f'if test "$*" = "{args}"; then printf \'%s\\n\' \'{result}\'; exit 0; fi\n'
                program.write_text(f'#!/bin/sh\n{body}: > "{area}/unexpected-tool-execution"\nexit 99\n')
                program.chmod(0o700)
        env = {
            "HOME": str(home), "OAH_HOME": str(home), "PATH": str(executables), "LC_ALL": "C",
            "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
            "GIT_CEILING_DIRECTORIES": str(area), "OPEN_AGENT_HARNESS_PYTHON": str(area / "missing/python3"),
        }
        if os.name == "nt":
            env.update({name: os.environ[name] for name in ("SYSTEMROOT", "SYSTEMDRIVE", "WINDIR")
                        if name in os.environ})
            env.update(USERPROFILE=str(home), APPDATA=str(home), LOCALAPPDATA=str(home),
                       PATHEXT=".EXE", PATH=os.pathsep.join((str(executables), str(Path(self.git).parent))),
                       OAH_INIT_FIXTURE_SIGNED_IN="yes" if signed_in else "no")

        def git_command(*args):
            subprocess.run([self.git, *args], cwd=main, env=env, check=True, capture_output=True, timeout=30)

        if repository:
            git_command("init", "-q", "--template=", "-b", "trunk")
        if commit:
            git_command("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit",
                        "--allow-empty", "-qm", "fixture")
        project = main
        if worktree:
            project = area / "linked project"
            git_command("worktree", "add", "-qb", "topic", str(project))
        for name, data in (files or {}).items():
            path = project / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        return area, project, env

    def inventory(self, area):
        result = {}
        for parent, dirs, files in os.walk(area):
            for name in dirs + files:
                path = Path(parent) / name
                mode = path.lstat().st_mode
                if stat.S_ISLNK(mode):
                    data = os.readlink(os.fsencode(path))
                elif stat.S_ISDIR(mode):
                    data = None
                else:
                    data = path.read_bytes()
                result[path.relative_to(area).as_posix()] = (mode, data)
        return result

    def project_result(self, root):
        inventory = self.inventory(root)
        project = {name: entry for name, entry in inventory.items() if name != ".git" and not name.startswith(".git/")}
        maps = {}
        for name, (_, data) in inventory.items():
            if name.startswith(".git/oah/impact/maps/") and name.endswith(".json"):
                saved = json.loads(data)
                saved.pop("updated_at")
                maps[name] = saved
        return project, maps

    def run_cli(self, cmd, args, cwd, env):
        # CPython treats Windows NUL as a terminal. An empty pipe gives both CLIs noninteractive EOF.
        result = subprocess.run([*cmd, *args], cwd=cwd, env=env, input=b"",
                                capture_output=True, timeout=45)
        return result.returncode, result.stdout, result.stderr

    def run_both(self, args, *, subdir=".", setup=None, **fixture):
        area, root, env = self.fixture(**fixture)
        cwd = root / subdir
        cwd.mkdir(exist_ok=True)
        if setup:
            setup(area, root, env)
        before = self.inventory(area)
        python_env = dict(env, PYTHONPATH=str(self.scratch / "src"), PYTHONIOENCODING="utf-8", PYTHONUTF8="1")
        released = self.run_cli(self.oracle, args, cwd, python_env)
        self.assertEqual(self.inventory(area), before, f"released CLI changed fixture for {args}")
        native = self.run_cli([self.native], args, cwd, env)
        self.assertEqual(self.inventory(area), before, f"native CLI changed fixture for {args}")
        return released, native

    def compare(self, args, **kwargs):
        released, native = self.run_both(args, **kwargs)
        self.assertEqual(native[0], released[0])
        for got, wanted in zip(native[1:], released[1:]):
            self.assertEqual(got.decode(), wanted.decode())
        return native


@unittest.skipUnless(NATIVE and os.name == "posix", "set OAH_TEST_NATIVE_INIT on a POSIX host")
class NativeInitParity(InitFixture):
    def test_help_and_dry_run_parser(self):
        for args in (
            ("help", "init"), ("init", "--help"), ("init", "-h"), ("init", "--hel"), ("init", "-hh"),
            (*DRY, "--lang"), (*DRY, "--lang=fr"), (*DRY, "--lang", "-1"),
            (*DRY, "--with-hooks", "--without-hooks"), (*DRY, "--without-hooks", "--with-hooks"),
            (*DRY, "--with-agents=no"), (*DRY, "--yes=x"), (*DRY, "--with"),
            (*DRY, "--bogus", "extra"), (*DRY, "--", "extra"), (*DRY, "--bogus", "--help"),
        ):
            with self.subTest(args=args):
                self.compare(args, repository=False)

    def test_unknown_model_and_engine_keys_preserve_the_config_diagnostic(self) -> None:
        for config in (b"[models]\nbogus = 1\n", b'[engines.claude]\nenabled = "x"\n'):
            with self.subTest(config=config):
                status, _, stderr = self.compare(DRY, files={".oah/config.toml": config})
                self.assertEqual(status, 69)
                self.assertIn(b"OAH_CONFIG_UNKNOWN_KEY:", stderr)

    def test_default_preview_without_python_and_first_impact_map(self):
        status, stdout, stderr = self.compare(DRY, tools=("uv", "node", "claude", "codex", "brew"))
        self.assertEqual((status, stderr), (0, b""))
        self.assertIn(b"OAH_INIT_DRY_RUN", stdout)
        self.assertIn(b"impact=unavailable", stdout)
        status, stdout, stderr = self.compare(("init", "--dry", "--without-unlazy", "--yes"), commit=True)
        self.assertEqual((status, stderr), (0, b""))
        self.assertIn(b"impact=build", stdout)

    def test_existing_config_precedence_and_force_in_linked_worktree(self):
        files = {
            ".oah/config.toml": b'[wiki]\ndir="work/wiki"\n[skills]\nauto_update=false\n[updates]\nafter_finish=false\n',
            "work/wiki/index.md": b"# Project wiki\n\nNotes:\n",
            "work/wiki/log.md": b"unstructured legacy log\n",
            "AGENTS.md": b"# User notes\r\n",
            "CLAUDE.md": b"# Claude notes\n@AGENTS.md\n",
            ".gitignore": b"# existing\r\n.claude/settings.local.json\r\n",
            ".claude/settings.local.json": b'{"userSetting":true}\n',
        }
        flags = (*DRY, "--with-jev", "--with-skill-updates", "--with-tool-updates", "--with-graph", "--lang=ko")
        for force in ((), ("--force",)):
            with self.subTest(force=force):
                status, stdout, stderr = self.compare((*flags, *force), files=files, commit=True, worktree=True,
                                                      subdir="nested", tools=("curl",))
                self.assertEqual((status, stderr), (0, b""))
                self.assertEqual(b"was not applied:" in stdout, not force)

    def test_refusals_and_force_recovery(self):
        self.assertEqual(self.compare(DRY, repository=False)[0], 69)
        self.assertEqual(self.compare(DRY, repository=False, git=False)[0], 69)
        self.assertEqual(self.compare(DRY, files={".oah/config.toml": b"[invalid"})[0], 69)
        self.assertEqual(self.compare((*DRY, "--force"), files={".oah/config.toml": b"[invalid"})[0], 0)
        self.assertEqual(self.compare(DRY, files={"CLAUDE.md": b"@AGENTS.md\n@AGENTS.md\n"})[0], 1)
        self.assertEqual(self.compare(DRY, files={".oah/config.toml": b'[wiki]\ndir="../outside"\n'})[0], 69)

        def in_tree_state(area, root, env):
            env["OAH_STATE_DIR"] = str(root / "tracked-state")

        self.assertEqual(self.compare(DRY, setup=in_tree_state)[0], 69)

    def test_ci_preview_uses_detection_and_preserves_existing_workflow(self):
        args = (*DRY, "--with-ci", "--without-unlazy", "--without-hooks")
        workflow = ".github/workflows/oah-ci.yml"
        for files, extra in (
            ({"package.json": b'{"scripts":{"test":"npm test"}}'}, ()),
            ({"Cargo.toml": b"", "go.mod": b"module example\n"}, ()),
            ({workflow: b"# existing workflow\n"}, ()),
            ({workflow: b"# existing workflow\n"}, ("--force",)),
        ):
            with self.subTest(files=files, extra=extra):
                self.assertEqual(self.compare((*args, *extra), files=files)[0], 0)

        def alias(area, root, env):
            (root / workflow).symlink_to("../../ci.yml")

        files = {".github/workflows/other.yml": b"", "ci.yml": b"# existing workflow\n"}
        self.assertEqual(self.compare(args, files=files, setup=alias)[0], 0)

    def build_impact_map(self, root: Path, env: dict[str, str]) -> Path:
        python_env = dict(env, PYTHONPATH=str(self.scratch / "src"), PYTHONIOENCODING="utf-8", PYTHONUTF8="1")
        built = self.run_cli(self.oracle, ("impact", "build"), root, python_env)
        self.assertEqual(built[0], 0, built)
        (saved,) = (root / ".git/oah/impact/maps").glob("*.json")
        return saved

    def test_existing_and_invalid_impact_maps_use_current_worktree_inputs(self) -> None:
        def existing_map(area: Path, root: Path, env: dict[str, str]) -> None:
            self.build_impact_map(root, env)

        def changed_inputs(area: Path, root: Path, env: dict[str, str]) -> None:
            existing_map(area, root, env)
            (root / "notes.md").write_text("# Input added after the map\n")

        for setup in (existing_map, changed_inputs):
            with self.subTest(setup=setup):
                self.assertIn(b"impact=refresh", self.compare(DRY, commit=True, setup=setup)[1])

        def invalid_map(area: Path, root: Path, env: dict[str, str]) -> None:
            self.build_impact_map(root, env).write_bytes(b"not JSON\n")

        stdout = self.compare(DRY, commit=True, setup=invalid_map)[1]
        self.assertIn(b"impact=build", stdout)

    def test_missing_impact_map_still_checks_impact_settings(self) -> None:
        files = {".oah/config.toml": b"[impact]\nhistory_limit = 0\n"}
        status, stdout, stderr = self.compare(DRY, commit=True, files=files)
        self.assertEqual((status, stderr), (0, b""))
        self.assertIn(b"impact=unavailable", stdout)

    def test_git_capture_restrictions_apply_only_when_a_map_exists(self) -> None:
        cases = (
            ("local attributesfile", ".git/config", '[core]\nattributesfile = "{attributes}"\n'),
            ("global attributesfile", "home/.gitconfig", '[core]\nattributesfile = "{attributes}"\n'),
            ("global includeIf", "home/.gitconfig", '[includeIf "gitdir:~/work/"]\npath = ~/work.gitconfig\n'),
            ("global include.path", "home/.gitconfig", '[include]\npath = ~/other.gitconfig\n'),
            ("global attributes", "home/.config/git/attributes", "*.png binary\n"),
            ("local worktreeConfig", ".git/config", "[core]\nrepositoryformatversion = 1\n"
             "[extensions]\nworktreeConfig = true\n"),
            ("local excludesfile", ".git/config", '[core]\nexcludesfile = "{attributes}"\n'),
        )
        for name, path, config in cases:
            for map_state in ("absent", "saved", "invalid"):
                with self.subTest(config=name, map_state=map_state):
                    def setup(area: Path, root: Path, env: dict[str, str]) -> None:
                        if map_state != "absent":
                            saved = self.build_impact_map(root, env)
                            if map_state == "invalid":
                                saved.write_bytes(b"not JSON\n")
                        attributes = area / "attributes"
                        attributes.write_text("# Fixture attributes or excludes\n")
                        if path.startswith("home/"):
                            del env["GIT_CONFIG_GLOBAL"]
                            target = area / path
                        else:
                            target = root / path
                        target.parent.mkdir(parents=True, exist_ok=True)
                        with target.open("a") as stream:
                            stream.write(config.format(attributes=attributes))

                    if map_state == "absent":
                        self.assertIn(b"impact=build", self.compare(DRY, commit=True, setup=setup)[1])
                        continue
                    released, native = self.run_both(DRY, commit=True, setup=setup)
                    self.assertEqual((released[0], released[2]), (0, b""))
                    self.assertEqual((native[0], native[2]), (0, b""))
                    self.assertIn(b"impact=refresh" if map_state == "saved" else b"impact=build", released[1])
                    self.assertIn(b"impact=unavailable", native[1])
                    self.assertIn(b"OAH_PROJECT_TOOLS_UNSAFE_CONFIG: native Impact Map status", native[1])

    def test_companion_plans_do_not_execute_programs_or_expose_remote_credentials(self):
        def remote(area, root, env):
            subprocess.run([self.git, "remote", "add", "origin", "https://fixture-token@github.com/sample/demo.git"],
                           cwd=root, env=env, check=True, timeout=30)

        for setup in (None, remote):
            with self.subTest(setup=setup):
                status, stdout, stderr = self.compare(
                    (*DRY, "--with-orca", "--with-aside", "--lang", "ko"),
                    files={".oah/rules.local.md": b"# Existing rule\r\n"},
                    tools=("orca", "aside", "claude", "codex"), setup=setup,
                )
                self.assertEqual((status, stderr), (0, b""))
                self.assertNotIn(b"fixture-token", stdout)
                self.assertIn(b"conditional Aside block", stdout)
                if setup:
                    self.assertIn(b"--project github:sample/demo", stdout)

    def test_shared_rules_file_is_previewed_once(self):
        def shared(area, root, env):
            (root / "CLAUDE.md").symlink_to("AGENTS.md")

        result = self.compare(DRY, files={"AGENTS.md": b"# Existing rule\n"}, setup=shared)
        self.assertEqual(result[0], 0)
        self.assertEqual(result[1].count(b"+@AGENTS.md"), 1)

    def test_apply_still_hands_off_the_original_arguments(self):
        import pty

        area, root, env = self.fixture()
        shim = area / "python3"
        shim.write_text('#!/bin/sh\nif test -t 0; then printf "terminal\\n"; fi\n'
                        'for arg do last="$last<$arg>"; done\nprintf "%s\\n" "$last"\nexit 37\n')
        shim.chmod(0o700)
        env["OPEN_AGENT_HARNESS_PYTHON"] = str(shim)
        before = self.inventory(area)
        for args in (("init",), ("init", "--with-hooks", "--yes")):
            status, stdout, stderr = self.run_cli([self.native], args, root, env)
            self.assertEqual((status, stderr), (37, b""))
            self.assertTrue(stdout.rstrip().endswith("".join(f"<{arg}>" for arg in args).encode()))
        master, slave = pty.openpty()
        try:
            interactive = subprocess.run([self.native, "init"], cwd=root, env=env, stdin=slave,
                                         capture_output=True, timeout=30)
        finally:
            os.close(master)
            os.close(slave)
        self.assertEqual((interactive.returncode, interactive.stderr), (37, b""))
        self.assertTrue(interactive.stdout.startswith(b"terminal\n"))
        self.assertEqual(self.inventory(area), before)


@unittest.skipUnless(NATIVE and sys.platform == "darwin", "native terminal Init uses macOS APFS")
class NativeInitConsent(InitFixture):
    prompt = b"Apply this plan? [Y/n] "

    def run_terminal(self, command: Sequence[str | Path], args: tuple[str, ...], root: Path,
                     env: dict[str, str], reply: bytes | None = None, *,
                     redirect: tuple[int, int] | None = None) -> tuple[int, bytes]:
        import errno
        import pty
        import select
        import signal
        import termios
        import time

        area = root.parent
        before = self.inventory(area)
        pid, master = pty.fork()
        if pid == 0:
            try:
                settings = termios.tcgetattr(0)
                settings[3] &= ~termios.ECHO
                termios.tcsetattr(0, termios.TCSANOW, settings)
                if redirect is not None:
                    stream, destination = redirect
                    os.dup2(destination, stream)
                os.chdir(root)
                os.execve(command[0], [*command, *args], env)
            finally:
                os._exit(127)

        output = bytearray()
        deadline = time.monotonic() + 30
        try:
            while True:
                remaining = deadline - time.monotonic()
                self.assertGreater(remaining, 0, f"Terminal stalled with output {bytes(output)!r}")
                ready, _, _ = select.select([master], [], [], remaining if redirect is None else min(remaining, 0.05))
                if ready:
                    try:
                        chunk = os.read(master, 65536)
                    except OSError as error:
                        if error.errno != errno.EIO:
                            raise
                        break
                    if not chunk:
                        break
                    output.extend(chunk)
                if reply is None:
                    continue
                captured = os.pread(redirect[1], 65536, 0) if redirect is not None else b""
                if self.prompt in output or self.prompt in captured:
                    if redirect is None:
                        self.assertTrue(output.endswith(b"End of plan.\r\n" + self.prompt), bytes(output))
                    self.assertEqual(self.inventory(area), before, "Init wrote before approval")
                    os.write(master, reply)
                    reply = None
        finally:
            os.close(master)
            if sys.exc_info()[0] is not None:
                try:
                    os.kill(pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            _, status = os.waitpid(pid, 0)
        self.assertIsNone(reply, bytes(output))
        return os.waitstatus_to_exitcode(status), bytes(output).replace(b"\r\n", b"\n")

    def test_confirmation_matches_v1_7_14(self) -> None:
        recorded = tuple(flag for flag in APPLY if flag != "--without-jev")
        for name, args, reply, status, files in (
            ("explicit yes", APPLY, b" \tYeS \n", 0, {}),
            ("default yes with recorded answer", recorded, b"\n", 0,
             {".oah/config.toml": b"[rerank]\nenabled = false\n"}),
            ("no", APPLY, b"n\n", 1, {}),
            ("invalid", APPLY, b"later\n", 1, {}),
            ("EOF", APPLY, b"\x04", 1, {}),
            ("--yes still prompts", (*APPLY, "--yes"), b"no\n", 1, {}),
        ):
            with self.subTest(name=name):
                area, root, env = self.fixture(tools=LOCAL_TOOLS, signed_in=True, commit=True, files=files)
                original = area / "original"
                shutil.copytree(root, original, symlinks=True)
                python_env = dict(env, PYTHONPATH=str(self.scratch / "src"), PYTHONUTF8="1")
                before = self.inventory(area)
                released = self.run_terminal(self.oracle, args, root, python_env, reply)
                self.assertEqual(released[0], status, released[1])
                if status == 1:
                    self.assertEqual(self.inventory(area), before)
                root.rename(area / "released")
                original.rename(root)
                before = self.inventory(area)
                native = self.run_terminal([self.native], args, root, env, reply)
                self.assertEqual(native, released)
                if status == 1:
                    self.assertEqual(self.inventory(area), before)
                else:
                    self.assertEqual(self.project_result(root), self.project_result(area / "released"))
                    self.assertIn(b"OAH_INIT_DONE", native[1])
                    self.assertIn(b"impact=built", native[1])
                    unchanged = self.run_terminal([self.native], args, root, env)
                    self.assertEqual(unchanged, self.run_terminal(self.oracle, args, root, python_env))
                    self.assertIn(b"OAH_INIT_UNCHANGED impact=fresh", unchanged[1])
                self.assertFalse((area / "unexpected-tool-execution").exists())

    def test_interrupt_at_confirmation_leaves_project_unchanged(self) -> None:
        import signal

        area, root, env = self.fixture(tools=LOCAL_TOOLS, signed_in=True, commit=True)
        before = self.inventory(area)
        python_env = dict(env, PYTHONPATH=str(self.scratch / "src"), PYTHONUTF8="1")
        released = self.run_terminal(self.oracle, APPLY, root, python_env, b"\x03")
        self.assertEqual(released[0], 1, released[1])
        self.assertIn(b"OAH_INIT_STOPPED:", released[1])
        self.assertEqual(self.inventory(area), before)
        native = self.run_terminal([self.native], APPLY, root, env, b"\x03")
        self.assertEqual(native[0], -signal.SIGINT, native[1])
        self.assertEqual(self.inventory(area), before)

    def test_confirmation_stream_matches_v1_7_14(self) -> None:
        area, root, env = self.fixture(tools=LOCAL_TOOLS, signed_in=True, commit=True)
        python_env = dict(env, PYTHONPATH=str(self.scratch / "src"), PYTHONUTF8="1")
        before = self.inventory(area)
        for stream, name in ((1, "stdout"), (2, "stderr")):
            with self.subTest(redirected=name):
                def decline(command, environ):
                    with tempfile.TemporaryFile(dir=self.scratch) as captured:
                        status, terminal = self.run_terminal(command, APPLY, root, environ, b"n\n",
                                                             redirect=(stream, captured.fileno()))
                        captured.seek(0)
                        redirected = captured.read()
                    self.assertEqual(self.inventory(area), before)
                    return status, terminal, redirected

                released = decline(self.oracle, python_env)
                status, terminal, redirected = released
                self.assertEqual(status, 1)
                self.assertNotIn(self.prompt, terminal)
                self.assertEqual(redirected.count(self.prompt), 1)
                stdout, stderr = (redirected, terminal) if stream == 1 else (terminal, redirected)
                self.assertIn(b"End of plan.\n", stdout)
                self.assertIn(b"OAH_INIT_DECLINED:", stderr)
                self.assertEqual(decline([self.native], env), released)

    def test_terminal_dry_run_and_compatibility_routes(self) -> None:
        area, root, env = self.fixture(tools=LOCAL_TOOLS, signed_in=True, commit=True)
        python_env = dict(env, PYTHONPATH=str(self.scratch / "src"), PYTHONUTF8="1")
        before = self.inventory(area)
        args = (*APPLY, "--dry-run", "--yes")
        native = self.run_terminal([self.native], args, root, env)
        self.assertEqual(native, self.run_terminal(self.oracle, args, root, python_env))
        self.assertEqual(native[0], 0, native[1])
        self.assertEqual(self.inventory(area), before)

        shim = area / "python3"
        shim.write_text('#!/bin/sh\ntest -t 0 || exit 98\nshift 5\nprintf "compat <%s>\\n" "$@"\nexit 37\n')
        shim.chmod(0o700)
        env["OPEN_AGENT_HARNESS_PYTHON"] = str(shim)
        before = self.inventory(area)
        hooks = tuple("--with-hooks" if flag == "--without-hooks" else flag for flag in APPLY)
        for args, environ in (
            ((*APPLY[:-1], "--yes"), env),
            (("--", *hooks, "--yes"), env),
            ((*APPLY, "--yes"), dict(env, TMPDIR=str(root))),
        ):
            with self.subTest(args=args, tmpdir=environ.get("TMPDIR")):
                expected = "".join(f"compat <{arg}>\n" for arg in args).encode()
                self.assertEqual(self.run_terminal([self.native], args, root, environ), (37, expected))
                self.assertEqual(self.inventory(area), before)


@unittest.skipUnless(NATIVE and (sys.platform == "darwin" or (os.name == "nt" and WIN_SHIM)),
                     "native local apply uses macOS or Windows with OAH_TEST_INIT_WINDOWS_SHIM")
class NativeInitApply(InitFixture):
    maxDiff = None

    def compare_applies(self, args, *, repair=None, before_first=None, **fixture):
        area, root, env = self.fixture(tools=LOCAL_TOOLS, signed_in=True, **fixture)
        self.assertIsNone(shutil.which("python", path=env["PATH"]))
        self.assertIsNone(shutil.which("python3", path=env["PATH"]))
        python_env = dict(env, PYTHONPATH=str(self.scratch / "src"), PYTHONIOENCODING="utf-8", PYTHONUTF8="1")
        original = area / "original"
        shutil.copytree(root, original, symlinks=True)

        def exercise(command, environ):
            if before_first:
                status, stdout, stderr = self.run_cli(command, args, root, environ)
                self.assertEqual((status, stderr), (0, b""), stdout.decode())
                before_first(root)
            first = self.run_cli(command, args, root, environ)
            first_result = self.project_result(root)
            if repair:
                repair(root)
            rerun = self.run_cli(command, args, root, environ)
            return first, first_result, rerun, self.project_result(root)

        released = exercise(self.oracle, python_env)
        root.rename(area / "released")
        original.rename(root)
        native = exercise([self.native], env)
        for got, expected in zip((native[0], native[2]), (released[0], released[2])):
            self.assertEqual(got[1].decode(), expected[1].decode())
            self.assertEqual(got[2].decode(), expected[2].decode())
            self.assertEqual(got[0], expected[0])
        for step in (1, 3):
            self.assertEqual(native[step], released[step])
        self.assertFalse((area / "unexpected-tool-execution").exists())
        return native

    def test_native_first_apply_and_rerun_with_impact(self):
        def enable(*names):
            return tuple(flag.replace("--without-", "--with-") if flag.removeprefix("--without-") in names else flag
                         for flag in APPLY)

        for args in (APPLY, (*enable("agents", "ci", "graph", "jev", "skill-updates", "tool-updates"), "--lang=ko", "--yes")):
            with self.subTest(args=args):
                first, (files, maps), rerun, rerun_result = self.compare_applies(args, commit=True)
                self.assertIn(b"OAH_INIT_DONE", first[1])
                self.assertIn(b"impact=built", first[1])
                self.assertIn(b"OAH_INIT_UNCHANGED impact=fresh", rerun[1])
                self.assertEqual((files, maps), rerun_result)
                self.assertEqual(len(maps), 1)

    def test_existing_config_and_project_files_are_kept(self):
        config = b'[wiki]\ndir = "handbook"\n[updates]\nafter_finish = true\n'
        index = b"# Index\r\n\r\nExisting entry.\r\n"
        args = tuple(flag for flag in APPLY if flag not in ("--without-jev", "--without-skill-updates"))
        first, (files, maps), rerun, _ = self.compare_applies(args, files={
            ".oah/config.toml": config,
            ".oah/templates/PACKET.md": b"custom packet",
            ".gitignore": b"# user comment\r\nignored\r\n",
            "AGENTS.md": b"# Project rules\r\n",
            "CLAUDE.md": b"# Claude instructions\n",
            "handbook/index.md": index,
            "handbook/log.md": b"# Existing wiki log\n",
        })
        self.assertIn(b"already records this answer", first[1])
        self.assertEqual(files[".oah/config.toml"][1], config)
        self.assertEqual(files[".oah/templates/PACKET.md"][1], b"custom packet")
        self.assertIn(b"[[wiki-guide", files["handbook/index.md"][1])
        self.assertIn(b"Existing entry.\r\n", files["handbook/index.md"][1])
        self.assertEqual(files["handbook/log.md"][1], b"# Existing wiki log\n")
        self.assertEqual(maps, {})
        self.assertIn(b"OAH_INIT_UNCHANGED impact=unavailable", rerun[1])

    @unittest.skipUnless(os.name == "nt", "requires Windows NTFS")
    def test_windows_ordinary_replacement_unsupported_scratch_handoff(self):
        original = b"# Existing ignore rules\r\n"
        area, root, env = self.fixture(files={".gitignore": original}, tools=LOCAL_TOOLS, signed_in=True)
        scratch = root / "fixture temp"
        scratch.mkdir()
        env.update(TEMP=str(scratch), TMP=str(scratch))
        before = self.inventory(area)
        target = root / ".gitignore"
        icacls = Path(os.environ["SystemRoot"]) / "System32" / "icacls.exe"

        def effective_access():
            return subprocess.check_output([icacls, target], timeout=10).replace(b"(I)", b"")

        access = effective_access()

        status, stdout, stderr = self.run_cli([self.native], APPLY, root, env)

        self.assertEqual((status, stdout), (69, b""), stderr.decode())
        self.assertIn(b"OAH_SOURCE_PYTHON_INVALID:", stderr)
        self.assertEqual(self.inventory(area), before)
        self.assertEqual(effective_access(), access)

        python_env = dict(env, PYTHONPATH=str(self.scratch / "src"), PYTHONIOENCODING="utf-8", PYTHONUTF8="1")
        status, stdout, stderr = self.run_cli(self.oracle, APPLY, root, python_env)
        self.assertEqual((status, stderr), (0, b""), stdout.decode())
        self.assertIn(b"OAH_INIT_DONE", stdout)
        updated = target.read_bytes()
        self.assertTrue(updated.startswith(original), updated)
        self.assertGreater(len(updated), len(original))
        self.assertEqual(effective_access(), access)

    @unittest.skipUnless(os.name == "nt", "requires a Windows console on fixed NTFS")
    def test_windows_interactive_replacement_scratch_handoff(self):
        if sys.stdin is None or not sys.stdin.isatty():
            self.skipTest("requires Windows console stdin")

        system = Path(os.environ["SystemRoot"]) / "System32"
        account = subprocess.check_output([system / "whoami.exe", "/user", "/fo", "csv", "/nh"], timeout=10)
        sid = account.strip().rsplit(b",", 1)[-1].strip(b'"').decode("ascii")
        self.assertRegex(sid, r"^S-1-(?:[0-9]+-)+[0-9]+$")
        icacls = system / "icacls.exe"
        system_and_administrators = ("*S-1-5-18", "*S-1-5-32-544")
        original = b"# Existing ignore rules\r\n"
        for scratch_in_state in (False, True):
            with self.subTest(scratch="state" if scratch_in_state else "project"):
                area, root, env = self.fixture(files={".gitignore": original}, tools=LOCAL_TOOLS,
                                               signed_in=True, commit=True)
                state = area / "state fixture" / "configured state"
                for directory in (state.parent, state):
                    directory.mkdir(mode=0o700)
                    subprocess.run([icacls, directory, "/grant:r", f"*{sid}:(OI)(CI)F", "/inheritance:r"],
                                   check=True, capture_output=True, timeout=10)
                    subprocess.run([icacls, directory, "/remove", *system_and_administrators],
                                   check=True, capture_output=True, timeout=10)
                    subprocess.run([icacls, directory, "/setowner", f"*{sid}"],
                                   check=True, capture_output=True, timeout=10)
                scratch = (state if scratch_in_state else root) / "fixture temp"
                scratch.mkdir()
                env.update(OAH_STATE_DIR=str(state), TEMP=str(scratch), TMP=str(scratch))
                before = self.inventory(area)
                scratch_mtime = scratch.stat().st_mtime_ns

                interactive = subprocess.run([self.native, *APPLY], cwd=root, env=env,
                                             stdin=sys.stdin, capture_output=True, timeout=45)
                self.assertEqual((interactive.returncode, interactive.stdout), (69, b""), interactive.stderr)
                self.assertTrue(interactive.stderr.startswith(b"OAH_SOURCE_PYTHON_INVALID:"), interactive.stderr)
                self.assertNotIn(b"Apply this plan?", interactive.stderr)
                self.assertEqual(self.inventory(area), before)
                self.assertEqual(scratch.stat().st_mtime_ns, scratch_mtime)

                if scratch_in_state:
                    status, stdout, stderr = self.run_cli([self.native], APPLY, root, env)
                    self.assertEqual((status, stderr), (0, b""), stdout)
                    self.assertIn(b"OAH_INIT_DONE", stdout)
                    updated = (root / ".gitignore").read_bytes()
                    self.assertTrue(updated.startswith(original), updated)
                    self.assertGreater(len(updated), len(original))
                    changed = self.inventory(area)
                    allowed = tuple(f"{path.relative_to(area).as_posix()}/" for path in (root, state))
                    for name in before.keys() | changed.keys():
                        if not name.startswith(allowed):
                            self.assertEqual(changed.get(name), before.get(name), name)

    @unittest.skipUnless(os.name == "nt", "requires Windows NTFS")
    def test_windows_protected_replacement_preflight(self):
        for protection, diagnostic in (("stream", b"alternate data streams"),
                                       ("integrity", b"temporary file access protection differs")):
            with self.subTest(protection=protection):
                area, root, env = self.fixture(
                    files={".gitignore": b"# Existing ignore rules\r\n"},
                    tools=LOCAL_TOOLS, signed_in=True,
                )
                target = root / ".gitignore"
                stream = Path(f"{target}:oah-fixture")
                icacls = Path(os.environ["SystemRoot"]) / "System32" / "icacls.exe"

                def access():
                    return subprocess.check_output([icacls, target], timeout=10)

                if protection == "stream":
                    stream.write_bytes(b"attached data")
                else:
                    ordinary_access = access()
                    subprocess.run([icacls, target, "/setintegritylevel", "L"],
                                   check=True, capture_output=True, timeout=10)
                    self.assertNotEqual(access(), ordinary_access)
                before = self.inventory(area)
                descriptor = access()
                status, stdout, stderr = self.run_cli([self.native], APPLY, root, env)

                self.assertEqual((status, stdout), (69, b""), stderr.decode())
                self.assertIn(b"OAH_INIT_REPLACEMENT_UNSAFE: ", stderr)
                self.assertIn(b".gitignore", stderr)
                self.assertIn(diagnostic, stderr)
                self.assertEqual(self.inventory(area), before)
                self.assertEqual(access(), descriptor)
                if protection == "stream":
                    self.assertEqual(stream.read_bytes(), b"attached data")

                scratch = root / "fixture temp"
                scratch.mkdir()
                env.update(TEMP=str(scratch), TMP=str(scratch))
                before = self.inventory(area)
                status, stdout, stderr = self.run_cli([self.native], APPLY, root, env)
                self.assertEqual((status, stdout), (69, b""), stderr.decode())
                self.assertIn(b"OAH_INIT_REPLACEMENT_UNSAFE: ", stderr)
                self.assertIn(b".gitignore", stderr)
                self.assertIn(diagnostic if protection == "stream" else b"system access protection", stderr)
                self.assertEqual(self.inventory(area), before)
                self.assertEqual(access(), descriptor)
                if protection == "stream":
                    self.assertEqual(stream.read_bytes(), b"attached data")

    def test_force_and_storage_retry(self):
        journal = ".git/oah/wiki/rollover-journal.json"

        def introduce_pending_rollover(root):
            self.assertTrue((root / ".git/oah/wiki/.lock").exists())
            (root / "docs/wiki/wiki-guide.md").unlink()
            (root / journal).write_bytes(b"{}")
            (root / ".oah/config.toml").write_bytes(b"invalid config")
            (root / ".oah/templates/PACKET.md").write_bytes(b"my packet")

        def recover(root):
            (root / journal).unlink()

        first, (files, _), rerun, (recovered, _) = self.compare_applies((*APPLY, "--force"), repair=recover,
                                                                     before_first=introduce_pending_rollover, files={
            "docs/wiki/index.md": b"# My index\n",
            "docs/wiki/log.md": b"# My log\n",
        })
        self.assertEqual(first[0], 69)
        self.assertIn(b"OAH_WIKI_RECOVERY_PENDING", first[2])
        self.assertEqual(files[".oah/config.toml"][1], b"invalid config")
        self.assertIn(b"replaced .oah/config.toml", rerun[1])
        self.assertEqual(files[".oah/templates/PACKET.md"][1], b"my packet")
        self.assertIn(b"<!-- OAH_INTENT:BEGIN -->", recovered[".oah/templates/PACKET.md"][1])
        self.assertIn(b"# My index", recovered["docs/wiki/index.md"][1])
        self.assertEqual(recovered["docs/wiki/log.md"][1], b"# My log\n")

    def test_unsafe_wiki_path_refuses_before_writes(self):
        config = b'[wiki]\ndir = "../outside"\n'
        first, (files, maps), _, _ = self.compare_applies(APPLY, files={".oah/config.toml": config})
        self.assertEqual(first[0], 69)
        self.assertIn(b"OAH_INIT_PATH_UNSAFE", first[2])
        self.assertEqual({name: entry[1] for name, entry in files.items() if entry[1] is not None},
                         {".oah/config.toml": config})
        self.assertFalse(maps)

    def test_nested_ignore_protection_and_retry(self):
        def repair(root):
            (root / "nested/.gitignore").unlink()

        first, _, rerun, _ = self.compare_applies(APPLY, repair=repair, files={
            "nested/.gitignore": b"!production.key\n",
            "nested/production.key": b"fixture only\n",
        })
        self.assertEqual(first[0], 1)
        self.assertIn(b"OAH_INIT_IGNORE_UNPROTECTED: required pattern *.key", first[1])
        self.assertIn(b"pending=gitignore", first[1])
        self.assertIn(b"OAH_INIT_UNCHANGED impact=unavailable", rerun[1])

    @unittest.skipUnless(sys.platform == "darwin", "POSIX private state directory mode")
    def test_shared_state_parent_refuses_without_creating_wiki_lock(self):
        def open_access(root):
            parent = root / ".git/oah"
            parent.mkdir(mode=0o755)
            parent.chmod(0o755)

        area, root, env = self.fixture(tools=LOCAL_TOOLS, signed_in=True)
        open_access(root)
        before = self.inventory(area)
        python_env = dict(env, PYTHONPATH=str(self.scratch / "src"), PYTHONIOENCODING="utf-8", PYTHONUTF8="1")
        baseline = self.run_cli(self.oracle, APPLY, root, python_env)
        native = self.run_cli([self.native], APPLY, root, env)
        self.assertEqual(native, baseline)
        self.assertEqual(native[0], 69)
        self.assertIn(b"private Git state permissions cannot be verified", native[2])
        self.assertEqual(self.inventory(area), before)

    def test_unsupported_plans_handoff_without_output_or_writes(self):
        def choose(wanted):
            return tuple(flag.replace("--without-", "--with-") if flag == f"--without-{wanted}" else flag
                         for flag in APPLY)

        for args, tools, signed_in in (
            (APPLY[:-1], LOCAL_TOOLS, True),
            (choose("hooks"), LOCAL_TOOLS, True),
            (choose("unlazy"), LOCAL_TOOLS, True),
            (choose("orca"), LOCAL_TOOLS, True),
            (APPLY, LOCAL_TOOLS[1:], True),
            (APPLY, LOCAL_TOOLS, False),
        ):
            with self.subTest(args=args, tools=tools, signed_in=signed_in):
                area, root, env = self.fixture(tools=tools, signed_in=signed_in)
                before = self.inventory(area)
                status, stdout, stderr = self.run_cli([self.native], args, root, env)
                self.assertEqual((status, stdout), (69, b""))
                self.assertIn(b"OAH_SOURCE_PYTHON_INVALID", stderr)
                self.assertEqual(self.inventory(area), before)
