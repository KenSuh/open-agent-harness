import argparse
import hashlib
from importlib import import_module
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
from unicodedata import normalize as unicode_normalize

RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
PACKET = ".oah/tasks/task/PACKET.md"
TIMESTAMP = r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{6})?Z"


def capture(argv, **kwargs):
    result = subprocess.run(argv, capture_output=True, timeout=60, **kwargs)
    return dict(code=result.returncode, stdout=result.stdout.decode("utf-8"), stderr=result.stderr.decode("utf-8"))


def checked(argv, **kwargs):
    result = capture(argv, **kwargs)
    assert result["code"] == 0, (argv, result)
    return result["stdout"]


def json_line(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True) + "\n"


def packet(revision=1, purpose="Readers can see their reservations.", intent="task", design=""):
    return (
        f"# Task\n\n{design}<!-- OAH_INTENT:BEGIN -->\n"
        f"## Intent\nIntent-ID: {intent}\nRevision: {revision}\nStatus: accepted\n\n"
        f"### Problem\nReservation details are missing.\n### Desired outcome\n{purpose}\n"
        "### Success conditions\n- AC1: The page displays the reservation.\n"
        "### Constraints\n### Non-goals\n### Open questions\n<!-- OAH_INTENT:END -->\n"
        "## Scope\n- src\n## Plan\n- initial → codex → medium\n## Acceptance\n## Return\n"
    )


def normalize(value, tokens):
    if isinstance(value, dict):
        return {key: normalize(item, tokens) for key, item in value.items()}
    if isinstance(value, list):
        return [normalize(item, tokens) for item in value]
    if isinstance(value, str):
        value = re.sub(TIMESTAMP, "<time>", value)
        for original, token in tokens.items():
            value = value.replace(original, token)
    return value


