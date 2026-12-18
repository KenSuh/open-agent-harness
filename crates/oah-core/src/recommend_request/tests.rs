use super::*;
use crate::agents::{Os, Probe, Resolution, Resolved, RunError, RunOutput};
use crate::app::Session;
use crate::dto::{JevApprovalScope, JevInput};
use crate::net::{
    Client, NetError, RecordingTransport, Request as NetRequest, Row, Token, jev_probe,
};
use crate::paths::Env;
use crate::project_tools::jev_project;
use crate::router::{
    filter::AgentFamily,
    signals::{PROMPT_SCAN_CHAR_LIMIT, RouterEffort, RouterTier, TaskShape},
};
use crate::tasks::{CancelToken, NoProgress};
use serde_json::Value;
use std::collections::BTreeMap;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

const ENABLED: &str = "[rerank]\nenabled = true\nprovider = 'typesafe'\n";
const REQUEST: &str = "Synthetic request canary";

struct Fixture {
    _dir: tempfile::TempDir,
    repo: PathBuf,
    state: PathBuf,
    session: Session,
    transport: Arc<RecordingTransport>,
    cancel: CancelToken,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let state = dir.path().join("state");
        let home = dir.path().join("home");
        fs::create_dir(&repo).unwrap();
        fs::create_dir(&home).unwrap();
        let repo = crate::paths::canonical_folder(&repo).unwrap();
        let mut env = Env::new(&repo)
            .unwrap()
            .with("HOME", &home)
            .with("USERPROFILE", &home)
            .with("OAH_HOME", home.join("oah"))
            .with("OAH_STATE_DIR", &state);
        for name in ["PATH", "SYSTEMROOT", "WINDIR"] {
            if let Some(value) = std::env::var_os(name) {
                env.set(name, value);
            }
        }
        let git_bin = crate::paths::find_git(&env).unwrap();
        let mut git = Command::new(&git_bin);
        git.env_clear()
            .envs(env.vars())
            .current_dir(&repo)
            .args(["init", "--quiet"]);
        assert!(git.status().unwrap().success());
        #[cfg(unix)]
        {
            let bin = dir.path().join("bin");
            fs::create_dir(&bin).unwrap();
            std::os::unix::fs::symlink(&git_bin, bin.join("git")).unwrap();
            env.set("PATH", bin.as_os_str());
        }
        fs::create_dir(repo.join(".oah")).unwrap();
        fs::write(repo.join("ask.txt"), REQUEST).unwrap();
        let transport = Arc::new(RecordingTransport::new());
        let session = Session::with_transport(env, transport.clone());
        let fixture = Self {
            _dir: dir,
            repo,
            state,
            session,
            transport,
            cancel: CancelToken::new(),
        };
        fixture.config("");
        fixture
    }

    fn ctx(&self) -> Ctx<'_> {
        self.session.ctx(&self.cancel, &NoProgress)
    }

    fn config(&self, text: &str) {
        fs::write(self.repo.join(".oah/config.toml"), text).unwrap();
    }

    fn approve_scopes(&self, scopes: Vec<JevApprovalScope>) {
        let action = |input| {
            jev_project::run(&self.ctx(), &self.repo, &input, || {
                panic!("consent read credentials")
            })
            .unwrap()
            .finish()
        };
        let proposal = action(JevInput::Prepare {
            scopes: Some(scopes),
        });
        assert!(proposal.ok, "{}", proposal.status);
        let approval = action(JevInput::Enable {
            token: proposal.token.unwrap(),
        });
        assert!(approval.ok, "{}", approval.status);
    }

    fn req<'a, 'scope>(&self, kind: &'a str, scope: &'scope [&'a str]) -> Request<'a, 'scope> {
        Request {
            kind,
            task: "trial",
            file: Path::new("ask.txt"),
            scope,
            intensity: None,
            reasoning: None,
            risk: None,
        }
    }

    fn record(&self, kind: &str) -> Value {
        serde_json::from_slice(
            &fs::read(judgement_path(&self.state, "trial", kind).unwrap()).unwrap(),
        )
        .unwrap()
    }
}

