"""Rebuild the reviewed recorder and check the v1.7.13 source contract. See PORTING.md."""
from __future__ import annotations

import argparse
from contextlib import suppress
import hashlib
import io
from itertools import chain
import json
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import tomllib
import venv

ROOT = Path(__file__).resolve().parents[2]
if __name__ == "__main__":
    sys.path.insert(0, str(ROOT))
from tools.privacy_scan import scan_text

FIXTURES = ROOT / "conformance/v1.7.13"
BASE = "df7302196630eeb2b2798af5c25956505d221f6a"
UPSTREAM = "f30047fe935e2aabc672bab1b582740322364b7c"
BEAUTIFUL = "355776404b0a115df476401f86e3cbe2bc9cd15d"
ARCHIVE = f"rust-anything-{UPSTREAM[:12]}.tar.gz"
INPUTS = {
    ARCHIVE: "0d1bc96800e50cdd3c8a8a4e9c426c605842cc2a410434dbea2466d074788e51",
    f"beautifulrust-license-{BEAUTIFUL[:12]}.txt": "fe7214bea08bfb3d6b8c34841b54f7bc8ee84b080c83888aed9b0df321705d7c",
    f"beautifulrust-rust-port-{BEAUTIFUL[:12]}.md": "f7c8ee4f328ae52086245b4ef628a9ed5d8f306c4dbee7f41551871cac93d073",
    f"beautifulrust-rust-review-{BEAUTIFUL[:12]}.md": "50d381f9774bda9a674fe93e47fcd62cb688f95f20dd258cfd2d73b49aa795f7",
}
SOURCE = {
    "Cargo.toml": "910fe02be64ad127a30d2dc37e9896ecad3fa4498eaa6627f739402da10f04cc",
    "Cargo.lock": "e831c4b0b8ba9712ff439409f797650442a62bac9d27af5cc249fb5adc3e4d9c",
    "LICENSE-MIT": "f7c6d76768cf5bdcd8fbc9f4df6b040789ed9802707e49987dd8357a6bd92759",
    "src/main.rs": "d8b4e8167f8f730d85866d4202f21f980e798eb8a48cebd41b7b1004c79fcedd",
    "src/app.rs": "c0e966156570e5f493502719ec4f9214de46c92e461e1cd1895b0a3fe701a2bd",
    "src/front_door.rs": "df44300ca75e99c03c69029b2e70d7f6193cd8c7c96747adb29d7fd5f54ddbb2",
    "src/from_tests.rs": "0851bdb3d78c860ee7b289e0082c71000b0806cafa2a7de1cd3aca9ec177671b",
    "src/harness_py.rs": "1aa2e8d1511aa780ab07f6ef0f14004df69f2d080f093e41cf2abc5236fd82e5",
    "skills/rust-anything/SKILL.md": "2e77ad3c28e55ff668c27933f4765329ce76f113a457a94ada674ff2a1974ae8",
    "skills/rust-anything/whole-app.md": "922ce85492f3a47eac0204c0f3a6eb52d047a61da7436ebf4dbfacca97cae9a9",
    "skills/rust-anything/languages/python.md": "c33cfd14161b25c23459df282f4ef86c1a920b3ab1f6e718f1c0890b7989f621",
}
SOURCE_MANIFEST = "c644bf0c3fa1218ad1cf207c9014277474ab2253dd29194e5e7252dd1499382f"
SOURCE_DOCS = {"CONTRIBUTING.md", "docs/inputs.md", "docs/STATUS.md", "docs/types.md"}
TEST = "tests.test_scope.OverlapTest.test_overlap_table"
ORIGINAL = ["python3", "-S", "-m", "oah"]
EXEC_TIMEOUT = 90
COMMAND_TIMEOUT = 15
CASE_TIMEOUT = 10
REFUSAL = "Phase 0 input, tool or recording error (details redacted)"
NO_CONFIG = {"GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "GIT_NO_REPLACE_OBJECTS": "1",
             "GIT_NO_LAZY_FETCH": "1", "GIT_TERMINAL_PROMPT": "0"}