def scenario(root, source, native):
    git_program = shutil.which("git")
    assert git_program
    git = Path(git_program).resolve()
    home, git_only, repo, linked = [root / name for name in ("home", "git-only", "repo", "linked")]
    home.mkdir()
    if os.name == "nt":
        git_only = git.parent
    else:
        git_only.mkdir()
        (git_only / "git").symlink_to(git)
    assert all(shutil.which(program, path=str(git_only)) is None for program in
               ("python", "python3", "python3.14", "py", "oah-project-tools"))
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR", "PATHEXT") if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1",
               GIT_AUTHOR_NAME="Fixture", GIT_AUTHOR_EMAIL="fixture@example.test",
               GIT_COMMITTER_NAME="Fixture", GIT_COMMITTER_EMAIL="fixture@example.test", NO_COLOR="1")
    reference_env = dict(env, PATH=os.environ["PATH"], PYTHONPATH=str(source / "src"), PYTHONUTF8="1")
    native_env = dict(env, PATH=str(git_only), OPEN_AGENT_HARNESS_PYTHON=str(home / "absent-python"))
    release = [sys.executable, "-S", "-B", "-m", "oah"]
    assert checked([*release, "--version"], cwd=home, env=reference_env).strip() == "oah 1.7.14"

    def git_run(cwd, *args):
        return checked([git, *args], cwd=cwd, env=reference_env)

    def write(name, text):
        target = repo / name
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text, encoding="utf-8")

    git_run(home, "init", "-q", "-b", "main", str(repo))
    write("src/staged.txt", "before\n")
    write("src/unstaged.txt", "before\n")
    write("src/removed.txt", "before\n")
    write("docs/.keep", "")
    write(".gitignore", "fixture-ignored\n")
    git_run(repo, "add", ".")
    git_run(repo, "commit", "-qm", "base")
    git_run(repo, "worktree", "add", "-q", "-b", "linked", str(linked))
    write("src/staged.txt", "staged\n")
    git_run(repo, "add", "src/staged.txt")
    write("src/unstaged.txt", "changed\n")
    (repo / "src/removed.txt").unlink()
    write("outside-new.txt", "preexisting\n")
    write("fixture-ignored", "ignored\n")

    paths = {"src/staged.txt", "src/unstaged.txt", "src/removed.txt", "outside-new.txt"}
    unknown = "0" * 64
    if os.name == "nt":
        import ctypes
        from ctypes import wintypes
        import msvcrt

        birth_before_rewrite = 125_911_584_000_000_000
        birth_time = wintypes.FILETIME(birth_before_rewrite & 0xFFFFFFFF, birth_before_rewrite >> 32)
        set_file_time = ctypes.WinDLL("kernel32", use_last_error=True).SetFileTime
        time_pointer = ctypes.POINTER(wintypes.FILETIME)
        set_file_time.argtypes = [wintypes.HANDLE, time_pointer, time_pointer, time_pointer]
        set_file_time.restype = wintypes.BOOL
        with (repo / "src/unstaged.txt").open("r+b") as file:
            if not set_file_time(msvcrt.get_osfhandle(file.fileno()), ctypes.byref(birth_time), None, None):
                raise ctypes.WinError(ctypes.get_last_error())

    def file_identity(info: os.stat_result) -> tuple[int, ...]:
        return info.st_dev, info.st_ino, info.st_mode, info.st_size, info.st_mtime_ns, info.st_ctime_ns

    def expected_baseline() -> tuple[dict[str, str], dict[str, tuple[tuple[int, ...], ...]]]:
        expected, mismatches = {}, {}
        for name in sorted(paths):
            rows = git_run(repo, "ls-files", "--stage", "-z", "--", name).split("\0")
            stage = b"".join(row.split("\t", 1)[0].encode("ascii") + b"\0" for row in rows if row) or b"\0"
            path = repo / name
            try:
                before = path.lstat()
            except FileNotFoundError:
                assert name == "src/removed.txt"
                expected[name] = hashlib.sha256(stage + b"missing").hexdigest()
                continue
            with path.open("rb") as file:
                opened = os.fstat(file.fileno())
                data = file.read()
                held = os.fstat(file.fileno())
                named = path.lstat()
            stamps = tuple(map(file_identity, (before, opened, held, named)))
            if len(set(stamps)) != 1:
                mismatches[name] = stamps
                expected[name] = unknown
            else:
                assert len(data) == before.st_size
                mode = str(before.st_mode & 0o111).encode("ascii")
                expected[name] = hashlib.sha256(stage + b"file\0" + mode + b"\0" + hashlib.sha256(data).digest()).hexdigest()
        if os.name == "nt":
            before, opened, _, _ = mismatches["src/unstaged.txt"]
            assert before[:-1] == opened[:-1] and before[-1] != opened[-1], (before, opened)
        else:
            assert not mismatches, mismatches
        return expected, mismatches

    state = repo / ".git/oah"
    observed = {}
    for profile, binary, client_env in (("release", release, reference_env),
                                         ("native", [str(native)], native_env)):
        tokens, commands = {}, {}

        def run(name, command, *args, code=0, diagnostic=None, cwd=repo, is_json=False):
            outcome = capture([*binary, command, *args], cwd=cwd, env=client_env)
            assert outcome["code"] == code, (profile, name, outcome)
            if diagnostic:
                assert outcome["stderr"].startswith(diagnostic), (profile, name, outcome)
            if is_json:
                outcome["stdout"] = json.loads(outcome["stdout"])
            commands[name] = dict(outcome)
            return outcome["stdout"]

        def doc():
            return json.loads((state / "leases.json").read_bytes())

        def history():
            events = [json.loads(line) for line in (state / "events.jsonl").read_bytes().splitlines()]
            for index, event in enumerate(events):
                if transaction := event.get("transaction_id"):
                    assert re.fullmatch(r"[a-f0-9]{32}", transaction), event
                    tokens[transaction] = f"<tx:{index}>"
            return events

        def snapshot():
            return tuple((state / name).read_bytes() for name in ("leases.json", "events.jsonl"))

        def identify(lease, label):
            key = lease["id"]
            assert re.fullmatch(r"[a-f0-9]{16}", key), lease
            tokens[key] = f"<id:{label}>"

        task = ("--task", "task", "--agent", "codex")
        rival = ("--task", "rival", "--agent", "human")
        bound = (*task, "--packet", PACKET)
        run("no-scope", "start", *task, code=2, diagnostic="OAH_USAGE")
        expected, mismatches = expected_baseline()
        first = run("scope-json", "start", *task, "--scope", "src", "--note", "검토 café",
                    "--gates", "../docs/GATES.md", "--gates", "../docs/./GATES.md", "--json",
                    is_json=True, cwd=repo / "src")
        identify(first, "task")
        assert first["scope"] == ["src"] and first["gates"] == ["docs/GATES.md"] and first["note"] == "검토 café"
        baseline = doc()["leases"][0]["dirty_at_start"]
        assert baseline == expected, (profile, baseline, expected, mismatches)
        assert "dirty_at_start" not in first and "generation" not in first
        before = snapshot()
        run("exists", "start", *task, "--scope", "src", code=1, diagnostic="OAH_LEASE_EXISTS")
        run("foreign-same-task", "start", "--task", "task", "--agent", "human", "--scope", "src",
            code=1, diagnostic="OAH_LEASE_CONFLICT", cwd=linked)
        run("overlap-linked", "start", *rival, "--scope", "src/nested", code=1,
            diagnostic="OAH_LEASE_CONFLICT", cwd=linked)
        assert snapshot() == before
        run("start-disjoint-linked", "start", *rival, "--scope", "docs", cwd=linked)
        identify(doc()["leases"][1], "rival")
        assert Path(doc()["leases"][1]["worktree"]) == linked
        assert not (linked / ".git/oah").exists()
        run("renew-linked", "renew", *rival, "--ttl-hours", "1.5", cwd=linked)
        run("release-linked", "release", *rival, "--reason", "done", cwd=repo)
        assert [row["task"] for row in doc()["leases"]] == ["task"]

        write(PACKET, packet())
        run("bind-existing", "start", *bound, "--scope", "docs", "--note", "ignored")
        assert doc()["leases"][0]["id"] == first["id"]
        assert doc()["leases"][0]["note"] == first["note"]
        assert doc()["leases"][0]["gates"] == first["gates"]
        assert doc()["leases"][0]["dirty_at_start"] == baseline
        assert doc()["leases"][0]["intent"]["revision"] == 1
        before = snapshot()
        write(PACKET, packet(purpose="Readers can also cancel reservations."))
        run("changed-intent-status", "intent", "show", "task")
        run("same-revision-changed-intent", "start", *bound, code=1, diagnostic="OAH_INTENT_REVISION_REQUIRED")
        write(PACKET, packet(revision=2, intent="another"))
        run("changed-id", "start", *bound, code=1, diagnostic="OAH_INTENT_ID_CHANGED")
        assert snapshot() == before
        write(PACKET, packet(revision=2, purpose="Readers can also cancel reservations."))
        run("raised-revision", "start", *bound, "--gates", "docs/next.md")
        assert doc()["leases"][0]["gates"] == ["docs/next.md"]
        assert history()[-1]["old_intent"]["revision"] == 1
        run("unchanged", "start", *bound)
        before = snapshot()
        write(PACKET, packet())
        run("lowered-revision", "start", *bound, code=1, diagnostic="OAH_INTENT_REVISION_INVALID")
        assert snapshot() == before
        write(PACKET, packet(revision=2, purpose="Readers can also cancel reservations."))
        run("bound-status", "status", "--json", is_json=True)
        stale = dict(doc()["leases"][0], id="old", task="stale", scope=["stale"],
                     expires_at="2020-01-01T00:00:00Z")
        state.joinpath("leases.json").write_text(json_line(dict(version=1, leases=[*doc()["leases"], stale])), encoding="utf-8")
        run("prune-before-refusal", "start", *rival, "--scope", "src/pkg", code=1, diagnostic="OAH_LEASE_CONFLICT")
        assert history()[-1]["event"] == "lease_expired" and history()[-1]["lease_id"] == "old"
        run("release-bound", "release", *task, "--reason", "done")
        assert doc()["leases"] == []
        (repo / PACKET).unlink()
        run("missing-packet", "start", *bound, code=1, diagnostic="OAH_INTENT_SOURCE_MISSING")
        assert str(repo / PACKET) + " does not exist" in commands["missing-packet"]["stderr"], commands["missing-packet"]
        run("outside-packet", "start", *task, "--packet", str(root / "unrelated.md"),
            code=1, diagnostic="OAH_INTENT_SOURCE_INVALID")
        assert not state.joinpath("transaction.json").exists()
        observed[profile] = normalize(dict(commands=commands, leases=doc(), events=history(), baseline=baseline), tokens)
        if mismatches:
            observed[profile]["baseline_identity_mismatches"] = mismatches
        shutil.rmtree(state)

    for name, release_output in observed["release"]["commands"].items():
        native_output = observed["native"]["commands"][name]
        assert release_output == native_output, (name, release_output, native_output)
    assert observed["release"]["events"] == observed["native"]["events"], observed
    assert observed["release"]["leases"] == observed["native"]["leases"], observed
    assert observed["release"]["baseline"] == observed["native"]["baseline"], observed

    def setup(*args):
        return checked([*release, *args], cwd=repo, env=reference_env)

    checked([*release[:-2], "-c", (
        "from datetime import date\nfrom pathlib import Path\nfrom oah.wiki.notes import scaffold_files\n"
        "for name, data in scaffold_files(date(2026, 1, 1)).items():\n"
        "    file = Path('docs/wiki') / name\n    file.parent.mkdir(parents=True, exist_ok=True)\n"
        "    file.write_bytes(data)\n"
    )], cwd=repo, env=reference_env)
    setup("design", "project", "add", "acme", "--title", "Acme")
    write("fixture-ignored", "People book a lesson.\n")
    setup("design", "new", "acme", "booking", "--title", "Booking", "--file", "fixture-ignored")
    design_store = repo / ".oah/designs/acme"
    uid = json.loads((design_store / "project.json").read_bytes())["uid"]

    def design_digest(revision):
        return json.loads((design_store / f"booking/revisions/r{revision}/revision.json").read_bytes())["digest"]

    accepted = design_digest(1)
    setup("design", "accept", "acme", "booking", "--revision", "1", "--digest", accepted, "--reason", "Approved")
    section = f"## Design\n\n- design: acme/booking\n- project uid: {uid}\n- revision: 1\n- digest: {accepted}\n\n"
    write(PACKET, packet(design=section))
    git_run(repo, "add", ".oah", "docs/wiki")
    git_run(repo, "commit", "-qm", "accepted design")
    for profile, binary, client_env in (("release", release, reference_env),
                                         ("native", [str(native)], native_env)):
        tokens, commands = {}, {}
        state.mkdir(exist_ok=True)
        common = unicode_normalize("NFC", (repo / ".git").resolve().as_posix())
        identity = dict(repo_common_identity="sha256:" + hashlib.sha256(common.encode("utf-8")).hexdigest(),
                        task_id="task", task_instance_id="b" * 32)
        event = dict(event="design_origin", task="task", design_schema=2, task_identity=identity,
                     origin=dict(status="linked", packet_design=dict(project="acme", design="booking", uid=uid,
                                                                      revision=1, digest=accepted)))
        (state / "events.jsonl").write_text(json_line(event), encoding="utf-8")
        run("design-requires-packet", "start", *task, "--scope", "src", code=1,
            diagnostic="OAH_DESIGN_BINDING_REQUIRED")
        run("design-partial-ack", "start", *bound, "--draft-revision", "2", code=1,
            diagnostic="OAH_DESIGN_INPUT_INVALID")
        designed = run("design-json", "start", *bound, "--json", is_json=True)
        identify(designed, "design")
        context = designed["design_context"]
        assert context["offered"] and not context["delivered"], context
        assert "People book a lesson.\n" in context["block"]
        assert context["record"]["block_sha256"] == "sha256:" + hashlib.sha256(context["block"].encode()).hexdigest()
        assert designed["design"]["task_identity"] == identity
        assert history()[-1]["design_output_baseline"]["reliable"]
        run("design-kept", "start", *bound)
        assert doc()["leases"][0]["design"] == designed["design"]
        run("design-rebased", "start", *bound, "--scope", "docs")
        assert doc()["leases"][0]["design"]["basis"] != designed["design"]["basis"]
        assert doc()["leases"][0]["design"]["task_identity"] == identity
        run("design-status", "status", "--json", is_json=True)
        run("design-release", "release", *task, "--reason", "done")
        observed[profile]["design"] = normalize(dict(commands=commands, leases=doc(), events=history()), tokens)
        shutil.rmtree(state)
    first, second = (observed[profile]["design"] for profile in ("release", "native"))
    for name, release_output in first["commands"].items():
        native_output = second["commands"][name]
        assert release_output == native_output, (name, release_output, native_output)
    assert first["events"] == second["events"], (first["events"], second["events"])
    assert first["leases"] == second["leases"]

    write("fixture-ignored", "People can list their lessons.\n")
    setup("design", "save", "acme", "booking", "--expect-revision", "1", "--expect-digest", accepted,
          "--reason", "Clarify listed lessons", "--file", "fixture-ignored")
    draft_digest = design_digest(2)
    for profile, binary, client_env in (("release", release, reference_env),
                                         ("native", [str(native)], native_env)):
        tokens, commands = {}, {}
        run("draft-refused", "start", *bound, code=1, diagnostic="OAH_DESIGN_NEEDS_REVIEW")
        acknowledgment = ("--draft-revision", "2", "--draft-digest", draft_digest,
                          "--draft-reason", "The accepted requirement still applies")
        acknowledged = run("draft-acknowledged", "start", *bound, *acknowledgment, "--json", is_json=True)
        identify(acknowledged, "draft")
        record = acknowledged["design"]
        tokens[record["task_identity"]["task_instance_id"]] = "<instance>"
        ack = record["draft_ack"]
        assert ack["viewed"]["working"] == dict(revision=2, digest=draft_digest)
        assert ack["reason"] == acknowledgment[-1] and ack["basis"] == record["basis"]
        assert re.fullmatch(r"[a-f0-9]{16}", ack["decision_id"]), ack
        tokens[ack["decision_id"]] = "<decision>"
        context = acknowledged["design_context"]
        assert context["offered"] and "People can list their lessons." in context["block"]
        info = context["record"]
        assert info["block_sha256"] == "sha256:" + hashlib.sha256(context["block"].encode()).hexdigest()
        for name in ("block_sha256", "fingerprint", "evidence_key"):
            tokens[info[name]] = f"<{name}>"
        assert info["block_bytes"] == len(context["block"].encode())
        info["block_bytes"] = len(re.sub(TIMESTAMP, "<time>", context["block"]).encode())
        tokens[record["basis"]] = "<basis>"
        run("draft-ack-kept-text", "start", *bound)
        run("draft-rebase-refused", "start", *bound, "--scope", "docs", code=1, diagnostic="OAH_DESIGN_NEEDS_REVIEW")
        assert doc()["leases"][0]["design"] == record
        observed[profile]["draft"] = normalize(dict(commands=commands, events=history(), leases=doc()), tokens)
        shutil.rmtree(state)
    first, second = (observed[profile]["draft"] for profile in ("release", "native"))
    for name, release_output in first["commands"].items():
        native_output = second["commands"][name]
        assert release_output == native_output, (name, release_output, native_output)
    assert first["events"] == second["events"], (first["events"], second["events"])
    assert first["leases"] == second["leases"], (first["leases"], second["leases"])

    write("fixture-ignored", "Reserve a lesson using the booking page.\n" * 7000)
    setup("design", "new", "acme", "guidance", "--title", "Guidance", "--file", "fixture-ignored")
    large_digest = json.loads((design_store / "guidance/revisions/r1/revision.json").read_bytes())["digest"]
    setup("design", "accept", "acme", "guidance", "--revision", "1", "--digest", large_digest, "--reason", "Approved")
    write(PACKET, packet(design=section.replace("booking", "guidance").replace(accepted, large_digest)))
    for profile, binary, client_env in (("release", release, reference_env),
                                         ("native", [str(native)], native_env)):
        commands = {}
        large = run("design-over-inline-budget", "start", *bound, "--json", is_json=True)["design_context"]
        assert large["block"] is None and not large["offered"] and not large["delivered"]
        assert large["record"]["omitted"][0]["reason"] == "over-budget"
        observed[profile]["over_budget"] = dict(plan=large["plan"], bytes=large["record"]["block_bytes"])
        shutil.rmtree(state)
    assert observed["release"]["over_budget"] == observed["native"]["over_budget"]
    checks = import_module(f"{__package__}.lease_start_readout" if __package__ else "lease_start_readout")
    observed["readout"] = checks.compare_readouts(repo, setup, git_run, write, packet, capture, (
        (release, reference_env), ([str(native)], native_env),
    ))
    return observed


def main():
    parser = argparse.ArgumentParser(description="Compare public native start with the pinned release")
    parser.add_argument("--native", required=True, type=Path)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    git = ["git", "-C", str(Path(__file__).resolve().parents[3])]
    assert checked([*git, "rev-parse", f"{RELEASE}:src/oah"]).strip() == SOURCE_TREE
    archive = subprocess.check_output([*git, "archive", "--format=tar", RELEASE, "src/oah"])
    with tempfile.TemporaryDirectory(prefix="oah-start-") as temp:
        root = Path(temp).resolve()
        source = root / "release"
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(source, filter="data")
        evidence = scenario(root, source, args.native.resolve(strict=True))
        if args.output:
            args.output.write_bytes(json_line(dict(release=RELEASE, source_tree=SOURCE_TREE, evidence=evidence)).encode())
        native_evidence = evidence["native"]
        count = sum(len(commands) for commands in (
            native_evidence["commands"], native_evidence["design"]["commands"], native_evidence["draft"]["commands"]
        )) + 1
        print(f"{count} matching public start, Design binding, and lease lifecycle outcomes")
        print(f"{len(evidence['readout'])} matching local Design readout comparisons")


if __name__ == "__main__":
    main()
