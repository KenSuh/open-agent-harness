import argparse
import copy
from datetime import date
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


PIN = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
REVIEW = (Path(__file__).resolve().parents[3]
          / "conformance/v0.4.0/review/record-mit-reviewed/expect.json")
PACKET = ".oah/tasks/fixture/PACKET.md"
STATE = "skills/task-selections"


def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data.encode() if isinstance(data, str) else data)


def write_json(path, data):
    write(path, json.dumps(data, ensure_ascii=False) + "\n")


def capture(args, cwd, env=None) -> tuple[int, str, str]:
    result = subprocess.run(args, cwd=cwd, env=env, input=b"", capture_output=True, timeout=30)
    out, err = (output.decode("utf-8").replace("\r\n", "\n") for output in (result.stdout, result.stderr))
    return result.returncode, out, err


def checked(args, cwd, env=None):
    code, out, err = capture(args, cwd, env)
    assert code == 0, (args, code, out, err)
    return out


def files(root):
    return {path.relative_to(root): path.read_bytes()
            for path in root.rglob("*") if path.is_file()}


def exercise(root, reference, native):
    from oah import call, discovery, intent
    from oah.design import coverage
    from oah.discovery import store, tasks
    from oah.lease_cli import lease_design
    from oah.wiki.notes import scaffold_files

    repo = root / "repo"
    home = root / "home"
    repo.mkdir()
    home.mkdir()
    env = {name: os.environ[name] for name in ("PATH", "SYSTEMROOT") if name in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"), PYTHONUTF8="1",
               PYTHONPATH=str(reference / "src"), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
    release = [sys.executable, "-B", "-m", "oah"]
    candidate = [str(native)]
    initial = root / "fixture-state"
    setup_env = dict(env, OAH_STATE_DIR=str(initial))
    checked(["git", "init", "-q"], repo, env)
    write(repo / "src/example.rs", "fn example() {}\n")
    config = repo / ".oah/config.toml"
    config_text = '[skills.discovery]\nenabled = false\nprovider = "none"\ncache_hours = 12\nlicense_allow = ["MIT", "Apache-2.0"]\n'
    write(config, config_text)
    packet = (
        "<!-- OAH_INTENT:BEGIN -->\n## Intent\nIntent-ID: fixture\nRevision: 1\nStatus: accepted\n"
        "### Problem\nOne example lacks a label.\n### Desired outcome\nLabel the example.\n"
        "### Success conditions\n- AC1: The label is rendered.\n"
        "### Constraints\n### Non-goals\n### Open questions\n<!-- OAH_INTENT:END -->\n"
        "## Scope\n- `src`\n## Plan\n- initial: kind=docs intensity=low reasoning=low risk=low\n"
        "## Acceptance\n- café\n## Return\n"
    )
    write(repo / PACKET, packet)
    checked(["git", "add", "."], repo, env)
    checked(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
             "commit", "-qm", "initial"], repo, env)
    start = ["start", "--task", "fixture", "--agent", "codex", "--packet", PACKET, "--json"]
    checked([*release, *start], repo, setup_env)
    lease_doc = initial / "leases.json"
    document = json.loads(lease_doc.read_bytes())
    document["leases"][0]["generation"] = 3
    write_json(lease_doc, document)

    def basis(state):
        holder = call.bound_lease(state, "fixture")
        assert holder is not None
        judged = lease_design(holder, state)
        read = call.read_packet(repo, repo / PACKET, parse_intent=intent.parse, read_source=intent.read_source)
        return call.task_basis(holder, judged, read, root=repo)

    template = json.loads(REVIEW.read_bytes())["ok"]
    reviews = {}
    for name in ("eligible", "second", "excluded", "user-only", "marker", "rejected"):
        record = copy.deepcopy(template)
        record["frontmatter"]["description"] = name + " synthetic fixture"
        if name == "excluded":
            record["license"]["eligibility"] = name
        if name == "user-only":
            record["frontmatter"]["model_invocable"] = False
        if name == "marker":
            record["screening"]["marker_collision"] = True
        if name == "rejected":
            record["status"], record["reason"] = "rejected", "malformed-frontmatter"
        _, stored = store.put_review(initial, record)
        reviews[name] = stored["id"]

    policy = discovery.policy_digest(dict(provider="none", cache_hours=12.0, max_queries=4,
                                          license_allow=["MIT", "Apache-2.0"]))
    verified = basis(initial)
    first = tasks.need(verified, dispatch_stage="initial", policy=policy, subtask="part-one",
                       scope=["src/example.rs"], tech=[("runtime", "rust")])
    second = tasks.need(verified, dispatch_stage="review", policy=policy, subtask="part-two")
    paths = {name: root / (name + ".json") for name in ("one", "both", "scope", "malformed", "foreign")}
    for name, needs in (("one", [first]), ("both", [first, second]),
                        ("scope", [store.with_id(dict(first, scope=["src-other/file"]))]),
                        ("foreign", [store.with_id(dict(first, task="another"))])):
        write_json(paths[name], tasks.needs_file("fixture", needs))
    write(paths["malformed"], b"{")
    clients = {"reference": release, "native": candidate}
    states = {key: root / key for key in clients}
    for state in states.values():
        shutil.copytree(initial, state)

    def run(client, needs="one", ids=None, *options, **extra):
        ids = [reviews["eligible"]] if ids is None else ids
        repeated = [item for ident in ids for item in ("--review", ident)]
        client_env = dict(env, OAH_STATE_DIR=str(states[client]), **extra)
        if client == "native":
            client_env.pop("PYTHONPATH")
            client_env["OPEN_AGENT_HARNESS_PYTHON"] = str(root / "missing" / "python3")
        return capture([*clients[client], "skills", "select", "--needs", str(paths[needs]), *repeated, *options],
                       repo, client_env)

    def refuse(prefix, needs="one", ids=None, *options, code=1, **extra):
        for client, state in states.items():
            before = files(state)
            status, out, error = run(client, needs, ids, *options, **extra)
            assert (status, out) == (code, "") and error.startswith(prefix), (client, status, out, error)
            assert files(state) == before, (client, prefix, "state changed")

    refuse("OAH_GIT_MISSING:", code=69, PATH=str(root / "missing"))
    refuse("OAH_SKILLS_WORKER_REFUSED:", OAH_WORKER="1")
    refuse("OAH_SKILL_NEEDS_INVALID(malformed):", "malformed")
    refuse("OAH_SKILLS_USAGE:", "both")
    refuse("OAH_SKILLS_USAGE:", "one", None, "--need", second["id"])
    refuse("OAH_SKILL_NEEDS_INVALID(scope):", "scope")
    refuse("OAH_SKILL_NEEDS_INVALID(foreign):", "foreign")
    for name in ("excluded", "user-only", "marker"):
        reason = "license" if name == "excluded" else name
        refuse(f"OAH_SKILL_NOT_DELIVERABLE({reason}):", "one", [reviews[name]])
    for ids in ([reviews["eligible"]] * 2, [reviews["eligible"]] * 17, [reviews["rejected"]], ["sha256:" + "9" * 64]):
        refuse("OAH_SKILL_NEEDS_INVALID(malformed):", "one", ids)
    write(config, config_text.replace('provider = "none"', 'provider = "seed"'))
    refuse("OAH_SKILL_NEEDS_INVALID(stale):")
    write(config, config_text)
    write(repo / PACKET, packet + "Changed return instructions.\n")
    refuse("OAH_SKILL_NEEDS_INVALID(stale):")
    write(repo / PACKET, packet)
    binding = dict(source=PACKET, id="fixture", revision=1, digest="sha256:" + "a" * 64)
    for state in states.values():
        write_json(state / "runs/fixture/intent-binding.json", binding)
    refuse("OAH_INTENT_SOURCE_MISMATCH:")
    for state in states.values():
        binding["digest"] = verified.intent["digest"]
        write_json(state / "runs/fixture/intent-binding.json", binding)
        expired = copy.deepcopy(document)
        expired["leases"][0]["expires_at"] = "2000-01-01T00:00:00Z"
        write_json(state / "leases.json", expired)
    refuse("OAH_SKILLS_USAGE:")
    for state in states.values():
        write_json(state / "leases.json", document)

    packet_path = repo / PACKET
    outside_packet = root / "outside-packet.md"
    packet_path.rename(outside_packet)
    try:
        packet_path.symlink_to(outside_packet)
    except OSError as error:
        if os.name != "nt" or getattr(error, "winerror", None) != 1314:
            raise
        print("SKIP shared selection packet symlink: Windows lacks symbolic link privilege (1314)")
    else:
        refuse(f"OAH_INTENT_SOURCE_INVALID: {packet_path} is a symbolic link; point oah at the real file; "
               "check the path given with --packet")
        packet_path.unlink()
        print("Matched public selection refusal for an intent packet symlink outside the worktree")
    outside_packet.rename(packet_path)

    write(outside_packet, b"\xff")
    native_state = states["native"]
    native_document = native_state / "leases.json"
    native_binding = native_state / "runs/fixture/intent-binding.json"
    native_binding.unlink()
    outside_lease = copy.deepcopy(document)
    outside_lease["leases"][0]["intent"]["source"] = "../outside-packet.md"
    write_json(native_document, outside_lease)
    outside_refusal = "OAH_SKILL_NEEDS_INVALID(stale): the packet is outside the lease worktree\n"
    for saved in (False, True):
        if saved:
            write_json(native_document, document)
            write_json(native_binding, dict(binding, source="../outside-packet.md"))
        before = files(native_state)
        result = run("native")
        assert result == (1, "", outside_refusal), ("outside bytes must not reach packet parsing", saved, result)
        assert files(native_state) == before
    write_json(native_document, document)
    write_json(native_binding, binding)
    print("Native selection checked containment before reading invalid outside lease and saved packets")

    shown, stored_bytes = {}, {}
    for client, state in states.items():
        out_file = root / "copies" / client / "copy.json"
        args = ("both", [reviews["second"], reviews["eligible"]], "--need", first["id"])
        original = files(state)
        status, out, err = run(client, *args, "--out", str(out_file))
        record = tasks.selection_for(state, first, lease_id=verified.lease[0])
        assert record and record["lease"]["generation"] == 3, record
        assert record["review_ids"] == args[1] and record["selected_by"] == "lead", record
        assert record["id"] == store.with_id(record)["id"]
        assert tasks.still_selected(state, first["id"], reviews["eligible"], lease_id=verified.lease[0])
        assert not tasks.still_selected(state, first["id"], reviews["eligible"], lease_id="another")
        record_file = state / STATE / (record["id"][7:] + ".json")
        index_file = state / STATE / "index.json"
        after = files(state)
        assert all(after[path] == data for path, data in original.items())
        assert set(after) - set(original) == {path.relative_to(state) for path in (record_file, index_file)}
        assert (status, err) == (0, ""), (client, status, out, err)
        assert out == f"OAH_SKILL_SELECTED {record['id']} task=fixture need={first['id'][7:19]} reviews=2\n"
        timestamps = [path.stat().st_mtime_ns for path in (record_file, index_file)]
        assert run(client, *args) == (status, out, err)
        json_result = run(client, *args, "--json")
        assert json_result[0] == 0 and json.loads(json_result[1]) == record and json_result[2] == ""
        assert [path.stat().st_mtime_ns for path in (record_file, index_file)] == timestamps
        shown[client] = (out, json_result, out_file.read_bytes())
        stored_bytes[client] = files(state / STATE)
        assert json.loads(index_file.read_bytes()) == {"version": 1, "needs": {first["id"]: record["id"]}}
        assert run(client)[0] == 0
        changed = tasks.selection_for(state, first, lease_id=verified.lease[0])
        assert changed and changed["id"] != record["id"] and changed["review_ids"] == [reviews["eligible"]]
        assert record_file.read_bytes() == stored_bytes[client][record_file.relative_to(state / STATE)]
    assert shown["reference"] == shown["native"], shown
    assert stored_bytes["reference"] == stored_bytes["native"], stored_bytes

    copy_path = packet_path.with_name("COPY.md")
    write(copy_path, packet)
    for state in states.values():
        write_json(state / "runs/fixture/intent-binding.json", dict(binding, source=copy_path.relative_to(repo).as_posix()))
    saved_results = {}
    for client, state in states.items():
        before = files(state)
        saved_results[client] = run(client, "one", None, "--json")
        status, out, error = saved_results[client]
        saved = tasks.selection_for(state, first, lease_id=verified.lease[0])
        assert (status, error) == (0, "") and json.loads(out) == saved, saved_results[client]
        assert files(state) == before
    assert saved_results["reference"] == saved_results["native"], saved_results
    lease_variants = (
        ("missing", None),
        ("edited", packet.replace("Label the example.", "Document the example.")),
        ("draft", packet.replace("Status: accepted", "Status: draft")),
        ("edited outside Intent", packet + "\n## Notes\n- Lease-only instructions changed.\n"),
        ("non-UTF-8", b"\xff"),
    )
    for number, (label, lease_text) in enumerate(lease_variants):
        if lease_text is None:
            packet_path.unlink()
        else:
            write(packet_path, lease_text)
        selected_ids = [reviews["eligible"], reviews["second"]] if number % 2 else [reviews["second"]]
        options = ("one", selected_ids, "--json")
        results = {}
        for client, state in states.items():
            index = state / STATE / "index.json"
            before = files(state)
            out_file = root / "copies" / client / f"saved-{number}.json"
            status, out, error = run(client, *options, "--out", str(out_file))
            assert (status, error) == (0, ""), (label, client, status, error)
            selected = tasks.selection_for(state, first, lease_id=verified.lease[0])
            assert selected and selected["review_ids"] == selected_ids and json.loads(out) == selected
            record = state / STATE / (selected["id"][7:] + ".json")
            after = files(state)
            index_key, record_key = (path.relative_to(state) for path in (index, record))
            assert after[index_key] != before[index_key]
            assert set(after) - set(before) <= {record_key}
            assert all(after[key] == data for key, data in before.items() if key != index_key)
            mtimes = (index.stat().st_mtime_ns, record.stat().st_mtime_ns)
            assert run(client, *options) == (status, out, error)
            assert files(state) == after and (index.stat().st_mtime_ns, record.stat().st_mtime_ns) == mtimes
            results[client] = (out, out_file.read_bytes(), files(state / STATE))
        assert results["reference"] == results["native"], label
        print(f"PASS saved dispatch selection writes and is idempotent with lease packet state: {label}")
    write(packet_path, packet)
    for client in states:
        assert run(client)[0] == 0

    write(copy_path, packet + "\n## Notes\n- Dispatch instructions changed.\n")
    refuse("OAH_SKILL_NEEDS_INVALID(stale):")
    for state in states.values():
        write_json(state / "runs/fixture/intent-binding.json", dict(binding, source="../absent-packet.md"))
    refuse("OAH_INTENT_SOURCE_MISSING:")
    for state in states.values():
        write_json(state / "runs/fixture/intent-binding.json", binding)
    print("Matched selection with copied, changed, and absent saved dispatch packets")

    native_index = states["native"] / STATE / "index.json"
    before = files(states["native"])
    code, out, error = run("native", "one", None, "--out", str(native_index))
    assert (code, out) == (1, "") and error.startswith("OAH_SKILLS_USAGE:"), (code, out, error)
    assert files(states["native"]) == before

    for name, data in scaffold_files(date(2026, 1, 1)).items():
        write(repo / "docs/wiki" / name, data)
    checked([*release, "design", "project", "add", "synthetic", "--title", "Synthetic"], repo, setup_env)
    body, coverage_path = root / "design.md", root / "coverage.md"
    write(body, "One example has a label.\n")
    write(coverage_path, coverage.render(coverage.empty()))
    checked([*release, "design", "new", "synthetic", "example", "--title", "Example",
             "--file", str(body), "--part", f"coverage={coverage_path}"], repo, setup_env)
    design_root = repo / ".oah/designs/synthetic"
    project = json.loads((design_root / "project.json").read_bytes())
    revision = json.loads((design_root / "example/revisions/r1/revision.json").read_bytes())
    accepted = revision["digest"]
    checked([*release, "design", "accept", "synthetic", "example", "--revision", "1",
             "--digest", accepted, "--reason", "Fixture acceptance"], repo, setup_env)
    section = (f"## Design\n- design: synthetic/example\n- project uid: {project['uid']}\n"
               f"- revision: 1\n- digest: {accepted}\n")
    write(repo / PACKET, packet + section)
    checked([*release, "release", "--task", "fixture", "--agent", "codex", "--reason", "Fixture"], repo, setup_env)
    checked([*release, *start], repo, setup_env)
    designed = basis(initial)
    assert designed.bound and designed.design is not None
    design_need = tasks.need(designed, dispatch_stage="initial", policy=policy, stage="purpose", check="terms")
    write_json(paths["one"], tasks.needs_file("fixture", [design_need]))
    for state in states.values():
        for relative in ("leases.json", "events.jsonl"):
            shutil.copyfile(initial / relative, state / relative)
    refuse("OAH_SKILL_NEEDS_INVALID(design-bound):")
    print("Matched public select status, JSON, --out, stored bytes, replacement, idempotency and 19 refusals against v1.7.14")
    print("Native selection refused an output path targeting its index and ran with no usable Python handoff")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--reference", required=True, type=Path)
    parser.add_argument("--native", required=True, type=Path)
    args = parser.parse_args()
    reference, native = (path.resolve(strict=True) for path in (args.reference, args.native))
    if sys.version_info < (3, 11):
        parser.error("the pinned reference requires Python 3.11 or later")
    if not shutil.which("git"):
        parser.error("git is required to create the isolated fixture and verify the pinned release")
    assert checked(["git", "rev-parse", "HEAD", "HEAD:src/oah"], reference).splitlines() == [PIN, SOURCE_TREE]
    assert not checked(["git", "status", "--porcelain", "--untracked-files=no", "--", "src/oah"], reference)
    sys.path.insert(0, str(reference / "src"))
    with tempfile.TemporaryDirectory(prefix="oah-select-") as temp:
        exercise(Path(temp).resolve(), reference, native)


if __name__ == "__main__":
    main()
