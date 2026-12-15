import hashlib
import io
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tarfile
import unicodedata


RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
INTENT_BLOB = "b0403e8dd4f49626853d33ec9307027a750554c4"
ROOT = Path(__file__).resolve().parents[4]
PACKET = """<!-- OAH_INTENT:BEGIN -->
## Intent
Intent-ID: example
Revision: 1
Status: accepted
### Problem
The packet contains café and 🐈.
### Desired outcome
Read the bound packet.
### Success conditions
- AC7: read the source bytes.
- AC2: compare ordered conditions.
### Constraints
### Non-goals
### Open questions
<!-- OAH_INTENT:END -->
"""


def command(args, **kwargs):
    result = subprocess.run(args, capture_output=True, check=True, timeout=30, **kwargs)
    assert not result.stderr, (args, result.stderr)
    return result.stdout


def inventory(root):
    entries = {}
    for path in (root, *sorted(root.rglob("*"))):
        found = path.lstat()
        content = None
        if stat.S_ISREG(found.st_mode):
            content = hashlib.sha256(path.read_bytes()).hexdigest()
        if stat.S_ISLNK(found.st_mode):
            content = os.readlink(path)
        entries[path.relative_to(root).as_posix()] = [
            found.st_mode, found.st_dev, found.st_ino, found.st_nlink, found.st_size,
            found.st_mtime_ns, content,
        ]
    return entries


def pinned_source(destination):
    git = ["git", "-C", str(ROOT)]
    assert command([*git, "rev-parse", f"{RELEASE}:src/oah"]).decode().strip() == SOURCE_TREE
    data = command([*git, "archive", RELEASE, "src/oah"])
    with tarfile.open(fileobj=io.BytesIO(data)) as archive:
        archive.extractall(destination, filter="data")
    source = destination / "src"
    assert command([*git, "hash-object", str(source / "oah/intent.py")]).decode().strip() == INTENT_BLOB
    return source


