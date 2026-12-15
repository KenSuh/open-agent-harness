use super::*;
use crate::app::Session;
use crate::dto::{JevApprovalScope, JevInput};
use crate::net::{RecordingTransport, Response, jev_probe};
use crate::paths::Env;
use crate::project_tools::jev_project;
use crate::tasks::{CancelToken, NoProgress};
use serde_json::Value;
use std::cell::Cell;
use std::process::Command;
use std::sync::Arc;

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
        let mut git = Command::new(crate::paths::find_git(&env).unwrap());
        git.env_clear()
            .envs(env.vars())
            .current_dir(&repo)
            .args(["init", "--quiet"]);
        assert!(git.status().unwrap().success());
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
        fixture.config(ENABLED);
        fixture
    }

    fn ctx(&self) -> Ctx<'_> {
        self.session.ctx(&self.cancel, &NoProgress)
    }

    fn config(&self, text: &str) {
        fs::write(self.repo.join(".oah/config.toml"), text).unwrap();
    }

    fn approve(&self, scope: JevApprovalScope) {
        self.approve_scopes(vec![scope]);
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

    fn answer(&self, confidence: f64) {
        self.transport.answer(jev_probe::URL, Response::new(200, json!({
            "answers": { "tier": { "choice": "low", "confidence": confidence, "type": "choice" }}
        }).to_string().into_bytes()));
    }

    fn record(&self, kind: &str) -> Value {
        serde_json::from_slice(
            &fs::read(judgement_path(&self.state, "trial", kind).unwrap()).unwrap(),
        )
        .unwrap()
    }
}

fn synthetic_key(_: &RerankAdmission) -> Result<Token, &'static str> {
    Token::new("synthetic-transport-sentinel").ok_or("invalid fixture")
}

fn forbidden_key(_: &RerankAdmission) -> Result<Token, &'static str> {
    panic!("credential lookup before admission");
}

#[test]
fn packet_advice_uses_approved_scope_without_applying_the_suggested_tier() {
    use crate::packet_render::{StagePlanOptions, stage_plans};

    let f = Fixture::new();
    f.config(&format!("{ENABLED}[skills]\ntelemetry = false\n"));
    f.approve_scopes(vec![JevApprovalScope::Skills, JevApprovalScope::Difficulty]);
    f.answer(0.4);
    let env = f
        .ctx()
        .env
        .clone()
        .with("TYPESAFE_API_KEY", "synthetic-transport-sentinel");
    let session = Session::with_transport(env, f.transport.clone());
    let ctx = session.ctx(&f.cancel, &NoProgress);
    let scope = ["src/code.rs", "README.md"];
    let mut notices = Vec::new();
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
    assert_eq!(notices, [NOTICE]);
    assert_eq!(plans.stages.len(), 3);
    assert!(plans.stages.iter().all(|plan| plan.tier == Tier::Medium
        && plan.advice == "used tier=low"
        && plan.rerank == "unused(native-skill-ranking-unavailable)"));
    let requests = f.transport.requests();
    assert_eq!(requests.len(), 3);
    for (request, plan) in requests.iter().zip(plans.stages) {
        let body: Value = serde_json::from_slice(request.body().unwrap()).unwrap();
        assert_eq!(body["state"]["work"], "### Scope\nsrc/code.rs\nREADME.md");
        assert_eq!(body["state"]["axes"]["kind"], plan.axes.kind);
    }
    assert!(
        !judgement_path(&f.state, "trial", "packet")
            .unwrap()
            .exists()
    );
    f.transport.clear();

    let options = StagePlanOptions {
        no_rerank: true,
        ..StagePlanOptions::default()
    };
    let disabled = stage_plans(&ctx, &f.repo, &f.state, &scope, options, |_| {
        panic!("unexpected notice")
    })
    .unwrap();
    assert!(
        disabled
            .stages
            .iter()
            .all(|plan| plan.advice == "unused(disabled-by-brief)"
                && plan.rerank == "unused(disabled-by-brief)")
    );
    assert!(f.transport.requests().is_empty());
}

