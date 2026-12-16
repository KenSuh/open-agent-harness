import argparse
import datetime as dt
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
from unittest.mock import patch


RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
ROOT = Path(__file__).resolve().parents[3]
PACKET = """<!-- OAH_INTENT:BEGIN -->
## Intent
Intent-ID: fixture
Revision: 1
Status: accepted
### Problem
A fixture needs a lookup.
### Desired outcome
Plan a lookup.
### Success conditions
- AC1: The lookup is planned.
### Constraints
### Non-goals
### Open questions
<!-- OAH_INTENT:END -->

## Scope
- `src`
## Plan
- initial: kind=docs intensity=low reasoning=low risk=low
## Acceptance
- Read the fixture.
## Return
"""


def capture(args, cwd, env):
    result = subprocess.run(args, cwd=cwd, env=env, capture_output=True, timeout=30)
    if os.name == "nt":
        assert all(b"\n" not in output.replace(b"\r\n", b"") for output in (result.stdout, result.stderr)), args
    return (result.returncode, result.stdout.replace(b"\r\n", b"\n"),
            result.stderr.replace(b"\r\n", b"\n"))


def checked(args, cwd, env):
    code, out, err = capture(args, cwd, env)
    assert code == 0, (args, code, out, err)
    return out


def write_json(path, value):
    path.write_bytes(json.dumps(value, ensure_ascii=False).encode("utf-8"))


def snapshot(root, unreadable=None):
    entries = {}
    for path in root.rglob("*"):
        info = path.lstat()
        data = os.readlink(path) if path.is_symlink() else path.read_bytes() if path != unreadable and path.is_file() else None
        entries[path.relative_to(root)] = (info.st_mode, info.st_mtime_ns, data)
    return entries


def windows_exclusive_read_handle(path):
    from ctypes import WinDLL, WinError, get_last_error, wintypes

    kernel = WinDLL("kernel32", use_last_error=True)
    create = kernel.CreateFileW
    create.argtypes = (wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, wintypes.LPVOID,
                       wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE)
    create.restype = wintypes.HANDLE
    close = kernel.CloseHandle
    close.argtypes = (wintypes.HANDLE,)
    handle = create(str(path), 0x80000000, 0, None, 3, 0x80, None)
    if handle == wintypes.HANDLE(-1).value:
        raise WinError(get_last_error())
    return close, handle


def normalize(result, output, window):
    from oah.discovery.store import digest

    code, out, err = result
    if output == "json":
        value = json.loads(out)
        requests = value.get("requests", ())

        def render():
            return (json.dumps(value, indent=2, ensure_ascii=False) + "\n").encode()
    else:
        requests = [json.loads(line) for line in out.splitlines()]

        def render():
            return "".join(json.dumps(item, sort_keys=True, ensure_ascii=False) + "\n"
                           for item in requests).encode()

    assert out == render()
    for request in requests:
        assert request["id"] == digest({name: item for name, item in request.items() if name != "id"})
        created = dt.datetime.fromisoformat(request["created_at"])
        expires = dt.datetime.fromisoformat(request["expires_at"])
        assert window[0] <= created <= window[1] and created < expires <= created + dt.timedelta(minutes=5)
        request["created_at"] = "2000-01-01T00:00:00+00:00"
        request["id"] = digest({name: item for name, item in request.items() if name != "id"})
    return code, render(), err


def replay(folder, native, gated, venv_python):
    executable = shutil.which("git")
    assert executable, "Git is required for the isolated fixture"
    git = Path(executable).absolute()
    home, work, temp = (folder / name for name in ("home", "work é", "tmp"))
    for path in (home, work, temp, home / "git-template"):
        path.mkdir()
    env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT") if name in os.environ}
    git_path = git.parent
    if os.name != "nt":
        git_path = folder / "git-only"
        git_path.mkdir()
        (git_path / "git").symlink_to(git)
    state = folder / "state"
    env.update(PATH=str(git_path), HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"),
               XDG_CONFIG_HOME=str(home / "xdg"), APPDATA=str(home / "appdata"), LOCALAPPDATA=str(home / "local"),
               OAH_STATE_DIR=str(state), TMPDIR=str(temp), TEMP=str(temp), TMP=str(temp), COLUMNS="80",
               PYTHONUTF8="1", PYTHONIOENCODING="utf-8", GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1",
               GIT_NO_LAZY_FETCH="1", GIT_TEMPLATE_DIR=str(home / "git-template"), GIT_CEILING_DIRECTORIES=str(folder))
    with patch.dict(os.environ, env, clear=True):
        compare_planner(folder, work, home, state, git, env, native, gated, venv_python)


