use super::jev_device_keys::{KEY_NAME, SlotError, read_probe_key};
use crate::Error;
use crate::app::Ctx;
use crate::dto::{JevDestination, JevDestinationKind, JevDeviceKey, JevKeySource, JevResult};
use crate::net::{Client, NetError, Offline, Response, Token, jev_probe as wire};
use crate::paths::Env;
use regex::Regex;
use serde_json::{Value, json, value::RawValue};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::sync::LazyLock;
use subtle::ConstantTimeEq;

/// The preview used by Settings. It needs no environment, key store, or transport.
pub fn prepare_test() -> JevResult {
    let payload = payload();
    JevResult {
        destination: Some(JevDestination {
            kind: JevDestinationKind::Official,
            url: wire::URL.into(),
            model: payload["model"]
                .as_str()
                .expect("the fixed probe model")
                .into(),
        }),
        token: Some(confirmation_token(payload)),
        requests: Some(1),
        timeout_seconds: Some(wire::DEADLINE.as_secs_f64()),
        ..JevResult::new(true, "ready")
    }
}

/// Sends the confirmed probe. A supplied key environment takes precedence over the device.
/// Settings passes no key environment because its confirmation is for the saved device key.
pub fn run_test(
    ctx: &Ctx<'_>,
    ack: &str,
    key_environment: Option<&Env>,
) -> Result<JevResult, Error> {
    run_test_with(
        ctx,
        ack,
        || key_environment.and_then(|env| env.non_empty(KEY_NAME)),
        || read_probe_key(ctx.env, ctx.cancel),
    )
}

fn payload() -> Value {
    serde_json::from_str(wire::PAYLOAD).expect("the fixed probe is JSON")
}

fn confirmation_token(payload: Value) -> String {
    let mut binding = json!([wire::URL, KEY_NAME, payload]);
    binding.sort_all_objects();
    let digest: String = Sha256::digest(binding.to_string())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("v1:probe:{digest}")
}

fn run_test_with<'a>(
    ctx: &Ctx<'_>,
    ack: &str,
    environment_key: impl FnOnce() -> Option<&'a OsStr>,
    device_key: impl FnOnce() -> Result<Option<Token>, SlotError>,
) -> Result<JevResult, Error> {
    ctx.cancel.check()?;
    if !bool::from(
        ack.as_bytes()
            .ct_eq(confirmation_token(payload()).as_bytes()),
    ) {
        return Ok(JevResult::new(false, "ack-required"));
    }
    ctx.cancel.check()?;
    let (source, key) = if let Some(value) = environment_key().filter(|value| !value.is_empty()) {
        (
            JevKeySource::Environment,
            value.to_str().and_then(Token::new),
        )
    } else {
        let found = device_key();
        ctx.cancel.check()?;
        match found {
            Ok(key) => (JevKeySource::Device, key),
            Err(SlotError::Device(JevDeviceKey::Missing)) => {
                return Ok(JevResult::new(false, "no-key"));
            }
            Err(SlotError::Device(JevDeviceKey::Locked)) => {
                return Ok(JevResult::new(false, "key-locked"));
            }
            Err(SlotError::Device(JevDeviceKey::Denied)) => {
                return Ok(JevResult::new(false, "key-denied"));
            }
            #[cfg(any(target_os = "macos", test))]
            Err(SlotError::Cancelled) => return Err(crate::tasks::Cancelled.into()),
            Err(_) => return Ok(JevResult::new(false, "key-store-unavailable")),
        }
    };
    ctx.cancel.check()?;
    let status = match key {
        Some(key) => {
            let request = wire::request(&key);
            drop(key);
            let transport = ctx.session.transport();
            ctx.cancel.check()?;
            let answer = Client::new(transport.as_ref()).send(&request);
            ctx.cancel.check()?;
            result_status(answer)
        }
        None => "invalid-header".into(),
    };
    ctx.cancel.check()?;
    Ok(JevResult {
        source: Some(source),
        ..JevResult::new(status == "ok", status)
    })
}

fn result_status(answer: Result<Response, NetError>) -> String {
    match response_body(answer) {
        Ok(body) if valid_response(&body) => "ok".into(),
        Ok(_) => "bad-response".into(),
        Err(status) => status,
    }
}

