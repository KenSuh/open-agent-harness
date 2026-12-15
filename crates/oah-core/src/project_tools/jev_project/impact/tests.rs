use super::super::run;
use super::*;
use crate::app::Session;
use crate::dto::{JevDeviceKey, JevInput};
use crate::net::{NetError, Offline, RecordingTransport, Response};
use crate::paths::{Env, canonical_folder, find_git};
use crate::project_tools::runner::{QueryBinding, QueryLayer};
use crate::tasks::{CancelToken, NoProgress};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

const ENABLED: &str = "[impact]\nrerank=true\n[rerank]\nenabled=true\nprovider='typesafe'\nmax_candidates=4\ntimeout_seconds=2.5\n";
const AUTO: &str = "[rerank]\nmax_candidates=4\n";

#[derive(Deserialize)]
struct Example {
    rows: Vec<(QueryBinding, QueryLayer, String, String, Option<i64>)>,
    candidates: Vec<Value>,
    scores: Vec<f64>,
    order: Vec<usize>,
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    session: Session,
    cancel: CancelToken,
    transport: Arc<RecordingTransport>,
    rows: Vec<Row>,
    example: Example,
}

impl Fixture {
    fn new(environment_key: bool) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = canonical_folder(temp.path()).unwrap();
        let root = base.join("project");
        let home = base.join("home");
        fs::create_dir_all(root.join(".oah")).unwrap();
        fs::create_dir(&home).unwrap();
        let mut env = Env::new(&root)
            .unwrap()
            .with("HOME", &home)
            .with("USERPROFILE", &home)
            .with("OAH_HOME", base.join("device"))
            .with("OAH_STATE_DIR", base.join("state"))
            .with("GIT_CONFIG_NOSYSTEM", "1")
            .with("GIT_CONFIG_GLOBAL", home.join("empty-git-config"));
        for name in ["PATH", "SYSTEMROOT", "WINDIR"] {
            if let Some(value) = std::env::var_os(name) {
                env.set(name, value);
            }
        }
        assert!(
            Command::new(find_git(&env).unwrap())
                .env_clear()
                .envs(env.vars())
                .current_dir(&root)
                .args(["init", "--quiet", "--template="])
                .status()
                .unwrap()
                .success()
        );
        if environment_key {
            env.set("TYPESAFE_API_KEY", "fixture-environment-key");
        }
        let transport = Arc::new(RecordingTransport::new());
        let example: Example = serde_json::from_str(include_str!("fixture.json")).unwrap();
        let rows = example
            .rows
            .iter()
            .map(|(binding, layer, kind, source, line)| Row {
                binding: *binding,
                layer: *layer,
                kind: kind.clone(),
                source: source.clone(),
                line: line.map(Into::into),
                target: "fixture-target-canary".into(),
                detail: "fixture-detail-canary".into(),
                score: 123.into(),
            })
            .collect();
        Self {
            _temp: temp,
            root,
            session: Session::with_transport(env, transport.clone()),
            cancel: CancelToken::new(),
            transport,
            rows,
            example,
        }
    }

    fn ctx(&self) -> Ctx<'_> {
        self.session.ctx(&self.cancel, &NoProgress)
    }

    fn config(&self, text: &str) {
        fs::write(self.root.join(".oah/config.toml"), text).unwrap();
    }

    fn auto(&self) {
        let folder = jev_auto::device_folder(self.ctx().env).unwrap();
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("auto.json"), r#"{"schema":1,"enabled":true}"#).unwrap();
    }

    fn consent(&self, input: JevInput) -> crate::dto::JevResult {
        let result = run(&self.ctx(), &self.root, &input, forbidden_key)
            .unwrap()
            .finish();
        assert!(result.ok, "{}", result.status);
        result
    }

    fn approve(&self, scope: JevApprovalScope) {
        let prepared = self.consent(JevInput::Prepare {
            scopes: Some(vec![scope]),
        });
        self.consent(JevInput::Enable {
            token: prepared.token.unwrap(),
        });
    }

    fn answer(&self, scores: &[Value]) {
        let answers: serde_json::Map<_, _> = scores
            .iter()
            .enumerate()
            .map(|(index, value)| (format!("c{index}"), json!({"type": "noul", "noul": value})))
            .collect();
        self.transport.answer(
            wire::URL,
            Response::new(200, json!({"answers": answers}).to_string().into_bytes()),
        );
    }

    fn check(
        &self,
        options: Options,
        device_key: impl FnOnce() -> Result<Option<Token>, SlotError>,
        expected: Result<(), &str>,
    ) {
        self.check_rows(options, &self.rows, device_key, expected);
    }

    fn check_rows(
        &self,
        options: Options,
        rows: &[Row],
        device_key: impl FnOnce() -> Result<Option<Token>, SlotError>,
        expected: Result<(), &str>,
    ) {
        let mut order: Vec<_> = rows.iter().collect();
        let result = order_with(
            &self.ctx(),
            &self.root,
            &mut order,
            |path| rows.iter().any(|row| row.source == path),
            options,
            device_key,
        );
        assert_eq!(
            result.as_ref().map(|_| ()).map_err(String::as_str),
            expected
        );
        let indices: Vec<_> = if expected.is_ok() {
            self.example.order.clone()
        } else {
            (0..rows.len()).collect()
        };
        assert_eq!(order.len(), indices.len());
        for (row, index) in order.iter().zip(indices) {
            assert!(std::ptr::eq(*row, &rows[index]));
        }
    }
}