struct FakeAgentProbe {
    env: Env,
    binaries: BTreeMap<String, PathBuf>,
    outputs: BTreeMap<(String, Vec<String>), RunOutput>,
}

impl FakeAgentProbe {
    fn empty(env: &Env) -> Self {
        Self {
            env: env.clone(),
            binaries: BTreeMap::new(),
            outputs: BTreeMap::new(),
        }
    }

    fn with_signed_in_codex(env: &Env) -> Self {
        let mut probe = Self::empty(env);
        probe
            .binaries
            .insert("codex".into(), PathBuf::from("/usr/local/bin/codex"));
        probe.outputs.insert(
            ("codex".into(), vec!["--version".into()]),
            RunOutput {
                exit: Some(0),
                stdout: "codex-cli 0.178.0\n".into(),
                stderr: String::new(),
            },
        );
        probe.outputs.insert(
            ("codex".into(), vec!["login".into(), "status".into()]),
            RunOutput {
                exit: Some(0),
                stdout: "Logged in\n".into(),
                stderr: String::new(),
            },
        );
        probe
    }
}

impl Probe for FakeAgentProbe {
    fn env(&self) -> &Env {
        &self.env
    }
    fn os(&self) -> Os {
        Os::Macos
    }
    fn resolve(&self, command: &str) -> Resolution {
        match self.binaries.get(command) {
            Some(path) => Resolution::Found(Resolved {
                argv: vec![path.clone().into_os_string()],
                source: path.clone(),
            }),
            None => Resolution::Missing,
        }
    }
    fn resolve_in(&self, _command: &str, _folder: &Path) -> Resolution {
        Resolution::Missing
    }
    fn run(
        &self,
        program: &Resolved,
        args: &[&str],
        _deadline: Duration,
    ) -> Result<RunOutput, RunError> {
        let name = program
            .source
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_owned();
        let key = (name, args.iter().map(|s| (*s).to_owned()).collect());
        self.outputs
            .get(&key)
            .cloned()
            .ok_or_else(|| RunError::Launch("unmocked command".into()))
    }
    fn exists(&self, _path: &Path) -> bool {
        false
    }
}

#[test]
fn local_router_runs_offline_with_zero_key_transport_quota_or_notice_in_clean_and_keyed_setups() {
    // 1. Clean home: rerank disabled, no key, no consent
    let clean = Fixture::new();
    let probe = FakeAgentProbe::empty(clean.ctx().env);
    jev_project::reset_thread_key_lookups();
    let report = judge_with_probe(&clean.ctx(), &probe, clean.req("design", &[])).unwrap();
    assert_eq!(
        jev_project::thread_key_lookups(),
        0,
        "clean local routing must perform zero Jev key lookups"
    );
    assert_eq!(report.tier_source, "local-router");
    assert!(report.used);
    assert_eq!(report.tier, Tier::High); // design policy floor = high (not legacy max fallback!)
    assert_eq!(report.jev.status, "unused(disabled-local-router)");
    assert_eq!(report.jev.tier, None);
    assert_eq!(report.jev.confidence, None);
    assert!(clean.transport.requests().is_empty());
    assert!(!clean.state.join("rerank-circuit.json").exists());
    // Empty login pool must surface fail-closed refusal from Stages 2/3
    let refusal = report.routing.as_ref().unwrap().as_ref().unwrap_err();
    assert_eq!(refusal.code, "OAH_ROUTER_NO_ELIGIBLE_CANDIDATE");

    // 2. Key-configured + consent-approved + strict daily limit = 1:
    //    local routing must NOT consume Jev quota, emit notices, or hit transport.
    let keyed = Fixture::new();
    keyed.config(&format!("{ENABLED}max_requests_per_day = 1\n"));
    keyed.approve_scopes(vec![JevApprovalScope::Difficulty, JevApprovalScope::Skills]);
    let env = keyed
        .ctx()
        .env
        .clone()
        .with("TYPESAFE_API_KEY", "synthetic-transport-sentinel");
    let session = Session::with_transport(env, keyed.transport.clone());
    let ctx = session.ctx(&keyed.cancel, &NoProgress);

    jev_project::reset_thread_key_lookups();
    for _ in 0..3 {
        let judged = judge(&ctx, keyed.req("packet", &[]), |notice| {
            panic!("local routing must never emit remote notice: {notice}");
        })
        .unwrap();
        assert_eq!(judged.tier_source, "local-router");
        assert_eq!(judged.jev.status, "unused(disabled-local-router)");
        assert_eq!(judged.jev.tier, None);
        assert_eq!(judged.jev.confidence, None);
    }
    assert_eq!(
        jev_project::thread_key_lookups(),
        0,
        "keyed local routing must perform zero Jev key lookups"
    );
    assert!(keyed.transport.requests().is_empty());
    assert!(
        !keyed.state.join("rerank-circuit.json").exists(),
        "local routing must never reserve or consume shared Jev daily quota"
    );
}