#[test]
fn approval_is_scope_and_destination_bound_before_credential_lookup() {
    let f = Fixture::new();
    for scope in [None, Some(JevApprovalScope::Impact)] {
        if let Some(scope) = scope {
            f.approve(scope);
        }
        let report = judge_with(
            &f.ctx(),
            f.req("design", &[]),
            |_| panic!("unexpected notice"),
            forbidden_key,
        )
        .unwrap();
        assert_eq!(report.jev.status, "unused(no-consent)");
        assert_eq!((report.tier, report.rule.tier), (Tier::Max, Tier::High));
    }
    f.approve(JevApprovalScope::Difficulty);
    f.config(&format!("{ENABLED}[rerank.typesafe]\nmodel = 'changed'\n"));
    let report = judge_with(
        &f.ctx(),
        f.req("packet", &[]),
        |_| panic!("unexpected notice"),
        forbidden_key,
    )
    .unwrap();
    assert_eq!(report.jev.status, "unused(consent-stale)");
    f.config(&format!("{ENABLED}[rerank.typesafe]\nurl = 'https://example.invalid/v1'\nkey_name = 'ALTERNATE_KEY'\n"));
    let report = judge_with(
        &f.ctx(),
        f.req("packet", &[]),
        |_| panic!("unexpected notice"),
        forbidden_key,
    )
    .unwrap();
    assert_eq!(report.jev.status, "unused(destination)");
    f.config(ENABLED);
    let disabled = jev_project::run(&f.ctx(), &f.repo, &JevInput::Disable, || {
        panic!("consent read credentials")
    })
    .unwrap()
    .finish();
    assert!(disabled.ok);
    let report = judge_with(
        &f.ctx(),
        f.req("packet", &[]),
        |_| panic!("unexpected notice"),
        forbidden_key,
    )
    .unwrap();
    assert_eq!(report.jev.status, "unused(consent-revoked)");
    assert!(f.transport.requests().is_empty());
}

#[test]
fn synthetic_choice_counts_at_threshold_and_applies_the_kind_floor() {
    let f = Fixture::new();
    f.approve(JevApprovalScope::Difficulty);
    f.answer(0.6);
    fs::write(
        f.repo.join("ask.txt"),
        format!("\u{feff}\r\n {REQUEST}\r\n\r\n"),
    )
    .unwrap();
    let notices = Cell::new(0);
    let report = judge_with(
        &f.ctx(),
        f.req("design", &["docs\\one.md", "docs/./ONE.md"]),
        |warning| {
            assert_eq!(warning, NOTICE);
            notices.set(notices.get() + 1);
        },
        synthetic_key,
    )
    .unwrap();
    assert!(report.used);
    assert_eq!(
        (report.tier, report.jev.tier),
        (Tier::High, Some(Tier::Low))
    );
    assert_eq!(
        report.reasons,
        ["jev low at confidence 0.6", "floor high: jev asked low"]
    );
    let sent = f.transport.requests();
    let mut wrong_path = sent[0].clone();
    wrong_path.url.push_str("/other");
    assert!(crate::net::check(&wrong_path).is_err());
    let mut excessive_time = sent[0].clone();
    excessive_time.deadline = Duration::from_secs(11);
    assert!(crate::net::check(&excessive_time).is_err());
    assert!(
        crate::net::check(&crate::net::Request::get(
            sent[0].row,
            jev_probe::URL,
            sent[0].limit,
            sent[0].deadline
        ))
        .is_err()
    );
    let payload: Value = serde_json::from_slice(sent[0].body().unwrap()).unwrap();
    assert_eq!(
        payload["state"],
        json!({
            "work": format!("### Request\n {REQUEST}\n### Scope\ndocs/one.md"),
            "axes": {"kind": "design", "intensity": "low", "reasoning": "low", "risk": "normal"}
        })
    );
    assert_eq!(payload["questions"]["tier"]["type"], "choice");
    assert_eq!(payload["model"], "jev-latest");
    assert!(!format!("{:?}", sent[0]).contains(REQUEST));
    assert!(!format!("{:?}", sent[0]).contains("synthetic-transport-sentinel"));
    let record = f.record("design");
    assert_eq!(record.as_object().unwrap().len(), 8);
    assert_eq!(record["tier"], "high");
    assert_eq!(record["jev_tier"], "low");
    for held in [REQUEST, "docs/one.md", "synthetic-transport-sentinel"] {
        assert!(!record.to_string().contains(held));
    }
    f.answer(0.5999);
    let report = judge_with(
        &f.ctx(),
        f.req("design", &[]),
        |_| panic!("notice repeated"),
        synthetic_key,
    )
    .unwrap();
    assert_eq!((report.tier, report.used), (Tier::Max, false));
    assert_eq!(report.jev.status, "below-threshold 0.6");
    assert_eq!(f.record("design")["jev_confidence"], 0.5999);
    assert_eq!(notices.get(), 1);
}