fn explicit() -> Options {
    Options {
        enabled: true,
        offline: false,
        strong_only: false,
    }
}

fn automatic() -> Options {
    Options {
        enabled: false,
        ..explicit()
    }
}

fn forbidden_key<T>() -> T {
    panic!("this path must not consult the device key store")
}

#[test]
fn matches_pinned_payload_and_orders_only_scored_binding_slots() {
    let f = Fixture::new(true);
    f.config(ENABLED);
    f.approve(JevApprovalScope::Impact);
    f.answer(
        &f.example
            .scores
            .iter()
            .map(|score| json!(score))
            .collect::<Vec<_>>(),
    );
    f.check(explicit(), forbidden_key, Ok(()));

    let requests = f.transport.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.url, wire::URL);
    assert_eq!(request.deadline, Duration::from_millis(2500));
    assert_eq!(
        request.header_value("authorization"),
        Some("Bearer fixture-environment-key")
    );
    let payload: Value = serde_json::from_slice(request.body().unwrap()).unwrap();
    let questions: serde_json::Map<_, _> = (0..f.example.candidates.len())
        .map(|index| (format!("c{index}"), json!({
            "type": "noul",
            "instructions": format!("Is `candidates[{index}]` relevant to `query` for a `task_kind` task?"),
            "criteria": {
                "true": "The candidate directly helps answer or carry out the query.",
                "false": "The candidate is unrelated to the query, or only loosely related.",
            },
        })))
        .collect();
    assert_eq!(
        payload,
        json!({
            "model": "jev-latest",
            "state": {
                "task_kind": "impact",
                "query": "Which of these weakly bound rows should be read first when a change is reviewed?",
                "candidates": f.example.candidates,
            },
            "questions": questions,
        })
    );
}