#[test]
fn low_vs_high_complexity_prompts_with_identical_axes_produce_distinct_local_decisions() {
    let f = Fixture::new();
    let probe = FakeAgentProbe::empty(f.ctx().env);

    // Identical axes: kind = packet, no scope, default intensity/reasoning/risk
    fs::write(f.repo.join("ask.txt"), "Update one typo in README.").unwrap();
    let low_packet = judge_with_probe(&f.ctx(), &probe, f.req("packet", &[])).unwrap();

    fs::write(
        f.repo.join("ask.txt"),
        "First analyze the deadlock and race condition in crates/oah-core/src/router/mod.rs, \
         prove formal lock invariants, evaluate architecture tradeoffs, debug the failing test, \
         and implement a fail-closed migration fix with cargo test.",
    )
    .unwrap();
    let high_packet = judge_with_probe(&f.ctx(), &probe, f.req("packet", &[])).unwrap();

    assert_eq!(low_packet.tier_source, "local-router");
    assert_eq!(high_packet.tier_source, "local-router");
    assert_eq!(low_packet.tier, Tier::Medium);
    assert_eq!(high_packet.tier, Tier::High);
    assert_eq!(
        low_packet.local_router.as_ref().unwrap().raw_tier,
        RouterTier::Simple
    );
    assert_eq!(
        low_packet.local_router.as_ref().unwrap().effort,
        RouterEffort::Medium
    );
    assert!(matches!(
        high_packet.local_router.as_ref().unwrap().raw_tier,
        RouterTier::Complex | RouterTier::Reasoning
    ));
    assert_eq!(
        high_packet.local_router.as_ref().unwrap().effort,
        RouterEffort::High
    );
    assert!(
        high_packet.local_router.as_ref().unwrap().weighted_score
            > low_packet.local_router.as_ref().unwrap().weighted_score
    );

    // Design: short request still uses local router + policy floor (high, NOT legacy max!)
    fs::write(f.repo.join("ask.txt"), "Short design note.").unwrap();
    let low_design = judge_with_probe(&f.ctx(), &probe, f.req("design", &[])).unwrap();
    assert_eq!(low_design.tier_source, "local-router");
    assert_eq!(low_design.tier, Tier::High);
    assert_eq!(
        low_design.local_router.as_ref().unwrap().raw_tier,
        RouterTier::Simple
    );
    assert_eq!(
        low_design.local_router.as_ref().unwrap().tier,
        RouterTier::Complex
    );
    assert_eq!(
        low_design.local_router.as_ref().unwrap().effort,
        RouterEffort::High
    );
    // Jev provenance stays strictly unused/null
    assert_eq!(low_design.jev.status, "unused(disabled-local-router)");
    assert_eq!(low_design.jev.confidence, None);

    let record = f.record("design");
    assert_eq!(record["tier"], "high");
    assert_eq!(record["tier_source"], "local-router");
    assert_eq!(record["jev_status"], "unused(disabled-local-router)");
    assert_eq!(record["jev_tier"], Value::Null);
    assert_eq!(record["jev_confidence"], Value::Null);
    assert_eq!(record["local_router_effort"], "high");
}

