import argparse
import hashlib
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

RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
PACKET = """<!-- OAH_INTENT:BEGIN -->
## Intent
Intent-ID: {task}
Revision: 1
Status: {status}
### Problem
Records are hard to find.
### Desired outcome
People can find records by name.
### Success conditions
- AC1: A name search finds the record.
### Constraints
### Non-goals
### Open questions
<!-- OAH_INTENT:END -->
## Scope
- src
## Plan
- initial → codex → high
## Acceptance
## Return
"""

DESIGNS = """
import datetime as dt
from pathlib import Path
from oah.design.binding import PacketDesign, replace_section
from oah.design.model import DesignBinding
from oah.design.store import open_store
from oah.wiki.notes import scaffold_files

today = dt.date(2026, 1, 1)
for name, body in scaffold_files(today).items():
    path = Path('docs/wiki') / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(body.encode('utf-8') if isinstance(body, str) else body)
store = open_store()
store.add_project('sample', title='Sample', today=today)

def bind(task, context, revision, digest, *, uid=None):
    path = Path('.oah/tasks') / task / 'PACKET.md'
    binding = DesignBinding('sample', uid or context.project.uid, context.design, revision, digest)
    path.write_text(replace_section(path.read_text(encoding='utf-8'), PacketDesign.of(binding)), encoding='utf-8')

r1 = store.new('sample', 'search', title='Search', parts={'design': 'A searchable catalogue.\\n'}, today=today)
store.accept('sample', 'search', revision=1, digest=r1.digest, reason='Approved', today=today)
r2 = store.save('sample', 'search', expect_revision=1, expect_digest=r1.digest, reason='Refine search',
                parts={'design': 'Search matches a name.\\n'}, today=today)
context = store.context('sample', 'search')
bind('design-accepted', context, 1, r1.digest)
bind('design-draft', context, 2, r2.digest)
bind('design-invalid', context, 1, r1.digest, uid='0' * 32)
r3 = store.new('sample', 'archive', title='Archive', parts={'design': 'Archive old records.\\n'}, today=today)
bind('design-behind', context, 1, r1.digest)
bind('design-latest', context, 2, r2.digest)
bind('design-unaccepted', store.context('sample', 'archive'), 1, r3.digest)
"""

ACCEPT = """
import datetime as dt
from oah.design.store import open_store
store = open_store()
current = store.context('sample', 'search').current
store.accept('sample', 'search', revision=current.revision, digest=current.digest,
             reason='Approved', today=dt.date(2026, 1, 1))
"""


def capture(argv, **kwargs):
    result = subprocess.run(argv, capture_output=True, timeout=60, **kwargs)
    return dict(code=result.returncode, stdout=result.stdout.decode("utf-8"), stderr=result.stderr.decode("utf-8"))


def checked(argv, **kwargs):
    result = capture(argv, **kwargs)
    assert result["code"] == 0, (argv, result)
    return result["stdout"]


def inventory(root):
    def entry(path):
        metadata = path.lstat()
        content = None
        if stat.S_ISREG(metadata.st_mode):
            content = hashlib.sha256(path.read_bytes()).hexdigest()
        elif stat.S_ISLNK(metadata.st_mode):
            content = os.readlink(path)
        return metadata.st_mode, metadata.st_ino, metadata.st_mtime_ns, content

    return {path.relative_to(root): entry(path) for path in (root, *root.rglob("*"))}


def read_with_competing_writer(root, checkout):
    registration = checkout / ".oah/designs/sample/project.json"
    original = registration.read_bytes()
    metadata = registration.stat()
    git = shutil.which("git")
    assert git is not None
    shim = root / "git"
    shim.write_text(
        "#!/bin/sh\n"
        "for arg do\n"
        '    if [ "$arg" = symbolic-ref ]; then\n'
        '        printf "\\n" >> "$OAH_TEST_REGISTRATION" || exit 1\n'
        "        break\n"
        "    fi\n"
        "done\n"
        'exec "$OAH_TEST_GIT" "$@"\n',
        encoding="utf-8",
    )
    shim.chmod(0o755)

    def run(argv, *, cwd, env):
        try:
            writer_env = dict(env, PATH=f"{root}{os.pathsep}{env['PATH']}",
                              OAH_TEST_REGISTRATION=str(registration), OAH_TEST_GIT=git)
            result = capture(argv, cwd=cwd, env=writer_env)
            updated = registration.read_bytes()
            suffix = updated[len(original):]
            assert updated.startswith(original) and len(suffix) >= 3 and not suffix.strip(b"\n"), result
            return result
        finally:
            registration.write_bytes(original)
            os.utime(registration, ns=(metadata.st_atime_ns, metadata.st_mtime_ns))

    return run


