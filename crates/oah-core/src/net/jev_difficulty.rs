use super::{Client, NetError, Offline, Row, Token, jev_probe};
use crate::worker_tier::{Axes, Tier};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;

pub(super) const ROW: Row = Row {
    number: 11,
    host: jev_probe::ROW.host,
    token: true,
};

pub(crate) const WORK_LIMIT: usize = 16_000;
const BODY_LIMIT: usize = 100_000;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct DifficultyBody(Vec<u8>);

impl DifficultyBody {
    pub(super) fn bytes(&self) -> &[u8] {
        &self.0
    }
}

pub(crate) struct Advice {
    pub tier: Tier,
    pub confidence: Option<f64>,
}

pub(crate) fn advise(
    client: Client<'_>,
    key: &Token,
    model: &str,
    axes: Axes<'_>,
    work: &str,
    deadline: Duration,
) -> Result<Advice, String> {
    if work.is_empty() || work.chars().count() > WORK_LIMIT {
        return Err("bad-request".into());
    }
    let payload = json!({
        "model": model,
        "state": { "work": work, "axes": axes },
        "questions": { "tier": {
            "type": "choice",
            "instructions": concat!(
                "Which effort tier does the task described in `work` need, given its difficulty `axes`? ",
                "`work` holds the task's intent or request and the file paths it may change."
            ),
            "criteria": {
                "low": "Routine and well specified: a small, low-risk change that a quick pass can finish.",
                "medium": "Ordinary work that needs care across a few files or some design judgement.",
                "high": "Hard work: several interacting parts, subtle correctness, or real risk if wrong.",
                "max": "The hardest work: critical risk, deep reasoning, or a change that is costly to undo."
            }
        }}
    });
    let bytes = payload.to_string().into_bytes();
    if bytes.len() > BODY_LIMIT {
        return Err("bad-request".into());
    }
    let request = jev_probe::difficulty_request(key, DifficultyBody(bytes), deadline);
    let response = client.send(&request).map_err(|error| match error {
        NetError::Status { status, .. } => http_status(status),
        NetError::RateLimited { .. } => "rate-limited".into(),
        NetError::Offline {
            reason: Offline::Timeout,
            ..
        } => "timeout".into(),
        NetError::Offline { .. } => "network".into(),
        NetError::Tls { .. } => "tls-handshake".into(),
        NetError::TlsTrust { .. } => "tls-trust".into(),
        NetError::TlsCertificate { .. } => "tls-certificate".into(),
        NetError::BadResponse { .. } | NetError::TooLarge { .. } => "bad-response".into(),
        NetError::Refused { .. } => "bad-request".into(),
    })?;
    if !(200..300).contains(&response.status) {
        return Err(http_status(response.status));
    }
    parse(&response.body).ok_or_else(|| "bad-response".into())
}

fn http_status(status: u16) -> String {
    match status {
        401 => "unauthorized".into(),
        429 => "rate-limited".into(),
        529 => "overloaded".into(),
        _ => format!("http-{status}"),
    }
}

fn parse(body: &[u8]) -> Option<Advice> {
    #[derive(Deserialize)]
    struct Reply {
        answers: Answers,
    }
    #[derive(Deserialize)]
    struct Answers {
        tier: Choice,
    }
    #[derive(Deserialize)]
    struct Choice {
        #[serde(rename = "type")]
        kind: String,
        choice: Tier,
        confidence: Option<serde_json::Value>,
    }
    let reply: Reply = serde_json::from_slice(body).ok()?;
    let answer = reply.answers.tier;
    let confidence = answer.confidence.and_then(|value| value.as_f64());
    if answer.kind != "choice" || confidence.is_some_and(|value| !(0.0..=1.0).contains(&value)) {
        return None;
    }
    Some(Advice {
        tier: answer.choice,
        confidence,
    })
}
