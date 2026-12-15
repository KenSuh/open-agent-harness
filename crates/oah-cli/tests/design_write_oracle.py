import argparse
import base64
from datetime import datetime, timedelta, timezone
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import time

from .design_recovery_oracle import (
    INDEX, JOURNAL, LOG, PAGE, POINTER, PROJECT_PAGE, RELEASE, ROOT, SEED, SOURCE_TREE,
    capture, checked, delta, environments, git_run, inventory,
)

REVISIONS = f"{ROOT}/sample/plan/revisions"
ACCEPTANCES = f"{ROOT}/sample/plan/acceptances"
BAD_DIGEST = "sha256:" + "f" * 64
PYTHON = [sys.executable, "-S", "-B"]
WRITER = r"""
import os, sys, time
from pathlib import Path
from oah.cli import main
from oah.design.store import DesignStore

original = DesignStore._run
def interrupted(self, journal, _, result):
    def pause(phase):
        if phase == os.environ['FIXTURE_PHASE']:
            ready = Path(os.environ['FIXTURE_READY'])
            ready.touch()
            for _ in range(600):
                if ready.with_suffix('.release').exists():
                    return
                time.sleep(.05)
            raise RuntimeError('fixture interruption timed out')
    return original(self, journal, pause, result)
DesignStore._run = interrupted
raise SystemExit(main(sys.argv[1:]))
"""

GIT_WRAPPER = r"""
use std::{env, fs, path::PathBuf, process::{self, Command}, thread, time::Duration};

fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let ready = PathBuf::from(env::var_os("FIXTURE_READY").unwrap());
    let journal = PathBuf::from(env::var_os("FIXTURE_JOURNAL").unwrap());
    let phase = env::var("FIXTURE_PHASE").unwrap();
    let before = fs::read(env::var_os("FIXTURE_POINTER").unwrap()).unwrap_or_default();
    let baseline = fs::read(ready.with_extension("baseline")).unwrap();
    let record = PathBuf::from(env::var_os("FIXTURE_RECORD").unwrap());
    let reached = match phase.as_str() {
        "journal-written" => !record.exists() && before == baseline,
        "revision-published" => record.exists() && before == baseline,
        "pointer-written" => before != baseline,
        _ => panic!("unknown fixture phase"),
    };
    if args.iter().any(|arg| arg == "symbolic-ref") && journal.exists() && reached {
        fs::write(&ready, []).unwrap();
        for _ in 0..600 {
            if ready.with_extension("release").exists() { break; }
            thread::sleep(Duration::from_millis(50));
        }
    }
    let status = Command::new(env::var_os("FIXTURE_REAL_GIT").unwrap()).args(args).status().unwrap();
    process::exit(status.code().unwrap_or(1));
}
"""


def canonical_file(value):
    return (json.dumps(value, ensure_ascii=False, sort_keys=True, indent=2) + "\n").encode()


def record_digest(value):
    return "sha256:" + hashlib.sha256(json.dumps(
        value, ensure_ascii=False, sort_keys=True, separators=(",", ":"),
    ).encode()).hexdigest()


def check_time(text, span):
    stamp = datetime.fromisoformat(text)
    assert text == stamp.isoformat() and stamp.utcoffset() == timedelta(0) and stamp.microsecond == 0, text
    assert span[0] - timedelta(seconds=1) <= stamp <= span[1], (text, span)


