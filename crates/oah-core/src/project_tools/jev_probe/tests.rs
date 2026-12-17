use super::*;
use crate::app::{Session, device_jev_action};
use crate::dto::JevInput;
use crate::net::{RecordingTransport, Request, Transport};
use crate::tasks::{CancelToken, NoProgress};
use serde::Deserialize;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::Arc;

const DEVICE_KEY: &str = "fixture-device-key";
const GOOD_BODY: &str = r#"{"answers":{"check":{"type":"noul","noul":0.9}}}"#;

#[derive(Deserialize)]
struct Fixture {
    raw_preview: Value,
    preview: Value,
    wire: Value,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    result: Value,
    requests: usize,
    key_reads: usize,
    env_reads: usize,
    environment: Option<String>,
    device: Option<String>,
    #[serde(default)]
    desktop: bool,
    ack: Option<String>,
    http: Option<u16>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    fault: Option<String>,
    body: Option<String>,
    size: Option<usize>,
}

fn fixture() -> Fixture {
    serde_json::from_str(include_str!("v1_7_14_probe_oracle.json")).unwrap()
}

fn env() -> Env {
    Env::new(std::env::temp_dir().join("absent-jev-probe-project")).unwrap()
}

fn script(transport: &RecordingTransport, url: &str, case: &Case) {
    let host = "api.typesafe.ai";
    let detail = "private fixture-device-key diagnostic";
    let body = match case.fault.as_deref() {
        Some("timeout") => {
            transport.fail(
                url,
                NetError::Offline {
                    host,
                    reason: Offline::Timeout,
                    detail: detail.into(),
                },
            );
            return;
        }
        Some("network") => {
            transport.fail(
                url,
                NetError::Offline {
                    host,
                    reason: Offline::Network,
                    detail: detail.into(),
                },
            );
            return;
        }
        Some("certificate") => {
            transport.fail(url, NetError::TlsCertificate { host });
            return;
        }
        Some("handshake") => {
            transport.fail(
                url,
                NetError::Tls {
                    host,
                    detail: detail.into(),
                },
            );
            return;
        }
        Some("invalid-utf8") => vec![0xff],
        Some(fault) => panic!("unrecognized fixture fault {fault}"),
        None => {
            let mut body = case
                .body
                .as_deref()
                .unwrap_or(GOOD_BODY)
                .as_bytes()
                .to_vec();
            if let Some(size) = case.size {
                body.resize(size, b' ');
            }
            body
        }
    };
    let mut response = Response::new(case.http.unwrap_or(200), body);
    for (name, value) in &case.headers {
        response = response.with_header(name, value);
    }
    transport.answer(url, response);
}

fn device_key(case: &Case) -> Result<Option<Token>, SlotError> {
    let state = match case.device.as_deref().unwrap_or("present") {
        "present" => return Ok(Token::new(DEVICE_KEY)),
        "missing" => JevDeviceKey::Missing,
        "locked" => JevDeviceKey::Locked,
        "denied" => JevDeviceKey::Denied,
        "unsupported" => JevDeviceKey::Unsupported,
        "error" => JevDeviceKey::Error,
        state => panic!("unrecognized fixture device state {state}"),
    };
    Err(SlotError::Device(state))
}

fn assert_wire(request: &Request, wire: &Value, key: &str, case: &str) {
    assert!(
        request.header_value("authorization") == Some(format!("Bearer {key}").as_str()),
        "{case}"
    );
    let headers: serde_json::Map<String, Value> = request
        .headers
        .iter()
        .filter(|(name, _)| name != "authorization")
        .map(|(name, value)| (name.clone(), json!(value)))
        .collect();
    let body = std::str::from_utf8(request.body().expect("a POST body")).unwrap();
    let mut recorded = json!({
        "url": request.url,
        "method": "POST",
        "headers": headers,
        "body": body,
        "timeout": request.deadline.as_secs_f64(),
        "limit": request.limit,
    });
    assert!(!recorded.to_string().contains(key), "{case}");
    assert!(!format!("{request:?}").contains(key), "{case}");
    assert_eq!(
        wire["headers"]["user-agent"], "open-agent-harness/1.7.14",
        "{case}: pinned user-agent"
    );
    assert_eq!(
        recorded["headers"]["user-agent"],
        concat!("open-agent-harness/", env!("CARGO_PKG_VERSION")),
        "{case}: candidate user-agent"
    );
    recorded["headers"]["user-agent"] = wire["headers"]["user-agent"].clone();
    assert_eq!(&recorded, wire, "{case}");
}

