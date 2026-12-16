import argparse
import copy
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

sys.dont_write_bytecode = True
from .capabilities_plan_oracle import PACKET, RELEASE, ROOT, TREE, capture, checked, snapshot, write_json


def sha(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()


def git_output(args, cwd, env):
    return subprocess.check_output(args, cwd=cwd, env=env, timeout=30)


def replay(folder, native, approved):
    executable = shutil.which("git")
    assert executable, "Git is required for the isolated fixture"
    git = Path(executable).absolute()
    work, home, state, temp = (folder / name for name in ("work é", "home", "state", "tmp"))
    for path in (work, home, temp, home / "git-template"):
        path.mkdir()
    git_path = git.parent
    if os.name != "nt":
        git_path = folder / "git-only"
        git_path.mkdir()
        (git_path / "git").symlink_to(git)
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT") if key in os.environ}
    env.update(PATH=str(git_path), HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"),
               OAH_STATE_DIR=str(state), XDG_CONFIG_HOME=str(home / "xdg"), APPDATA=str(home / "appdata"),
               LOCALAPPDATA=str(home / "local"), TEMP=str(temp), TMP=str(temp), TMPDIR=str(temp), COLUMNS="80",
               PYTHONUTF8="1", PYTHONIOENCODING="utf-8", GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
               GIT_TEMPLATE_DIR=str(home / "git-template"), GIT_CEILING_DIRECTORIES=str(folder),
               GIT_NO_LAZY_FETCH="1", GIT_ALLOW_PROTOCOL="file")
    assert git_output([git, "rev-parse", f"{RELEASE}:src/oah"], ROOT, env).decode().strip() == TREE
    archive = git_output([git, "archive", RELEASE, "src/oah"], ROOT, env)
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(folder / "release", filter="data")
    source = folder / "release/src"
    reference = [sys.executable, "-B", "-S", "-m", "oah"]
    reference_env = dict(env, PYTHONPATH=str(source))
    candidate_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(folder / ("python.exe" if os.name == "nt" else "python3")))
    assert checked([*reference, "--version"], work, reference_env).strip() == b"oah 1.7.14"
    sys.path.insert(0, str(source))
    with patch.dict(os.environ, env, clear=True):
        compare_plans(folder, work, home, state, git, env, reference, reference_env, native, candidate_env, approved)