def normalized(after, before, span):
    result = dict(after)
    changes = delta(before, after) & after.keys()
    replacements = {}
    created_at = None

    def record(raw, role):
        value = json.loads(raw)
        assert raw == canonical_file(value), role
        check_time(value["at"], span)
        digest = record_digest(value)
        at = value["at"]
        value["at"] = "<UTC-second>"
        replacements[digest] = f"<{role}-digest>"
        return canonical_file(value), at, digest

    def pointer(raw):
        value = json.loads(raw)
        assert raw == canonical_file(value), POINTER
        if POINTER not in before:
            check_time(value["created_at"], span)
            assert value["created_at"] == created_at
            value["created_at"] = "<UTC-second>"
        updated = value["current"].get("manifest")
        if updated in replacements:
            value["current"]["manifest"] = replacements[updated]
        accepted = (value.get("accepted") or {}).get("record")
        if accepted in replacements:
            value["accepted"]["record"] = replacements[accepted]
        return canonical_file(value)

    for path in sorted(changes):
        if path.endswith("/revision.json"):
            result[path], created_at, _ = record(after[path], "manifest")
        elif path.startswith(ACCEPTANCES + "/"):
            result[path], _, _ = record(after[path], "acceptance")
    if JOURNAL in changes:
        raw = after[JOURNAL]
        journal = json.loads(raw)
        assert raw == canonical_file(journal), (JOURNAL, raw[:400])
        check_time(journal["created_at"], span)
        journal["created_at"] = "<UTC-second>"
        saved_pointer = base64.b64decode(journal["pointer"]["after"], validate=True)
        prior_pointer = before.get(POINTER)
        assert journal["pointer"]["before"] == (
            hashlib.sha256(prior_pointer).hexdigest() if prior_pointer else None
        )
        assert POINTER not in changes or after[POINTER] == saved_pointer
        changed_paths = set()
        for file in journal["files"]:
            raw = base64.b64decode(file["data"], validate=True)
            role = file["role"]
            if role == "acceptance":
                path = f"{ACCEPTANCES}/a{file['sequence']}.json"
            else:
                name = "revision.json" if role == "manifest" else f"{file['part']}.md"
                path = f"{REVISIONS}/r{file['revision']}/{name}"
            changed_paths.add(path)
            if path in after:
                assert after[path] == raw, path
            if role != "part":
                raw, at, digest = record(raw, role)
                if role == "manifest":
                    created_at = at
                    assert json.loads(saved_pointer)["current"]["manifest"] == digest
                else:
                    assert json.loads(saved_pointer)["accepted"]["record"] == digest
            file["data"] = base64.b64encode(raw).decode()
        assert (changes - {JOURNAL, POINTER}) <= changed_paths
        journal["pointer"]["after"] = base64.b64encode(pointer(saved_pointer)).decode()
        result[JOURNAL] = canonical_file(journal)
    if POINTER in changes:
        live = json.loads(after[POINTER])
        assert live["current"]["manifest"] in replacements or live["accepted"]["record"] in replacements
        result[POINTER] = pointer(after[POINTER])
    return result


def directories(root):
    return {path.relative_to(root).as_posix()
            for name in ("repo", "state", "home")
            for path in (root / name).rglob("*") if path.is_dir()}


def restore(root, before, after, before_dirs):
    for name in delta(before, after):
        path = root / name
        if name in before:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(before[name])
        else:
            path.unlink()
    after_dirs = directories(root)
    for name in sorted(after_dirs - before_dirs, key=lambda path: path.count("/"), reverse=True):
        (root / name).rmdir()
    for name in before_dirs - after_dirs:
        (root / name).mkdir(parents=True, exist_ok=True)


def check_pair(label, before, pinned, native, expected, actual, started, code, changed=None):
    assert actual == expected and actual[0] == code, (label, expected, actual)
    old_delta, new_delta = delta(before, pinned), delta(before, native)
    assert new_delta == old_delta and (changed is None or new_delta == set(changed)), (
        label, old_delta, new_delta, changed,
    )
    if pinned != native or JOURNAL in new_delta or POINTER in new_delta:
        span = (started, datetime.now(timezone.utc))
        reference = normalized(pinned, before, span)
        actual = normalized(native, before, span)
        different = delta(reference, actual)
        assert not different, (label, {p: (reference.get(p), actual.get(p)) for p in different})
    print(f"{label}: rcode={code} delta={','.join(sorted(new_delta)) or '-'}", flush=True)