#[test]
fn difficulty_transport_refuses_wrong_body_variants_and_zero_deadline() {
    let f = Fixture::new();
    f.approve(JevApprovalScope::Difficulty);
    f.answer(0.9);
    judge_with(&f.ctx(), f.req("packet", &[]), |_| {}, synthetic_key).unwrap();
    let mut difficulty = f.transport.requests().remove(0);
    let key = Token::new("synthetic-transport-sentinel").unwrap();
    let mut probe = jev_probe::request(&key);
    probe.row = difficulty.row;
    let mut wiki = jev_probe::wiki_request(
        &key,
        "jev-latest",
        &jev_probe::WikiJevBatch::new(&[jev_probe::WikiJevDocument {
            excerpt: "Synthetic excerpt",
            topic: "Synthetic topic",
        }])
        .unwrap(),
    );
    wiki.row = difficulty.row;
    let mut zero = difficulty.clone();
    zero.deadline = Duration::ZERO;
    difficulty.row = jev_probe::request(&key).row;
    let checked = RecordingTransport::new();
    let client = Client::new(&checked);
    for request in [probe, wiki, difficulty, zero] {
        assert!(matches!(
            client.send(&request),
            Err(crate::net::NetError::Refused { .. })
        ));
    }
    assert!(checked.requests().is_empty());
}

#[test]
#[ignore = "requires the pinned released Python checkout via OAH_WORKER_TIER_ORACLE"]
fn difficulty_choice_payload_matches_the_released_builder() {
    let f = Fixture::new();
    f.approve(JevApprovalScope::Difficulty);
    f.answer(0.9);
    let text = format!("\r\n {REQUEST} 🪁\r\n");
    let scope = "docs/notes.md";
    fs::write(f.repo.join("ask.txt"), &text).unwrap();
    judge_with(&f.ctx(), f.req("packet", &[scope]), |_| {}, synthetic_key).unwrap();
    let requests = f.transport.requests();
    assert_eq!(requests.len(), 1);
    let observed: Value = serde_json::from_slice(requests[0].body().unwrap()).unwrap();

    let oracle = std::env::var_os("OAH_WORKER_TIER_ORACLE").expect("released checkout");
    let python = std::env::var_os("OAH_WORKER_TIER_PYTHON").unwrap_or_else(|| "python3.14".into());
    let expected = Command::new(python)
        .env_clear()
        .envs(f.session.env().vars())
        .current_dir(&f.repo)
        .args([
            "-I",
            "-S",
            "-B",
            "-c",
            r#"
import json
from pathlib import Path
import sys
sys.path.insert(0, str(Path(sys.argv[1]) / 'src'))
from oah import __version__
from oah.rerank import request_work
from oah.rerank.typesafe import build_advice_request
assert __version__ == '1.7.14'
axes = {'kind': 'packet', 'intensity': 'low', 'reasoning': 'low', 'risk': 'normal'}
work = request_work(sys.argv[2], [sys.argv[3]])
print(json.dumps(build_advice_request('jev-latest', axes, work.text)))
"#,
        ])
        .arg(oracle)
        .args([&text, scope])
        .output()
        .unwrap();
    assert!(expected.status.success(), "{expected:?}");
    assert_eq!(
        observed,
        serde_json::from_slice::<Value>(&expected.stdout).unwrap()
    );
}

