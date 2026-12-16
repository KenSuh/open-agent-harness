import io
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


@unittest.skipUnless(NATIVE and os.name == "posix", "set OAH_TEST_NATIVE_INIT on a POSIX host")
class NativeInitParity(unittest.TestCase):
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

    def fixture(self, files=None, *, repository=True, commit=False, worktree=False, tools=(), git=True):
        area = Path(self.enterContext(tempfile.TemporaryDirectory(dir=self.scratch))).resolve()
        main = area / "main project"
        home = area / "home"
        executables = area / "bin"
        for directory in (main, home, executables):
            directory.mkdir()
        if git:
            (executables / "git").symlink_to(self.git)
        for tool in tools:
            program = executables / tool
            program.write_text(f'#!/bin/sh\n: > "{area}/unexpected-tool-execution"\nexit 99\n')
            program.chmod(0o700)
        env = {
            "HOME": str(home), "OAH_HOME": str(home), "PATH": str(executables), "LC_ALL": "C",
            "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
            "GIT_CEILING_DIRECTORIES": str(area), "OPEN_AGENT_HARNESS_PYTHON": str(area / "missing/python3"),
        }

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

    def run_cli(self, cmd, args, cwd, env):
        result = subprocess.run([*cmd, *args], cwd=cwd, env=env, stdin=subprocess.DEVNULL,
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