def pause_at_write(argv, env, repo, ready, action):
    with subprocess.Popen(argv, cwd=repo, env=env, stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
        try:
            stop_at = time.monotonic() + 15
            while not ready.exists() and process.poll() is None and time.monotonic() < stop_at:
                time.sleep(.01)
            assert ready.exists() and process.poll() is None, (argv, process.poll())
            action(process)
        except BaseException:
            if process.poll() is None:
                process.kill()
            raise
        finally:
            ready.with_suffix(".release").touch()
        stdout, stderr = process.communicate(timeout=10)
    ready.unlink()
    ready.with_suffix(".release").unlink()
    return process.returncode, stdout.decode(), stderr.decode()


def replay(root, source, native):
    home, repo, state = (root / name for name in ("home", "repo", "state"))
    for folder in home, repo, state:
        folder.mkdir()
    git, oracle_env, native_env = environments(root, source)
    oracle = [*PYTHON, "-m", "oah", "design"]
    exe = [native, "design"]
    git_run(root, source, "init", "-qb", "main")
    git_run(root, source, "commit", "--allow-empty", "-qm", "Fixture")
    checked([*PYTHON, "-c", SEED, "nothing", ""], cwd=repo, env=oracle_env)
    checked([*oracle, "project", "add", "sample", "--title", "Sample", "--event", "project"],
            cwd=repo, env=oracle_env)
    (repo / "request.md").write_bytes(b"Keep the request\r\n")
    (repo / "request-more.md").write_bytes(b"Keep the request\r\nAdd a correction\r\n")
    (repo / "notes.md").write_bytes(b"An optional part\n")
    (repo / "changed.md").write_bytes("\ufeff변경 é 🚀\r\n".encode())
    tracked = (PROJECT_PAGE, LOG)
    create_effects = (*tracked, PAGE, INDEX, POINTER)
    content = b"Original design\r\n\n"
    new = ("new", "sample", "plan", "--title", " 예약 Plan ", "--file", "-",
           "--part", "request=request.md", "--part", "notes=notes.md", "--event", "new")

    def compare(label, *args, changed=(), code=0, data=None, worker=False):
        before = inventory(root)
        before_dirs = directories(root)
        started = datetime.now(timezone.utc)
        updates = {"OAH_WORKER": "1"} if worker else {}
        expected = capture([*oracle, *args], cwd=repo, env=dict(oracle_env, **updates), input=data)
        reference = inventory(root)
        reference_dirs = directories(root)
        restore(root, before, reference, before_dirs)
        assert inventory(root) == before
        actual = capture([*exe, *args], cwd=repo, env=dict(native_env, **updates), input=data)
        live = inventory(root)
        assert directories(root) == reference_dirs, label
        check_pair(label, before, reference, live, expected, actual, started, code, changed)
        return actual

    def current():
        value = json.loads((root / POINTER).read_bytes())["current"]
        return str(value["revision"]), value["digest"]

    def save(pair, *options):
        return ("save", "sample", "plan", "--expect-revision", pair[0], "--expect-digest", pair[1],
                "--reason", "Fixture reason", *options)

    def accept(pair, event):
        return ("accept", "sample", "plan", "--revision", pair[0], "--digest", pair[1],
                "--reason", "Fixture approval", "--event", event)

    def revision_files(number, *parts):
        return tuple(f"{REVISIONS}/r{number}/{file}" for file in ("revision.json", "design.md", *parts))

    for verb in ("new", "save", "accept"):
        compare(verb + " help", verb, "--help")
        compare(verb + " required arguments", verb, code=2)
    compare("worker refuses create before reading stdin", *new, code=1, worker=True)
    compare("missing source", "new", "sample", "plan", "--title", "Plan", "--file", "missing.md", code=1)
    compare("missing relative source", "new", "sample", "plan", "--title", "Plan", "--file", "./missing.md", code=1)
    compare("invalid UTF-8 stdin", *new, code=1, data=b"\xff")
    compare("stdin only once", *new, "--part", "second=-", code=1, data=content)
    compare("bad event ID", *new, "--event", "?", code=1, data=content)
    compare("reserved part marker", *new, code=1, data=b"hello\n  <!-- OaH foo -->\n")
    compare("create with multiple parts and CRLF stdin", *new, data=content,
            changed=(*create_effects, *revision_files(1, "notes.md", "request.md")))
    first = current()
    assert (root / f"{REVISIONS}/r1/design.md").read_bytes() == b"Original design\n"
    compare("identical create ignores a different event and reason", *new, "--event", "repeat",
            "--reason", "Another reason", data=content)
    compare("different create is refused", *new, code=1, data=b"Different content\n")
    compare("stale save digest", *save((first[0], BAD_DIGEST), "--title", "New"), code=1)
    compare("invalid expected revision", *save(("-1", first[1]), "--title", "New"), code=1)
    compare("bad expected revision syntax", *save(("abc", first[1]), "--title", "New"), code=2)
    compare("no save inputs", *save(first), code=1)
    compare("explicitly unchanged", *save(first, "--title", "예약 Plan"))
    compare("can't drop the design part", *save(first, "--drop-part", "design"), code=1)
    compare("can't drop the request part", *save(first, "--drop-part", "request"), code=1)
    compare("can't drop an absent part", *save(first, "--drop-part", "missing"), code=1)
    compare("can't mix wiki and file", *save(first, "--from-wiki", "--file", "changed.md"), code=1)
    compare("wiki option takes no value", *save(first, "--from-wiki=1"), code=2)
    compare("mismatched approval digest", *accept((first[0], BAD_DIGEST), "bad"), code=1)
    compare("approval for absent revision", *accept(("99", first[1]), "bad"), code=1)
    compare("accept first revision", *accept(first, "accept1"), changed=(*tracked, POINTER, f"{ACCEPTANCES}/a1.json"))
    compare("repeat acceptance", *accept(first, "repeat-acceptance"))
    compare("worker refuses save", *save(first, "--title", "New"), code=1, worker=True)
    compare("worker refuses acceptance", *accept(first, "accept1"), code=1, worker=True)
    git_run(root, source, "switch", "-qc", "side")
    compare("save on the wrong branch", *save(first, "--title", "New"), code=1)
    git_run(root, source, "switch", "-q", "--detach")
    compare("accept on detached HEAD", *accept(first, "accept1"), code=1)
    git_run(root, source, "switch", "-q", "main")
    clean = (root / PAGE).read_bytes()
    (root / PAGE).write_bytes(b"Foreign page\n")
    compare("foreign wiki page", *save(first, "--from-wiki"), code=1)
    (root / PAGE).write_bytes(clean.replace(b"<!-- OAH:DESIGN_PART design -->", b""))
    compare("missing wiki markers", *save(first, "--from-wiki"), code=1)
    edited = clean.replace(b"Original design", b"Registered wiki edit")
    (root / PAGE).write_bytes(edited)
    compare("file save preserves an edited page", *save(first, "--file", "changed.md"), code=1)
    compare("wiki edit is journaled", *save(first, "--from-wiki", "--event", "wiki"),
            changed=(*tracked, POINTER, PAGE, *revision_files(2, "notes.md", "request.md")))
    second = current()
    current_page = (root / PAGE).read_bytes()
    (root / PAGE).write_bytes(edited)
    compare("stale wiki edit needs a manual merge", *save(second, "--from-wiki"), code=1)
    (root / PAGE).write_bytes(current_page)
    third_save = save(second, "--drop-part", "notes", "--part", "request=request-more.md",
                      "--file", "changed.md", "--event", "third")
    compare("file save drops a part and extends request", *third_save,
            changed=(*tracked, POINTER, PAGE, *revision_files(3, "request.md")))
    third = current()
    compare("save explicitly retries old base", *third_save)
    compare("save without an event finds the same child revision", *third_save[:-2])
    compare("event cannot be reused with different content", *third_save, "--title", "Another title", code=1)
    compare("save of a different edit on an old base", *save(second, "--title", "Another title"), code=1)
    compare("repeat original new after two saves", *new, data=content)
    compare("accept a historical revision", *accept(second, "accept2"), changed=(*tracked, POINTER, f"{ACCEPTANCES}/a2.json"))
    compare("cannot rewind acceptance", *accept(first, "rewind"), code=1)
    compare("cannot reuse acceptance event", *accept(third, "accept2"), code=1)
    compare("accept latest revision", *accept(third, "accept3"), changed=(*tracked, POINTER, f"{ACCEPTANCES}/a3.json"))
    original = (root / f"{REVISIONS}/r1/design.md").read_bytes()
    (root / f"{REVISIONS}/r1/design.md").write_bytes(b"External edit to the immutable part\n")
    compare("corrupt immutable text blocks approval", *accept(first, "bad-old-part"), code=69)
    (root / f"{REVISIONS}/r1/design.md").write_bytes(original)
    log = (root / LOG).read_bytes()
    (root / LOG).write_bytes(log + b"\n```\n")
    compare("bad log blocks publication", *save(third, "--title", "Another title"), code=1)
    (root / LOG).write_bytes(log)
    index = (root / INDEX).read_bytes()
    (root / INDEX).write_bytes(index + b"\n<!-- OAH:DESIGN_INDEX:END -->\n")
    compare("invalid index blocks publication", *save(third, "--title", "Another title"), code=1)
    (root / INDEX).write_bytes(index)
    stable = inventory(root)
    stable_dirs = directories(root)
    (root / PAGE).write_bytes((root / PAGE).read_bytes() + b"\n")
    compare("equivalent wiki text is unchanged", *save(third, "--from-wiki"))
    restore(root, stable, inventory(root), stable_dirs)
    marker = b"<!-- OAH:DESIGN_PART request -->"
    (root / PAGE).write_bytes(stable[PAGE].replace(marker, b"\n" + marker))
    compare("unchanged from-wiki save refreshes an edited page", *save(third, "--from-wiki"), changed=(PAGE,))
    assert inventory(root) == stable
    return oracle_env, native_env, save(third, "--title", "Concurrent save", "--event", "concurrent")


def race_and_recover(root, source, native, oracle_env, native_env, save):
    repo = root / "repo"
    oracle = [*PYTHON, "-m", "oah", "design"]
    exe = [native, "design"]
    attempts = []
    before = inventory(root)
    before_dirs = directories(root)
    started = datetime.now(timezone.utc)
    for argv, env in ((oracle, oracle_env), (exe, native_env)):
        with subprocess.Popen([*argv, *save], cwd=repo, env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as first:
            second = capture([*argv, *save], cwd=repo, env=env)
            out, err = first.communicate(timeout=20)
        pair = sorted([(first.returncode, out.decode(), err.decode()), second])
        assert all(result[0] == 0 and not result[2] for result in pair), pair
        assert {result[1].split()[0] for result in pair} == {"OAH_DESIGN_SAVED", "OAH_DESIGN_APPLIED"}, pair
        attempts.append((pair, inventory(root), directories(root)))
        if argv is oracle:
            restore(root, before, attempts[-1][1], before_dirs)
    assert attempts[0][0] == attempts[1][0]
    assert attempts[0][2] == attempts[1][2]
    check_pair("concurrent retry commits once", before, attempts[0][1], attempts[1][1],
               attempts[0][0][0], attempts[1][0][0], started, 0,
               (INDEX, LOG, PAGE, PROJECT_PAGE, POINTER, f"{REVISIONS}/r4/design.md",
                f"{REVISIONS}/r4/request.md", f"{REVISIONS}/r4/revision.json"))
    restore(root, before, inventory(root), before_dirs)

    shim = root / "shim"
    shim.mkdir()
    shim_source = shim / "git.rs"
    shim_exe = shim / ("git.exe" if os.name == "nt" else "git")
    shim_source.write_text(GIT_WRAPPER, encoding="utf-8")
    checked(["rustc", str(shim_source), "-o", str(shim_exe)], cwd=shim)
    git, _, _ = environments(root, source)
    ready = shim / "ready"
    ready.with_suffix(".baseline").write_bytes(before[POINTER])

    def paused(is_native, argv, env, phase, action):
        trace_env = dict(env, FIXTURE_PHASE=phase, FIXTURE_READY=str(ready),
                         FIXTURE_REAL_GIT=str(git), FIXTURE_JOURNAL=str(root / JOURNAL),
                         FIXTURE_POINTER=str(root / POINTER),
                         FIXTURE_RECORD=str(root / f"{REVISIONS}/r4/revision.json"))
        if is_native:
            trace_env["PATH"] = str(shim) + os.pathsep + trace_env["PATH"]
        command = argv if is_native else [*PYTHON, "-c", WRITER, "design"]
        return pause_at_write([*command, *save], trace_env, repo, ready, action)

    engines = ((False, oracle, oracle_env), (True, exe, native_env))
    for phase in ("journal-written", "revision-published", "pointer-written"):
        results = []
        recoveries = []
        started = datetime.now(timezone.utc)
        for is_native, argv, env in engines:
            stopped = paused(is_native, argv, env, phase, subprocess.Popen.kill)
            pending = inventory(root)
            assert (root / JOURNAL).exists()
            results.append((stopped, pending, directories(root)))
            result = capture([*argv, *save], cwd=repo, env=env)
            assert result[0] == 69 and result[2].startswith("OAH_DESIGN_RECOVERY_PENDING:"), result
            assert inventory(root) == pending
            recovered = capture([*argv, "recover"], cwd=repo, env=env)
            assert recovered[0] == 0 and recovered[1].startswith("OAH_DESIGN_RECOVERED saved sample/plan:"), recovered
            final = inventory(root)
            assert JOURNAL not in final and final[LOG].count(b"Design sample/plan r4 saved") == 1
            assert capture([*argv, "recover"], cwd=repo, env=env)[1].startswith("OAH_DESIGN_RECOVER_NOTHING")
            assert inventory(root) == final
            recoveries.append((result, recovered, final, directories(root)))
            restore(root, before, final, before_dirs)
        stopped_code = 1 if os.name == "nt" else -9
        check_pair(f"interrupted at {phase}", before, results[0][1], results[1][1],
                   results[0][0], results[1][0], started, stopped_code)
        assert recoveries[0][0] == recoveries[1][0]
        assert results[0][2] == results[1][2] and recoveries[0][3] == recoveries[1][3]
        check_pair(f"recovered from {phase}", before, recoveries[0][2], recoveries[1][2],
                   recoveries[0][1], recoveries[1][1], started, 0)

    for label, phase, path, external, other_files in (
        ("immutable file appears during publication", "journal-written", f"{REVISIONS}/r4/design.md",
         b"Concurrent immutable bytes\n", (f"{REVISIONS}/r4/revision.json",)),
        ("byte-only pointer edit invalidates expected current", "revision-published", POINTER,
         before[POINTER] + b"\n", tuple(f"{REVISIONS}/r4/{name}" for name in ("design.md", "request.md", "revision.json"))),
    ):
        def edit_file(_process):
            (root / path).parent.mkdir(parents=True, exist_ok=True)
            (root / path).write_bytes(external)

        changes = []
        started = datetime.now(timezone.utc)
        for is_native, argv, env in engines:
            refused = paused(is_native, argv, env, phase, edit_file)
            live = inventory(root)
            assert live[path] == external and JOURNAL not in live
            assert live[POINTER] == (external if path == POINTER else before[POINTER])
            changes.append((refused, live, directories(root)))
            restore(root, before, live, before_dirs)
        assert changes[0][2] == changes[1][2]
        check_pair(label, {**before, path: external}, changes[0][1], changes[1][1],
                   changes[0][0], changes[1][0], started, 1, other_files)


def main():
    parser = argparse.ArgumentParser(description="Compare native design writes with pinned v1.7.14")
    parser.add_argument("--native", required=True, type=Path)
    args = parser.parse_args()
    native = args.native.resolve()
    project = Path(__file__).resolve().parents[3]
    git = ["git", "-C", str(project)]
    assert checked([*git, "rev-parse", f"{RELEASE}:src/oah"]).strip() == SOURCE_TREE
    data = subprocess.check_output([*git, "-c", "core.autocrlf=false", "-c", "core.eol=lf",
                                    "archive", "--format=tar", RELEASE, "src/oah"])
    with tempfile.TemporaryDirectory(prefix="oah-design-write-") as directory:
        root = Path(directory).resolve()
        source = root / "source"
        with tarfile.open(fileobj=io.BytesIO(data)) as archive:
            archive.extractall(source, filter="data")
        oracle_env, native_env, save = replay(root, source, native)
        race_and_recover(root, source, native, oracle_env, native_env, save)
    print(f"design write replay matched {RELEASE} on {sys.platform}")


if __name__ == "__main__":
    main()
