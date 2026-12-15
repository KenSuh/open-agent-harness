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


FIRST = """
from datetime import date
from pathlib import Path
from oah.design.store import open_store
from oah.wiki.notes import scaffold_files

today = date(2026, 1, 1)
for name, body in scaffold_files(today).items():
    path = Path('docs/wiki') / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(body.encode('utf-8') if isinstance(body, str) else body)
store = open_store()
store.add_project('sample', title='예약 프로젝트', event='register', today=today)
r1 = store.new('sample', 'booking', title='예약 “r1”', event='new-booking', today=today,
               parts={'design': '첫 번째 🍎\\n', 'request': '요청\\n', 'appendix': '첨부\\n', 'notes': '초기 메모\\n'})
store.accept('sample', 'booking', revision=1, digest=r1.digest, reason='승인', event='accept-one', today=today)
store.new('sample', 'draft', title='초안', event='new-draft', today=today, parts={'design': 'draft\\n'})
store.new('sample', 'agenda', title='First by ID', event='new-agenda', today=today, parts={'design': 'agenda\\n'})
store.add_project('zeta', title='Empty project', event='register-zeta', today=today)
"""

SECOND = """
from datetime import date
from oah.design.store import open_store

today = date(2026, 1, 2)
store = open_store()
old = store.context('sample', 'booking').current
store.save('sample', 'booking', expect_revision=old.revision, expect_digest=old.digest, reason='개선',
           title='예약 “r2”', parts={'design': '두 번째 "예약" 🚀\\n\\n세부 내용\\n'}, drop=('notes',),
           event='save-two', today=today)
store.add_project('alpha', title='Only registered on main', event='register-alpha', today=today)
store.new('alpha', 'new', title='On main', event='new-alpha', today=today, parts={'design': 'new\\n'})
"""


def capture(argv, **kwargs):
    result = subprocess.run(argv, capture_output=True, timeout=60, **kwargs)
    return dict(code=result.returncode, stdout=result.stdout.decode("utf-8"), stderr=result.stderr.decode("utf-8"))


def checked(argv, **kwargs):
    result = capture(argv, **kwargs)
    assert result["code"] == 0, (argv, result)
    return result["stdout"]


def inventory(root):
    def signature(path):
        metadata = path.lstat()
        content = None
        if stat.S_ISREG(metadata.st_mode):
            content = hashlib.sha256(path.read_bytes()).hexdigest()
        elif stat.S_ISLNK(metadata.st_mode):
            content = os.readlink(path)
        return metadata.st_mode, metadata.st_ino, metadata.st_mtime_ns, content

    return {path.relative_to(root): signature(path) for path in (root, *root.rglob("*"))}


