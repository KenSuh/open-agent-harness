from __future__ import annotations

import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

from tools.conformance import rust_port_phase0 as phase


class PhaseZero(unittest.TestCase):
    def test_documented_pins_match_verifier(self):
        doc = (phase.ROOT / "PORTING.md").read_text(encoding="utf-8")
        for digest in (*phase.INPUTS.values(), *phase.SOURCE.values(), phase.SOURCE_MANIFEST,
                       phase.BASE, phase.UPSTREAM, phase.BEAUTIFUL):
            self.assertIn(digest, doc)

    def test_canonical_source_contract(self):
        cases = phase.cases()
        raw = (phase.FIXTURES / "contract.json").read_bytes()
        proof = json.loads(raw)
        self.assertEqual(phase.canonical(proof), raw)
        self.assertEqual(phase.canonical(cases), (phase.FIXTURES / "cases.json").read_bytes())
        self.assertEqual(proof["base"], phase.BASE)
        self.assertEqual(proof["unit"]["test"], phase.TEST)
        self.assertEqual(len(proof["unit"]["answers"]), 12)
        app = proof["app"]
        self.assertEqual(set(cases), set(app))
        self.assertEqual(app["version"]["stdout"], "oah 1.7.13\n")
        self.assertEqual(app["hook-refusal"]["status"], 2)
        self.assertTrue(app["hook-refusal"]["stderr"].startswith("OAH_HOOK_UNKNOWN:"))
        path = ".claude/settings.local.json"
        backup = app["install"]["created"][path + ".oah.bak"]
        self.assertEqual(backup["text"], cases["install"]["files"][path])
        self.assertEqual(backup["mode"], "0644")
        self.assertIn("\r\n", app["install"]["modified"][path]["text"])
        self.assertEqual(app["uninstall"]["deleted"], [path])
        for layer in phase.layers("contract.json", raw):
            phase.private_check(layer)

    def test_refuse_changed_input_before_running_tools(self):
        with patch.object(Path, "read_bytes", return_value=b"{}"), patch.object(phase, "capture") as run:
            with self.assertRaises(phase.Refused):
                phase.cases()
            with self.assertRaises(phase.Refused):
                phase.unpack(Path("."), Path("."))
            run.assert_not_called()

    def test_manifest_rejects_archive_member_changes_independently_of_transport(self):
        files = [("Cargo.toml", b"[package]\n"), ("src/process.rs", b"fn main() {}\n")]
        hashes = {name: hashlib.sha256(data).hexdigest() for name, data in files}
        manifest = (json.dumps(hashes, sort_keys=True, indent=2) + "\n").encode()

        def pack(rows):
            transport = io.BytesIO()
            with tarfile.open(fileobj=transport, mode="w:gz") as tar:
                for name, data in rows:
                    entry = tarfile.TarInfo(f"rust-anything-{phase.UPSTREAM}/{name}")
                    entry.size = len(data)
                    tar.addfile(entry, io.BytesIO(data))
            return transport.getvalue()

        with patch.object(phase, "SOURCE", {"Cargo.toml": hashes["Cargo.toml"]}), \
                patch.object(phase, "SOURCE_MANIFEST", hashlib.sha256(manifest).hexdigest()):
            self.assertEqual(phase.verified_source(pack(list(reversed(files)))), dict(files))
            variations = {
                "changed": (files[:1] + [(files[1][0], b"changed")], "manifest mismatch"),
                "omitted": (files[:1], "manifest mismatch"),
                "extra": (files + [("src/extra.rs", b"extra")], "manifest mismatch"),
                "duplicate": (files + files[1:], "duplicate upstream archive path"),
            }
            for variant, (rows, diagnostic) in variations.items():
                with self.subTest(variant=variant), self.assertRaisesRegex(phase.Refused, diagnostic):
                    phase.verified_source(pack(rows))

    def test_private_layers_refused_without_echoing_the_value(self):
        forbidden = "/" + "Us" + "ers/synthetic-private/project"
        escaped = json.dumps(forbidden).replace("/", r"\u002f")
        surrogate = forbidden + "\ud800"
        units = [ord(character) for character in surrogate]
        probes = [
            ("stderr", forbidden.encode()),
            ("cases.jsonl", json.dumps({"from": escaped}).encode()),
            ("stderr", escaped[1:-1].encode()),
            ("files.json", json.dumps({"bytes": {"nested": forbidden.encode().hex()}}).encode()),
            ("unit.json", json.dumps({"$bytes": list(forbidden.encode())}).encode()),
            ("unit.json", json.dumps({"$codepoints": units}).encode()),
            ("unit.json", json.dumps({"$utf16": units}).encode()),
            ("unit.json", json.dumps({"$path": {"$bytes": list(escaped.encode())}}).encode()),
            ("case.toml", ("value = " + escaped).encode()),
        ]
        for name, raw in probes:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as directory:
                stream = io.StringIO()
                with contextlib.redirect_stdout(stream), contextlib.redirect_stderr(stream), \
                        patch.object(phase, "gitleaks") as scanner:
                    with self.assertRaisesRegex(phase.Refused, "^private recording refused$"):
                        phase.scan(Path(directory), [(name, raw)], "gitleaks")
                    self.assertFalse(stream.getvalue(), "private scan emitted output")
                    scanner.assert_called_once_with("gitleaks", Path(directory) / "negative", negative=True)

    def test_valid_surrogate_text_is_preserved_through_nested_decoding(self):
        text = "before\ud800\u2028\U0001f643after"
        raw_bytes = text.encode("utf-16-le", "surrogatepass")
        units = [int.from_bytes(raw_bytes[i:i + 2], "little") for i in range(0, len(raw_bytes), 2)]
        for value in (
            {"$utf16": units},
            {"$codepoints": list(map(ord, text))},
            text,
        ):
            raw = json.dumps({"wrapped": json.dumps(value)}).encode()
            self.assertIn(text, list(phase.layers("case.jsonl", raw)))
        jsonl = '"line one"\r\n"line\u2028two"\n'.encode()
        self.assertIn("line\u2028two", list(phase.layers("case.jsonl", jsonl)))

    def test_uninspectable_or_malformed_recording_text_is_refused(self):
        probes = [b'{"$path":{"$utf16":[65]}}', b'{"$future_encoding":[65]}', b'{"$sha256":"opaque"}',
                  b'{"bytes":{"name":"odd"}}', b'{"body_base64":true,"body":"YWJj"}']
        for marker, limit in (("$bytes", 255), ("$utf16", 65535), ("$codepoints", 1114111)):
            probes.extend(json.dumps({marker: value}).encode()
                          for value in (65, [True], [65.0], [-1], [limit + 1], [[65]]))
        for raw in probes:
            with self.assertRaisesRegex(phase.Refused, "(malformed|unsupported) recording"):
                list(phase.layers("case.json", raw))
        for raw in (b"\xff", b"a\x00b", b"\xff\xfea"):
            with self.assertRaisesRegex(phase.Refused, "unreadable recording text"):
                list(phase.layers("stdout", raw))

    @unittest.skipUnless(shutil.which("gitleaks"), "requires the Phase 0A gitleaks detector")
    def test_gitleaks_detects_tokens_in_decoded_text_next_to_a_surrogate(self):
        marker = "gl" + "pat-" + hashlib.sha256(b"phase zero scanner canary").hexdigest()[:20]
        phase.private_check(marker)
        units = [0xD800, *map(ord, marker), 0xDC00]
        probes = [
            ("case.jsonl", json.dumps({"nested": json.dumps({"$utf16": units})}).encode()),
            ("case.json", json.dumps({"$codepoints": units}).encode()),
            ("stdout", ("\ud800" + marker + "\udc00").encode("utf-16", "surrogatepass")),
        ]
        for name, raw in probes:
            with tempfile.TemporaryDirectory() as directory:
                stream = io.StringIO()
                with contextlib.redirect_stdout(stream), contextlib.redirect_stderr(stream):
                    with self.assertRaisesRegex(phase.Refused, "^gitleaks failed or refused recording$"):
                        phase.scan(Path(directory), [(name, raw)], shutil.which("gitleaks"))
                self.assertFalse(stream.getvalue(), "detector emitted output")

    def test_duplicate_keys_cannot_hide_an_earlier_value(self):
        raw = b'{"case":{"text":"first","t\\u0065xt":"second"}}'
        with self.assertRaisesRegex(phase.Refused, "duplicate recording key"):
            list(phase.layers("case.jsonl", raw))

    def test_scan_requires_detector_and_clean_scan(self):
        for codes in ([0], [31, 1], [31, 31], [31, 0]):
            with self.subTest(codes=codes), tempfile.TemporaryDirectory() as directory:
                with patch.object(phase, "capture", side_effect=[subprocess.CompletedProcess([], c) for c in codes]):
                    if codes == [31, 0]:
                        result = phase.scan(Path(directory), [("stdout", b"ok")], "gitleaks")
                        self.assertEqual(result["gitleaks"], "clean")
                    else:
                        with self.assertRaises(phase.Refused):
                            phase.scan(Path(directory), [("stdout", b"ok")], "gitleaks")

    def test_exact_record_checks_stderr_and_deletion(self):
        with tempfile.TemporaryDirectory() as directory:
            scratch = Path(directory)
            root = scratch / "app/rust/app-cases"
            root.mkdir(parents=True)
            (root / "case.toml").write_bytes(b"args = []\nstatus.code = 2\n")
            (root / "case.stdout").write_bytes(b"")
            (root / "case.stderr").write_bytes(b"refused\r\n")
            case = {"args": []}
            expected = {"status": 2, "stdout": "", "stderr": "refused\n", "created": {}, "modified": {},
                        "deleted": []}
            with self.assertRaisesRegex(phase.Refused, "stream mismatch"):
                phase.check_record(scratch, "case", case, expected)
            expected["stderr"] = "refused\r\n"
            expected["deleted"] = ["file"]
            with self.assertRaisesRegex(phase.Refused, "file effect mismatch"):
                phase.check_record(scratch, "case", case, expected)

    def test_capture_preserves_stream_bytes_and_reports_spawn_failure(self):
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            program = (
                "import sys\n"
                "sys.stdout.buffer.write(sys.stdin.buffer.read())\n"
                "sys.stderr.buffer.write(b'refused\\n')\n"
                "sys.exit(7)\n"
            )
            result = phase.capture([sys.executable, "-I", "-S", "-c", program], cwd=work, env={}, data=b"ok\r\n",
                                   timeout=5)
            self.assertEqual((result.returncode, result.stdout, result.stderr), (7, b"ok\r\n", b"refused\n"))
            with self.assertRaises(FileNotFoundError):
                phase.capture([str(work / "absent")], cwd=work, env={}, timeout=5)

    @unittest.skipUnless(sys.platform == "darwin", "macOS recorder process groups")
    def test_timeout_reaps_leader_and_stops_pipe_holders_in_both_groups(self):
        program = """
import json, os, signal
from pathlib import Path

pids = [os.getpid()]
for separate in (False, True):
    pid = os.fork()
    if pid == 0:
        if separate:
            os.setpgid(0, 0)
        signal.pause()
        os._exit(1)
    pids.append(pid)
Path("pids.json").write_text(json.dumps(pids))
"""
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            live = []
            try:
                with self.assertRaisesRegex(phase.Refused, "^subprocess timed out \\(details redacted\\)$"):
                    phase.capture([sys.executable, "-I", "-S", "-c", program], cwd=work, env={}, timeout=2)
            finally:
                if (work / "pids.json").exists():
                    pids = json.loads((work / "pids.json").read_bytes())
                    for pid in pids:
                        with contextlib.suppress(ProcessLookupError):
                            os.kill(pid, 0)
                            live.append(pid)
                            os.kill(pid, signal.SIGKILL)
            self.assertTrue((work / "pids.json").exists(), "both descendants must have started")
            self.assertFalse(live, "a process survived until fixture removal")

    def test_dangling_configuration_markers_are_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            parent = Path(directory)
            work = parent / "work"
            work.mkdir()
            lstat = Path.lstat

            def lstat_in_fixture(path: Path) -> os.stat_result:
                if not path.is_relative_to(parent):
                    raise FileNotFoundError(path)
                return lstat(path)

            with patch.object(Path, "lstat", lstat_in_fixture):
                for name in (".git", ".oah", ".cargo"):
                    with self.subTest(marker=name):
                        marker = parent / name
                        marker.symlink_to("missing")
                        with self.assertRaisesRegex(phase.Refused, "^scratch has a configured ancestor$"):
                            phase.require_clean_ancestors(work)
                        marker.unlink()
                phase.require_clean_ancestors(work)

    def test_recordings_refuse_links_before_opening_recording_data(self):
        for location in ("unit/.rust-anything/driver.py", "app/rust", "app/rust/app-cases/case.stdout",
                         "app/rust/app-cases/case.removed", "checks/case-out", "app/inputs.jsonl"):
            with self.subTest(location=location), tempfile.TemporaryDirectory() as directory:
                lab = Path(directory) / "lab"
                scratch = lab / "scratch"
                path = scratch / location
                path.parent.mkdir(parents=True)
                outside = lab.parent / "outside-synthetic"
                outside.write_bytes(b"outside-file-canary")
                target = outside if path.suffix in (".stdout", ".py", ".jsonl") else outside.with_suffix(".missing")
                path.symlink_to(target)
                with patch.object(Path, "read_bytes", side_effect=AssertionError("opened before validating links")):
                    with self.assertRaisesRegex(phase.Refused, "^unexpected link or recording file type$"):
                        phase.recordings(lab)

    def test_apple_temp_path_spellings_are_refused_with_a_constant_diagnostic(self):
        for prefix in ("/var/folders/", "/private/var/folders/"):
            with self.assertRaisesRegex(phase.Refused, "^private recording refused$"):
                phase.private_check(prefix + "synthetic/example/T/probe")

    @unittest.skipUnless(sys.platform == "darwin" and sys.version_info[:2] == (3, 11), "Phase 0A CLI platform")
    def test_cli_redacts_unexpected_decode_error_and_cleans_up(self):
        program = """
import json, sys
from pathlib import Path
from unittest.mock import patch

checkout, fixture, action = sys.argv[1:]
sys.path.insert(0, checkout)
from tools.conformance import rust_port_phase0 as phase

work_path = Path(fixture) / "work-path"
def broken_recording(work, *_):
    work_path.write_text(str(work), encoding="utf-8")
    if action == "interrupt":
        raise KeyboardInterrupt
    raw = b"[" * 2000 + json.dumps("malformed-recording-canary").encode() + b"]" * 2000
    name = work / "local-recording.json"
    name.write_bytes(raw)
    list(phase.layers(name.name, name.read_bytes()))

sys.argv = [phase.__file__, "--inputs", fixture, "--cargo-bin", fixture, "--gitleaks", "/absent",
            "--proof", str(Path(fixture) / "proof.json")]
with patch.object(phase, "unpack"), patch.object(phase, "build"), patch.object(phase, "verify", broken_recording):
    phase.cli()
"""
        for action, status, stderr in (
            ("malformed", 1, (phase.REFUSAL + "\n").encode()),
            ("interrupt", 130, b""),
        ):
            with self.subTest(action=action), tempfile.TemporaryDirectory() as directory:
                work = Path(directory)
                result = subprocess.run(
                    [sys.executable, "-I", "-S", "-B", "-c", program, str(phase.ROOT), str(work), action],
                    capture_output=True, timeout=10,
                )
                scratch = Path((work / "work-path").read_text(encoding="utf-8"))
                output = result.stdout + result.stderr
                for canary in (str(scratch), str(phase.ROOT), "local-recording.json", "malformed-recording-canary",
                               "Traceback"):
                    self.assertFalse(canary.encode() in output, "CLI emitted private diagnostic content")
                self.assertEqual((result.returncode, result.stdout, result.stderr), (status, b"", stderr))
                self.assertFalse(scratch.exists())
                self.assertFalse((work / "proof.json").exists())

    @unittest.skipUnless(sys.platform == "darwin", "macOS sandbox-exec")
    def test_python_runtime_profile_denies_unrelated_homebrew_sibling(self):
        with tempfile.TemporaryDirectory(dir="/private/tmp") as directory:
            parent = Path(directory)
            lab = parent / "lab"
            env = phase.environment(lab)
            result = phase.execute(lab, env, lab / "scratch",
                                   ["python3", "-S", "-c", "import hashlib, sqlite3, ssl; print('python ready')"])
            self.assertEqual((result.returncode, result.stdout, result.stderr), (0, b"python ready\n", b""))

            cellar = parent / "Cellar"
            runtime = cellar / "python@3.11/fixture"
            allowed = runtime / "probe.txt"
            sibling = cellar / "other-package/fixture/probe.txt"
            for file in (allowed, sibling, parent / "opt/openssl@3/lib/libssl.3.dylib",
                         parent / "opt/openssl@3/lib/libcrypto.3.dylib", parent / "opt/sqlite/lib/libsqlite3.dylib"):
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_bytes(b"runtime-probe")
            launcher = lab / "tools/bin/python3"
            launcher.unlink()
            launcher.symlink_to("/bin/cat")
            with patch.object(sys, "base_prefix", str(runtime)):
                good = phase.execute(lab, env, lab / "scratch", ["python3", str(allowed)])
                denied = phase.execute(lab, env, lab / "scratch", ["python3", str(sibling)])
            self.assertEqual((good.returncode, good.stdout), (0, b"runtime-probe"))
            self.assertNotEqual(denied.returncode, 0)
            self.assertFalse(denied.stdout, "sandbox exposed the sibling contents")

    @unittest.skipUnless(sys.platform == "darwin", "macOS sandbox-exec")
    def test_isolation_denies_host_reads_writes_and_network(self):
        with tempfile.TemporaryDirectory(dir="/private/tmp") as folder:
            parent = Path(folder)
            (parent / "outside").write_bytes(b"synthetic")
            lab = parent / "lab"
            with patch.dict(os.environ, {"OAH_STATE_DIR": "outside", "GIT_CONFIG_COUNT": "1", "PHASE_CANARY": "1"}):
                env = phase.environment(lab)
            self.assertEqual(env["PATH"], str(lab / "tools/bin"))
            self.assertEqual(env["GIT_CONFIG_GLOBAL"], os.devnull)
            self.assertFalse({"PHASE_CANARY", "GIT_CONFIG_COUNT", "OAH_STATE_DIR"} & env.keys())
            probe = """
import os, socket
from pathlib import Path
for action in (lambda: Path("../../outside").read_bytes(),
               lambda: (Path(os.environ["HOME"]) / "forbidden").write_bytes(b"x"),
               lambda: socket.socket().bind(("127.0.0.1", 0))):
    try:
        action()
    except PermissionError:
        continue
    raise SystemExit(1)
"""
            result = phase.execute(lab, env, lab / "scratch", ["python3", "-c", probe])
            self.assertEqual(result.returncode, 0)
            git = phase.execute(lab, env, lab / "scratch", ["git", "-C", str(lab / "scratch"), "unknown-query"])
            self.assertEqual(git.returncode, 69)
