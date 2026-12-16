import argparse
import errno
import importlib
import io
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time

prefix = f"{__package__}." if __package__ else ""
oracle = importlib.import_module(prefix + "lease_release_oracle")
RELEASE, SOURCE_TREE = oracle.RELEASE, oracle.SOURCE_TREE
capture, checked, document = oracle.capture, oracle.checked, oracle.document
json_line, record, snapshot = oracle.json_line, oracle.record, oracle.snapshot
packet = importlib.import_module(prefix + "lease_start_oracle").packet


ARGS = ["--task", "task", "--agent", "codex", "--summary", "  café done  "]
PACKET = ".oah/tasks/task/PACKET.md"
LEDGER = "checks/GATES.md"
PENDING = "# Gates\n\n- [ ] G1: review the change\n  EVIDENCE: pending\n"
PRIOR = json_line(dict(event="note", task="other", transaction_id="prior"))


def put(root, path, text):
    path = root / path
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(text.encode())


def run_fixtures(root, source, native, unlazy, old_native=None, evidence_scope=False, static_evidence=False):
    home = root / "home"
    home.mkdir()
    git_command = shutil.which("git")
    assert git_command is not None
    git = Path(git_command).resolve()
    git_path = git.parent
    if os.name != "nt":
        git_path = root / "git-only"
        git_path.mkdir()
        (git_path / "git").symlink_to(git)
        (git_path / "sh").symlink_to("/bin/sh")
    assert all(shutil.which(name, path=str(git_path)) is None for name in ("python", "python3", "python3.14", "py"))
    common = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "PATHEXT") if name in os.environ}
    common.update(HOME=str(home), USERPROFILE=str(home), COLUMNS="80", NO_COLOR="1",
                  GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1", GIT_AUTHOR_NAME="Fixture",
                  GIT_AUTHOR_EMAIL="fixture@example.invalid", GIT_COMMITTER_NAME="Fixture",
                  GIT_COMMITTER_EMAIL="fixture@example.invalid", GIT_CONFIG_COUNT="1",
                  GIT_CONFIG_KEY_0="protocol.allow", GIT_CONFIG_VALUE_0="never",
                  OAH_UNLAZY_DIR=str(root / "missing-unlazy"))
    reference = dict(common, PATH=os.environ["PATH"], PYTHONPATH=str(source / "src"), PYTHONUTF8="1")
    offline = dict(common, PATH=str(git_path))
    python = [sys.executable, "-S", "-B", "-m", "oah"]
    assert checked([*python, "--version"], cwd=home, env=reference).strip() == "oah 1.7.14"
    if evidence_scope:
        assert unlazy is not None and os.name != "nt"
        return publication_cases(root, python, reference, native, offline, unlazy, None, evidence_scope=True)
    venv = root / "compat"
    checked([sys.executable, "-m", "venv", "--without-pip", str(venv)], cwd=home, env=reference)
    compat = venv / ("Scripts/python.exe" if os.name == "nt" else "bin/python3")
    site = checked([compat, "-c", "import sysconfig; print(sysconfig.get_path('purelib'))"], cwd=home, env=reference).strip()
    put(Path(site), "pinned-source.pth", f"{source / 'src'}\n")
    evidence = []

    def compare(name, args=ARGS, *, expected=0, message="", event=None, stdin=None, setup=None,
                row=None, state_files=None, worker=False, compatibility=False, linked=False, verified=False,
                fixture_stdin=False, generation_race=False, native_only=False, count_status=False):
        case = root / name
        case.mkdir()
        checkout = case / "main"
        checkout.mkdir()
        state = case / "state"
        ref_env = dict(reference, OAH_STATE_DIR=str(state))
        rust_env = dict(offline, OAH_STATE_DIR=str(state))
        if verified:
            node = shutil.which("node")
            assert unlazy is not None and node is not None
            gate_env = dict(OAH_UNLAZY_DIR=str(unlazy), OAH_NODE=json.dumps([node]), PATH=str(git_path))
            ref_env.update(gate_env)
            rust_env.update(gate_env)
        if compatibility:
            rust_env["OPEN_AGENT_HARNESS_PYTHON"] = str(compat)
        else:
            rust_env["OPEN_AGENT_HARNESS_PYTHON"] = str(root / "unavailable" / "python3")
        if worker:
            ref_env["OAH_WORKER"] = rust_env["OAH_WORKER"] = "1"

        def g(*args, cwd=checkout):
            return checked([git, *args], cwd=cwd, env=ref_env).strip()

        g("init", "-q", "-b", "main")
        put(checkout, "src/main.txt", "before\n")
        put(checkout, ".oah/config.toml", "[updates]\nafter_finish = false\n")
        g("add", ".")
        g("commit", "-qm", "fixture")
        held = case / "held" if linked else checkout
        if linked:
            g("worktree", "add", "-qb", "held", str(held))
        start_head = g("rev-parse", "HEAD", cwd=held)

        def py(*args, **kwargs):
            argv = [sys.executable, "-S", "-B", *args] if args[0] == "-c" else [*python, *args]
            return checked(argv, cwd=held, env=ref_env, **kwargs)

        if setup:
            setup(held, checkout, g, py, state)
        if fixture_stdin:
            stdin = (checkout / ".git/return.txt").read_bytes()
        if not (state / "leases.json").exists():
            holder = record("task", held, head_at_start=start_head, dirty_at_start={}, **(row or {}))
            holder["scope"] = ["src"]
            other = record("sibling", held, stale=False)
            put(state, "leases.json", document(holder, other))
            put(state, "events.jsonl", PRIOR)
        if state_files:
            for path, data in state_files.items():
                put(state, path, data)
        put(state, ".lock", "")
        if (held / "docs/wiki").is_dir() and not (state / "wiki/.lock").exists():
            put(state, "wiki/.lock", "")
        before = snapshot(state)

        def replace_generation_while_reading(argv, env):
            fifo = checkout / ".git/return.pipe"
            os.mkfifo(fifo)
            payload = (checkout / ".git/return.txt").read_bytes()
            try:
                with subprocess.Popen(argv, cwd=checkout, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
                    deadline = time.monotonic() + 10
                    while True:
                        try:
                            fd = os.open(fifo, os.O_WRONLY | os.O_NONBLOCK)
                            break
                        except OSError as error:
                            if error.errno != errno.ENXIO or process.poll() is not None or time.monotonic() >= deadline:
                                process.kill()
                                raise
                            time.sleep(0.01)
                    with os.fdopen(fd, "wb") as writer:
                        rows = json.loads(before["leases.json"])["leases"]
                        rows[0]["generation"] = rows[0].get("generation", 0) + 1
                        updated = document(*rows)
                        put(state, "preparing.json", updated)
                        (state / "preparing.json").replace(state / "leases.json")
                        writer.write(payload)
                    stdout, stderr = process.communicate(timeout=10)
                    return dict(code=process.returncode, stdout=stdout.decode(), stderr=stderr.decode()), updated
            finally:
                fifo.unlink()

        def observed(argv, env):
            argv = [*argv, "finish", *args]
            if generation_race:
                result, updated = replace_generation_while_reading(argv, env)
                expected_files = dict(before, **{"leases.json": updated})
            else:
                result = capture(argv, cwd=checkout, env=env, input=stdin)
                expected_files = before
            files = snapshot(state)
            result["files"] = files
            if result["code"] == 0 and "OAH_LEASE_FINISHED" in str(result["stdout"]):
                assert "transaction.json" not in files, result
                history = files["events.jsonl"]
                assert history.startswith(before["events.jsonl"]), result
                added = json.loads(history[len(before["events.jsonl"]):])
                assert added["event"] == "lease_finished", added
                assert re.fullmatch(r"[0-9a-f]{32}", added.pop("transaction_id")), added
                assert re.fullmatch(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{6})?Z", added.pop("ts")), added
                assert all(lease["task"] != "task" for lease in json.loads(files["leases.json"])["leases"]), result
                if event:
                    assert all(added[key] == value for key, value in event.items()), added
                result["files"] = dict(files, **{"events.jsonl": before["events.jsonl"] + json_line(added)})
            else:
                assert files == expected_files, (name, result, expected_files)
            return result

        if count_status:
            driver = case / "count_status.py"
            calls = case / "status-calls"
            put(case, driver.name, "import os\nimport subprocess\nimport sys\nfrom pathlib import Path\n"
                "if '--status' in sys.argv[2:]:\n"
                "    with Path(os.environ['OAH_TEST_STATUS_CALLS']).open('a') as log:\n"
                "        log.write('status\\n')\n"
                "raise SystemExit(subprocess.call(sys.argv[1:]))\n")
            rust_env["OAH_NODE"] = json.dumps([sys.executable, str(driver), node])
            rust_env["OAH_TEST_STATUS_CALLS"] = str(calls)
        released = None
        if not native_only:
            released = observed(python, ref_env)
            shutil.rmtree(state)
            for path, data in before.items():
                put(state, path, data)
        elif verified:
            (state / "gates/task/bindings.json").unlink()
            checked([native, "gates", "check", "task", "--ledger", LEDGER, "--approve"], cwd=checkout, env=rust_env)
            before = snapshot(state)
        if count_status:
            calls.unlink(missing_ok=True)
        rust = observed([native], rust_env)
        if count_status:
            assert calls.read_text().splitlines() == ["status"], (name, rust)
            rust["status_calls"] = 1
        if released is not None:
            assert released == rust, (name, released, rust)
        assert rust["code"] == expected and message in str(rust["stdout"]) + str(rust["stderr"]), (name, rust)
        if old_native and name == "non-unicode-summary":
            shutil.rmtree(state)
            for path, data in before.items():
                put(state, path, data)
            old = observed([old_native], rust_env)
            assert old["code"] == 2 and "arguments must be valid UTF-8" in str(old["stderr"]), old
        argv = [arg.encode("utf-8", "backslashreplace").decode() for arg in args]
        evidence.append(dict(name=name, argv=argv, initial=before, native_only=native_only, **rust))

    def files(*pairs):
        return lambda held, *_: [put(held, path, text) for path, text in pairs]

    def different_worktree(held, main, g, *_):
        put(main, "excluded.txt", "caller's unrelated change\n")
        put(held, "src/main.txt", "held change\n")
        put(held, ".oah/tasks/task/GATES.summary.md", "generated\n")
        g("add", "--", "src/main.txt", cwd=held)
        g("commit", "-qm", "held work", cwd=held)

    def scaffold_wiki(py):
        py("-c", "from datetime import date; from pathlib import Path; from oah.wiki.notes import scaffold_files\n"
           "for name, data in scaffold_files(date.today()).items():\n"
           "    path = Path('docs/wiki') / name\n"
           "    path.parent.mkdir(parents=True, exist_ok=True)\n"
           "    path.write_bytes(data.encode('utf-8') if isinstance(data, str) else data)\n")

    def bound(held, main, g, py, state, *, design=False, gates=False):
        put(held, PACKET, packet())
        if design:
            scaffold_wiki(py)
            py("design", "project", "add", "sample", "--title", "Sample")
            created = py("design", "new", "sample", "page", "--title", "Page", "--file", "-", input=b"Show reservations\n")
            match = re.search(r"sha256:[0-9a-f]{64}", created)
            assert match is not None, created
            digest = match.group()
            py("design", "accept", "sample", "page", "--revision", "1", "--digest", digest, "--reason", "approved")
            py("packet", "design", "task", "--design", "sample/page")
            g("add", ".", cwd=held)
            g("commit", "-qm", "design and packet", cwd=held)
        if gates:
            put(held, LEDGER, "- [x] G1: review the change\n  EVIDENCE: operator verified\n")
        extra = ["--gates", LEDGER] if gates else []
        py("start", "--task", "task", "--agent", "codex", "--packet", PACKET, *extra)
        binding = json.loads((state / "leases.json").read_bytes())["leases"][0]["intent"]
        put(main, ".git/return.txt", f"INTENT {binding['id']}@r{binding['revision']} {binding['digest']}\nAC1: deferred — follow up\n")
        if gates:
            py("gates", "check", "task", "--ledger", LEDGER, "--approve")

    def maintained(held, _main, g, py, _state):
        scaffold_wiki(py)
        g("add", ".", cwd=held)
        g("commit", "-qm", "start wiki", cwd=held)
        py("start", "--task", "task", "--agent", "codex", "--scope", "src")
        put(held, "src/main.txt", "changed\n")
        py("wiki", "maintain", "--task", "task")

    def posix_argv_cases():
        if os.name != "nt":
            compare("non-unicode-summary", [*ARGS[:-1], os.fsdecode(b"x\xff")],
                    compatibility=True, expected=1, message="OAH_SCOPE_EXCEEDED",
                    setup=files(("outside.txt", "change\n")))
            compare("non-unicode-option", [*ARGS, os.fsdecode(b"--unknown-\xff")],
                    compatibility=True, expected=2, message=r"--unknown-\udcff")

    if static_evidence:
        def wiki_cache(held, _, g, py, state, *, wiki_dir, count):
            put(held, ".oah/config.toml", f'[updates]\nafter_finish = false\n[wiki]\ndir = "{wiki_dir}"\n')
            put(held, ".gitignore", "build/\n.obsidian/\n.DS_Store\n")
            put(held / wiki_dir, "index.md", "# Index\n")
            put(held / wiki_dir, "log.md", "# Log\n")
            g("add", ".", cwd=held)
            g("commit", "-qm", "configured wiki", cwd=held)
            py("start", "--task", "task", "--agent", "codex", "--scope", "src")
            put(held, "src/main.txt", "changed\n")
            put(state, "wiki/.lock", "")
            put(held / wiki_dir, ".obsidian/workspace.json", "{}\n")
            put(held / wiki_dir, ".obsidian/workspace.json", '{"active": "index.md"}\n')
            put(held / wiki_dir, ".DS_Store", "local metadata\n")
            if count:
                build = held / "build"
                build.mkdir()
                for i in range(count):
                    (build / str(i)).touch()

        for case, wiki_dir, count in [("static-wiki-cache", "docs/wiki", 0), ("static-large-root-wiki", ".", 70_000)]:
            compare(case, [*ARGS, "--allow-missing-wiki-maintenance"], message="changed=1 gates=none",
                    setup=lambda *args: wiki_cache(*args, wiki_dir=wiki_dir, count=count))
        compare("wiki-exempt", message="changed=1", setup=maintained)
        posix_argv_cases()
        if unlazy is not None:
            compare("native-single-status", [*ARGS, "--return", ".git/return.txt"], verified=True,
                    setup=lambda *args: bound(*args, gates=True), message="gates=met", native_only=True,
                    count_status=True, event=dict(gates=dict(outcome="met", verified=True, handoff=[], ledgers=1)))
        return evidence

    for name, args, code in [
        ("help", ["--help"], 0), ("short-help", ["-h"], 0), ("missing", [], 2),
        ("ambiguous", [*ARGS, "--allow"], 2), ("unknown", [*ARGS, "--unknown"], 2),
        ("switch-value", [*ARGS, "--allow-structural=true"], 2),
        ("missing-value", [*ARGS, "--return", "--allow-structural"], 2),
    ]:
        compare(name, args, expected=code)
    compare("different-worktree", linked=True, setup=different_worktree, message="changed=1 gates=none")
    compare("scope-refusal", expected=1, message="OAH_SCOPE_EXCEEDED", setup=files(("outside.txt", "change\n")))
    posix_argv_cases()
    compare("scope-override", [*ARGS, "--allow-out-of-scope"], setup=files(("outside.txt", "change\n")),
            event=dict(out_of_scope=["outside.txt"], allowed_out_of_scope=True, summary=ARGS[-1]))
    compare("legacy-ignores-return", ["--ta=task", "--ag=codex", "--sum", "-2abc", "--ret", "missing"],
            event=dict(summary="-2abc"))
    compare("wrong-holder", [*ARGS, "--agent", "other"], expected=1, message="OAH_LEASE_NOT_YOURS")
    compare("worker", expected=1, worker=True, message="OAH_WORKER_LEASE_REFUSED")
    compare("malformed-state", expected=69, message="OAH_STATE_CORRUPT", state_files={"leases.json": "{bad\n"})
    compare("pending-gate-before-holder", [*ARGS, "--agent", "other", "--allow-out-of-scope"], expected=1,
            message="OAH_GATES_UNMET", setup=files((LEDGER, PENDING)), row=dict(gates=[LEDGER]))
    compare("required-ledger-is-missing", expected=1, message="OAH_GATES_MISSING", row=dict(gates=[LEDGER]))
    checked_ledger = PENDING.replace("[ ]", "[x]").replace("pending", "verified by operator")
    compare("missing-unlazy", expected=1, message="OAH_GATES_UNVERIFIED", setup=files((LEDGER, checked_ledger)), row=dict(gates=[LEDGER]))
    compare("structural", [*ARGS, "--allow-structural"], setup=files((LEDGER, checked_ledger)), row=dict(gates=[LEDGER]),
            event=dict(gates=dict(outcome="structural", verified=False, handoff=[], ledgers=1)))
    marker = "<!-- The product design this task implements; oah packet design <task> rewrites this section. -->"
    compare("design-before-gate", expected=1, message="OAH_DESIGN_BINDING_REQUIRED",
            setup=files((PACKET, f"# Task\n\n## Design\n{marker}\n"), (LEDGER, PENDING)), row=dict(gates=[LEDGER]))
    compare("missing-return-before-gate", expected=1, message="OAH_INTENT_RETURN_INVALID", setup=bound)
    compare("bad-stdin-return", [*ARGS, "--return", "-"], expected=1, message="OAH_INTENT_RETURN_INVALID", setup=bound, stdin=b"bad\n")
    compare("intent-return", [*ARGS, "--return", ".git/return.txt"], message="OAH_INTENT_ACS_OPEN AC1=deferred", setup=bound)
    if os.name != "nt":
        compare("generation-changed-while-reading-return", [*ARGS, "--return", ".git/return.pipe"], expected=1,
                message="OAH_LEASE_CHANGED", setup=bound, generation_race=True)
    compare("bound-design", [*ARGS, "--return", ".git/return.txt", "--allow-missing-wiki-maintenance"],
            message="intent=task@r1", setup=lambda *args: bound(*args, design=True))
    compare("wiki-before-gate", expected=1, message="OAH_WIKI_MAINTENANCE_MISSING",
            setup=files(("docs/wiki/index.md", "# Index\n"), (LEDGER, PENDING)), row=dict(gates=[LEDGER]))
    compare("wiki-override", [*ARGS, "--allow-missing-wiki-maintenance", "--allow-out-of-scope"],
            message="OAH_WIKI_MAINTENANCE_SKIPPED", setup=files(("docs/wiki/index.md", "# Index\n")))
    compare("wiki-exempt", message="changed=1", setup=maintained)
    compare("update-enabled-busy", setup=files((".oah/config.toml", "[updates]\nafter_finish = true\n")),
            args=[*ARGS, "--allow-out-of-scope"], message="OAH_LEASE_FINISHED")
    for task, kind, code in [("task", "origin", 1), ("sibling", "observation", 0)]:
        history = PRIOR + json_line({"event": f"design_transport_{kind}", "task": task})
        compare(f"transport-{kind}", expected=code, compatibility=True, state_files={"events.jsonl": history},
                message="OAH_DESIGN_TRANSPORT_HISTORY_UNKNOWN" if code else "OAH_LEASE_FINISHED")
    if unlazy is not None:
        def legacy_gates(*args, summary="current"):
            bound(*args, gates=True)
            path = args[0] / ".oah/tasks/task/GATES.summary.md"
            if summary == "absent":
                path.unlink()
            elif summary == "stale":
                path.write_text("old gate summary\n", encoding="utf-8")

        compare("released-gate-digests", [*ARGS, "--return", "-"], verified=True,
                compatibility=True, setup=legacy_gates, fixture_stdin=True, message="gates=met")
        for summary, code in [("absent", "MISSING"), ("stale", "STALE")]:
            compare(f"{summary}-verified-summary", [*ARGS, "--return", ".git/return.txt"], verified=True,
                    compatibility=True, expected=1, message=f"OAH_GATES_SUMMARY_{code}",
                    setup=lambda *args: legacy_gates(*args, summary=summary))
        compare("native-verified-gate", [*ARGS, "--return", ".git/return.txt"], verified=True,
                setup=legacy_gates, message="gates=met", native_only=True,
                event=dict(gates=dict(outcome="met", verified=True, handoff=[], ledgers=1)))
        if os.name != "nt":
            evidence.extend(publication_cases(root, python, reference, native, offline, unlazy, old_native))
    return evidence


def publication_cases(root, python, reference, native, offline, unlazy, old_native, *, evidence_scope=False):
    node = shutil.which("node")
    git = shutil.which("git")
    assert node is not None and git is not None
    driver = root / "observe_gate.py"
    put(root, driver.name, """import fcntl
import os
from pathlib import Path
import sys
import time

def writer_lock():
    with (Path(os.environ["OAH_STATE_DIR"]) / ".lock").open("rb") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            return "unlocked"
        except BlockingIOError:
            return "locked"

if "FINISH_MARKERS" in os.environ:
    markers = Path(os.environ["FINISH_MARKERS"])
    if sys.argv.pop(1) == "git":
        args = sys.argv[2:]
        if any(arg in args for arg in ("diff", "ls-files", "worktree", "check-ignore", "rev-parse", "config", "var")):
            with (markers / "git.log").open("a") as trace:
                trace.write(writer_lock() + " " + " ".join(args) + "\\n")
        if (late := os.environ.get("FINISH_LATE_FILE")) and "--others" in args and (markers / "resume-1").exists():
            import subprocess
            result = subprocess.run(sys.argv[1:], capture_output=True)
            Path(late).write_text("arrived after Git's final observation\\n")
            sys.stdout.buffer.write(result.stdout)
            sys.stderr.buffer.write(result.stderr)
            sys.exit(result.returncode)
        os.execv(sys.argv[1], sys.argv[1:])
else:
    sys.argv.pop(1)
if "--status" in sys.argv and "FINISH_MARKERS" in os.environ:
    attempt = len(list(markers.glob("start-*"))) + 1
    (markers / f"start-{attempt}").write_text(writer_lock())
    deadline = time.monotonic() + 20
    while not (markers / f"resume-{attempt}").exists():
        if time.monotonic() >= deadline:
            raise RuntimeError("test did not resume gate status")
        time.sleep(0.01)
os.execv(sys.argv[1], sys.argv[1:])
""")
    probe_path = root / "probe-bin"
    put(probe_path, "git", "#!/bin/sh\nexec " + shlex.join([sys.executable, str(driver), "git", git]) + ' "$@"\n')
    (probe_path / "git").chmod(0o755)
    results = []

    def observe(name, cli, env, *, old=False, change=None, refusal=None,
                exact=False, ignored_count=0, late_file=None, tool_checkout=unlazy):
        case = root / name
        repo, state, markers = (case / name for name in ("repo", "state", "markers"))
        for directory in (repo, state, markers):
            directory.mkdir(parents=True)
        run_env = dict(env, OAH_STATE_DIR=str(state), OAH_UNLAZY_DIR=str(tool_checkout),
                       PATH=f"{probe_path}{os.pathsep}{offline['PATH']}",
                       OAH_NODE=json.dumps([sys.executable, str(driver), "node", node]),
                       OPEN_AGENT_HARNESS_PYTHON=str(root / "unavailable" / "python3"))

        def run(argv):
            return checked(argv, cwd=repo, env=run_env)

        run(["git", "init", "-qb", "main"])
        put(repo, ".oah/config.toml", "[updates]\nafter_finish = false\n[gates]\ncommit_ledgers = true\n")
        if evidence_scope:
            put(repo, ".gitignore", "/build/\n.DS_Store\n")
            put(repo, "src/preexisting.txt", "present at start\n")
        put(repo, "src/main.txt", "before\n")
        put(repo, LEDGER, PENDING.replace("[ ]", "[x]").replace("pending", "operator verified"))
        run(["git", "add", ".oah", "src/main.txt", LEDGER, *([".gitignore"] if evidence_scope else [])])
        run(["git", "commit", "-qm", "fixture"])
        if evidence_scope:
            put(repo, "build/cache.bin", "before\n")
            for index in range(ignored_count):
                (repo / "build" / str(index)).touch()
        for task, holder, scope in [("task", "codex", "src"), ("sibling", "claude", "docs")]:
            run([*cli, "start", "--task", task, "--agent", holder, "--scope", scope,
                 *(["--gates", LEDGER] if task == "task" else [])])
        put(repo, "src/main.txt", "after\n")
        run([*cli, "gates", "check", "task", "--ledger", LEDGER, "--approve"])
        before = snapshot(state)

        def gate_start(process, attempt):
            marker = markers / f"start-{attempt}"
            deadline = time.monotonic() + 20
            while not marker.exists() or not marker.stat().st_size:
                assert process.poll() is None and time.monotonic() < deadline, (name, attempt, process.poll())
                time.sleep(0.01)
            return marker.read_text()

        argv = [*cli, "finish", *ARGS]
        finish_env = dict(run_env, FINISH_MARKERS=str(markers))
        if late_file:
            finish_env["FINISH_LATE_FILE"] = late_file
        with subprocess.Popen(argv, cwd=repo, env=finish_env,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as finish:
            try:
                phases = [gate_start(finish, 1)]
                assert phases == ["unlocked"], (name, phases)
                if old:
                    (markers / "resume-1").touch()
                    phases.append(gate_start(finish, 2))
                    assert phases[-1] == "locked", (name, phases)
                if change:
                    change(repo, state, run)
                renew = None
                elapsed = None
                if change is None and not evidence_scope:
                    start = time.monotonic()
                    renew = capture([*cli, "renew", "--task", "sibling", "--agent", "claude"], cwd=repo, env=run_env)
                    elapsed = time.monotonic() - start
                    assert renew["code"] == (69 if old else 0), (name, renew)
                    if old:
                        assert "OAH_STATE_LOCK_TIMEOUT" in renew["stderr"], renew
                    else:
                        assert elapsed < 10, (name, elapsed)
                    time.sleep(max(0, 12 - elapsed))
                during = snapshot(state)
                if change is not None or old:
                    assert during["leases.json"] == before["leases.json"], name
                    if name != "transport-drift":
                        assert during["events.jsonl"] == before["events.jsonl"], name
                (markers / f"resume-{len(phases)}").touch()
                stdout, stderr = (pipe.decode() for pipe in finish.communicate(timeout=20))
            finally:
                if finish.poll() is None:
                    finish.kill()

        assert len(list(markers.glob("start-*"))) == len(phases), (name, phases)
        if late_file:
            assert (repo / late_file).is_file(), (name, late_file)
        after = snapshot(state)
        if refusal:
            assert finish.returncode == 1 and refusal in stderr, (name, stdout, stderr)
            expected_state = before if cli == python else during
            assert after == expected_state, (name, [path for path in after.keys() | expected_state.keys()
                                                     if after.get(path) != expected_state.get(path)])
            event = None
        else:
            assert finish.returncode == 0 and "changed=1 gates=met" in stdout, (name, stdout, stderr)
            assert [row["task"] for row in json.loads(after["leases.json"])["leases"]] == ["sibling"], (name, after)
            assert after["events.jsonl"].startswith(during["events.jsonl"]), (name, after)
            event = json.loads(after["events.jsonl"][len(during["events.jsonl"]):])
            assert event.pop("transaction_id") and event.pop("ts") and event["event"] == "lease_finished", event
            task = next(row for row in json.loads(before["leases.json"])["leases"] if row["task"] == "task")
            assert event.pop("lease_id") == task["id"], event
            assert event["gates"] == dict(outcome="met", verified=True, handoff=[], ledgers=1), event
        traces = (markers / "git.log").read_text().splitlines()
        locked = [line for line in traces if line.startswith("locked ")]
        assert traces and any(any(f" {arg} " in line for arg in ("diff", "ls-files", "worktree", "check-ignore"))
                              for line in locked) == old, (name, traces)
        if cli != python and not old:
            assert not locked, (name, locked)
        results.append(dict(name=name, native_only=not exact, phases=phases, renew=renew, renew_seconds=elapsed, git=traces,
                            code=finish.returncode, stdout=stdout, stderr=stderr, event=event))
        print(name, phases, renew, elapsed, flush=True)
        return stdout, stderr, event

    if evidence_scope:
        def ignored_churn(repo, *_):
            put(repo, "build/cache.bin", "rewritten\n")
            put(repo, "build/created.bin", "created\n")
            put(repo, ".DS_Store", "created at worktree root\n")

        for case, count, change in [("large-ignored", 70_000, None), ("busy-ignored", 0, ignored_churn)]:
            released = observe(f"released-{case}", python, reference, ignored_count=count, change=change)
            reference_case = results.pop()
            corrected = observe(f"native-{case}", [native], offline, exact=True, ignored_count=count, change=change)
            assert released == corrected, (case, released, corrected)
            results[-1]["reference"] = reference_case

        def tracked_churn(repo, *_):
            put(repo, "src/main.txt", "later\n")

        observe("released-tracked-churn", python, reference, change=tracked_churn, refusal="OAH_GATES_STALE")
        reference_case = results.pop()
        observe("native-tracked-churn", [native], offline, change=tracked_churn, refusal="OAH_LEASE_CHANGED")
        results[-1]["reference"] = reference_case
        observe("native-untracked-removal", [native], offline, refusal="OAH_LEASE_CHANGED",
                change=lambda repo, *_: (repo / "src/preexisting.txt").unlink())
        observe("native-ignore-rule-churn", [native], offline, refusal="OAH_LEASE_CHANGED",
                change=lambda repo, *_: put(repo, "src/.gitignore", "preexisting.txt\n"))
        observe("native-arrival-after-final-inventory", [native], offline, refusal="OAH_LEASE_CHANGED",
                change=lambda repo, *_: (repo / "src/new/deep").mkdir(parents=True),
                late_file="src/new/deep/file.txt")
        tool = root / "isolated-unlazy"
        checked([git, "-c", "protocol.file.allow=always", "clone", "-q", "--shared", unlazy, tool], cwd=root, env=offline)
        observe("native-tool-head-drift", [native], offline, refusal="OAH_LEASE_CHANGED", tool_checkout=tool,
                change=lambda *_: put(tool, ".git/HEAD", "0" * 40 + "\n"))
        return results

    if old_native is not None:
        observe("old-finish-holds-lock", [old_native], offline, old=True)
    released = observe("released-finish-allows-renew", python, reference)
    corrected = observe("native-finish-allows-renew", [native], offline)
    assert released == corrected, (released, corrected)
    observe("worktree-drift", [native], offline, refusal="OAH_LEASE_CHANGED", change=lambda repo, *_: put(repo, "outside.txt", "late\n"))
    observe("index-drift", [native], offline, refusal="OAH_LEASE_CHANGED", change=lambda _, __, run:
        run(["git", "update-index", "--assume-unchanged", "src/main.txt"]))
    observe("ledger-drift", [native], offline, refusal="OAH_LEASE_CHANGED", change=lambda repo, *_:
        put(repo, LEDGER, (repo / LEDGER).read_text() + "\n# Late edit\n"))
    observe("binding-drift", [native], offline, refusal="OAH_LEASE_CHANGED", change=lambda _, state, __:
        put(state, "gates/task/bindings.json", (state / "gates/task/bindings.json").read_text() + "\n"))
    observe("wiki-drift", [native], offline, refusal="OAH_LEASE_CHANGED", change=lambda _, state, __:
        put(state, "wiki/maintenance.jsonl", "late\n"))
    observe("transport-drift", [native], offline, refusal="OAH_LEASE_CHANGED", change=lambda _, state, __:
        put(state, "events.jsonl", (state / "events.jsonl").read_text() +
            json_line(dict(event="design_transport_observation", task="sibling"))))
    return results


def main():
    assert sys.implementation.name == "cpython" and sys.version_info[:2] == (3, 14), sys.version
    parser = argparse.ArgumentParser(description="Compare native finish with the pinned public v1.7.14 CLI")
    parser.add_argument("--native", required=True, type=Path)
    parser.add_argument("--unlazy", type=Path, help="local checkout of the released pin for verified gate fixtures")
    parser.add_argument("--old-native", type=Path, help="optional regression binary that ran status under the lock")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--evidence-scope", action="store_true", help="run the POSIX Git input and ignored churn fixtures")
    modes.add_argument("--static-evidence", action="store_true", help="verify prepared Wiki, argv and gate fixtures")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    git = ["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf", "-C", str(Path(__file__).resolve().parents[3])]
    assert checked([*git, "rev-parse", f"{RELEASE}:src/oah"]).strip() == SOURCE_TREE
    archive = subprocess.check_output([*git, "archive", "--format=tar", RELEASE, "src/oah"])
    with tempfile.TemporaryDirectory(prefix="oah-finish-") as temp:
        root = Path(temp).resolve()
        source = root / "source"
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(source, filter="data")
        unlazy = args.unlazy.resolve(strict=True) if args.unlazy else None
        if unlazy:
            assert checked(["git", "-C", unlazy, "rev-parse", "HEAD"]).strip() == "16671491f6679ad9378f52604d3bc2415b4120c7"
        old_native = args.old_native.resolve(strict=True) if args.old_native else None
        results = run_fixtures(root, source, args.native.resolve(strict=True), unlazy, old_native,
                               args.evidence_scope, args.static_evidence)
    if args.output:
        args.output.write_bytes(json_line(dict(release=RELEASE, source_tree=SOURCE_TREE, cases=results)).encode())
    exact = sum(not result["native_only"] for result in results)
    print(f"{exact} exact public finish outcomes against {RELEASE}, {len(results) - exact} native-only checks")


if __name__ == "__main__":
    main()