#[test]
fn judge_wires_all_three_stages_and_selects_signed_in_catalog_candidate() {
    let f = Fixture::new();
    let models_dir = f.state.join("models");
    fs::create_dir_all(&models_dir).unwrap();
    fs::write(
        models_dir.join("catalog.json"),
        serde_json::to_vec(&json!({
            "codex": {
                "models": [
                    {
                        "name": "gpt-6.1-sol",
                        "listed": true,
                        "available": true,
                        "marked_dead": false,
                        "efforts": ["low", "medium", "high"],
                        "context_window": 200000,
                        "max_output_tokens": 32768
                    }
                ]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        f.repo.join("ask.txt"),
        "Implement a bounded parser in crates/oah-core/src/router/signals.rs.",
    )
    .unwrap();

    let probe = FakeAgentProbe::with_signed_in_codex(f.ctx().env);
    let judged = judge_with_probe(&f.ctx(), &probe, f.req("packet", &[])).unwrap();
    let routed = judged
        .routing
        .as_ref()
        .unwrap()
        .as_ref()
        .expect("signed-in codex candidate should be selected");
    assert_eq!(routed.selected.agent, AgentFamily::Codex);
    assert_eq!(routed.selected.model_id, "gpt-6.1-sol");
    assert!(matches!(
        routed.selected.effort,
        RouterEffort::Low | RouterEffort::Medium | RouterEffort::High
    ));
}

#[test]
fn packet_stage_plans_use_local_router_with_zero_remote_difficulty_calls_or_notices() {
    use crate::net::Response;
    use crate::packet_render::{StagePlanOptions, stage_plans};

    // 1. Clean configuration (no key, no consent, empty skills): zero key lookups!
    let clean = Fixture::new();
    clean.config("[skills]\ntelemetry = false\n");
    let scope = ["src/code.rs", "README.md"];
    jev_project::reset_thread_key_lookups();
    let clean_plans = stage_plans(
        &clean.ctx(),
        &clean.repo,
        &clean.state,
        &scope,
        StagePlanOptions::default(),
        |notice| panic!("clean packet render must never emit remote notice: {notice}"),
    )
    .unwrap();
    assert_eq!(
        jev_project::thread_key_lookups(),
        0,
        "clean empty-skill packet render must perform zero key lookups"
    );
    assert!(clean_plans.stages.iter().all(|plan| {
        plan.advice.starts_with("local-router tier=") && plan.rerank == "unused(not-enabled)"
    }));

    // 2. Approved, keyed, empty-skill configuration: zero key lookups (returns unused(no-candidates) BEFORE lookup)!
    let f = Fixture::new();
    f.config(&format!(
        "{ENABLED}max_requests_per_day = 1\n[skills]\ntelemetry = false\n"
    ));
    f.approve_scopes(vec![JevApprovalScope::Skills, JevApprovalScope::Difficulty]);
    let env = f
        .ctx()
        .env
        .clone()
        .with("TYPESAFE_API_KEY", "synthetic-transport-sentinel");
    let session = Session::with_transport(env, f.transport.clone());
    let ctx = session.ctx(&f.cancel, &NoProgress);
    let mut notices = Vec::new();
    jev_project::reset_thread_key_lookups();
    let plans = stage_plans(
        &ctx,
        &f.repo,
        &f.state,
        &scope,
        StagePlanOptions::default(),
        |notice| {
            notices.push(notice.to_owned());
        },
    )
    .unwrap();

    // Zero key lookups, zero false remote notices, zero remote requests, zero quota spent!
    assert_eq!(
        jev_project::thread_key_lookups(),
        0,
        "keyed empty-skill packet render must return unused(no-candidates) before any key lookup"
    );
    assert!(notices.is_empty(), "unexpected notices: {notices:?}");
    assert_eq!(plans.stages.len(), 3);
    assert!(plans.stages.iter().all(|plan| {
        plan.tier == Tier::Medium
            && plan.advice.starts_with("local-router tier=")
            && plan.advice.contains("effort=")
            && plan.rerank == "unused(no-candidates)"
    }));
    assert!(f.transport.requests().is_empty());
    assert!(!f.state.join("rerank-circuit.json").exists());
    assert!(
        !judgement_path(&f.state, "trial", "packet")
            .unwrap()
            .exists()
    );

    // 3. Real skill candidate with keyed + approved Skills scope keeps real skill reranking enabled!
    let skill_dir = f.repo.join(".agents/skills/demo-rust");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: demo-rust\ndescription: Rust verification skill for src/code.rs\n---\nCheck Rust invariants.\n",
    )
    .unwrap();
    f.config(&format!(
        "{ENABLED}max_requests_per_day = 10\n[skills]\ntelemetry = false\nrules = [{{ skill = \"demo-rust\", reason = \"rust check\" }}]\n"
    ));
    f.transport.answer(
        jev_probe::URL,
        Response::new(
            200,
            serde_json::to_vec(&json!({
                "answers": {
                    "c0": {"type": "noul", "noul": 0.92}
                }
            }))
            .unwrap(),
        ),
    );
    jev_project::reset_thread_key_lookups();
    let with_skill = stage_plans(
        &ctx,
        &f.repo,
        &f.state,
        &scope,
        StagePlanOptions::default(),
        |_| {},
    )
    .unwrap();
    assert!(
        jev_project::thread_key_lookups() > 0,
        "non-empty skill candidates must still resolve the Jev key for real skill reranking"
    );
    assert!(
        with_skill.stages.iter().any(|plan| plan.rerank == "used"),
        "real skill reranking must remain enabled when skill candidates exist: {:?}",
        with_skill
            .stages
            .iter()
            .map(|p| (&p.stage, &p.rerank))
            .collect::<Vec<_>>()
    );
    assert!(!f.transport.requests().is_empty());

    let options = StagePlanOptions {
        no_rerank: true,
        ..StagePlanOptions::default()
    };
    let disabled = stage_plans(&ctx, &f.repo, &f.state, &scope, options, |_| {
        panic!("unexpected notice")
    })
    .unwrap();
    assert!(disabled.stages.iter().all(|plan| {
        plan.advice == "unused(disabled-by-brief)" && plan.rerank == "unused(disabled-by-brief)"
    }));
}

#[test]
fn judge_refuses_malformed_effort_caps_and_tier_efforts_fail_closed() {
    for bad_cfg in [
        "[engines.codex.effort_caps]\n'gpt-6.1-terra' = 0\n",
        "[engines.codex.tiers.medium]\neffort = 'bogus'\n",
    ] {
        let f = Fixture::new();
        f.config(bad_cfg);
        let probe = FakeAgentProbe::with_signed_in_codex(f.ctx().env);
        let err = judge_with_probe(&f.ctx(), &probe, f.req("packet", &[]))
            .err()
            .expect("malformed config must fail closed");
        assert!(
            err.contains("OAH_CONFIG_INVALID:"),
            "bad_cfg={bad_cfg:?} expected OAH_CONFIG_INVALID, got: {err}"
        );
        assert!(
            !judgement_path(&f.state, "trial", "packet")
                .unwrap()
                .exists(),
            "malformed config must fail before writing a judgement record"
        );
    }
}

#[test]
fn retired_difficulty_row_11_is_refused_while_live_jev_requests_keep_policy() {
    let key = Token::new("synthetic-transport-sentinel").unwrap();
    let retired_row = Row {
        number: 11,
        host: "api.typesafe.ai",
        token: true,
    };
    let retired_req =
        NetRequest::get(retired_row, jev_probe::URL, 4096, Duration::from_secs(5)).bearer(&key);
    let mut probe = jev_probe::request(&key);
    probe.deadline = Duration::ZERO;
    let checked = RecordingTransport::new();
    let client = Client::new(&checked);
    for req in [retired_req, probe] {
        assert!(matches!(client.send(&req), Err(NetError::Refused { .. })));
    }
    assert!(checked.requests().is_empty());
}

#[test]
fn cancellation_stops_local_judgement_before_writing_state() {
    let cancelled = Fixture::new();
    cancelled.cancel.cancel();
    let probe = FakeAgentProbe::empty(cancelled.ctx().env);
    let result = judge_with_probe(&cancelled.ctx(), &probe, cancelled.req("packet", &[]));
    assert!(matches!(
        result,
        Err(error) if error.contains(crate::error::codes::TASK_CANCELLED)
    ));
    assert!(cancelled.transport.requests().is_empty());
    assert!(
        !judgement_path(&cancelled.state, "trial", "packet")
            .unwrap()
            .exists()
    );
}

#[test]
fn request_axes_score_unique_paths_and_keep_independent_overrides() {
    let documents = (0..13).map(|i| format!("docs/{i}.md")).collect::<Vec<_>>();
    for (count, expected) in [
        (0, "low"),
        (3, "low"),
        (4, "medium"),
        (12, "medium"),
        (13, "high"),
    ] {
        let axes = request_axes("packet", &documents[..count], None, None, None);
        assert_eq!(axes.intensity, expected);
        assert_eq!(axes.reasoning, if count == 0 { "medium" } else { "low" });
    }
    let axes = request_axes(
        "design",
        &["db/migrations/new.sql".into()],
        Some("max"),
        None,
        Some("low"),
    );
    assert_eq!(
        (axes.intensity, axes.reasoning, axes.risk),
        ("max", "high", "low")
    );
}

#[cfg(unix)]
#[test]
fn normalizes_an_in_repo_link_and_refuses_a_link_leading_outside() {
    let f = Fixture::new();
    std::os::unix::fs::symlink("docs", f.repo.join("alias")).unwrap();
    std::os::unix::fs::symlink("..", f.repo.join("outside")).unwrap();
    let scope = crate::scope::normalize(&["alias/next.md", "docs/NEXT.md"], &f.repo).unwrap();
    assert_eq!(scope, ["docs/next.md", "alias/next.md"]);
    assert_eq!(
        crate::scope::normalize(&["outside/missing"], &f.repo).unwrap_err(),
        "OAH_SCOPE_INVALID: 'outside/missing' is outside the repository"
    );
}

#[test]
fn one_mib_request_bounds_scan_preserves_long_context_and_never_leaks_secrets() {
    let f = Fixture::new();
    let probe = FakeAgentProbe::empty(f.ctx().env);

    // 1 MiB UTF-8 multi-byte prompt (262,144 emoji chars = 1,048,576 bytes)
    let one_mib = "😀".repeat(262_144);
    assert_eq!(one_mib.len(), 1024 * 1024);
    fs::write(f.repo.join("ask.txt"), &one_mib).unwrap();
    let judged = judge_with_probe(&f.ctx(), &probe, f.req("packet", &["docs/final.md"])).unwrap();
    let stage1 = judged.local_router.as_ref().unwrap();
    assert_eq!(judged.work_text.chars().count(), PROMPT_SCAN_CHAR_LIMIT);
    assert!(judged.full_bytes >= 1024 * 1024);
    assert!(stage1.estimated_tokens >= 262_144);
    assert_eq!(stage1.shape, TaskShape::LongContext);
    assert_eq!(judged.tier, Tier::High);
    assert!(f.transport.requests().is_empty());

    // Privacy guard: secret token after the scan window is flagged, never transmitted, never persisted
    let held = "s".to_owned() + "k-" + &"A".repeat(24);
    let prefix = "😀".repeat(PROMPT_SCAN_CHAR_LIMIT + 100);
    fs::write(f.repo.join("ask.txt"), format!("{prefix}\n{held}")).unwrap();
    let judged = judge_with_probe(&f.ctx(), &probe, f.req("packet", &["docs/final.md"])).unwrap();
    assert!(judged.warning.unwrap().contains("the request text"));
    assert!(f.transport.requests().is_empty());
    assert!(!f.record("packet").to_string().contains(&held));
}