#[test]
fn blocks_offline_empty_unconfigured_stale_revoked_and_custom_before_a_key() {
    let f = Fixture::new(false);
    f.check(automatic(), forbidden_key, Err("not-enabled"));
    f.check(explicit(), forbidden_key, Err("not-configured"));
    f.config(ENABLED);
    f.check(
        Options {
            offline: true,
            ..explicit()
        },
        forbidden_key,
        Err("offline"),
    );
    f.check_rows(
        explicit(),
        &f.rows[..2],
        forbidden_key,
        Err("no-candidates"),
    );
    f.check(explicit(), forbidden_key, Err("no-consent"));
    f.approve(JevApprovalScope::Difficulty);
    f.check(explicit(), forbidden_key, Err("no-consent"));
    f.approve(JevApprovalScope::Impact);
    f.config(&format!("{ENABLED}[rerank.typesafe]\nmodel='changed'\n"));
    f.check(explicit(), forbidden_key, Err("consent-stale"));
    f.config(ENABLED);
    f.check(explicit(), || Ok(None), Err("no key"));
    for (key, status) in [
        (JevDeviceKey::Locked, "key-locked"),
        (JevDeviceKey::Denied, "key-denied"),
        (JevDeviceKey::Unsupported, "key-store-unavailable"),
    ] {
        f.check(explicit(), || Err(SlotError::Device(key)), Err(status));
    }
    f.config(&format!("{ENABLED}[rerank.typesafe]\nurl='https://fixture.invalid/v1/systemone'\nkey_name='FIXTURE_KEY'\n"));
    f.check(explicit(), forbidden_key, Err("destination"));
    f.config(ENABLED);
    f.consent(JevInput::Disable);
    f.check(explicit(), forbidden_key, Err("consent-revoked"));
    assert!(f.transport.requests().is_empty());
}

#[test]
fn auto_requires_device_policy_and_uses_the_device_key() {
    let f = Fixture::new(true);
    f.config(AUTO);
    f.approve(JevApprovalScope::Impact);
    f.check(automatic(), forbidden_key, Err("not-enabled"));
    f.auto();
    f.check(
        Options {
            offline: true,
            ..automatic()
        },
        forbidden_key,
        Err("not-enabled"),
    );
    f.check(
        Options {
            strong_only: true,
            ..automatic()
        },
        forbidden_key,
        Err("not-enabled"),
    );
    f.config("[impact]\nrerank=false\n");
    f.check(automatic(), forbidden_key, Err("not-enabled"));
    f.config("[rerank]\nenabled=false\n");
    f.check(automatic(), forbidden_key, Err("not-enabled"));
    f.config(AUTO);
    f.check(automatic(), || Ok(None), Err("no key"));
    assert!(f.transport.requests().is_empty());
    f.answer(
        &f.example
            .scores
            .iter()
            .map(|score| json!(score))
            .collect::<Vec<_>>(),
    );
    f.check(automatic(), || Ok(Token::new("fixture-device-key")), Ok(()));
    let requests = f.transport.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].header_value("authorization"),
        Some("Bearer fixture-device-key")
    );
}

#[test]
fn invalid_scores_and_failures_preserve_order_and_the_breaker_blocks_repeat_calls() {
    let f = Fixture::new(true);
    f.config(&format!("{ENABLED}circuit_failures=1\n"));
    f.approve(JevApprovalScope::Impact);
    for invalid in [
        json!(1.01),
        json!(-0.1),
        json!(true),
        json!("0.8"),
        Value::Null,
    ] {
        f.answer(&[json!(0.1), json!(0.9), json!(0.2), invalid]);
        f.check(explicit(), forbidden_key, Err("error:bad-response"));
    }
    f.answer(&[json!(0.1), json!(0.9), json!(0.2)]);
    f.check(explicit(), forbidden_key, Err("error:bad-response"));
    f.transport
        .answer(wire::URL, Response::new(401, b"fixture response".to_vec()));
    f.check(explicit(), forbidden_key, Err("error:unauthorized"));
    f.transport.fail(
        wire::URL,
        NetError::Offline {
            host: "api.typesafe.ai",
            reason: Offline::Timeout,
            detail: "fixture timeout detail".into(),
        },
    );
    f.check(explicit(), forbidden_key, Err("error:timeout"));
    f.check(explicit(), forbidden_key, Err("circuit-open"));
    assert_eq!(f.transport.requests().len(), 8);
}