def compare_plans(folder, work, home, state, git, env, reference, reference_env, native, candidate_env, approved):
    from oah import call, discovery, intent, skillpack, skillsel
    from oah.design import coverage
    from oah.design.sources.state import State
    from oah.discovery import providers, store, tasks
    from oah.lease_cli import lease_design
    from oah.wiki.notes import scaffold_files
    from datetime import date

    git_output([git, "init", "-q"], work, env)
    route = ["skills", "plan"]
    initial = ["--task", "fixture", "--stage", "initial"]
    count = 0

    def run(options, cwd=work, command=route):
        before = snapshot(folder)
        public = capture([*reference, *command, *options], cwd, reference_env)
        assert snapshot(folder) == before, (options, "public plan changed the fixture")
        candidate = capture([native, *command, *options], cwd, candidate_env)
        assert snapshot(folder) == before, (options, "native plan changed the fixture")
        return public, candidate

    def compare(label, options, status, *, prefix=b"", cwd=work, command=route):
        nonlocal count
        public, candidate = run(options, cwd, command)
        assert (public[0], candidate) == (status, public), (label, public, candidate)
        assert candidate[2].startswith(prefix), (label, candidate)
        count += 1
        print(f"PASS {label}: exit {status}")
        return candidate[1]

    def setup(*options):
        return checked([*reference, *options], work, reference_env)

    def commit(*paths):
        git_output([git, "add", *paths], work, env)
        git_output([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                    "commit", "-qm", "fixture"], work, env)

    help_bytes = compare("help outside Git", ["--help"], 0, cwd=home)
    help_result = (0, help_bytes, b"")
    leaf_usage = help_bytes.split(b"\n\n", 1)[0]
    root_usage = b"usage: oah [-h] [--version] <command> ..."

    def usage_error(message, *, root=False):
        usage, program = (root_usage, "oah") if root else (leaf_usage, "oah skills plan")
        return 2, b"", usage + f"\n{program}: error: {message}\n".encode()

    def compare_version_difference(label, options, baseline, newer, *, since=(3, 12), command=route):
        nonlocal count
        public, candidate = run(options, command=command)
        expected = newer if sys.version_info >= since else baseline
        assert public == expected, (label, public, expected)
        assert candidate == baseline, (label, candidate, baseline)
        count += 1
        print(f"PASS {label}: native exit {candidate[0]}, public exit {public[0]}"
              + (f" (CPython {sys.version_info.major}.{sys.version_info.minor} differs)" if public != candidate else ""))

    compare("short attached help", ["-hx"], 0)
    compare("abbreviated help", ["--he"], 0)
    compare("invalid explicit help value", ["--help=x"], 2)
    compare_version_difference("Unicode 15 character in an explicit help value", ["--help=\U0001fae8"],
                               usage_error(r"argument -h/--help: ignored explicit argument '\U0001fae8'"),
                               usage_error("argument -h/--help: ignored explicit argument '\U0001fae8'"))
    compare("invalid flag value", [*initial, "--json=false"], 2)
    compare("both required", [], 2)
    compare("stage required before unknown", ["--task", "fixture", "--unknown"], 2)
    compare("task required", ["--stage", "review"], 2)
    compare("ambiguous stage or needs", ["--s"], 2)
    compare("ambiguity before help", ["--s", "-h"], 2)
    ambiguous = usage_error("ambiguous option: --s could match --stage, --skill-needs")
    compare_version_difference("help before later ambiguity", ["-h", "--s"], ambiguous, help_result)
    compare_version_difference("missing task value before later ambiguity", ["--task", "--s"], ambiguous,
                               usage_error("argument --task: expected one argument"))
    stage_error = "argument --stage: invalid choice: 'invented' (choose from {})"
    invalid_stage = usage_error(stage_error.format("initial, correction, review"))
    baseline_invalid_stage = usage_error(stage_error.format("'initial', 'correction', 'review'"))
    compare_version_difference("invalid stage before later ambiguity", ["--stage", "invented", "--s"],
                               ambiguous, invalid_stage)
    compare_version_difference("explicit flag value before later ambiguity", ["--json=false", "--s"], ambiguous,
                               usage_error("argument --json: ignored explicit argument 'false'"))
    option_list = "--help, --task, --stage, --engine, --skill-needs, --json"
    root_ambiguity = usage_error("ambiguous option: --=x could match --help, --version", root=True)
    compare_version_difference("explicit ambiguous long option", ["--=x"], root_ambiguity,
                               usage_error(f"ambiguous option: --=x could match {option_list}"))
    compare_version_difference("root ambiguity before leaf ambiguity", ["--s", "--=x"], root_ambiguity, ambiguous)
    compare_version_difference("single dash with equals before help", ["-=x", "-h"], help_result,
                               usage_error(f"ambiguous option: -=x could match -h, {option_list}"))
    compare("unknown short help suffix with equals", ["-hx=y"], 0)
    compare("repeated short help", ["-hhh"], 0)
    compare("repeated short help rejects an explicit value", ["-hh=x"], 2)
    compare("short help rejects a dash-prefixed tail", ["-hh-xx=x"], 2)
    compare_version_difference("invalid stage before help", ["--stage", "invented", "--help"],
                               baseline_invalid_stage, invalid_stage)
    engine_error = "argument --engine: invalid choice: '다른' (choose from {})"
    compare_version_difference("invalid engine", [*initial, "--engine=다른"],
                               usage_error(engine_error.format("'claude', 'codex'")),
                               usage_error(engine_error.format("claude, codex")))
    compare("missing option value before help", ["--task", "--help"], 2)
    compare("separator cannot supply an option value", ["--task", "--", "fixture"], 2)
    compare("unknown option prevents taking a value", ["--task", "--extra", "--help"], 2)
    compare("unknown option with a space can be a value", ["--task", "--extra words", "--help"], 0)
    compare("unknown option before help", ["--extra", "값", "--help"], 0)
    for word in ("-1e3", "-1x", "-1."):
        compare_version_difference(f"signed token {word} before help", ["--task", word, "--help"],
                                   usage_error("argument --task: expected one argument"), help_result, since=(3, 14))
    compare("attached signed exponent is an argument", ["--task=-1e3", "--stage", "review"], 1)
    compare("signed integer is an argument", ["--task", "-1", "--stage", "review"], 1)
    compare("signed decimal is an argument", ["--task", "-.5", "--stage", "review"], 1)
    compare("signed Unicode decimal with a final newline", ["--task", "-١.٢\n", "--help"], 0)
    compare_version_difference("signed decimal introduced in Unicode 15", ["--task", "-\U00011f50", "--help"],
                               usage_error("argument --task: expected one argument"), help_result)
    compare("unknown arguments use root usage", [*initial, "--extra", "값"], 2)
    compare("separator retains trailing words", [*initial, "--", "값"], 2)
    compare("separator hides later ambiguities from help", ["-h", "--", "--s", "--=x"], 0)
    compare("separator retains later ambiguous spellings", [*initial, "--", "--s", "--=x"], 2)
    root_commands = (
        "bridge call wait worker-run capabilities check ci design doctor eval fix gates graph hook hooks "
        "impact init intent land start renew status finish release log models packet preflight recommend "
        "review rules skills sources update wiki"
    )
    choices = ", ".join(repr(name) for name in root_commands.split())
    compare_version_difference("bare global separator", ["--help"],
                               usage_error(f"argument <command>: invalid choice: '--' (choose from {choices})", root=True),
                               help_result, command=["--", *route])
    compare("outside Git precedes lease and needs", [*initial, "--skill-needs", "absent"], 69,
            prefix=b"OAH_NOT_A_REPO:", cwd=home)
    compare("no lease precedes missing needs", [*initial, "--skill-needs", "absent", "--json"], 1,
            prefix=b"OAH_SKILLS_USAGE:")

    packet = work / "PACKET.md"
    packet.write_text(PACKET, encoding="utf-8")
    (work / "src").mkdir()
    (work / "src/sample.txt").write_bytes(b"fixture\n")
    commit(".")
    setup("start", "--task", "fixture", "--agent", "claude", "--packet", packet.name)
    no_skills = {"task": "fixture", "stage": "initial", "engine": "claude", "bundle": None}
    assert json.loads(compare("default Claude without skill texts", [*initial, "--json"], 0)) == no_skills
    compare("no skill texts in Codex review", ["--task=fixture", "--stage=review", "--engine=codex"], 0)
    compare("option abbreviations, repeated values and empty needs file argument",
            ["--task=wrong", "--t=fixture", "--sk=", "--st=initial", "--e=claude", "--j"], 0)
    compare("missing explicit needs file", [*initial, "--skill-needs", "absent"], 1,
            prefix=b"OAH_SKILL_NEEDS_INVALID(malformed):")
    needs_file = folder / "néeds.json"
    explicit = [*initial, "--skill-needs", needs_file]
    needs_file.write_bytes(b"{")
    compare("invalid explicit needs JSON", [*explicit, "--json"], 1, prefix=b"OAH_SKILL_NEEDS_INVALID(malformed):")

    owner = folder / "worktree owner"
    git_output([git, "worktree", "add", "--detach", owner, "HEAD"], work, env)
    compare("wrong worktree for initial", initial, 1, prefix=b"OAH_WORKTREE_LEASE_MISMATCH:", cwd=owner)
    compare("registered second worktree for review", ["--task=fixture", "--stage=review", "--json"], 0, cwd=owner)
    (owner / packet.name).unlink()
    compare("missing packet precedes wrong worktree", initial, 1, prefix=b"OAH_INTENT_SOURCE_MISSING:", cwd=owner)
    (owner / packet.name).write_bytes(packet.read_bytes())
    fake_owner = folder / "unregistered owner"
    fake_owner.mkdir()
    (fake_owner / packet.name).write_bytes(packet.read_bytes())
    leases = state / "leases.json"
    original = leases.read_bytes()
    changed = json.loads(original)
    changed["leases"][0]["worktree"] = str(fake_owner)
    write_json(leases, changed)
    try:
        public, candidate = run(["--task", "fixture", "--stage", "review", "--json"])
        assert public == (0, b'{\n  "task": "fixture",\n  "stage": "review",\n  "engine": "claude",\n  "bundle": null\n}\n', b"")
        assert candidate[:2] == (1, b"") and candidate[2].startswith(b"OAH_INTENT_NOT_CURRENT:"), candidate
        assert b"the recorded worktree cannot be verified" in candidate[2], candidate
        print(f"DELTA unregistered review owner: public={public!r}; native={candidate!r}")
    finally:
        leases.write_bytes(original)

    holder = call.bound_lease(state, "fixture")
    assert holder is not None
    binding = holder.binding()
    assert binding is not None
    if os.name != "nt":
        alias = work / "aliased-packet-parent"
        alias.symlink_to(fake_owner, target_is_directory=True)
        saved = state / "runs/fixture/intent-binding.json"
        saved.parent.mkdir(parents=True, exist_ok=True)
        write_json(saved, dict(source=f"{alias.name}/{packet.name}", id=binding.id, revision=binding.revision,
                               digest=binding.digest, history=[]))
        try:
            for label, raw, diagnostic in (
                ("valid", packet.read_bytes(), b"OAH_INTENT_SOURCE_MISMATCH:"),
                ("invalid UTF-8", b"\xff", b"OAH_INTENT_SOURCE_INVALID:"),
            ):
                (fake_owner / packet.name).write_bytes(raw)
                public, candidate = run(["--task=fixture", "--stage=review", "--json"])
                assert public[:2] == (1, b"") and public[2].startswith(diagnostic), public
                assert candidate == (1, b"", b"OAH_SKILL_NEEDS_INVALID(stale): the packet is outside the lease worktree\n")
                print(f"DELTA {label} packet routed outside worktree: public={public!r}; native={candidate!r}")
        finally:
            saved.unlink()
            alias.unlink()
    parsed = call.read_packet(work, packet, parse_intent=intent.parse, read_source=intent.read_source)
    basis = call.task_basis(holder, lease_design(holder, state), parsed, root=work)
    policy = discovery.policy_digest(providers.settings_of(skillsel.settings_for(work)))
    default, = tasks.derive(basis, dispatch_stage="initial", policy=policy)
    need = tasks.need(basis, dispatch_stage="initial", policy=policy, required=True)
    optional = tasks.need(basis, dispatch_stage="initial", policy=policy, tech=[("runtime", "python")], subtask="optional")
    write_json(needs_file, tasks.needs_file("fixture", [need]))
    compare("explicit required need without selection", [*explicit, "--json"], 1, prefix=b"OAH_SKILL_MANDATORY_MISSING:")
    saved_packet = packet.read_bytes()
    packet.write_bytes(saved_packet.replace(b"- `src`", b"- `docs`"))
    compare("explicit need with stale packet scope", explicit, 1, prefix=b"OAH_SKILL_NEEDS_INVALID(stale):")
    packet.write_bytes(saved_packet)

    fixture = json.loads(git_output([git, "show", f"{RELEASE}:conformance/v0.4.0/review/record-mit-reviewed/expect.json"],
                                    ROOT, env))["ok"]
    sources = State(store.root(state))

    def review(name, entries=(), *, keep=False, padding=b""):
        body = f"---\nname: {name}\ndescription: fixture\n---\nCafé 한글 `````".encode() + padding
        record = copy.deepcopy(fixture)
        record["frontmatter"]["name"] = name
        folder_path = f"skills/{name}"
        record["source"].update(path=folder_path, skill_sha256=sha(body), skill_lf_sha256=skillpack.lf_sha(body))
        record["source"]["files"] = [
            {"path": f"{folder_path}/{path}", "sha256": sha(data), "bytes": len(data)}
            for path, data in [("SKILL.md", body), *entries]
        ]
        _, stored = store.put_review(state, record)
        if keep:
            assert "sha256:" + sources.put_blob(body) == sha(body)
        return stored, body

    grill, body = review("grill", keep=True)
    other, other_body = review("second")
    tasks.select(state, default, [grill["id"]], basis=basis)
    data = json.loads(compare("default derived need delivers a pinned review", [*initial, "--json"], 0))
    bundle = skillpack.parse_bundle(data["bundle"])
    assert bundle["items"][0]["sha256"] == sha(body)
    assert bundle["items"][0]["delivered_sha256"] == sha(body + b"\n")
    assert bundle["budget"]["skill_bytes"] == len(body)
    compare("one pinned item text", initial, 0)
    tasks.select(state, need, [other["id"], grill["id"]], basis=basis)
    compare("mandatory selected body missing", [*explicit, "--json"], 1, prefix=b"OAH_SKILL_NOT_DELIVERABLE(pin-mismatch):")
    assert "sha256:" + sources.put_blob(other_body) == sha(other_body)
    write_json(needs_file, tasks.needs_file("fixture", [need, optional]))
    bundle = json.loads(compare("ordered items and an unselected optional need", [*explicit, "--json"], 0))["bundle"]
    assert [item["skill"] for item in bundle["items"]] == ["second", "grill"]
    assert bundle["not_delivered"] == [{"need_id": optional["id"], "skill": None, "reason": "no-current-selection"}]
    compare("multiple items and skipped need text", explicit, 0)
    absent, _ = review("absent")
    tasks.select(state, optional, [absent["id"]], basis=basis)
    bundle = json.loads(compare("optional selected body missing", [*explicit, "--json"], 0))["bundle"]
    assert bundle["not_delivered"] == [
        {"need_id": optional["id"], "skill": "absent",
         "reason": "pin-mismatch: neither a matching installed copy nor the reviewed body exists"}
    ]
    oversized, _ = review("oversized", keep=True, padding=b"x" * skillpack.SKILL_BUDGET)
    tasks.select(state, need, [oversized["id"]], basis=basis)
    compare("oversized body cannot move to a reference", explicit, 1, prefix=b"OAH_SKILLS_BUDGET_EXCEEDED(skills):")

    installed = work / ".claude/skills/grill"
    installed.mkdir(parents=True)
    installed_body = installed / "SKILL.md"
    installed_body.write_bytes(body.replace(b"\n", b"\r\n"))
    compare("installed LF-equivalent body uses raw bytes and installed origin", [*initial, "--json"], 0)
    installed_body.write_bytes(b"---\nname: grill\ndescription: local fixture\n---\nDifferent text\n")
    compare("different installed body emits note and uses reviewed copy", [*initial, "--json"], 0)
    installed_body.unlink()

    inline = "Donnée auxiliaire, 한글 ``````".encode()
    big = ("donnée " * 74 + "\n").encode() * 400
    assert len(big) > skillpack.SKILL_BUDGET
    inline_path, big_path, missing_path = ("references/é.md", "references/long.md", "references/absent.md")
    grill, body = review("grill", [(inline_path, inline), (big_path, big)], keep=True)
    auxiliaries = [
        dict(path=inline_path, sha256=sha(inline), required=True),
        dict(path=missing_path, sha256=sha(b"absent"), required=False),
        dict(path=big_path, sha256=sha(big), required=True),
    ]
    need = dict(version=1, design_stage="purpose", check="terms", condition="always", required=True,
                required_by=["purpose.terms"], scope=["src"], dispatch_stages=["initial"],
                resolution="skill", review=grill["id"], gap=None, host=["claude", "codex"], invocation="model",
                auxiliary=auxiliaries)
    need["id"] = coverage.need_id(need)
    link = dict(skill="grill", need_id=need["id"], required=True, required_by=need["required_by"],
                seed=None, review=grill["id"], installed=None, condition="always", mode="conditional",
                status="linked", reason=None, pin=coverage.review_pin(grill), license=coverage.review_license(grill),
                invocation={"model": True, "user_only": False})
    design_text = "People look up a label in a synthetic fixture.\n"
    ref = dict(project="sample", design="lookup", revision=1, digest="sha256:" + "0" * 64)

    class CoverageEvidence(coverage.Evidence):
        def review(self, digest):
            return store.get_review(state, digest)

    covered = coverage.apply(coverage.empty(), dict(version=1, expected=ref, ops=[
        dict(op="link-skill", stage="purpose", need=need, link=link),
    ]), texts={"design": design_text}, ref=ref, evidence=CoverageEvidence())
    for name, data in scaffold_files(date(2026, 1, 1)).items():
        path = work / "docs/wiki" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    design_file, coverage_file = folder / "design.md", folder / "coverage.md"
    design_file.write_bytes(design_text.encode())
    coverage_file.write_bytes(coverage.render(covered).encode())
    setup("release", "--task", "fixture", "--agent", "claude", "--reason", "Fixture")
    setup("design", "project", "add", "sample", "--title", "Sample")
    setup("design", "new", "sample", "lookup", "--title", "Lookup", "--file", design_file,
          "--part", f"coverage={coverage_file}")
    records = work / ".oah/designs/sample"
    uid = json.loads((records / "project.json").read_bytes())["uid"]
    digest = json.loads((records / "lookup/revisions/r1/revision.json").read_bytes())["digest"]
    setup("design", "accept", "sample", "lookup", "--revision", "1", "--digest", digest, "--reason", "Fixture")
    designed = work / "DESIGNED.md"
    designed.write_bytes((PACKET.replace("Intent-ID: fixture", "Intent-ID: designed")
                          + f"\n## Design\n- design: sample/lookup\n- project uid: {uid}\n"
                          f"- revision: 1\n- digest: {digest}\n").encode())
    commit(".oah", "docs/wiki", designed.name)
    setup("start", "--task", "designed", "--agent", "claude", "--packet", designed.name)
    args = ["--task=designed", "--stage=initial"]
    compare("mandatory reviewed auxiliary missing", [*args, "--json"], 1,
            prefix=b"OAH_SKILL_REFERENCE_UNAVAILABLE(inaccessible):")
    assert "sha256:" + sources.put_blob(inline) == sha(inline)
    assert "sha256:" + sources.put_blob(big) == sha(big)
    compare("reference exceeds budget without an installed copy", [*args, "--json"], 1,
            prefix=b"OAH_SKILL_REFERENCE_UNAVAILABLE(")
    installed_body.write_bytes(body)
    (installed / big_path).parent.mkdir()
    (installed / big_path).write_bytes(b"wrong bytes")
    compare("reference with a mismatched installed digest", [*args, "--json"], 1,
            prefix=b"OAH_SKILL_REFERENCE_UNAVAILABLE(")
    (installed / big_path).write_bytes(big)
    compare("Codex cannot take a required by-reference file", [*args, "--engine=codex", "--json"], 1,
            prefix=b"OAH_SKILL_REFERENCE_UNAVAILABLE(unsupported-engine):")
    if os.name == "nt":
        compare("Windows has no qualified reference route", [*args, "--json"], 1,
                prefix=b"OAH_SKILL_REFERENCE_UNAVAILABLE(unsupported-engine):")
    else:
        external = folder / "external-reference.md"
        external.write_bytes(big)
        (installed / big_path).unlink()
        (installed / big_path).symlink_to(external)
        compare("digest-matching reference symlink outside the project", args, 1,
                prefix=b"OAH_SKILL_REFERENCE_UNAVAILABLE(inaccessible):")
        (installed / big_path).unlink()
        (installed / big_path).write_bytes(big)
        result = compare("accepted coverage with ordered inline and by-reference auxiliaries", [*args, "--json"], 0)
        data = json.loads(result)
        bundle = skillpack.parse_bundle(data["bundle"])
        assert bundle["items"][0]["aux"] == [
            dict(path=inline_path, required=True, mode="inline", sha256=sha(inline), bytes=len(inline),
                 delivered_sha256=sha(inline + b"\n")),
            dict(path=big_path, required=True, mode="reference", sha256=sha(big), bytes=len(big),
                 reference=dict(path=f".claude/skills/grill/{big_path}", lines=400)),
        ]
        assert bundle["budget"]["reference_bytes"] == len(big)
        assert bundle["budget"]["skill_bytes"] == len(body) + len(inline)
        print(f"REFERENCE matched exit=0, stdout={sha(result)}, block={bundle['block_sha256']}, "
              f"bundle={bundle['digest']}, inline={bundle['budget']['skill_bytes']}, "
              f"reference={bundle['budget']['reference_bytes']}")
        compare("accepted coverage skill plan text", args, 0)
        before = snapshot(folder)
        cap_args = ["capabilities", "plan", *args, "--json"]
        delta = capture([native, *cap_args], work, candidate_env)
        assert delta[:2] == (1, b"") and delta[2].startswith(b"OAH_SKILL_REFERENCE_UNAVAILABLE(unsupported-engine):"), delta
        assert b"this route shows oah no file reads" in delta[2], delta
        assert snapshot(folder) == before
        if approved:
            assert capture([approved, *cap_args], work, candidate_env) == delta
            assert snapshot(folder) == before
        print(f"DELTA capability admission with identical files{' (same in approved R4)' if approved else ''}: {delta!r}")
    compare("accepted coverage for a different dispatch stage", ["--task=designed", "--stage=review", "--json"], 0)
    print(f"{count} paired cases with verified streams and unchanged snapshots; Python unavailable to the native CLI")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Compare native Skills plan with public v1.7.14, using CPython 3.11 precedence.")
    parser.add_argument("--native", required=True, type=Path)
    parser.add_argument("--approved-capability", type=Path)
    opts = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="oah-skill-plan-") as scratch:
        replay(Path(scratch).resolve(), opts.native.resolve(),
               opts.approved_capability.resolve() if opts.approved_capability else None)