class Refused(Exception):
    """Only constant diagnostics may cross the recording boundary."""


def require(ok, message):
    if not ok:
        raise Refused(message)


def pinned(path, digest):
    data = path.read_bytes()
    require(hashlib.sha256(data).hexdigest() == digest, "input SHA-256 mismatch")
    return data


def cases():
    # Pin the entire invocation list, including paths. Upstream also accepts arbitrary env and argv.
    return json.loads(pinned(FIXTURES / "cases.json",
                             "b85ff8c13eb8d426ad2bd1a166a8d4f2ec8bace0af98b1ec9fd75b8697555bce"))


def verified_source(transport: bytes) -> dict[str, bytes]:
    prefix = f"rust-anything-{UPSTREAM}"
    seen: set[str] = set()
    files: dict[str, bytes] = {}
    with tarfile.open(fileobj=io.BytesIO(transport), mode="r:gz") as archive:
        for entry in archive:
            parts = entry.name.split("/")
            require(parts[0] == prefix and not {".", "..", ""}.intersection(parts)
                    and "\\" not in entry.name, "invalid upstream archive path")
            require(entry.name not in seen, "duplicate upstream archive path")
            seen.add(entry.name)
            name = "/".join(parts[1:])
            if not (name in SOURCE or name in SOURCE_DOCS or name.startswith(("src/", "skills/rust-anything/"))):
                continue
            if entry.isdir() and name not in SOURCE and name not in SOURCE_DOCS:
                continue
            require(entry.isfile(), "unexpected upstream archive member")
            member = archive.extractfile(entry)
            if member is None:
                raise Refused("unreadable upstream archive member")
            with member:
                files[name] = member.read()
    manifest = {name: hashlib.sha256(data).hexdigest() for name, data in files.items()}
    require(hashlib.sha256(canonical(manifest)).hexdigest() == SOURCE_MANIFEST, "upstream source manifest mismatch")
    for name, digest in SOURCE.items():
        require(manifest.get(name) == digest, "reviewed upstream source hash mismatch")
    return files


def unpack(inputs, work):
    verified = {name: pinned(inputs / name, digest) for name, digest in INPUTS.items()}
    files = verified_source(verified[ARCHIVE])
    source = work / f"rust-anything-{UPSTREAM}"
    for name, data in files.items():
        path = source / name
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("xb") as target:
            target.write(data)
    return source


def stop_processes(process: subprocess.Popen[bytes]) -> None:
    try:
        with suppress(ProcessLookupError):
            os.killpg(process.pid, signal.SIGKILL)
        if sys.platform == "darwin":
            # rust-anything creates groups within our session. Inspect only numeric process IDs.
            deadline = time.monotonic() + 5
            while True:
                listed = subprocess.run(["/bin/ps", "-ax", "-o", "pid=,pgid="], env={}, start_new_session=True,
                                        stdin=subprocess.DEVNULL, capture_output=True, check=True, timeout=2)
                groups = set()
                for line in listed.stdout.splitlines():
                    pid, group = map(int, line.split())
                    with suppress(ProcessLookupError):
                        if pid != process.pid and os.getsid(pid) == process.pid:
                            groups.add(group)
                if not groups:
                    break
                for group in groups:
                    with suppress(ProcessLookupError):
                        os.killpg(group, signal.SIGKILL)
                require(time.monotonic() < deadline, "subprocess cleanup exceeded its deadline")
                time.sleep(0.01)
    finally:
        process.wait(timeout=5)