#[test]
fn probe_matches_the_pinned_release_over_recording_transport() {
    let fixture = fixture();
    assert_eq!(payload(), fixture.raw_preview["request"]);
    assert_eq!(KEY_NAME, fixture.raw_preview["key_name"]);
    assert_eq!(wire::URL, fixture.raw_preview["url"]);
    let token = fixture.raw_preview["token"].as_str().unwrap();
    let url = fixture.wire["url"].as_str().unwrap();
    for case in fixture.cases {
        let transport = Arc::new(RecordingTransport::new());
        script(&transport, url, &case);
        let mut env = env();
        if let Some(key) = &case.environment {
            env.set(KEY_NAME, key);
        }
        let session = Session::with_transport(env, transport.clone());
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &NoProgress);
        let env_reads = Cell::new(0);
        let key_reads = Cell::new(0);
        let upper = token.to_uppercase();
        let ack = match case.ack.as_deref() {
            None => token,
            Some("upper") => &upper,
            Some(value) => value,
        };
        let result = run_test_with(
            &ctx,
            ack,
            || {
                if case.desktop {
                    return None;
                }
                env_reads.set(env_reads.get() + 1);
                ctx.env.non_empty(KEY_NAME)
            },
            || {
                key_reads.set(key_reads.get() + 1);
                device_key(&case)
            },
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            case.result,
            "{}",
            case.name
        );
        assert_eq!(env_reads.get(), case.env_reads, "{}", case.name);
        assert_eq!(key_reads.get(), case.key_reads, "{}", case.name);
        let recorded = transport.requests();
        assert_eq!(recorded.len(), case.requests, "{}", case.name);
        for request in &recorded {
            let key = if case.result["source"] == "environment" {
                case.environment.as_deref().unwrap()
            } else {
                DEVICE_KEY
            };
            assert_wire(request, &fixture.wire, key, &case.name);
        }
    }
}

#[test]
fn settings_previews_and_refuses_without_a_project_or_runner() {
    let fixture = fixture();
    let transport = Arc::new(RecordingTransport::new());
    let session = Session::with_transport(
        env().with(KEY_NAME, "fixture-environment-key"),
        transport.clone(),
    );
    assert!(session.project().is_none());
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let preview = device_jev_action(&ctx, &JevInput::PrepareTest).unwrap();
    let mut expected = fixture.preview;
    expected["action"] = json!("prepare-test");
    assert_eq!(serde_json::to_value(preview).unwrap(), expected);
    for token in ["", "wrong"] {
        let reply = device_jev_action(
            &ctx,
            &JevInput::Test {
                token: token.into(),
            },
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(reply).unwrap(),
            json!({
                "action": "test", "ok": false, "status": "ack-required",
            })
        );
    }
    let error = device_jev_action(
        &ctx,
        &JevInput::Test {
            token: "invalid token".into(),
        },
    )
    .err()
    .unwrap();
    assert_eq!(error.to_dto(ctx.env).code, "OAH_PROJECT_TOOLS_REQUEST");
    cancel.cancel();
    assert!(
        device_jev_action(&ctx, &JevInput::PrepareTest)
            .err()
            .unwrap()
            .is_cancelled()
    );
    assert!(transport.requests().is_empty());
}

#[test]
fn cancelling_before_or_during_key_lookup_prevents_the_request() {
    let transport = Arc::new(RecordingTransport::new());
    let session = Session::with_transport(env(), transport.clone());
    let token = prepare_test().token.unwrap();
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let result = run_test_with(
        &ctx,
        &token,
        || None,
        || {
            cancel.cancel();
            Ok(Token::new(DEVICE_KEY))
        },
    );
    assert!(result.err().unwrap().is_cancelled());
    let result = run_test_with(
        &ctx,
        &token,
        || panic!("no environment read"),
        || panic!("no key read"),
    );
    assert!(result.err().unwrap().is_cancelled());
    assert!(transport.requests().is_empty());
}

#[test]
fn cancellation_during_the_bounded_request_discards_its_reply() {
    struct CancellingTransport {
        cancel: CancelToken,
        recorded: RecordingTransport,
    }

    impl Transport for CancellingTransport {
        fn send(&self, request: &Request) -> Result<Response, NetError> {
            self.cancel.cancel();
            self.recorded.send(request)
        }
    }

    let cancel = CancelToken::new();
    let transport = Arc::new(CancellingTransport {
        cancel: cancel.clone(),
        recorded: RecordingTransport::new(),
    });
    transport
        .recorded
        .answer(wire::URL, Response::new(200, GOOD_BODY));
    let session = Session::with_transport(env(), transport.clone());
    let ctx = session.ctx(&cancel, &NoProgress);
    let result = run_test(
        &ctx,
        &prepare_test().token.unwrap(),
        Some(&env().with(KEY_NAME, "fixture-environment-key")),
    );
    assert!(result.err().unwrap().is_cancelled());
    assert_eq!(transport.recorded.requests().len(), 1);
}