pub(crate) fn skill_scores(
    reply: Result<Response, NetError>,
    count: usize,
) -> Result<Vec<f64>, String> {
    let body = response_body(reply)?;
    let parse = || {
        let answers = answer_fields(&body)?;
        (0..count)
            .map(|index| noul_probability(answers.get(&format!("c{index}"))?, false))
            .collect::<Option<Vec<_>>>()
    };
    parse().ok_or_else(|| "bad-response".into())
}

pub(super) fn response_body(answer: Result<Response, NetError>) -> Result<Vec<u8>, String> {
    let status = match answer {
        Ok(response) if (200..300).contains(&response.status) => return Ok(response.body),
        Ok(response) => return Err(http_status(response.status)),
        Err(NetError::Status { status, .. }) => return Err(http_status(status)),
        Err(NetError::RateLimited { .. }) => "rate-limited",
        Err(NetError::Offline {
            reason: Offline::Timeout,
            ..
        }) => "timeout",
        Err(NetError::Offline { .. }) => "network",
        Err(NetError::Tls { .. }) => "tls-handshake",
        Err(NetError::TlsCertificate { .. }) => "tls-certificate",
        Err(NetError::TlsTrust { .. }) => "tls-trust",
        Err(NetError::TooLarge { .. } | NetError::BadResponse { .. }) => "bad-response",
        Err(NetError::Refused { .. }) => "bad-request",
    };
    Err(status.into())
}

fn http_status(status: u16) -> String {
    match status {
        401 => "unauthorized".into(),
        429 => "rate-limited".into(),
        529 => "overloaded".into(),
        _ => format!("http-{status}"),
    }
}

fn valid_response(body: &[u8]) -> bool {
    answer_fields(body).is_some_and(|answers| {
        answers.len() == 1
            && answers
                .get("check")
                .is_some_and(|answer| noul_probability(answer, false).is_some())
    })
}

type Fields<'a> = HashMap<String, &'a RawValue>;

pub(super) fn answer_fields(body: &[u8]) -> Option<Fields<'_>> {
    let raw: &RawValue = serde_json::from_slice(body).ok()?;
    strict_members(raw).then_some(())?;
    let root: Fields<'_> = serde_json::from_str(raw.get()).ok()?;
    serde_json::from_str(root.get("answers")?.get()).ok()
}

pub(super) fn noul_probability(answer: &RawValue, exact_fields: bool) -> Option<f64> {
    let fields: Fields<'_> = serde_json::from_str(answer.get()).ok()?;
    let kind: String = serde_json::from_str(fields.get("type")?.get()).ok()?;
    if kind != "noul" || (exact_fields && fields.len() != 2) {
        return None;
    }
    let value = fields.get("noul")?.get().parse().ok()?;
    (0.0..=1.0).contains(&value).then_some(value)
}

fn strict_members(raw: &RawValue) -> bool {
    // The raw parse has checked the grammar. This pass checks every object and integer without
    // converting metadata numbers or letting a duplicate key be silently overwritten.
    static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#""(?:[^"\\]|\\.)*"|[{}:]|-?[0-9][0-9.eE+-]*"#)
            .expect("probe JSON token pattern")
    });
    const PYTHON_INTEGER_DIGITS: usize = 4300;
    let mut objects = Vec::<HashSet<String>>::new();
    let mut tokens = TOKENS.find_iter(raw.get()).peekable();
    while let Some(token) = tokens.next() {
        let text = token.as_str();
        match text.as_bytes()[0] {
            b'{' => objects.push(HashSet::new()),
            b'}' => {
                objects.pop();
            }
            b'"' if tokens.peek().is_some_and(|next| next.as_str() == ":") => {
                let Ok(key) = serde_json::from_str(text) else {
                    return false;
                };
                if !objects
                    .last_mut()
                    .expect("JSON key inside an object")
                    .insert(key)
                {
                    return false;
                }
            }
            b'-' | b'0'..=b'9'
                if text.trim_start_matches('-').len() > PYTHON_INTEGER_DIGITS
                    && !text.contains(['.', 'e', 'E']) =>
            {
                return false;
            }
            _ => {}
        }
    }
    true
}

#[cfg(test)]
mod tests;