def run(root, source, native):
    fixtures = root / "fixtures"
    repo = fixtures / "ordinary repo"
    outside = fixtures / "outside"
    home = fixtures / "home"
    for folder in (repo, outside, home, repo / "subfolder"):
        folder.mkdir(parents=True, exist_ok=True)
    env = {key: os.environ[key] for key in ("PATH", "SYSTEMROOT", "WINDIR") if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1",
               OAH_STATE_DIR=str(fixtures / "missing state"), PYTHONPATH=str(source / "src"),
               PYTHONIOENCODING="utf-8", PYTHONUTF8="1")
    python = [sys.executable, "-S", "-B"]
    oracle = [*python, "-m", "oah"]
    assert checked([*oracle, "--version"], cwd=home, env=env).strip() == "oah 1.7.14"
    checked(["git", "init", "-q", "-b", "main"], cwd=repo, env=env)
    checked(["git", "-c", "user.name=Example", "-c", "user.email=fixture@example.invalid",
             "commit", "--allow-empty", "-qm", "initial"], cwd=repo, env=env)
    cases = []

    def observe(name, args, *, cwd=repo, code=0, contains="OAH_PACKET_OK", git=True, run=capture):
        child_env = dict(env)
        if not git:
            child_env["PATH"] = str(home)
        before = inventory(fixtures)
        expected = run([*oracle, "packet", "check", *args], cwd=cwd, env=child_env)
        assert inventory(fixtures) == before, ("pinned command changed fixture", name)
        assert expected["code"] == code and contains in expected["stdout"] + expected["stderr"], (name, expected)
        child_env.pop("PYTHONPATH")
        child_env["OPEN_AGENT_HARNESS_PYTHON"] = str(home / "missing-python")
        actual = run([str(native), "packet", "check", *args], cwd=cwd, env=child_env)
        assert inventory(fixtures) == before, ("native command changed fixture", name)
        assert actual == expected, (name, expected, actual)
        cases.append(dict(name=name, args=[str(arg) for arg in args], cwd=str(cwd), code=code,
                          stdout=actual["stdout"], stderr=actual["stderr"], inventory="unchanged"))

    def packet(task, *, intent=None, status="accepted", text=None):
        path = repo / ".oah" / "tasks" / task / "PACKET.md"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text if text is not None else PACKET.format(task=intent or task, status=status), encoding="utf-8")
        return path

    good = packet("good")
    ledger = good.with_name("GATES.md")
    ledger.write_text("- [ ] G1: Marker\n  CHECK: touch ran-gate\n  EXPECT: exit 0\n  EVIDENCE: pending\n",
                      encoding="utf-8")
    observe("accepted-task-from-subfolder", ["good"], cwd=repo / "subfolder")
    observe("explicit-relative-file", ["--file", Path("..") / good.relative_to(repo)], cwd=repo / "subfolder")
    packet("draft", status="draft")
    observe("draft-refused", ["draft"], code=1, contains="OAH_INTENT_NOT_ACCEPTED")
    observe("draft-allowed", ["--allow-draft", "draft"], contains="status=draft")
    wrong = packet("wrong", intent="different")
    observe("explicit-follows-recognized-task", ["--file", wrong], code=1, contains="OAH_INTENT_ID_CHANGED")
    loose = repo / "My packet.md"
    loose.write_bytes(wrong.read_bytes())
    observe("explicit-file-without-task", ["--file", loose.name], contains="intent=different@r1")
    if os.name != "nt":
        link = repo / "packet link"
        link.symlink_to(loose.name)
        observe("linked-source", ["--file", link.name], code=1,
                contains=f"OAH_PACKET_INVALID {loose.name}")
    observe("invalid-task", ["../escape"], code=1, contains="OAH_TASK_INVALID")
    observe("missing-task-directory", ["absent"], code=1, contains="Create it with: oah packet new absent")
    observe("missing-explicit-task-file", ["--file", ".oah/tasks/not-there/PACKET.md"], code=1,
            contains="Create it with: oah packet new not-there")
    bad = packet("binary")
    bad.write_bytes(b"\xff")
    observe("invalid-source", ["binary"], code=1, contains="OAH_INTENT_SOURCE_INVALID")
    bad.write_text("A packet with no Intent markers.\n", encoding="utf-8")
    observe("missing-intent", ["binary"], code=1, contains="OAH_INTENT_MISSING")
    observe("directory-source", ["--file", good.parent], code=1, contains="is not a regular file")
    ledger.write_text("- [ ] G1: Incomplete\n  CHECK: touch ran-gate\n", encoding="utf-8")
    observe("malformed-gates", ["good"], code=1, contains="OAH_GATES_INVALID")
    ledger.write_bytes(b"\xff")
    observe("invalid-gate-source", ["good"], code=1, contains="OAH_GATES_INVALID: OAH_INTENT_SOURCE_INVALID")
    packet("warning", text=PACKET.format(task="warning", status="accepted").replace("- src\n", ""))
    observe("scope-warning", ["warning"], contains="warnings=1")
    external = outside / "external.md"
    external.write_bytes(good.read_bytes())
    observe("external-file", ["--file", external], contains=str(external))
    observe("task-outside-repository", ["good"], cwd=outside, code=69, contains="OAH_NOT_A_REPO")
    observe("task-without-git", ["good"], git=False, code=69, contains="OAH_GIT_MISSING")
    observe("explicit-file-without-git", ["--file", loose], git=False, contains=str(loose))

    for name in ("accepted", "draft", "invalid", "behind", "latest", "unaccepted"):
        packet("design-" + name)
    checked([*python, "-c", DESIGNS], cwd=repo, env=env)
    observe("design-with-newer-working-revision", ["design-accepted"], contains="accepted r1, working r2: accepted")
    observe("design-draft-binding", ["design-draft"], contains="accepted r1, working r2: not accepted")
    checked([*python, "-c", ACCEPT], cwd=repo, env=env)
    observe("design-behind", ["design-behind"], contains="warning OAH_DESIGN_PACKET_STALE")
    observe("design-accepted", ["design-latest"], contains="working r2: accepted")
    observe("design-unaccepted", ["design-unaccepted"], contains="warning OAH_DESIGN_NOT_ACCEPTED")
    observe("design-wrong-uid", ["design-invalid"], contains="warning OAH_DESIGN_BINDING_INVALID")
    missing = packet("design-missing")
    bound = (repo / ".oah/tasks/design-latest/PACKET.md").read_text(encoding="utf-8")
    missing.write_text(bound.replace("Intent-ID: design-latest", "Intent-ID: design-missing")
                       .replace("- design: sample/search", "- design: sample/absent"), encoding="utf-8")
    observe("design-missing", ["design-missing"], contains="missing: project sample has no design absent")
    malformed = packet("design-malformed", text=PACKET.format(task="design-malformed", status="accepted") +
                       "## Design\n<!-- The product design this task implements; "
                       "oah packet design <task> rewrites this section. -->\n- design: sample/search\n")
    observe("malformed-design", ["--file", malformed], code=1, contains="OAH_DESIGN_SECTION_INVALID")
    part = repo / ".oah/designs/sample/search/revisions/r2/design.md"
    checked(["git", "add", "."], cwd=repo, env=env)
    checked(["git", "-c", "user.name=Example", "-c", "user.email=fixture@example.invalid",
             "commit", "-qm", "design records"], cwd=repo, env=env)
    if os.name != "nt":
        observe("design-retry-exhausted", ["design-latest"], run=read_with_competing_writer(root, repo),
                contains="unknown: sample/search changed repeatedly while oah read its records and page; retry the read")

    observe("explicit-empty-file", ["--file", ""], code=1, contains="OAH_TASK_INVALID: None:")
    observe("explicit-empty-file-equals", ["--file="], code=1, contains="OAH_TASK_INVALID: None:")
    observe("explicit-empty-file-outside-repository", ["--file", ""], cwd=outside, code=69,
            contains="OAH_NOT_A_REPO")
    observe("explicit-empty-file-without-git", ["--file", ""], git=False, code=69, contains="OAH_GIT_MISSING")

    detached = fixtures / "detached checkout"
    detached.mkdir()
    checked(["git", "init", "-q", "-b", "main"], cwd=detached, env=env)
    checked(["git", "fetch", "-q", repo, "main"], cwd=detached, env=env)
    checked(["git", "checkout", "-q", "--detach", "FETCH_HEAD"], cwd=detached, env=env)
    assert not checked(["git", "for-each-ref", "refs/heads/"], cwd=detached, env=env)
    assert capture(["git", "symbolic-ref", "--quiet", "HEAD"], cwd=detached, env=env)["code"] == 1
    for state, text in (
        ("latest", "accepted r2, working r2: accepted"),
        ("unaccepted", "warning OAH_DESIGN_NOT_ACCEPTED"),
        ("behind", "warning OAH_DESIGN_PACKET_STALE"),
        ("invalid", "warning OAH_DESIGN_BINDING_INVALID"),
    ):
        observe(f"design-detached-{state}", [f"design-{state}"], cwd=detached, contains=text)
    (detached / part.relative_to(repo)).write_text("The stored part changed.\n", encoding="utf-8")
    observe("design-detached-unverified-part", ["design-latest"], cwd=detached, contains="invalid: .oah/designs/")

    linked = fixtures / "linked worktree"
    checked(["git", "worktree", "add", "-qb", "side", linked], cwd=repo, env=env)
    (linked / ".oah/designs/sample/project.json").unlink()
    (linked / part.relative_to(repo)).write_text("The local copy is stale.\n", encoding="utf-8")
    observe("design-from-committed-authority", ["design-latest"], cwd=linked, contains="working r2: accepted")

    alternate = fixtures / "alternate authority"
    checked(["git", "worktree", "add", "-qb", "alternate", alternate], cwd=repo, env=env)
    registration = alternate / ".oah/designs/sample/project.json"
    duplicate = json.loads(registration.read_bytes())
    duplicate["authority"] = "refs/heads/alternate"
    registration.write_text(json.dumps(duplicate) + "\n", encoding="utf-8")
    checked(["git", "-c", "user.name=Example", "-c", "user.email=fixture@example.invalid",
             "commit", "-qam", "alternate registration"], cwd=alternate, env=env)
    observe("design-ambiguous-authority", ["design-latest"], cwd=linked,
            contains="unknown: ambiguous authority evidence for project sample:")

    part.write_text("The stored part changed.\n", encoding="utf-8")
    observe("design-unverified-part", ["design-latest"], contains="invalid: .oah/designs/")
    return cases


def main():
    parser = argparse.ArgumentParser(description="Compare the native packet check with pinned public v1.7.14")
    parser.add_argument("--native", type=Path, required=True)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    git = ["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf", "-C", str(Path(__file__).resolve().parents[3])]
    assert checked([*git, "rev-parse", f"{RELEASE}:src/oah"]).strip() == SOURCE_TREE
    archive = subprocess.check_output([*git, "archive", "--format=tar", RELEASE, "src/oah"])
    with tempfile.TemporaryDirectory(prefix="oah-packet-check-") as temp:
        root = Path(temp).resolve()
        source = root / "source"
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(source, filter="data")
        cases = run(root, source, args.native.resolve())
    if args.output:
        artifact = dict(release=RELEASE, source_tree=SOURCE_TREE, cases=cases)
        args.output.write_text(json.dumps(artifact, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"{len(cases)} native and pinned CLI calls matched stdout, stderr and exit code with unchanged inventories")


if __name__ == "__main__":
    main()
