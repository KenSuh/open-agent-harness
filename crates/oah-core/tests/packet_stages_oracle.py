import argparse
import io
import json
import os
from pathlib import Path
import subprocess
import sys
from http.client import HTTPMessage
from types import SimpleNamespace
from unittest.mock import patch
from urllib.error import HTTPError
from zipfile import ZipFile

assert sys.version_info[:2] == (3, 14), sys.version
base = Path(sys.argv[2]).resolve()
with ZipFile(sys.argv[1]) as archive:
    archive.extractall(base / "release")
sys.path.insert(0, str(base / "release/src"))
from oah import __version__, packet, packet_cli, rerank, routing, secrets, skillsel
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

KEY = "synthetic-transport-sentinel"


def rank_case(name, count=3, limit=50, timeout=10.0, scores=(), consent=True, enabled=True,
              opt_out=False, http=200, oversized=False, daily=0, repeats=1):
    repo = base / f"rank-{name}"
    repo.mkdir()
    subprocess.run(["git", "init", "-q"], cwd=repo, check=True, capture_output=True)
    ids = [f"trial-{index:02}" for index in range(count)]
    rules = [dict(skill=name, reason=f"fixture {name}") for name in ids]
    if rules:
        rules[0]["reason"] = "한" * 199 + "🙂truncated"
        rules.append(dict(skill=ids[min(1, len(ids) - 1)], reason="second reason"))
    rendered_rules = ", ".join(
        "{skill = " + json.dumps(rule["skill"]) + ", reason = "
        + json.dumps(rule["reason"], ensure_ascii=False) + "}" for rule in rules
    )
    config_text = (
        '[sections]\norder=["build"]\n[stages]\nbuild="codex"\n'
        f'[skills]\ntelemetry=false\nmode="attach"\nrules=[{rendered_rules}]\n'
        f'[rerank]\nenabled={str(enabled).lower()}\nprovider="typesafe"\n'
        f'max_candidates={limit}\ntimeout_seconds={timeout}\n'
        f'circuit_failures=1\nmax_requests_per_day={daily}\n'
        '[rerank.typesafe]\nmodel="jev-fixture"\n'
    )
    write(repo / ".oah/config.toml", config_text.encode())
    for item in ids:
        skill(repo / ".agents/skills", item)
    axes = routing.score_axes(stage="initial", kind=None, scope=()).axes
    selection = skillsel.select(
        axes.kind, "initial", axes.risk, (),
        roots=skillsel.default_roots(repo, home=home, env={}, engine="codex"),
        settings=skillsel.settings_for(repo),
        repo_root=repo,
    )
    assert [item.id for item in selection.skills] == ids
    config = rerank.DEFAULTS | dict(enabled=enabled, provider="typesafe", max_candidates=limit,
                                   timeout_seconds=timeout, circuit_failures=1, max_requests_per_day=daily,
                                   typesafe={"model": "jev-fixture"})
    approval = SimpleNamespace(verdict=lambda *args, **kwargs: "granted" if consent else "no-consent")
    body = dict(answers={f"c{i}": dict(type="noul", noul=score, name="foreign")
                         for i, score in enumerate(scores)})
    data = b"x" * (4 * 1024 * 1024 + 1) if oversized else json.dumps(body).encode()
    calls = []

    def open_request(request, *, timeout):
        assert request.get_method() == "POST"
        assert request.get_header("Authorization") == f"Bearer {KEY}"
        calls.append(dict(url=request.full_url, timeout=timeout, body=json.loads(request.data)))
        if http != 200:
            raise HTTPError(request.full_url, http, "fixture", HTTPMessage(), None)
        return io.BytesIO(data)

    results = []
    query = f"kind={axes.kind} stage=initial risk={axes.risk}"
    oracle_state = base / f"python-rank-{name}"
    oracle_state.mkdir()
    with patch("urllib.request.build_opener", return_value=SimpleNamespace(open=open_request)), \
         patch.object(secrets, "find", side_effect=AssertionError("unexpected device key lookup")):
        for _ in range(repeats):
            selected, status = skillsel.rerank_skills(
                selection, config=config, query=query, brief_disabled=opt_out, root=repo,
                state_dir=oracle_state, approval=approval, env={"TYPESAFE_API_KEY": KEY} if consent else {},
            )
            results.append(dict(status=status, skills=[(s.id, s.origin, s.reasons) for s in selected.skills]))
    return dict(name=name, consent=consent, opt_out=opt_out, http=http, oversized=oversized, reply=body,
                results=results, calls=calls)


ranking = [
    rank_case("limited-prefix", count=5, limit=4, timeout=0.25, scores=[0.1, 0.9, 0.9, 0.4]),
    rank_case("approval-ceiling", count=52, limit=80, timeout=30, scores=[0.0] * 49 + [1.0]),
    rank_case("unchanged", scores=[-0.0, 0.0, 0.0]),
    rank_case("singleton", count=1, scores=[0.7]),
    rank_case("no-candidates", count=0),
    rank_case("no-consent", consent=False),
    rank_case("disabled", enabled=False),
    rank_case("opt-out", opt_out=True),
    rank_case("missing-answer", scores=[0.8, 0.4]),
    rank_case("bad-score", scores=[0.8, True, 0.4]),
    rank_case("http-failure", http=401),
    rank_case("oversized", oversized=True),
    rank_case("circuit-open", http=429, repeats=2),
    rank_case("daily-limit", scores=[0.1, 0.9, 0.4], daily=1, repeats=2),
]
assert not network, network
print(json.dumps(dict(plans=rows, ranking=ranking)))