def compare_planner(folder, work, home, state, git, env, native, gated, venv_python):
    assert checked([git, "rev-parse", f"{RELEASE}:src/oah"], ROOT, env).decode().strip() == TREE
    archive = subprocess.check_output([git, "archive", RELEASE, "src/oah"], cwd=ROOT, env=env, timeout=30)
    release = folder / "release"
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(release, filter="data")
    source = release / "src"
    reference = [sys.executable, "-B", "-S", "-m", "oah"]
    reference_env = dict(env, PYTHONPATH=str(source))
    missing_python = folder / ("python.exe" if os.name == "nt" else "python3")
    missing = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(missing_python))
    assert checked([*reference, "--version"], work, reference_env).strip() == b"oah 1.7.14"
    candidate_env = missing
    if gated:
        venv = folder / "source-venv"
        checked([venv_python, "-B", "-m", "venv", "--without-pip", venv], work, env)
        python = venv / ("Scripts/python.exe" if os.name == "nt" else "bin/python3")
        packages = Path(checked([python, "-B", "-c", "import sysconfig; print(sysconfig.get_path('purelib'))"],
                                work, env).decode().strip())
        assert packages.is_relative_to(venv)
        (packages / "oah-fixture.pth").write_text(f"{source}\n", encoding="utf-8")
        candidate_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(python))

    sys.dont_write_bytecode = True
    sys.path.insert(0, str(source))
    from oah import call, discovery, intent, skillsel
    from oah.capabilities import inventory, plan
    from oah.discovery import providers, store, tasks
    from oah.lease_cli import lease_design

    checked([git, "init", "-q"], work, env)
    args = ["capabilities", "plan"]
    initial = ["--task", "fixture", "--stage", "initial"]
    count = 0

    def compare(label, options, code, *, prefix=b"", output=None, cwd=work, unreadable=None):
        nonlocal count
        results = []
        before = snapshot(folder, unreadable)
        for binary, launch_env in ((reference, reference_env), ([native], candidate_env)):
            for _ in range(2):
                start = dt.datetime.now(dt.timezone.utc).replace(microsecond=0)
                result = capture([*binary, *args, *options], cwd, launch_env)
                end = dt.datetime.now(dt.timezone.utc).replace(microsecond=0)
                assert result[0] == code and result[2].startswith(prefix), (label, binary, result)
                assert snapshot(folder, unreadable) == before, (label, binary, "fixture changed")
                results.append((result, (start, end)))
        expected = [normalize(result, output, window) if output else result for result, window in results]
        assert all(result == expected[0] for result in expected), (label, expected)
        if gated:
            blocked = capture([native, *args, *options], cwd, missing)
            assert (blocked[0], blocked[1]) == (69, b"") and blocked[2].startswith(b"OAH_SOURCE_PYTHON_INVALID:")
            assert snapshot(folder, unreadable) == before, (label, "gate changed the fixture")
        count += 1
        print(f"PASS {label}: exit {code}")
        return results[0][0][1]

    compare("direct help", ["--help"], 0, cwd=home)
    compare("required arguments", [], 2)
    compare("invalid stage", ["--task=fixture", "--stage=wrong"], 2)
    compare("invalid engine", [*initial, "--engine=wrong"], 2)
    compare("outside Git", initial, 69, prefix=b"OAH_NOT_A_REPO:", cwd=home)
    compare("missing lease before inputs", [*initial, "--parent-inventory", "absent", "--skill-needs", "absent"],
            1, prefix=b"OAH_CAPABILITIES_USAGE:")
    packet = work / "PACKET.md"
    packet.write_text(PACKET, encoding="utf-8")
    (work / "src").mkdir()
    (work / "src/example.txt").write_text("fixture\n", encoding="utf-8")
    checked([git, "add", "."], work, env)
    checked([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
             "commit", "-qm", "fixture"], work, env)
    checked([*reference, "start", "--task", "fixture", "--agent", "claude", "--packet", "PACKET.md"],
            work, reference_env)
    compare("no needs ignores parent file", [*initial, "--parent-inventory", "absent", "--json"], 0)
    compare("no needs text with Codex and review", ["--task=fixture", "--stage=review", "--engine=codex"], 0)
    compare("explicit needs input failure", [*initial, "--skill-needs", "absent", "--json"], 1,
            prefix=b"OAH_SKILL_NEEDS_INVALID(malformed):")

    holder = call.bound_lease(state, "fixture")
    assert holder is not None
    parsed = call.read_packet(work, packet, parse_intent=intent.parse, read_source=intent.read_source)
    basis = call.task_basis(holder, lease_design(holder, state), parsed, root=work)
    settings = providers.settings_of(skillsel.settings_for(work))
    need = tasks.need(basis, dispatch_stage="initial", policy=discovery.policy_digest(settings), required=True)
    needs_file = folder / "needs.json"
    write_json(needs_file, tasks.needs_file("fixture", [need]))
    explicit = [*initial, "--skill-needs", needs_file]
    compare("missing selection before parent and relay inputs",
            [*explicit, "--parent-inventory", "absent", "--relay-result", "bad"], 1,
            prefix=b"OAH_SKILL_MANDATORY_MISSING:")
    review = json.loads((ROOT / "conformance/v0.4.0/review/record-mit-reviewed/expect.json").read_bytes())["ok"]
    body = b"---\nname: grill\ndescription: fixture\n---\nUse the fixture.\n"
    body_hash = "sha256:" + hashlib.sha256(body).hexdigest()
    review["frontmatter"]["allowed_tools"] = ["mcp__fixture__second", "mcp__fixture__first"]
    review["source"].update(skill_sha256=body_hash, skill_lf_sha256=body_hash)
    review["source"]["files"] = [{"path": "skills/grill/SKILL.md", "sha256": body_hash, "bytes": len(body)}]
    _, stored = store.put_review(state, review)
    tasks.select(state, need, [stored["id"]], basis=basis)
    compare("selected review without a pinned body refuses before capability input", [*explicit, "--json"], 1,
            prefix=b"OAH_SKILL_NOT_DELIVERABLE(pin-mismatch):")
    installed = work / ".claude/skills/grill"
    installed.mkdir(parents=True)
    (installed / "SKILL.md").write_bytes(body)
    unavailable = json.loads(compare("admitted pinned skill requires configured capabilities",
                                     [*explicit, "--json"], 1, prefix=b"OAH_CAPABILITY_UNAVAILABLE("))
    assert unavailable["requests"] == []
    now = dt.datetime.now(dt.timezone.utc).replace(microsecond=0)
    capabilities = ["mcp:fixture/second", "mcp:fixture/first"]
    entries = [inventory.parent_entry(cap, schema={"name": cap.split("/")[1], "inputSchema": {"type": "object"}},
                                      observed=now, effects=["read-local"]) for cap in capabilities]
    parent = folder / "parent.json"
    write_json(parent, inventory.parent_inventory(entries, observed=now))
    with_parent = [*explicit, "--parent-inventory", parent]
    requests = json.loads(compare("ordered parent requests in JSON", [*with_parent, "--json"], 1,
                                  prefix=b"OAH_CAPABILITY_RELAY_REQUIRED:", output="json"))["requests"]
    assert [item["capability_id"] for item in requests] == sorted(capabilities)
    compare("ordered parent requests in text", with_parent, 1,
            prefix=b"OAH_CAPABILITY_RELAY_REQUIRED:", output="text")
    relays = []
    for request in requests:
        record, _ = plan.ingest(state, request, capability=request["capability_id"], payload=b"local fixture result",
                                invocation={"at": request["created_at"], "outcome": "ok",
                                            "arguments_digest": store.digest({})},
                                now=dt.datetime.now(dt.timezone.utc))
        relays.append(record["id"])
    relay_args = [part for ref in reversed(relays) for part in ("--relay-result", ref)]
    selected = json.loads(compare("read back stored relays in deterministic order",
                                  [*with_parent, *relay_args, "--relay-result", relays[0], "--json"], 0))["plan"]
    assert [row["id"] for row in selected["selected"]] == sorted(capabilities)
    assert [row["relay"] for row in selected["selected"]] == relays
    assert selected["jev"]["status"] == "unused(plan-pure)"
    compare("missing relay result", [*with_parent, "--relay-result", "sha256:" + "0" * 64, "--json"],
            1, prefix=b"OAH_CAPABILITY_RELAY_REQUIRED(missing):")
    compare("review refuses stored relay", ["--task", "fixture", "--stage", "review",
                                             "--relay-result", relays[0], "--json"],
            1, prefix=b"OAH_CAPABILITY_UNSUPPORTED(review-isolated):")
    write_json(parent, inventory.parent_inventory(entries[:1], observed=now))
    compare("relay refuses after parent inventory changes", [*with_parent, *relay_args, "--json"],
            1, prefix=b"OAH_CAPABILITY_RELAY_REQUIRED(stale):")
    print(f"{count} paired cases repeated without any fixture changes"
          + ("; the missing-interpreter gate refused all cases" if gated else " with Python unavailable"))

    from oah.design import coverage
    from oah.design.sources.state import State
    from oah.wiki.notes import scaffold_files

    alternate = folder / "review-worktree"
    checked([git, "worktree", "add", "--detach", alternate, "HEAD"], work, env)
    compare("review accepts the leased intent from another worktree",
            ["--task", "fixture", "--stage", "review", "--json"], 0, cwd=alternate)
    compare("initial refuses another worktree before looking for a parent",
            [*initial, "--parent-inventory", "absent"], 1,
            prefix=b"OAH_WORKTREE_LEASE_MISMATCH:", cwd=alternate)

    saved_packet = work / "DISPATCH.md"
    saved_packet.write_bytes((PACKET + "\n## Notes\n- Dispatch instructions changed.\n").encode())
    saved = call.read_packet(work, saved_packet, parse_intent=intent.parse, read_source=intent.read_source)
    saved_intent = intent.parse(saved_packet.read_text(encoding="utf-8"))
    lease_binding = holder.binding()
    assert lease_binding is not None and saved_intent.digest == lease_binding.digest
    binding_path = state / "runs/fixture/intent-binding.json"
    binding_path.parent.mkdir(parents=True, exist_ok=True)
    write_json(binding_path, dict(source=saved_packet.name, id=saved_intent.id, revision=saved_intent.revision,
                                  digest=saved_intent.digest, history=[]))
    saved_basis = call.task_basis(holder, lease_design(holder, state), saved, root=work)
    initial_only = tasks.need(saved_basis, dispatch_stage="initial", policy=discovery.policy_digest(settings))
    write_json(needs_file, tasks.needs_file("fixture", [initial_only]))
    review_args = ["--task", "fixture", "--stage", "review", "--skill-needs", needs_file]
    assert json.loads(compare("different saved dispatch with no applicable needs (JSON)",
                              [*review_args, "--json"], 0)) == {"plan": None}
    compare("different saved dispatch with no applicable needs (text)", review_args, 0)
    compare("different saved dispatch with an applicable need rechecked against the lease",
            [*explicit, "--json"], 1, prefix=b"OAH_SKILL_NEEDS_INVALID(stale):")

    (alternate / saved_packet.name).write_bytes(saved_packet.read_bytes())
    (alternate / packet.name).unlink()
    compare("missing bound packet precedes the initial worktree refusal",
            [*initial, "--json"], 1, prefix=b"OAH_INTENT_SOURCE_MISSING:", cwd=alternate)
    (alternate / packet.name).write_bytes(packet.read_bytes())
    compare("restored bound packet still requires the initial leased worktree",
            [*initial, "--json"], 1, prefix=b"OAH_WORKTREE_LEASE_MISMATCH:", cwd=alternate)

    review_plan = ["--task", "fixture", "--stage", "review", "--json"]
    leases_path = state / "leases.json"
    original_leases = leases_path.read_bytes()
    review_leases = json.loads(original_leases)
    removed = folder / "removed-worktree"
    checked([git, "worktree", "add", "--detach", removed, "HEAD"], work, env)
    checked([git, "worktree", "remove", removed], work, env)
    assert not removed.exists()
    review_leases["leases"][0]["worktree"] = str(removed)
    write_json(leases_path, review_leases)
    try:
        prefix = (f"OAH_INTENT_NOT_CURRENT: task fixture is bound to {lease_binding.line()} and that intent is "
                  "missing: the bound source PACKET.md does not exist; restore it or bind the correct source")
        compare("R3-P1 review reports a removed recorded worktree's missing source",
                review_plan, 1, prefix=prefix.encode())
        spoofed = folder / "unregistered-worktree"
        spoofed.mkdir()
        review_leases["leases"][0]["worktree"] = str(spoofed)
        write_json(leases_path, review_leases)
        for label, content in (("valid", packet.read_bytes()), ("non-UTF-8", b"\xff")):
            (spoofed / packet.name).write_bytes(content)
            before = snapshot(folder)
            released = capture([*reference, *args, *review_plan], work, reference_env)
            result = capture([native, *args, *review_plan], work, candidate_env)
            if gated:
                assert result == released
            else:
                assert result[:2] == (1, b"")
                assert result[2].startswith(b"OAH_INTENT_NOT_CURRENT:") and (
                    b"stale: OAH_SKILL_NEEDS_INVALID: the recorded worktree cannot be verified." in result[2]
                ), (label, result)
                assert b"not UTF-8" not in result[2], result
                print(f"PASS R3-P2 review refuses an unverified owner before reading its {label} packet")
            assert snapshot(folder) == before
    finally:
        leases_path.write_bytes(original_leases)

    saved_binding = json.loads(binding_path.read_bytes())
    inaccessible = work / "inaccessible é"
    inaccessible.mkdir()
    saved_packet.rename(inaccessible / saved_packet.name)
    write_json(binding_path, dict(saved_binding, source=f"{inaccessible.name}/{saved_packet.name}"))
    if os.name == "posix" and os.geteuid() != 0:
        inaccessible.chmod(0)
        try:
            compare("unsearchable saved packet parent is an unreadable source",
                    review_plan, 1, prefix=b"OAH_INTENT_SOURCE_UNREADABLE:")
        finally:
            inaccessible.chmod(0o700)
    else:
        print("SKIP unsearchable packet parent: requires a non-root POSIX user")
    (inaccessible / saved_packet.name).rename(saved_packet)
    inaccessible.rmdir()

    portable_source = ".oah//tasks/./fixture/paquet é.md"
    portable_path = work / portable_source
    portable_path.parent.mkdir(parents=True)
    write_json(binding_path, dict(saved_binding, source=portable_source))
    compare("portable saved packet diagnostic for missing source", review_plan, 1,
            prefix=f"OAH_INTENT_SOURCE_MISSING: {portable_path} does not exist;".encode())
    portable_path.mkdir()
    compare("portable saved packet diagnostic for directory", review_plan, 1,
            prefix=f"OAH_INTENT_SOURCE_INVALID: {portable_path} is not a regular file;".encode())
    portable_path.rmdir()
    for label, content, prefix in (
        ("size limit", b" " * (1024 * 1024), f"OAH_INTENT_SOURCE_INVALID: {portable_path} is 1048576 bytes;"),
        ("non-UTF-8", b"\xff", f"OAH_INTENT_SOURCE_INVALID: {portable_path} is not UTF-8 text;"),
        ("malformed Intent", b"no markers\n", f"OAH_PACKET_INTENT_INVALID: {portable_path}:"),
        ("malformed Design", (PACKET + "\n## Design\n"
                              "<!-- The product design this task implements; oah packet design <task> rewrites this section. -->\n"
                              "- design: missing-parts\n").encode(),
         f"OAH_DESIGN_SECTION_INVALID: {portable_path}:"),
    ):
        portable_path.write_bytes(content)
        compare(f"portable saved packet diagnostic for {label}", review_plan, 1, prefix=prefix.encode())
    if os.name == "nt":
        portable_path.write_bytes(saved_packet.read_bytes())
        before = snapshot(folder)
        close, handle = windows_exclusive_read_handle(portable_path)
        try:
            compare("portable saved packet diagnostic for Windows sharing refusal", review_plan, 1,
                    prefix=f"OAH_INTENT_SOURCE_UNREADABLE: cannot read {portable_path}: ".encode(),
                    unreadable=portable_path)
        finally:
            assert close(handle)
        assert snapshot(folder) == before
    portable_path.unlink()

    absent_source = "../absent-packet.md"
    write_json(binding_path, dict(saved_binding, source=absent_source))
    missing = (f"OAH_INTENT_SOURCE_MISSING: {work / absent_source} does not exist; "
               "check the path given with --packet\n")
    compare("absent saved packet outside the worktree is missing",
            review_plan, 1, prefix=missing.encode("utf-8"))
    write_json(binding_path, saved_binding)

    outside_packet = folder / "OUTSIDE.md"
    outside_packet.write_bytes(packet.read_bytes())
    for location, target in (("inside", packet), ("outside", outside_packet)):
        try:
            portable_path.symlink_to(target)
        except OSError as error:
            if os.name != "nt" or getattr(error, "winerror", None) != 1314:
                raise
            print("SKIP intent packet symlinks: Windows lacks symbolic link privilege (1314)")
            break
        write_json(binding_path, dict(saved_binding, source=portable_source))
        compare(f"dispatch rejects an intent packet symlink {location} the worktree",
                review_plan, 1, prefix=f"OAH_INTENT_SOURCE_INVALID: {portable_path} is a symbolic link;".encode())
        portable_path.unlink()

    link = work / "linked-parent"
    for location, target in (("inside", work / "real-parent"), ("outside", folder / "outside-parent")):
        target.mkdir()
        leaf = target / "source.md"
        leaf.write_bytes(packet.read_bytes() if location == "inside" else b"\xff")
        if os.name == "nt":
            checked([env["COMSPEC"], "/d", "/c", "mklink", "/J", str(link), str(target)], work, env)
        else:
            link.symlink_to(target, target_is_directory=True)
        write_json(binding_path, dict(saved_binding, source=f"{link.name}/{leaf.name}"))
        try:
            if location == "inside":
                compare("inside parent link resolves before checking the dispatch binding",
                        review_plan, 1, prefix=b"OAH_INTENT_SOURCE_MISMATCH:")
            else:
                before = snapshot(folder)
                reference_result = capture([*reference, *args, *review_plan], work, reference_env)
                assert reference_result[0] == 1 and reference_result[2].startswith(b"OAH_INTENT_SOURCE_INVALID:")
                result = capture([native, *args, *review_plan], work, candidate_env)
                if gated:
                    assert result == reference_result, result
                else:
                    assert result == (1, b"", b"OAH_SKILL_NEEDS_INVALID(stale): the packet is outside the lease worktree\n"), result
                    print("PASS outside parent link is refused before decoding its target")
                assert snapshot(folder) == before
                bound_source = f"{link.name}/{leaf.name}"
                (alternate / link.name).mkdir()
                (alternate / bound_source).write_bytes(packet.read_bytes())
                write_json(binding_path, saved_binding)
                leases_path = state / "leases.json"
                original_leases = leases_path.read_bytes()
                review_leases = json.loads(original_leases)
                review_leases["leases"][0]["intent"]["source"] = bound_source
                write_json(leases_path, review_leases)
                before = snapshot(folder)
                try:
                    reference_result = capture([*reference, *args, *review_plan], alternate, reference_env)
                    assert reference_result[0] == 1 and b"is not UTF-8 text" in reference_result[2], reference_result
                    result = capture([native, *args, *review_plan], alternate, candidate_env)
                    if gated:
                        assert result == reference_result, result
                    else:
                        assert result[0] == 1 and result[2].startswith(b"OAH_INTENT_NOT_CURRENT:"), result
                        assert b"the packet is outside the lease worktree" in result[2], result
                        print("PASS review refuses an outside lease source in its recorded worktree")
                    assert snapshot(folder) == before
                finally:
                    leases_path.write_bytes(original_leases)
        finally:
            if os.name == "nt":
                link.rmdir()
            else:
                link.unlink()
    binding_path.unlink()

    sources = State(store.root(state))
    auxiliary = b"The synthetic fixture has a lookup.\n"
    aux_pin = "sha256:" + hashlib.sha256(auxiliary).hexdigest()
    assert "sha256:" + sources.put_blob(body) == body_hash
    (installed / "SKILL.md").unlink()
    review["source"]["files"].append(
        {"path": "skills/grill/references/example.md", "sha256": aux_pin, "bytes": len(auxiliary)})
    _, stored = store.put_review(state, review)
    need = dict(version=1, design_stage="purpose", check="terms", condition="always", required=True,
                required_by=["purpose.terms"], scope=["src"], dispatch_stages=["initial"],
                resolution="skill", review=stored["id"], gap=None, host=["claude"], invocation="model",
                auxiliary=[dict(path="references/example.md", sha256=aux_pin, required=True)])
    need["id"] = coverage.need_id(need)
    link = dict(skill="grill", need_id=need["id"], required=True, required_by=need["required_by"],
                seed=None, review=stored["id"], installed=None, condition="always", mode="conditional",
                status="linked", reason=None, pin=coverage.review_pin(stored), license=coverage.review_license(stored),
                invocation={"model": True, "user_only": False})
    design_text = "People look up a label in a synthetic fixture.\n"
    ref = dict(project="sample", design="lookup", revision=1, digest="sha256:" + "0" * 64)

    class CoverageEvidence(coverage.Evidence):
        def review(self, digest: str):
            return store.get_review(state, digest)

    covered = coverage.apply(coverage.empty(), dict(version=1, expected=ref, ops=[
        dict(op="link-skill", stage="purpose", need=need, link=link),
    ]), texts={"design": design_text}, ref=ref, evidence=CoverageEvidence())

    for name, data in scaffold_files(dt.date(2026, 1, 1)).items():
        path = work / "docs/wiki" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    design_file, coverage_file = folder / "design.md", folder / "coverage.md"
    design_file.write_bytes(design_text.encode())
    coverage_file.write_bytes(coverage.render(covered).encode())

    def setup(*options):
        return checked([*reference, *options], work, reference_env)

    setup("release", "--task", "fixture", "--agent", "claude", "--reason", "Fixture")
    setup("design", "project", "add", "sample", "--title", "Sample")
    setup("design", "new", "sample", "lookup", "--title", "Lookup", "--file", design_file,
          "--part", f"coverage={coverage_file}")
    records = work / ".oah/designs/sample"
    uid = json.loads((records / "project.json").read_bytes())["uid"]
    accepted = json.loads((records / "lookup/revisions/r1/revision.json").read_bytes())["digest"]
    setup("design", "accept", "sample", "lookup", "--revision", "1", "--digest", accepted, "--reason", "Fixture")
    designed = work / "DESIGNED.md"
    designed.write_bytes((PACKET.replace("Intent-ID: fixture", "Intent-ID: designed")
                          + f"\n## Design\n- design: sample/lookup\n- project uid: {uid}\n"
                          f"- revision: 1\n- digest: {accepted}\n").encode())
    checked([git, "add", ".oah", "docs/wiki", "DESIGNED.md"], work, env)
    checked([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
             "commit", "-qm", "design fixture"], work, env)
    setup("start", "--task", "designed", "--agent", "claude", "--packet", designed.name)
    designed_args = ["--task", "designed", "--stage", "initial"]
    compare("accepted coverage requires its reviewed auxiliary before opening the parent",
            [*designed_args, "--parent-inventory", "absent", "--json"], 1,
            prefix=b"OAH_SKILL_REFERENCE_UNAVAILABLE(inaccessible):")
    assert "sha256:" + sources.put_blob(auxiliary) == aux_pin
    compare("accepted coverage with verified body and auxiliary supplies a required capability",
            [*designed_args, "--json"], 1, prefix=b"OAH_CAPABILITY_UNAVAILABLE(not-configured):")
    compare("accepted coverage omits a skill outside its dispatch stages",
            ["--task", "designed", "--stage", "review", "--json"], 0)
    designed_text = designed.read_text(encoding="utf-8")
    design_intent = intent.parse(designed_text)
    design_dispatch = work / "DESIGNED-DISPATCH.md"
    design_binding = state / "runs/designed/intent-binding.json"
    design_binding.parent.mkdir(parents=True, exist_ok=True)
    write_json(design_binding, dict(source=design_dispatch.name, id=design_intent.id,
                                   revision=design_intent.revision, digest=design_intent.digest, history=[]))
    for label, text in (
        ("omits Design", designed_text.split("\n## Design\n", 1)[0]),
        ("names a different Design revision", designed_text.replace("- revision: 1", "- revision: 2")),
    ):
        design_dispatch.write_bytes(text.encode())
        assert json.loads(compare(f"saved dispatch {label} and the lease supplies Design",
                                  ["--task", "designed", "--stage", "review", "--json"], 0)) == {"plan": None}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(
        description="Replay the pinned public planner against a built CLI using only local fixture state."
    )
    parser.add_argument("--native", required=True, type=Path)
    parser.add_argument("--expect-legacy-gate", action="store_true",
                        help="test the pinned source fallback and confirm the native route remains gated")
    parser.add_argument("--venv-python", type=Path, default=Path(sys.executable))
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="oah-capabilities-plan-") as directory:
        replay(Path(directory).resolve(), options.native.resolve(strict=True),
               options.expect_legacy_gate, options.venv_python.resolve(strict=True))