def replay(root, source, native):
    fixtures = root / "fixtures"
    home = fixtures / "home"
    repo = fixtures / "fixture repo"
    outside = fixtures / "outside"
    for folder in (home, repo / "subfolder", outside):
        folder.mkdir(parents=True)
    git_command = shutil.which("git")
    assert git_command is not None
    git = Path(git_command).absolute()
    git_path = git.parent
    if os.name != "nt":
        git_path = fixtures / "only git"
        git_path.mkdir()
        (git_path / "git").symlink_to(git)
    state = fixtures / "state"
    python = [sys.executable, "-S", "-B"]
    native_env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR") if key in os.environ}
    native_env.update(PATH=str(git_path), HOME=str(home), USERPROFILE=str(home), XDG_CONFIG_HOME=str(home),
                      GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1", GIT_ALLOW_PROTOCOL="file",
                      GIT_TERMINAL_PROMPT="0", GIT_CONFIG_COUNT="2", GIT_CONFIG_KEY_0="core.autocrlf",
                      GIT_CONFIG_VALUE_0="false", GIT_CONFIG_KEY_1="core.hooksPath",
                      GIT_CONFIG_VALUE_1=str(home / "empty-hooks"), OAH_STATE_DIR=str(state))
    oracle_env = dict(native_env, PYTHONPATH=str(source / "src"), PYTHONUTF8="1", PYTHONIOENCODING="utf-8")
    oracle = [*python, "-m", "oah"]
    assert checked([*oracle, "--version"], cwd=home, env=oracle_env).strip() == "oah 1.7.14"

    def git_run(*args, cwd=repo):
        return checked([str(git), "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", *args],
                       cwd=cwd, env=native_env)

    git_run("init", "-qb", "main")
    git_run("commit", "--allow-empty", "-qm", "Initial")
    cases = []

    def run(args, *, cwd=repo, env=native_env):
        return capture([str(native), *args], cwd=cwd, env=env)

    def observe(label, *args, code=0, stdout="", stderr="", cwd=repo):
        before = inventory(fixtures)
        expected = capture([*oracle, "design", *args], cwd=cwd, env=oracle_env)
        assert inventory(fixtures) == before, ("pinned command changed files", label)
        native_args = ["design", *args]
        actual = run(native_args, cwd=cwd)
        assert inventory(fixtures) == before, ("native command changed files", label)
        disabled = dict(native_env, OPEN_AGENT_HARNESS_PYTHON=str(home / "unavailable" / "python3"))
        fallback = run(native_args, cwd=cwd, env=disabled)
        assert inventory(fixtures) == before, ("native command with override changed files", label)
        assert expected["code"] == code, (label, expected)
        if stdout:
            assert stdout in expected["stdout"], (label, expected)
        if stderr:
            assert stderr in expected["stderr"], (label, expected)
        assert actual == expected, (label, expected, actual)
        assert fallback == actual, (label, actual, fallback)
        cases.append(dict(name=label, args=native_args, inventory="unchanged", **actual))
        return actual

    def show(label, *args, **kwargs):
        return observe(label, "show", "sample", "booking", *args, **kwargs)

    def context(label, **kwargs):
        return observe(label, "context", "sample", "booking", **kwargs)

    def check(label, revision, digest, *args, design="booking", **kwargs):
        return observe(label, "check", "sample", design, "--revision", revision, "--digest", digest, *args, **kwargs)

    def status(label, *args, **kwargs):
        return observe(f"status-{label}", "status", *args, **kwargs)

    status("empty-text", stdout="OAH_DESIGN_NONE")
    empty = json.loads(status("empty-json", "--json")["stdout"])
    assert empty == dict(version=1, projects=[], diagnostics=[])
    status("unknown-project-empty", "absent", "--json", code=1, stderr="no local registration")
    checked([*python, "-c", FIRST], cwd=repo, env=oracle_env)
    git_run("add", ".")
    git_run("commit", "-qm", "Revision one")
    side = fixtures / "side checkout"
    git_run("worktree", "add", "-qb", "side", str(side))
    checked([*python, "-c", SECOND], cwd=repo, env=oracle_env)
    git_run("add", ".")
    git_run("commit", "-qm", "Revision two")
    record = repo / ".oah/designs/sample/booking"
    page = repo / "docs/wiki/designs/sample/sample--booking.md"
    r1 = json.loads((record / "revisions/r1/revision.json").read_bytes())["digest"]
    r2 = json.loads((record / "revisions/r2/revision.json").read_bytes())["digest"]
    draft = json.loads((repo / ".oah/designs/sample/draft/revisions/r1/revision.json").read_bytes())["digest"]
    bad = "sha256:" + "0" * 64

    for action in (None, "show", "context", "check", "status"):
        suffix = [action] if action else []
        reference = observe(f"help-{action or 'group'}", *suffix, "--help", stdout="usage: oah design")
        before = inventory(fixtures)
        assert run(["help", "design", *suffix]) == reference
        assert run(["--", "design", *suffix, "--help"]) == reference
        assert inventory(fixtures) == before
    observe("missing-action", code=2, stderr="<design command>")
    observe("unknown-action", "invalid", code=2, stderr="invalid choice")
    observe("missing-positionals", "context", code=2, stderr="project, design")
    observe("missing-check-options", "check", "sample", "booking", code=2, stderr="--revision, --digest")
    observe("unknown-option", "context", "sample", "booking", "--wat", code=2, stderr="unrecognized arguments")
    status("unknown-option", "--wat", code=2, stderr="unrecognized arguments")
    status("json-flag-value", "--json=true", code=2, stderr="argument --json: ignored explicit argument 'true'")
    status("help-flag-value", "--help=bad", code=2, stderr="argument -h/--help: ignored explicit argument 'bad'")
    status("extra-positional", "sample", "booking", "extra", code=2, stderr="unrecognized arguments: extra")
    status("invalid-project", "SAMPLE", "--json", code=1, stderr="OAH_DESIGN_ID_INVALID")
    status("unknown-project", "absent", code=1, stderr="no local registration")
    status("unknown-design", "sample", "absent", "--json", code=1, stderr="has no design absent")
    status("all-text", stdout="3 designs", cwd=repo / "subfolder")
    all_status = json.loads(status("all-json", "--json")["stdout"])
    assert [project["id"] for project in all_status["projects"]] == ["alpha", "sample", "zeta"]
    assert [design["design"] for design in all_status["projects"][1]["designs"]] == ["agenda", "booking", "draft"]
    assert all_status["projects"][2]["designs"] == [] and all_status["diagnostics"] == []
    status("filtered-text", "sample", stdout="nothing accepted")
    filtered = json.loads(status("filtered-json", "sample", "--j")["stdout"])
    assert filtered["projects"] == [all_status["projects"][1]]
    status("zero-design-project", "zeta", stdout="0 designs")
    status("one-design-project", "alpha", stdout="1 design")
    history = status("history-text", "sample", "booking", stdout="acceptances:")["stdout"]
    assert history.index("  r2 ") < history.index("  r1 ") < history.index("  a1 ")
    json_history = json.loads(status("history-json", "sample", "--json", "booking")["stdout"])
    assert [item["revision"] for item in json_history["revisions"]] == [2, 1]
    assert json_history["current"]["revision"] == 2 and json_history["accepted"]["revision"] == 1
    status("unaccepted-history", "sample", "draft", stdout="accepted none")
    show("non-integer-revision", "--revision", "two", code=2, stderr="invalid int value: 'two'")
    show("missing-revision-value", "--revision", code=2, stderr="argument --revision: expected one argument")
    show("out-of-range-revision", "--revision", "-1", code=1, stderr="revision -1: use a whole number from 1")
    observe("invalid-id", "show", "Sample", "booking", code=1, stderr="OAH_DESIGN_ID_INVALID")
    show("invalid-part", "--part", "aux", code=1, stderr="part ID 'aux'")
    show("current-unicode", stdout='두 번째 "예약" 🚀', cwd=repo / "subfolder")
    show("historical-unicode", "--revision", "１", stdout="첫 번째 🍎")
    show("historical-part", "--revision", "1", "--part", "request", stdout="요청")
    show("part-absent-from-current", "--part", "notes", code=1, stderr="it has appendix, design, request")
    show("revision-absent", "--revision", "999", code=1, stderr="not in the history")
    observe("design-absent", "context", "sample", "absent", code=1, stderr="has no design absent")
    data = json.loads(context("context-unicode-json")["stdout"])
    assert data["current"]["revision"] == 2 and data["accepted"]["revision"] == 1
    assert list(data["current"]["parts"]) == ["design", "appendix", "request"]
    check("matches-current", "2", r2, stdout="OAH_DESIGN_CURRENT")
    check("matches-accepted", "1", r1, "--accepted", stdout="OAH_DESIGN_CURRENT")
    check("old-versus-current", "1", r1, code=1, stderr="the design moved from revision 1 to revision 2")
    check("current-versus-accepted", "2", r2, "--accepted", code=1, stderr="the design moved from revision 2 to revision 1")
    check("invalid-digest-syntax", "2", "bad", code=1, stderr="OAH_DESIGN_ID_INVALID")
    check("digest-mismatch", "2", bad, code=1, stderr="its bytes changed under the same revision")
    check("unknown-binding", "3", bad, code=1, stderr="with that digest is not in the history")
    check("no-acceptance", "1", draft, "--accepted", design="draft", code=1, stderr="no revision is accepted")
    show("authority-plain", cwd=side, stdout='두 번째 "예약" 🚀', stderr="OAH_DESIGN_BEHIND")
    show("authority-historical-quiet", "--revision", "1", cwd=side, stdout="첫 번째 🍎")
    authority = json.loads(context("authority-context", cwd=side)["stdout"])
    assert authority["source"] == "authority" and authority["freshness"] == "behind"
    check("authority-check", "2", r2, cwd=side, stdout="OAH_DESIGN_CURRENT")
    status("authority-history-text", "sample", "booking", cwd=side, stdout="source=authority freshness=behind")
    assert json.loads(status("authority-history-json", "sample", "booking", "--json", cwd=side)["stdout"]) == authority
    authority_list = json.loads(status("authority-list", "--json", cwd=side)["stdout"])
    assert [project["id"] for project in authority_list["projects"]] == ["alpha", "sample", "zeta"]
    assert authority_list["projects"][0]["designs"][0]["freshness"] == "behind"
    status("authority-only-filter", "alpha", cwd=side, stdout="freshness behind")
    status("authority-only-history", "alpha", "new", cwd=side, stdout="source=authority freshness=behind")
    local_registration = side / ".oah/designs/sample/project.json"
    registration_bytes = local_registration.read_bytes()
    registration = json.loads(registration_bytes)
    registration["authority"] = "refs/heads/absent"
    local_registration.write_bytes(json.dumps(registration).encode("utf-8"))
    fallback = json.loads(context("authority-unavailable", cwd=side)["stdout"])
    assert fallback["source"] == "worktree" and fallback["freshness"] == "unknown"
    status("unavailable-authority-history", "sample", "booking", cwd=side, stdout="OAH_DESIGN_FRESHNESS_UNKNOWN")
    unknown = json.loads(status("unavailable-authority-list", "sample", "--json", cwd=side)["stdout"])
    assert unknown["diagnostics"][1]["code"] == "OAH_DESIGN_FRESHNESS_UNKNOWN"
    assert unknown["projects"][0]["designs"][1]["freshness"] == "unknown"
    check("unavailable-authority-blocks-check", "1", r1, cwd=side, code=69, stderr="OAH_DESIGN_FRESHNESS_UNKNOWN")
    local_registration.write_bytes(registration_bytes)

    page_bytes = page.read_bytes()
    page.write_bytes((side / page.relative_to(repo)).read_bytes())
    show("stale-page", stdout='두 번째 "예약" 🚀', stderr="OAH_DESIGN_PAGE_STALE")
    status("stale-history", "sample", "booking", stdout="shows revision 1 or an older project title")
    status("stale-list-text", "sample", stdout="OAH_DESIGN_PAGE_STALE")
    stale = json.loads(status("stale-list-json", "--json")["stdout"])
    assert stale["diagnostics"] == [dict(code="OAH_DESIGN_PAGE_STALE", message="docs/wiki/designs/sample/sample--booking.md is stale",
                                       path="docs/wiki/designs/sample/sample--booking.md", level="warning")]
    check("stale-page-still-matches", "2", r2, stdout="OAH_DESIGN_CURRENT")
    page.write_bytes(page_bytes.replace("세부 내용".encode(), "편집 내용".encode()))
    context("edited-page")
    status("edited-list", "sample", "--json", stdout="OAH_DESIGN_UNREGISTERED_EDIT")
    check("edited-page-blocks-check", "2", r2, code=1, stderr="OAH_DESIGN_UNREGISTERED_EDIT")
    page.write_bytes(b"# Foreign page\n")
    context("foreign-page")
    status("foreign-list", "sample", stdout="OAH_DESIGN_PAGE_FOREIGN")
    check("foreign-page-blocks-check", "2", r2, code=1, stderr="OAH_DESIGN_UNREGISTERED_EDIT")
    page.unlink()
    show("missing-page", stdout="두 번째", stderr="OAH_DESIGN_PAGE_MISSING")
    status("missing-page-list", "sample", "--json", stdout="OAH_DESIGN_PAGE_MISSING")
    page.write_bytes(page_bytes)

    journal = state / "wiki/design-journal.json"
    journal.write_text(json.dumps(dict(kind="save", project="sample", design="booking")), encoding="utf-8")
    pending = json.loads(context("pending-design-read")["stdout"])
    assert pending["recovery_pending"]["this_design"]
    rollover = state / "wiki/rollover-journal.json"
    rollover.write_bytes(b"{}\n")
    recovery = json.loads(status("recovery-list", "--json")["stdout"])
    assert [item["code"] for item in recovery["diagnostics"]] == ["OAH_DESIGN_RECOVERY_PENDING", "OAH_WIKI_RECOVERY_PENDING"]
    status("recovery-history", "sample", "booking", stdout="this design")
    rollover.unlink()
    journal.unlink()
    current_part = record / "revisions/r2/design.md"
    part_bytes = current_part.read_bytes()
    current_part.write_bytes(b"\xef\xbb\xbf" + part_bytes.replace(b"\n", b"\r\n"))
    show("normalized-bom-and-crlf", stdout='두 번째 "예약" 🚀')
    status("normalized-bom-and-crlf", "sample", "booking", "--json", stdout="두 번째")
    current_part.write_bytes(b"Text under the wrong digest.\n")
    context("corrupt-part", code=69, stderr="does not match the digest")
    status("corrupt-history", "sample", "booking", "--json", code=69, stderr="does not match the digest")
    status("corrupt-list-text", "sample", stdout="sample/booking: corrupt")
    corrupt = json.loads(status("corrupt-list-json", "sample", "--json")["stdout"])
    damaged = corrupt["projects"][0]["designs"][1]
    assert damaged["status"] == "corrupt" and damaged["current"] is None and damaged["page_state"] is None
    assert corrupt["diagnostics"][0]["code"] == "OAH_DESIGN_CORRUPT"
    check("corrupt-part-check", "2", r2, code=69, stderr="does not match the digest")
    show("historical-ignores-current-part", "--revision", "1", stdout="첫 번째")
    current_part.unlink()
    show("record-names-absent-part", code=69, stderr="is missing, but its revision names it")
    current_part.write_bytes(part_bytes)
    checked([*python, "-c",
             "from oah.design.store import open_store; "
             f"open_store().accept('sample', 'booking', revision=2, digest='{r2}', reason='Approved', event='accept-two')"],
            cwd=repo, env=oracle_env)
    accepted = json.loads(context("both-acceptance-records")["stdout"])
    assert accepted["current"] == accepted["accepted"] and accepted["acceptances"][1]["previous"]["sequence"] == 1
    history = status("both-acceptances-text", "sample", "booking", stdout="status=accepted")["stdout"]
    assert history.index("  a1 ") < history.index("  a2 ")
    assert json.loads(status("both-acceptances-json", "sample", "booking", "--json")["stdout"]) == accepted
    status("accepted-list", "sample", stdout="accepted, accepted r2")
    check("working-and-accepted-match", "2", r2, "--accepted", stdout="OAH_DESIGN_CURRENT")
    corrupt_project = repo / ".oah/designs/damaged"
    shutil.copytree(record, corrupt_project / "booking")
    (corrupt_project / "project.json").write_bytes(b"{")
    git_run("add", ".")
    git_run("commit", "-qm", "Corrupt project")
    status("corrupt-registration-text", stdout="project damaged: corrupt record (1 designs)")
    damaged = json.loads(status("corrupt-registration-json", "--json")["stdout"])
    assert [row["code"] for row in damaged["diagnostics"]] == ["OAH_DESIGN_CORRUPT"] * 3
    assert damaged["diagnostics"][0]["path"] == "refs/heads/main:.oah/designs/damaged/project.json"
    assert damaged["projects"][1]["id"] == "damaged" and damaged["projects"][1]["status"] == "corrupt"
    status("corrupt-registration-filter", "damaged", code=69, stderr="OAH_DESIGN_CORRUPT")
    (corrupt_project / "project.json").write_bytes(b"\xff")
    status("invalid-record-utf8", "damaged", code=69, stderr="'utf-8' codec can't decode byte 0xff")
    (corrupt_project / "project.json").write_bytes(b"{")
    rival = fixtures / "rival checkout"
    git_run("worktree", "add", "-qb", "rival", str(rival))
    rival_project = rival / ".oah/designs/alpha/project.json"
    registration = json.loads(rival_project.read_bytes())
    registration["authority"] = "refs/heads/rival"
    rival_project.write_bytes(json.dumps(registration).encode("utf-8"))
    git_run("add", ".oah/designs/alpha/project.json", cwd=rival)
    git_run("commit", "-qm", "Second authority claims alpha", cwd=rival)
    status("ambiguous-filter", "alpha", "--json", cwd=side, code=69,
           stderr="ambiguous authority evidence for project alpha: refs/heads/main, refs/heads/rival")
    ambiguous = json.loads(status("ambiguous-list", "--json", cwd=side)["stdout"])
    assert [project["id"] for project in ambiguous["projects"]] == ["sample", "zeta"]
    assert any("ambiguous authority evidence" in row["message"] for row in ambiguous["diagnostics"])
    observe("outside-git", "context", "sample", "booking", cwd=outside, code=69, stderr="OAH_NOT_A_REPO")
    status("outside-git", cwd=outside, code=69, stderr="OAH_NOT_A_REPO")
    before = inventory(fixtures)
    delegated = run(["design", "coverage", "--help"],
                    env=dict(native_env, OPEN_AGENT_HARNESS_PYTHON=str(home / "missing-python")))
    assert delegated["code"] == 69 and delegated["stderr"].startswith("OAH_SOURCE_PYTHON_INVALID:")
    assert inventory(fixtures) == before
    return cases


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--native", type=Path, required=True)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    repo = Path(__file__).resolve().parents[3]
    git = ["git", "-C", str(repo)]
    assert checked([*git, "rev-parse", f"{RELEASE}:src/oah"]).strip() == SOURCE_TREE
    archive = subprocess.check_output([*git, "-c", "core.autocrlf=false", "-c", "core.eol=lf",
                                       "archive", "--format=tar", RELEASE, "src/oah"])
    with tempfile.TemporaryDirectory(prefix="oah-design-read-") as temp:
        root = Path(temp).resolve()
        source = root / "source"
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(source, filter="data")
        cases = replay(root, source, args.native.resolve())
    if args.output:
        artifact = dict(release=RELEASE, source_tree=SOURCE_TREE, platform=sys.platform, cases=cases)
        args.output.write_text(json.dumps(artifact, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"{len(cases)} native and pinned CLI calls matched stdout, stderr and exit code with unchanged inventories")


if __name__ == "__main__":
    main()