#[test]
fn cancellation_stops_difficulty_before_key_lookup_and_before_send() {
    let cancelled = Fixture::new();
    cancelled.approve(JevApprovalScope::Difficulty);
    cancelled.cancel.cancel();
    let result = judge_with(
        &cancelled.ctx(),
        cancelled.req("packet", &[]),
        |_| panic!("cancelled advice displayed notice"),
        forbidden_key,
    );
    assert!(matches!(result, Err(error) if error.contains(crate::error::codes::TASK_CANCELLED)));
    assert!(cancelled.transport.requests().is_empty());

    let admitted = Fixture::new();
    admitted.approve(JevApprovalScope::Difficulty);
    let result = judge_with(
        &admitted.ctx(),
        admitted.req("packet", &[]),
        |_| admitted.cancel.cancel(),
        synthetic_key,
    );
    assert!(matches!(result, Err(error) if error.contains(crate::error::codes::TASK_CANCELLED)));
    assert!(admitted.transport.requests().is_empty());
    assert!(
        !judgement_path(&admitted.state, "trial", "packet")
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
fn truncation_is_unicode_safe_and_privacy_scans_the_full_request() {
    let f = Fixture::new();
    f.approve(JevApprovalScope::Difficulty);
    f.answer(0.8);
    let prefix = "😀".repeat(16_000);
    fs::write(f.repo.join("ask.txt"), &prefix).unwrap();
    let ask = |key| judge_with(&f.ctx(), f.req("packet", &["docs/final.md"]), |_| (), key).unwrap();
    let judged = ask(synthetic_key as fn(&RerankAdmission) -> _);
    assert!(judged.jev.truncated);
    let sent = f.transport.requests();
    let payload: Value = serde_json::from_slice(sent[0].body().unwrap()).unwrap();
    let work = payload["state"]["work"].as_str().unwrap();
    assert_eq!(work.chars().count(), 16_000);
    assert!(work.ends_with('😀'));
    let held = "s".to_owned() + "k-" + &"A".repeat(24);
    fs::write(f.repo.join("ask.txt"), format!("{prefix}\n{held}")).unwrap();
    let judged = ask(forbidden_key);
    assert!(judged.jev.truncated);
    assert_eq!(judged.jev.status, "unused(secret)");
    assert!(judged.warning.unwrap().contains("the request text"));
    assert_eq!(f.transport.requests().len(), 1);
    assert!(!f.record("packet").to_string().contains(&held));
}

#[test]
fn uses_public_fallback_when_provider_fails_or_budget_expires() {
    let f = Fixture::new();
    f.config(&format!("{ENABLED}circuit_failures = 1\n"));
    f.approve(JevApprovalScope::Difficulty);
    f.transport
        .answer(jev_probe::URL, Response::new(529, Vec::new()));
    let result = judge_with(&f.ctx(), f.req("packet", &[]), |_| (), synthetic_key).unwrap();
    assert_eq!(result.jev.status, "unused(error:overloaded)");
    assert_eq!(result.tier, Tier::Medium);
    let result = judge_with(&f.ctx(), f.req("packet", &[]), |_| (), forbidden_key).unwrap();
    assert_eq!(result.jev.status, "unused(circuit-open)");
    assert_eq!(f.transport.requests().len(), 1);

    let f = Fixture::new();
    f.config(&format!("{ENABLED}max_requests_per_day = 1\n"));
    f.approve(JevApprovalScope::Difficulty);
    f.transport.answer(
        jev_probe::URL,
        Response::new(200, b"{\"answers\":{}}".to_vec()),
    );
    let result = judge_with(&f.ctx(), f.req("packet", &[]), |_| (), synthetic_key).unwrap();
    assert_eq!(result.jev.status, "unused(error:bad-response)");
    let result = judge_with(&f.ctx(), f.req("packet", &[]), |_| (), forbidden_key).unwrap();
    assert_eq!(result.jev.status, "unused(daily-limit)");
    assert_eq!(f.transport.requests().len(), 1);
}