def capture(command, *, cwd, env, timeout, data=None):
    process = subprocess.Popen(command, cwd=cwd, env=env, start_new_session=True, umask=0o022,
                               stdin=subprocess.DEVNULL if data is None else subprocess.PIPE,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    finished = False
    try:
        stdout, stderr = process.communicate(data, timeout=timeout)
        finished = True
        return subprocess.CompletedProcess(command, process.returncode, stdout, stderr)
    except subprocess.TimeoutExpired:
        raise Refused("subprocess timed out (details redacted)") from None
    finally:
        try:
            if not finished:
                stop_processes(process)
        finally:
            for stream in (process.stdin, process.stdout, process.stderr):
                if stream is not None:
                    stream.close()


def baseline(dest):
    """Use committed blobs, bypassing worktree contents, replacement refs and checkout filters."""
    def git(*args, data=b""):
        result = capture(["/usr/bin/git", *args], cwd=ROOT, env=NO_CONFIG, data=data, timeout=30)
        require(result.returncode == 0, "unable to read committed baseline")
        return result.stdout

    rows = git("ls-tree", "-r", "-z", BASE, "--", "src/oah", "tests/__init__.py",
               "tests/helpers.py", "tests/test_scope.py").split(b"\0")[:-1]
    blobs = io.BytesIO(git("cat-file", "--batch", data=b"".join(row.split()[2] + b"\n" for row in rows)))
    for row in rows:
        mode, kind, oid, name = row.split(maxsplit=3)
        actual, blob, size = blobs.readline().split()
        require(mode == b"100644" and kind == blob == b"blob" and actual == oid, "unexpected baseline entry")
        path = dest / name.decode()
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(blobs.read(int(size)))
        require(blobs.read(1) == b"\n", "truncated baseline")


def build(source, env, *, offline=False):
    flag = "--offline" if offline else "--locked"
    result = capture(["cargo", "build", flag, "--quiet"], cwd=source, env=env, timeout=600)
    require(result.returncode == 0, f"cargo build {flag} failed (check Rust >=1.97 and locked dependencies)")


# Only the four repo_info queries are needed. No real Git or repository in the recording environment.
GIT = r"""
import os, sys
root = os.getcwd()
if sys.argv[1:3] != ["-C", root]:
    sys.exit(69)
query = tuple(sys.argv[3:])
answers = {
    ("rev-parse", "--show-toplevel"): root,
    ("rev-parse", "--path-format=absolute", "--git-common-dir"): root + "/.git",
    ("symbolic-ref", "--quiet", "--short", "HEAD"): "main",
    ("rev-parse", "--verify", "--quiet", "HEAD"): "1" * 40,
}
if query not in answers:
    sys.exit(69)
print(answers[query])
"""

# --from-tests cannot combine with --sandbox. Apply the same outer boundary to all record and replay
# processes, including the generated binary. Only scratch is writable. The oracle and tools are read-only.
PROFILE = """
(version 1)
(allow default)
(deny network*)
(deny file-read-data)
(allow file-read-data (literal "/") (subpath "/dev") (subpath "/System") (subpath "/usr/lib")
    (subpath "/usr/share") (subpath (param "RUNTIME")) (subpath (param "LAB")))
(deny file-write*)
(allow file-write* (literal "/dev/null") (subpath (param "SCRATCH")))
(deny process-exec)
(allow process-exec (literal (param "PYTHON")) (literal (param "PYTHON_APP")) (subpath (param "BIN")))
"""


def environment(lab):
    scratch, tools = lab / "scratch", lab / "tools"
    for folder in ("tmp", "app", "checks"):
        (scratch / folder).mkdir(parents=True)
    (lab / "home").mkdir()
    venv.EnvBuilder(symlinks=True, with_pip=False).create(tools)
    binary = tools / "bin"
    git = binary / "git"
    git.write_text(f"#!{binary}/python3 -I\n" + GIT, encoding="utf-8")
    git.chmod(0o755)
    home = str(lab / "home")
    return {**NO_CONFIG, "PATH": str(binary), "HOME": home, "USERPROFILE": home,
            "TMPDIR": str(scratch / "tmp"), "LANG": "C", "TZ": "UTC", "PYTHONUTF8": "1",
            "PYTHONNOUSERSITE": "1", "PYTHONDONTWRITEBYTECODE": "1", "PYTHONHASHSEED": "0",
            "PYTHONPATH": str(lab / "oracle/src"), "RUST_ANYTHING_CAPTURE_MAX_BYTES": "65536",
            "RUST_ANYTHING_COMMAND_TIMEOUT": str(COMMAND_TIMEOUT), "RUST_ANYTHING_CASE_TIMEOUT": str(CASE_TIMEOUT)}


def execute(lab, env, cwd, command):
    runtime = Path(sys.base_prefix).resolve(strict=True)
    bindings = {
        "LAB": lab, "SCRATCH": lab / "scratch", "BIN": Path(env["PATH"]),
        "PYTHON": (Path(env["PATH"]) / "python3").resolve(strict=True), "RUNTIME": runtime,
        "PYTHON_APP": runtime / "Resources/Python.app/Contents/MacOS/Python",
    }
    profile = PROFILE
    cellar = next((parent for parent in runtime.parents if parent.name == "Cellar"), None)
    if cellar is not None:
        for key, relative in (
            ("SSL", "openssl@3/lib/libssl.3.dylib"),
            ("CRYPTO", "openssl@3/lib/libcrypto.3.dylib"),
            ("SQLITE", "sqlite/lib/libsqlite3.dylib"),
        ):
            bindings[key] = (cellar.parent / "opt" / relative).resolve(strict=True)
            profile += f'\n(allow file-read-data (literal (param "{key}")))'
    args = ["/usr/bin/sandbox-exec"]
    for key, path in bindings.items():
        args.extend(("-D", f"{key}={path}"))
    return capture([*args, "-p", profile, *command], cwd=cwd, env=env, data=b"", timeout=EXEC_TIMEOUT)


def unit(run, lab):
    root = lab / "oracle"
    scratch = lab / "scratch"
    out = scratch / "unit"
    run(root, "bridge", ".", "src/oah/scope.py", "--out", str(out), "--force",
        "--keep", "normalize_scope", "--keep", "outside")
    recording_files(scratch, out)
    result = run(root, "record", str(out), "--from-tests", "--count", "0", "--pin-clock",
                 "--explore-states", "0", "--", "python3", "-m", "unittest", TEST)
    require(b"Ran 1 test" in result.stderr and result.stderr.rstrip().endswith(b"OK")
            and b"test command failed" not in result.stdout, "unittest did not succeed")

    recording_files(scratch, out)
    observed = [document(row) for row in read_recording(scratch, out / "test-inputs.jsonl").splitlines()]
    recorded = [document(row) for row in read_recording(scratch, out / "cases.jsonl").splitlines()]
    metadata = document(read_recording(scratch, out / "recorded-from.json"))
    require(len(observed) == len(recorded) == metadata["cases"] == 12 and not metadata["dropped"],
            "unit coverage changed")
    pin = document(read_recording(scratch, out / "pinned.json"))
    require(metadata["time_zone"]["pinned"] and pin == {"now_ms": 1700000000000, "seed": 1},
            "unit clock was not pinned")
    answers = []
    for call, row in zip(observed, recorded, strict=True):
        require(call["fn"] == "overlaps" and call["from"]["file"] == "tests/test_scope.py"
                and call["from"]["test"] == "OverlapTest.test_overlap_table"
                and row == {**call, "ok": row["ok"], "post": True} and isinstance(row["ok"], bool),
                "unexpected unit recording")
        answers.append(row["ok"])
    return {"test": TEST, "answers": answers, "calls_sha256": hashlib.sha256(canonical(observed)).hexdigest()}


def canonical(value):
    return (json.dumps(value, sort_keys=True, indent=2) + "\n").encode()


def require_clean_ancestors(work: Path) -> None:
    for parent in (work, *work.parents):
        for marker in (".git", ".oah", ".cargo"):
            try:
                (parent / marker).lstat()
            except FileNotFoundError:
                continue
            raise Refused("scratch has a configured ancestor")


def recording_node(path: Path) -> os.stat_result | None:
    try:
        status = path.lstat()
    except FileNotFoundError:
        return None
    regular = stat.S_ISREG(status.st_mode) and status.st_nlink == 1
    require(regular or stat.S_ISDIR(status.st_mode), "unexpected link or recording file type")
    return status


def recording_stat(boundary: Path, path: Path) -> os.stat_result | None:
    for parent in reversed(path.relative_to(boundary).parents):
        status = recording_node(boundary / parent)
        if status is None:
            return None
        require(stat.S_ISDIR(status.st_mode), "unexpected recording parent")
    return recording_node(path)


def read_recording(boundary: Path, path: Path, *, optional: bool = False) -> bytes:
    status = recording_stat(boundary, path)
    if status is None and optional:
        return b""
    require(status is not None and stat.S_ISREG(status.st_mode), "missing or invalid recording file")
    return path.read_bytes()


def recording_files(boundary: Path, root: Path) -> list[tuple[Path, os.stat_result]]:
    result: list[tuple[Path, os.stat_result]] = []

    def walk(path: Path, status: os.stat_result) -> None:
        if stat.S_ISREG(status.st_mode):
            result.append((path, status))
            return
        for child in sorted(path.iterdir()):
            child_status = recording_node(child)
            if child_status is None:
                raise Refused("recording entry disappeared")
            walk(child, child_status)

    status = recording_stat(boundary, root)
    if status is not None:
        require(stat.S_ISDIR(status.st_mode), "unexpected recording directory")
        walk(root, status)
    return result


def snapshot(boundary, root):
    return {
        path.relative_to(root).as_posix(): {
            "mode": format(stat.S_IMODE(status.st_mode), "04o"),
            "text": path.read_bytes().decode("utf-8"),
        }
        for path, status in recording_files(boundary, root)
    }


def observe(lab, env, cwd, command, case):
    cwd.mkdir()
    for name, text in case.get("files", {}).items():
        path = cwd / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(text.encode())
        path.chmod(0o644)
    scratch = lab / "scratch"
    before = snapshot(scratch, cwd)
    result = execute(lab, env, cwd, command + case["args"])
    after = snapshot(scratch, cwd)
    return {"status": result.returncode, "stdout": result.stdout.decode(), "stderr": result.stderr.decode(),
            "created": {k: v for k, v in after.items() if k not in before},
            "modified": {k: v for k, v in after.items() if k in before and v != before[k]},
            "deleted": sorted(before.keys() - after.keys())}


def check_record(scratch, name, case, expected):
    path = scratch / "app/rust/app-cases"
    spec = tomllib.loads(read_recording(scratch, path / f"{name}.toml").decode("utf-8"))
    require(spec["args"] == case["args"] and spec["status"]["code"] == expected["status"],
            "recorded args or exit mismatch")
    for stream in ("stdout", "stderr"):
        require(read_recording(scratch, path / f"{name}.{stream}") == expected[stream].encode(),
                "recorded stream mismatch")
    inputs = snapshot(scratch, path / f"{name}.in")
    outputs = snapshot(scratch, path / f"{name}.out")
    removed = path / f"{name}.removed"
    require({k: v["text"] for k, v in inputs.items()} == case.get("files", {})
            and {k: v["text"] for k, v in outputs.items()} ==
            {k: v["text"] for k, v in (expected["created"] | expected["modified"]).items()}
            and read_recording(scratch, removed, optional=True) ==
            b"".join(k.encode() + b"\n" for k in expected["deleted"]), "recorded file effect mismatch")


def app(run, lab, env, build_env, inputs):
    scratch = lab / "scratch"
    root = scratch / "app"
    path = root / "rust/app-cases"
    (root / "inputs.jsonl").write_bytes(b"".join(
        json.dumps({"name": name, **case}).encode() + b"\n" for name, case in inputs.items()))
    report = document(run(root, "app", "record", ".", "--json", "--no-traps", "--stderr", "exact",
                          "--inputs", "inputs.jsonl", "--name", "oah", "--timeout", str(CASE_TIMEOUT),
                          "--", *ORIGINAL).stdout)
    require(report["cases"] == report["inputs"] == len(inputs) and sorted(report["recorded"]) == sorted(inputs)
            and not any(report[k] for k in ("noisy", "unstable", "timed_out", "examples", "traps")),
            "app recording incomplete or normalized")

    def replay(*args):
        recording_files(scratch, path)
        stats = document(run(root, "app", "replay", ".", "--json", "--redact",
                             "--timeout", str(CASE_TIMEOUT), *args).stdout)
        require(stats["passed"] == stats["total"] == len(inputs) and not stats["skipped"]
                and not stats["failures"], "incomplete replay")
        return stats

    original = replay()
    door = document(run(root, "app", "front-door", ".", "--json", "--no-check").stdout)
    require(door["binary"] == "oah", "unexpected front door")
    app_source = root / "rust/app"
    recording_files(scratch, app_source)
    build(app_source, build_env, offline=True)
    generated = Path(env["PATH"]) / "front-door"
    built = app_source / "target/debug/oah"
    status = recording_stat(scratch, built.parent)
    require(status is not None and stat.S_ISDIR(status.st_mode) and stat.S_ISREG(built.lstat().st_mode),
            "missing or invalid generated front door")
    shutil.copy2(built, generated)
    replayed = replay("--build", generated.name)
    fallback = replayed["fallback"]
    require(fallback["cases"] == fallback["total"] == len(inputs)
            and sorted(fallback["names"]) == sorted(inputs), "incomplete Python fallback")

    contract = {}
    for name, case in inputs.items():
        checks = lab / "scratch/checks"
        source = observe(lab, env, checks / f"{name}-source", ORIGINAL, case)
        candidate = observe(lab, env, checks / f"{name}-generated", [str(generated)], case)
        require(source == candidate, "independent byte or mode mismatch")
        check_record(scratch, name, case, source)
        contract[name] = source
    return contract, {"recorded": report["cases"], "original": original["passed"], "generated": replayed["passed"],
                      "fallback": fallback["cases"], "independent": len(contract)}


def document(text):
    def unique(pairs):
        fields = dict(pairs)
        require(len(fields) == len(pairs), "duplicate recording key")
        return fields

    def invalid_constant(_):
        raise Refused("malformed recording number")

    try:
        return json.loads(text, object_pairs_hook=unique, parse_constant=invalid_constant)
    except ValueError:
        raise Refused("malformed JSON recording") from None


WIRE_UNITS = {"$bytes": 0xFF, "$utf16": 0xFFFF, "$codepoints": 0x10FFFF}
WIRE_VALUES = frozenset({
    "$complex", "$cycle", "$date", "$datetime", "$decimal", "$dict", "$error", "$float", "$fraction", "$int",
    "$num", "$numpy", "$object", "$path", "$range", "$repr", "$set", "$time", "$timedelta", "$tuple",
    "$undefined", "$uuid",
})
TEXT_ESCAPE = re.compile(r"\\(?:u([0-9a-fA-F]{4})|U([0-9a-fA-F]{8})|x([0-9a-fA-F]{2}))")
SCANNER_BOUNDARY = re.compile(r"[\x00\ud800-\udfff]")


def text_bytes(raw: bytes) -> str:
    try:
        if raw.startswith((b"\xff\xfe", b"\xfe\xff")):
            text = raw.decode("utf-16", "surrogatepass")
        else:
            text = raw.decode("utf-8-sig")
    except UnicodeError:
        raise Refused("unreadable recording text") from None
    require("\0" not in text, "unreadable recording text")
    return text


def wire_text(marker, units):
    require(isinstance(units, list) and all(type(unit) is int and 0 <= unit <= WIRE_UNITS[marker] for unit in units),
            "malformed recording text encoding")
    match marker:
        case "$bytes":
            return text_bytes(bytes(units))
        case "$utf16":
            return b"".join(unit.to_bytes(2, "little") for unit in units).decode("utf-16-le", "surrogatepass")
        case "$codepoints":
            return "".join(map(chr, units))
        case _:
            raise Refused("unsupported recording text encoding")


def unescape(match: re.Match[str]) -> str:
    codepoint = int(match[1] or match[2] or match[3], 16)
    require(codepoint <= 0x10FFFF, "malformed recording text escape")
    return chr(codepoint)


def decoded(value, *, literal_keys=False):
    if isinstance(value, str):
        yield value
        if value.lstrip().startswith(("{", "[", '"')):
            yield from decoded(document(value))
        else:
            unescaped = TEXT_ESCAPE.sub(unescape, value)
            if value != unescaped:
                yield unescaped
    elif isinstance(value, list):
        for item in value:
            yield from decoded(item)
    elif isinstance(value, dict):
        for key, child in value.items():
            yield from decoded(key)
            if not literal_keys and key in WIRE_UNITS:
                yield from decoded(wire_text(key, child))
            elif not literal_keys and key == "$path":
                require(isinstance(child, str) or (isinstance(child, dict) and set(child) == {"$bytes"}),
                        "malformed recording path encoding")
                yield from decoded(child)
            elif not literal_keys and key == "$object" and isinstance(child, dict):
                yield from decoded(child, literal_keys=True)
            elif key == "bytes" and isinstance(child, dict):
                for name, data in child.items():
                    yield from decoded(name)
                    require(isinstance(data, str) and re.fullmatch(r"(?:[0-9a-fA-F]{2})*", data),
                            "malformed recording hex encoding")
                    yield from decoded(text_bytes(bytes.fromhex(data)))
            else:
                require(literal_keys or not key.startswith("$") or key in WIRE_VALUES,
                        "unsupported recording text encoding")
                require(key != "body_base64" or child is False, "unsupported recording text encoding")
                yield from decoded(child)


def layers(name, raw):
    text = text_bytes(raw)
    if not name.endswith((".jsonl", ".toml", ".json")):
        yield from decoded(text)
        return
    yield text
    if name.endswith(".jsonl"):
        lines = text.split("\n")
        if lines[-1] == "":
            lines.pop()
        for line in lines:
            yield from decoded(document(line))
    elif name.endswith(".toml"):
        try:
            yield from decoded(tomllib.loads(text))
        except tomllib.TOMLDecodeError:
            raise Refused("malformed TOML recording") from None
    else:
        yield from decoded(document(text))


def private_check(text):
    require(not scan_text(text, []) and "/var/folders/" not in text, "private recording refused")


def gitleaks(exe, directory, *, negative=False):
    result = capture([exe, "dir", "--no-banner", "--redact=100", "--ignore-gitleaks-allow",
                      "--exit-code", "31", "."], cwd=directory, env={"HOME": str(directory)}, timeout=60)
    require(result.returncode == (31 if negative else 0), "gitleaks failed or refused recording")


def scan(work, files, scanner):
    control = work / "negative"
    control.mkdir()
    marker = "gh" + "p_" + hashlib.sha256(b"oah synthetic negative").hexdigest()[:36]
    (control / "probe.txt").write_text(marker, encoding="utf-8")
    gitleaks(scanner, control, negative=True)
    stage = work / "scan"
    stage.mkdir()
    count = 0
    for name, raw in files:
        for text in chain(decoded(name), layers(name, raw)):
            private_check(text)
            (stage / f"{count}.txt").write_bytes(SCANNER_BOUNDARY.sub("\ufffd", text).encode("utf-8"))
            count += 1
    gitleaks(scanner, stage)
    return {"files": len(files), "layers": count, "gitleaks": "clean", "negative": "refused"}


def recordings(lab):
    scratch = lab / "scratch"
    unit_dir = scratch / "unit"
    scaffold = {".gitignore", "Cargo.toml", "README.md", "build.rs", "python", "src"}
    paths = [path for path, _ in recording_files(scratch, unit_dir)
             if path.relative_to(unit_dir).parts[0] not in scaffold and path != unit_dir / ".rust-anything/driver.py"]
    for folder in ("app/rust/app-cases", "checks"):
        paths.extend(path for path, _ in recording_files(scratch, scratch / folder))
    return [("app/inputs.jsonl", read_recording(scratch, scratch / "app/inputs.jsonl")),
            *((path.relative_to(scratch).as_posix(), path.read_bytes()) for path in paths)]


def verify(work, recorder, build_env, scanner):
    inputs = cases()
    lab = work / "lab"
    env = environment(lab)
    baseline(lab / "oracle")
    tool = Path(env["PATH"]) / "rust-anything"
    shutil.copy2(recorder, tool)
    logs = []

    def run(folder, *args):
        result = execute(lab, env, folder, [str(tool), *args])
        operation = args[1] if args[0] == "app" else args[0]
        require(result.returncode == 0, f"rust-anything {operation} failed (details redacted)")
        logs.extend([("stdout", result.stdout), ("stderr", result.stderr)])
        return result

    unit_result = unit(run, lab)
    app_result, counts = app(run, lab, env, build_env, inputs)
    contract = {"base": BASE, "unit": unit_result, "app": app_result}
    files = recordings(lab) + logs + [("cases.json", canonical(inputs)), ("contract.json", canonical(contract))]
    scanned = scan(work, files, scanner)
    return {"contract": contract, "app_counts": counts, "scan": scanned}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--inputs", required=True, type=Path)
    parser.add_argument("--cargo-bin", required=True, type=Path)
    parser.add_argument("--gitleaks", required=True, type=Path)
    parser.add_argument("--proof", required=True, type=Path)
    args = parser.parse_args()
    require(sys.platform == "darwin" and sys.version_info[:2] == (3, 11) and sys.flags.isolated
            and sys.flags.no_site, "use system-installed Python 3.11 -I -S on macOS")
    require(args.cargo_bin.is_absolute() and args.gitleaks.is_absolute(), "give absolute tool paths")
    require(not args.proof.resolve().is_relative_to(ROOT) and not os.path.lexists(args.proof),
            "choose a new proof file outside the worktree")
    with tempfile.TemporaryDirectory(prefix="oah-phase0-", dir="/private/tmp") as temp:
        work = Path(temp)
        require_clean_ancestors(work)
        build_env = {"HOME": str(work), "TMPDIR": str(work), "PATH": f"{args.cargo_bin}:/usr/bin:/bin",
                     "CARGO_HOME": str(work / "cargo"), "CARGO_NET_RETRY": "2", "CARGO_HTTP_TIMEOUT": "30",
                     "CARGO_PROFILE_DEV_DEBUG": "0", "CARGO_PROFILE_DEV_STRIP": "none"}
        source = unpack(args.inputs, work)
        build(source, build_env)
        proof = verify(work, source / "target/debug/rust-anything", build_env, args.gitleaks)
        require(canonical(proof["contract"]) == (FIXTURES / "contract.json").read_bytes(), "contract mismatch")
    report = {**proof, "rust_anything": UPSTREAM, "beautifulrust": BEAUTIFUL, "source_manifest_sha256": SOURCE_MANIFEST,
              "python": platform.python_version(), "os": platform.mac_ver()[0], "machine": platform.machine()}
    with args.proof.open("xb") as target:
        target.write(canonical(report))
    print("PHASE0_MATCH", json.dumps(proof["app_counts"]), json.dumps(proof["scan"]))


def cli():
    try:
        main()
    except Refused as error:
        sys.exit(str(error))
    except KeyboardInterrupt:
        sys.exit(130)
    except Exception:
        sys.exit(REFUSAL)


if __name__ == "__main__":
    cli()
