import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
from zipfile import ZipFile

assert sys.version_info[:2] == (3, 14), sys.version
base = Path(sys.argv[2]).resolve()
with ZipFile(sys.argv[1]) as archive:
    archive.extractall(base / "release")
sys.path.insert(0, str(base / "release/src"))
from oah import __version__, packet, packet_cli
from oah.scope import normalize_scope
from oah.skillsel import Selection

assert __version__ == "1.7.14"
home = base / "home"
home.mkdir()
os.environ.update(HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"),
                  APPDATA=str(home), LOCALAPPDATA=str(home), XDG_CONFIG_HOME=str(home),
                  GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
network = []


def reject_network(event, args):
    if event.startswith("socket."):
        network.append(event)
        raise AssertionError("the fixture attempted a network operation")


sys.addaudithook(reject_network)

MODERN = """
[sections]
order = ["fix", "plan", "review", "build"]
[stages]
correction = 42
review = "gemini"
initial = false
fix = "codex"
unused = "claude"
build = "claude"
other = "codex"
[skills]
telemetry = false
mode = "attach"
attach_max_bytes = 0
exclude = ["excluded"]
pins = ["ORCA-CLI"]
rules = [
  {skill = "directory-check", file_kinds = ["config", "rust"], reason = "설정 확인"},
  {skill = "excluded"},
  {skill = "orca-cli"},
  {skill = "computer-use"},
  {skill = "engine-fixture:engine-check"},
  {skill = 42},
]
extra_rules = [{skill = "directory-check", stages = ["review"], reason = "review again"}]
[skills.file_kinds]
".tsx" = "config"
"""

CASES = [
    ("default-scoped", None, ["src", "src/security.py", "README.md"], {}, None),
    ("default-empty", None, [], {}, None),
    ("legacy-overrides", '[stages]\ninitial="codex"\nreview="claude"\ncorrection="gemini"\n',
     ["src/screen.tsx"], dict(kind="security", intensity="high", reasoning="xhigh", risk="critical",
                              no_rerank=True), None),
    ("modern-settings", MODERN, ["src"], {}, None),
    ("review-only", '[sections]\norder=["review"]\n[stages]\nreview="copilot"\nbuild="codex"\n',
     ["README.md"], dict(kind="docs", risk="low"), None),
    ("no-source-stages", '[sections]\norder=["plan"]\n[stages]\nplan="claude"\n[skills]\nmode=4\n',
     [], {}, None),
    ("configured-unknown-provider", '[rerank]\nenabled=true\nprovider="unregistered"\ndifficulty_min_confidence=4.0\n',
     ["README.md"], {}, b'{"valid":true}\n'),
    ("corrupt-telemetry", '[rerank]\nenabled=false\n', [], {}, b'{"torn":'),
]


def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def skill(parent, name):
    write(parent / name / "SKILL.md", f"---\nname: {name}\ndescription: Fixture.\n---\n{parent.name}\n".encode())


def compare_case(name, config, paths, overrides, old_log):
    repo = base / name
    repo.mkdir()
    subprocess.run(["git", "init", "-q"], cwd=repo, check=True, capture_output=True)
    state = repo / ".git/oah"
    state.mkdir()
    if config is not None:
        write(repo / ".oah/config.toml", config.encode())
    for path in ("src/screen.tsx", "src/security.py", "src/worker.rs", "README.md"):
        write(repo / path, b"fixture\n")
    for name_in_project in ("tdd", "frontend-design", "visual-qa", "directory-check", "excluded"):
        skill(repo / ".agents/skills", name_in_project)
    skill(repo / ".claude/skills", "requesting-code-review")
    skill(home / ".codex/skills", "tdd")
    plugin = home / "engine-plugin"
    skill(plugin / "skills", "engine-check")
    write(home / ".claude/plugins/installed_plugins.json", json.dumps({"plugins": {
        "engine-fixture@test": [{"scope": "user", "installPath": str(plugin)}],
    }}).encode())
    write(repo / ".claude/settings.json", b'{"enabledPlugins":{"engine-fixture@test":true}}')
    for kit in ("orca-cli", "computer-use"):
        cache = state / "toolkit/cache"
        skill(cache, kit)
        write(cache / kit / "UPSTREAM.json", b"{}\n")
    log = state / "skills-telemetry.jsonl"
    if old_log is not None:
        log.write_bytes(old_log)
    log_before = log.read_bytes() if log.exists() else b""

    args = dict(kind=None, intensity=None, reasoning=None, risk=None, no_rerank=False) | overrides
    scope = normalize_scope(paths, repo) if paths else ()
    plans, stage_warnings = packet_cli._stage_plans(argparse.Namespace(**args), repo, state, scope)
    if name == "modern-settings":
        by_stage = {stage.stage: stage.selection for stage in plans}
        initial, review = by_stage["initial"], by_stage["review"]
        assert isinstance(initial, Selection) and isinstance(review, Selection)
        assert [(item.id, item.origin) for item in initial.skills] == [
            ("directory-check", "project"), ("computer-use", "kit"),
            ("engine-fixture:engine-check", "plugin"),
        ]
        assert [item.skill for item in review.unavailable] == [
            "excluded", "orca-cli", "engine-fixture:engine-check",
        ]
    added = log.read_bytes()[len(log_before):] if log.exists() else b""
    telemetry = [json.loads(line) for line in added.splitlines()]
    for record in telemetry:
        del record["at"]
    if old_log is not None:
        log.write_bytes(old_log)
    else:
        log.unlink(missing_ok=True)
    (state / ".lock").unlink(missing_ok=True)
    selection_warnings = []
    for stage in plans:
        assert isinstance(stage.selection, Selection)
        selection_warnings.append(stage.selection.warnings)
    plan = packet.plan_text(plans)
    return dict(name=name, args=args, scope=scope, plan=plan,
                packet=packet.render("trial", plan=plan, scope=scope),
                warnings=stage_warnings, order=[plan.stage for plan in plans],
                selection_warnings=selection_warnings, telemetry=telemetry,
                had_log=old_log is not None)


rows = [compare_case(*case) for case in CASES]
assert not network, network
print(json.dumps(rows))