def capture(sandbox, fixtures):
    profile = (sys.implementation.name, sys.version_info[:2], unicodedata.unidata_version, sys.get_int_max_str_digits())
    assert profile == ("cpython", (3, 14), "16.0.0", 4300), profile
    if os.name == "nt":
        assert sys.version_info[:3] == (3, 14, 4), sys.version
    source = pinned_source(sandbox / "release")
    sys.path.insert(0, str(source))
    from oah import intent

    recorded = fixtures / "recorded checkout"
    linked = fixtures / "linked checkout"
    home = fixtures / "home"
    recorded.mkdir(parents=True)
    home.mkdir()
    env = {key: os.environ[key] for key in ("PATH", "SYSTEMROOT", "WINDIR") if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1",
               PYTHONPATH=str(source), PYTHONIOENCODING="utf-8", PYTHONUTF8="1")
    git = ["git", "-C", str(recorded)]
    command([*git, "init", "-q", "-b", "main"], env=env)
    command([*git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
             "commit", "-qm", "initial", "--allow-empty"], env=env)
    command([*git, "worktree", "add", "-q", "--detach", str(linked)], env=env)
    oah = [sys.executable, "-S", "-B", "-m", "oah"]
    assert command([*oah, "--version"], cwd=linked, env=env).strip() == b"oah 1.7.14"

    files = {}

    def put(name, data):
        path = recorded / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data.encode() if isinstance(data, str) else data)
        files[name] = path
        return path

    path = put("notes/PACKET.md", PACKET)
    assert not (linked / path.relative_to(recorded)).exists()
    put("utf8-bom-crlf.md", "\ufeff" + PACKET.replace("\n", "\r\n"))
    put("bare-cr.md", PACKET.replace("\n", "\r"))
    put("double-bom.md", "\ufeff\ufeff" + PACKET)
    put("bom-only.md", "\ufeff")
    put("empty.md", b"")
    put("invalid-utf8.md", b"\xef\xbb\xbf\xed\xa0\x80")
    padded = PACKET.encode().ljust(intent.MAX_BYTES - 1, b"x")
    put("under-limit.md", padded)
    put("at-limit.md", b"\xff" + padded)
    put("over-limit.md", b"\xef\xbb\xbf" + padded)
    draft = PACKET.replace("Status: accepted", "Status: draft")
    put("draft.md", draft)
    put("all-different.md", draft.replace("example", "changed").replace("Revision: 1", "Revision: 3")
        .replace("AC7", "AC3"))
    put("malformed.md", PACKET.replace("Status: accepted", "Status: !").replace("AC2:", "AC7:"))
    large_revision = PACKET.replace("Revision: 1", "Revision: " + "7" * 21)
    put("large-revision.md", large_revision)
    put("too-many-digits.md", PACKET.replace("Revision: 1", "Revision: " + "9" * 4301))
    files["notes"] = path.parent
    files["missing.md"] = recorded / "missing.md"
    files["empty.md/child"] = recorded / "empty.md/child"
    files["name-too-long"] = recorded / ("n" * 300)
    windows_names = {}
    if os.name == "nt":
        windows_names = {
            "component-255": "n" * 255,
            "component-256": "n" * 256,
            "overlong-parent": ("n" * 300) + "/child",
            "invalid-name": "bad<char",
        }
        files.update((name, recorded / spelling) for name, spelling in windows_names.items())
    else:
        files["link.md"] = recorded / "link.md"
        files["link.md"].symlink_to(path)
        files["dangling.md"] = recorded / "dangling.md"
        files["dangling.md"].symlink_to(files["missing.md"])
        files["hardlink.md"] = recorded / "hardlink.md"
        os.link(path, files["hardlink.md"])
        files["fifo.md"] = recorded / "fifo.md"
        os.mkfifo(files["fifo.md"])
        loop = recorded / "parent'loop"
        loop.symlink_to(loop.name)
        files["parent'loop/child"] = loop / "child"
        parent = recorded / "parent-link"
        parent.symlink_to(path.parent)
        files["parent-link/PACKET.md"] = parent / path.name

    leases = []

    def lease(name, bound_source=None, worktree=recorded, basis=PACKET, **changes):
        binding = None if bound_source is None else intent.parse(basis).bind(bound_source).to_json()
        if binding is not None:
            binding.update(changes)
        leases.append(dict(id=f"lease-{name}", task=name, agent="codex", scope=["src"], note="",
                           worktree=str(worktree), created_at="2000-01-01T00:00:00Z",
                           expires_at="2099-01-01T00:00:00Z", intent=binding))

    lease("unbound")
    lease("embedded-line-endings")
    leases[-1]["scope"] = ["src\nchild", "docs\r\nchild\rtail"]
    for name, bound_source in (
        ("recorded-not-in-invocation", "notes/PACKET.md"),
        ("absolute", str(path)),
        ("normalized-spelling", "./notes//./PACKET.md/"),
        ("parent-segment", "notes/../notes/PACKET.md"),
        ("absent", "missing.md"), ("not-a-directory", "empty.md/child"),
        ("directory", "notes"), ("crlf", "utf8-bom-crlf.md"), ("bare-cr", "bare-cr.md"),
        ("double-bom", "double-bom.md"), ("invalid-utf8", "invalid-utf8.md"),
        ("under-limit", "under-limit.md"), ("size-before-utf8", "at-limit.md"),
        ("malformed", "malformed.md"), ("revision-profile", "too-many-digits.md"),
        ("all-differences", "all-different.md"),
    ):
        lease(name, bound_source)
    lease("missing-in-recorded", "notes/PACKET.md", linked)
    lease("absolute-from-linked", str(path), linked)
    lease("draft-only", "draft.md", basis=draft)
    lease("id-only", "notes/PACKET.md", id="bound-id")
    lease("revision-only", "notes/PACKET.md", revision=2)
    lease("digest-only", "notes/PACKET.md", digest="sha256:" + "0" * 64)
    lease("condition-order-only", "notes/PACKET.md", acs=["AC2", "AC7"])
    lease("large-revision", "large-revision.md", basis=large_revision)
    if os.name != "nt":
        lease("symlink", "link.md")
        lease("dangling", "dangling.md")
        lease("fifo", "fifo.md")
        lease("ancestor-link", "parent-link/PACKET.md")
        lease("inspect-loop", "parent'loop/child")
    lease("inspect-name-too-long", files["name-too-long"].name)
    for name, spelling in windows_names.items():
        lease(f"inspect-{name}", spelling)

    state = recorded / ".git/oah"
    state.mkdir()
    (state / "leases.json").write_text(json.dumps(dict(version=1, leases=leases)), encoding="utf-8")
    before = inventory(fixtures)
    reads = []
    for name, path in files.items():
        try:
            content = intent.read_source(path).encode()
        except intent.SourceError as error:
            observed = dict(code=error.code, message=str(error))
        else:
            observed = dict(bytes=len(content), sha256=hashlib.sha256(content).hexdigest())
        reads.append(dict(name=name, path=str(path), result=observed))
    assert inventory(fixtures) == before
    status_json = command([*oah, "status", "--json"], cwd=linked, env=env).decode()
    assert inventory(fixtures) == before
    status_text = command([*oah, "status"], cwd=linked, env=env).decode()
    assert inventory(fixtures) == before
    return dict(release=RELEASE, source_tree=SOURCE_TREE, profile=f"{sys.version.split()[0]}, Unicode {profile[2]}, {profile[3]} digits",
                reads=reads, inventory=before, state=str(state), status_json=status_json, status_text=status_text)


def read_windows_source(sandbox, path):
    assert os.name == "nt" and sys.implementation.name == "cpython" and sys.version_info[:3] == (3, 14, 4)
    sys.path.insert(0, str(pinned_source(sandbox / "release")))
    from oah import intent

    try:
        return dict(text=intent.read_source(path))
    except intent.SourceError as error:
        cause = error.__cause__
        assert isinstance(cause, OSError), error
        return dict(code=error.code, message=str(error), errno=cause.errno, winerror=getattr(cause, "winerror", None))


if __name__ == "__main__":
    sandbox = Path(sys.argv[1])
    fixtures = sandbox / "fixtures"
    if sys.argv[2:3] == ["--read"]:
        result = read_windows_source(sandbox, Path(sys.argv[3]))
    else:
        result = inventory(fixtures) if "--inventory" in sys.argv[2:] else capture(sandbox, fixtures)
    sys.stdout.buffer.write(json.dumps(result).encode("ascii"))
