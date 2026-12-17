import io
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor

REPO = Path(__file__).resolve().parents[1]
PIN = "a02ace8a61a86562eced2d32a093739584f47150"
WORKFLOW = ".github/workflows/oah-ci.yml"
GO = {"go.mod": b"module sample\n"}
NODE = {"package.json": b'{"scripts":{"test":"node --test"}}\n'}
PYTHON = {"pyproject.toml": b"[tool.pytest.ini_options]\n"}
RUST = {"Cargo.toml": b"[package]\nname = 'sample'\n"}
MULTI = PYTHON | NODE | GO | RUST
YES = ("--yes",)
DRY = ("--dry-run",)
FORCE = ("--force", "--yes")


@unittest.skipUnless(os.environ.get("OAH_TEST_NATIVE_CI"), "set OAH_TEST_NATIVE_CI to the native executable")
class NativeCiParity(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.scratch = Path(cls.enterClassContext(tempfile.TemporaryDirectory(prefix="oah-ci-parity-"))).resolve()
        cls.native = [str(Path(os.environ["OAH_TEST_NATIVE_CI"]).resolve(strict=True))]
        cls.oracle = [sys.executable, "-B", "-m", "oah"]
        archive = subprocess.check_output(["git", "archive", PIN, "src/oah"], cwd=REPO)
        with tarfile.open(fileobj=io.BytesIO(archive)) as source:
            source.extractall(cls.scratch, filter="data")
        cls.env = {
            key: value for key, value in os.environ.items()
            if not key.startswith(("GIT_", "OAH_", "PYTHON", "OPEN_AGENT_HARNESS_"))
        }
        cls.env.update(PYTHONPATH=str(cls.scratch / "src"), PYTHONIOENCODING="utf-8",
                       PYTHONUTF8="1", GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
                       OPEN_AGENT_HARNESS_PYTHON="missing-python")

    def fixture(self, engine, files, *, git=True, setup=None):
        area = Path(self.enterContext(tempfile.TemporaryDirectory(dir=self.scratch, prefix=engine))).resolve()
        root = area / "sample project"
        root.mkdir()
        home = area / "home"
        home.mkdir()
        env = dict(self.env, GIT_CEILING_DIRECTORIES=str(area), OAH_HOME=str(home))
        if git:
            subprocess.run(["git", "init", "-q", "--template="], cwd=root, env=env, check=True, timeout=30)
        for name, data in files.items():
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        if setup is not None:
            setup(root)
        return root, env

    def normalize(self, data: bytes, root: Path) -> bytes:
        escaped_root = repr(str(root))[1:-1].encode()
        return (data.replace(escaped_root, b"<fixture>")
                .replace(os.fsencode(root), b"<fixture>")
                .replace(root.as_posix().encode(), b"<fixture>"))

    def snapshot(self, root):
        result = {}
        for parent, dirs, files in os.walk(root):
            for name in dirs + files:
                path = Path(parent) / name
                relative = path.relative_to(root).as_posix()
                if path.is_symlink() or (hasattr(path, "is_junction") and path.is_junction()):
                    result[relative] = ("link", self.normalize(os.fsencode(os.readlink(path)), root))
                    if name in dirs:
                        dirs.remove(name)
                elif path.is_dir():
                    result[relative] = ("dir",)
                else:
                    result[relative] = ("file", path.read_bytes())
        return result

    def compare(self, files, args, *, answers="", git=True, subdir=".", setup=None):
        results = []
        for engine, command in (("oracle", self.oracle), ("native", self.native)):
            root, env = self.fixture(engine, files, git=git, setup=setup)
            before = self.snapshot(root)
            result = subprocess.run(
                [*command, *args], cwd=root / subdir, env=env, input=answers.encode(),
                capture_output=True, timeout=45,
            )
            after = self.snapshot(root)
            delta = {path: after.get(path) for path in before.keys() | after.keys()
                     if before.get(path) != after.get(path)}
            results.append((result.returncode, self.normalize(result.stdout, root),
                            self.normalize(result.stderr, root), delta))
            self.assertEqual(list(Path(env["OAH_HOME"]).iterdir()), [])
        self.assertEqual(*results)
        return results[1]

    def compare_init(self, files, flags=(), **kwargs):
        return self.compare(files, ("ci", "init", *flags), **kwargs)

    def test_parser(self):
        for args in (
            ("ci",), ("ci", "--help"), ("ci", "init", "--help"), ("ci", "other"),
            ("ci", "init", "--os"), ("ci", "init", "--yes=1"),
            ("ci", "init", "--unknown", "extra"), ("ci", "init", "--", "extra"),
        ):
            with self.subTest(args=args):
                self.compare({}, args, git=False)

    def test_detection_and_runner_selection(self):
        for files in (
            GO, NODE, PYTHON, RUST, MULTI, {},
            {"package.json": b'\xef\xbb\xbf{\r\n"scripts":{"test":"npm test"}\r\n}'},
            {"package.json": b'{"scripts":{"test":"  "}}', "pyproject.toml": b"[broken"},
            {"tests/sub/test_pack.py": b"", "tests/test-bad.py": b""},
            {"requirements.txt": b"requests\n", "requirements-dev.txt": b"PyTest-Cov>=3\n",
             "pyproject.toml": b"[project]\nname = 'sample'\n", "tests/test_example.py": b""},
            {"setup.cfg": b"[tool:pytest]\r\ntestpaths = tests\r\n"},
            {"pyproject.toml": b"[project.optional-dependencies]\nci = ['PYTEST==8']\n"},
            {"pyproject.toml": b"[dependency-groups]\nci = ['pytestish']\n", "tests/test_\u00e9.py": b""},
            {"tests/test_inside.py": b"", "test_root.py": b""},
            {"tests/__init__.py": b"", "tests/test_inside.py": b""},
        ):
            with self.subTest(files=sorted(files)):
                self.assertEqual(self.compare_init(files, (*DRY, "--os", " Windows,LINUX,macos,windows"))[3], {})
        self.compare_init(GO, DRY)
        self.compare_init(GO | {"pkg/a.go": b"package pkg\n"}, YES, subdir="pkg")

    def test_interactive_selection_and_confirmation(self):
        for files, answers in (
            (GO, "\ny\n"), (GO, "yes\nn\n"), (GO, "\n"), (GO, ""),
            (GO, "no\nmake check\nyes\n"), (GO, "no\n\nyes\n"),
            ({}, "make check\ny\n"), ({}, "\ny\n"), ({}, ""),
            (MULTI, "2\ny\n"), (MULTI, "０３\r\nyes\r\n"), (MULTI, "5\n"),
            (MULTI, "y'n\n"), (MULTI, ""),
        ):
            with self.subTest(files=sorted(files), answers=answers):
                self.compare_init(files, ("--os", "windows"), answers=answers)
        self.compare_init(MULTI, YES)
        self.compare_init(MULTI, ("--test-command", '  make test # "literal" & | {x}  ', *YES))

    def test_config_and_invalid_values(self):
        for config in (
            b"[ci]\nos = ['windows','linux']\ntest_command = 'make check'\n",
            b"[ci]\nos = []\ntest_command = ''\n[other]\nunknown = true\n",
            b"[ci]\nfoo = 1\n", b"[ci]\nos = 'linux'\n", b"[ci]\nos = ['beos']\n",
            b"[ci]\nos = [1]\n", b"[ci]\ntest_command = '  '\n",
            b"[ci]\ntest_command = \"a\\nb\"\n", b"[ci]\ntest_command = true\n", b"[ci",
        ):
            with self.subTest(config=config):
                files = GO | {".oah/config.toml": config}
                self.compare_init(files, YES)
                self.compare_init(files, ("--os", "macos", "--test-command", "make other", *DRY))
        for name in ("", ",", "macos,beos"):
            self.compare_init(GO, ("--os", name, *YES))
        for command in ("", "  ", "a\nb", "a\rb", "a\tb", "a\u200db", "a\u2028b", "echo $" "{{ github.ref }}"):
            self.compare_init(GO, ("--test-command", command, *YES))
        self.compare_init({}, YES, git=False)

    def test_diff_overwrite_and_idempotence(self):
        flags = ("--os", "windows")
        for original in (b"name: mine\r\n", b"name: mine", b"", b"name: mine\rnew line\r"):
            files = GO | {WORKFLOW: original}
            with self.subTest(original=original):
                self.assertEqual(self.compare_init(files, (*flags, *DRY, *FORCE))[3], {})
                self.assertEqual(self.compare_init(files, (*flags, *YES))[3], {})
                self.assertEqual(self.compare_init(files, flags, answers="\nn\n")[3], {})
                self.compare_init(files, (*flags, "--force"), answers="\nyes\n")
                self.compare_init(files, (*flags, *FORCE))
        generated = self.compare_init(GO, (*flags, *YES))[3][WORKFLOW][1]
        self.assertNotIn(b"\r", generated)
        for line_end in (generated, generated.replace(b"\n", b"\r\n")):
            self.assertEqual(self.compare_init(GO | {WORKFLOW: line_end}, (*flags, *YES))[3], {})
        modified = generated.replace(b"name: oah-ci", b"name: existing").replace(b"git history", b"repository history")
        modified = modified.replace(b"ubuntu-latest", b"macos-latest").replace(b"no-banner", b"verbose")
        self.compare_init(GO | {WORKFLOW: modified}, (*flags, *DRY))

    def test_invalid_targets(self):
        for files in ({f"{WORKFLOW}/file": b""}, {WORKFLOW: b"name: \xff\n"}):
            self.assertEqual(self.compare_init(GO | files, FORCE)[3], {})

    def test_regular_file_blocking_workflow_parent(self) -> None:
        for parent in (".github", ".github/workflows"):
            for flags, answers, windows_code in ((DRY, "", 0), ((), "\nn\n", 1), (FORCE, "", 69)):
                with self.subTest(parent=parent, flags=flags):
                    code, out, err, delta = self.compare_init(GO | {parent: b"keep me\n"}, flags, answers=answers)
                    self.assertEqual((code, delta), (windows_code if os.name == "nt" else 69, {}))
                    preview = f"----- {WORKFLOW} (new file) -----".encode()
                    self.assertEqual(preview in out, os.name == "nt")
                    if os.name != "nt":
                        self.assertIn(b"OAH_CI_TARGET_INVALID:", err)
                    elif flags == FORCE:
                        self.assertIn(b"OAH_STATE_IO:", err)
                        self.assertIn(b"[WinError 183]", err)
                        blocked_path = str(Path("<fixture>") / parent)
                        self.assertIn(repr(blocked_path)[1:-1].encode(), err)

    def test_link_targets(self):
        for location in (".github", ".github/workflows", WORKFLOW):
            def link(root):
                path = root / location
                path.parent.mkdir(parents=True, exist_ok=True)
                destination = root / "unrelated"
                if location == WORKFLOW:
                    destination.write_bytes(b"leave me alone\n")
                else:
                    destination.mkdir()
                try:
                    path.symlink_to(destination, target_is_directory=location != WORKFLOW)
                except OSError as exc:
                    self.skipTest(f"symlinks unavailable: {exc}")

            with self.subTest(location=location):
                code, _, err, delta = self.compare_init(GO, FORCE, setup=link)
                self.assertEqual((code, delta), (69, {}))
                self.assertIn(b"is a link", err)

    @unittest.skipUnless(os.name == "nt", "junctions require Windows")
    def test_junction_targets(self):
        for location in (".github", ".github/workflows"):
            def junction(root):
                path = root / location
                path.parent.mkdir(parents=True, exist_ok=True)
                destination = root / "unrelated"
                destination.mkdir()
                subprocess.run(["cmd.exe", "/d", "/c", "mklink", "/J", str(path), str(destination)],
                               check=True, capture_output=True, timeout=30)

            with self.subTest(location=location):
                code, _, err, delta = self.compare_init(GO, FORCE, setup=junction)
                self.assertEqual((code, delta), (69, {}))
                self.assertIn(b"is a link", err)

    def test_target_changed_while_awaiting_confirmation(self):
        for initial in ({}, {WORKFLOW: b"name: original\n"}):
            for engine, command in (("oracle", self.oracle), ("native", self.native)):
                with self.subTest(engine=engine, existing=bool(initial)):
                    root, env = self.fixture(engine, GO | initial)
                    args = [*command, "ci", "init", "--os", "windows", "--test-command", "make test"]
                    with subprocess.Popen(args, cwd=root, env=env, stdin=subprocess.PIPE,
                                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
                        stdout = proc.stdout
                        assert stdout is not None

                        def read_prompt(stream=stdout):
                            output = bytearray()
                            while not output.endswith(b"[y/N] "):
                                byte = stream.read(1)
                                if not byte:
                                    break
                                output.extend(byte)
                            return output

                        with ThreadPoolExecutor(1) as reader:
                            try:
                                self.assertTrue(reader.submit(read_prompt).result(timeout=30).endswith(b"[y/N] "))
                            except BaseException:
                                proc.kill()
                                proc.wait(timeout=30)
                                raise
                        workflow = root / WORKFLOW
                        workflow.parent.mkdir(parents=True, exist_ok=True)
                        workflow.write_bytes(b"name: concurrent edit\n")
                        _, stderr = proc.communicate(b"y\n", timeout=30)
                    self.assertEqual(proc.returncode, 1)
                    self.assertIn(b"OAH_CI_CHANGED", stderr)
                    self.assertEqual(workflow.read_bytes(), b"name: concurrent edit\n")
                    self.assertEqual(list(workflow.parent.iterdir()), [workflow])


if __name__ == "__main__":
    unittest.main()
