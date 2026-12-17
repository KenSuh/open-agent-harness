use super::{Request, Row, Token, jev_difficulty};
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
use crate::impact_order::ScoringCandidate;
use crate::skills::selection::SelectedSkill;
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::time::Duration;

pub(crate) const URL: &str = "https://api.typesafe.ai/v1/systemone";
pub(crate) const DEADLINE: Duration = Duration::from_secs(10);
pub(super) const LIMIT: u64 = 4 * 1024 * 1024;
pub(crate) const PAYLOAD: &str = concat!(
    r#"{"model": "jev-latest", "state": "oah connection check. This text is fixed and carries no project data.", "#,
    r#""questions": {"check": {"type": "noul", "instructions": "Is `state` a connection check?"}}}"#,
);

pub(super) const ROW: Row = Row {
    number: 10,
    host: "api.typesafe.ai",
    token: true,
};

const HEADERS: [(&str, &str); 5] = [
    ("content-type", "application/json"),
    ("accept", "application/json"),
    (
        "user-agent",
        concat!("open-agent-harness/", env!("CARGO_PKG_VERSION")),
    ),
    ("accept-encoding", "identity"),
    ("connection", "close"),
];

pub(crate) fn request(token: &Token) -> Request {
    official_post(token, ROW, PostBody(Body::Probe), DEADLINE)
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct PostBody(Body);

#[derive(Clone, PartialEq, Eq)]
enum Body {
    Probe,
    Wiki(Vec<u8>),
    Difficulty(jev_difficulty::DifficultyBody),
    DesignStage(Vec<u8>),
    Skills(Vec<u8>),
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    Impact(Vec<u8>),
}

impl PostBody {
    pub(super) fn bytes(&self) -> &[u8] {
        match &self.0 {
            Body::Probe => PAYLOAD.as_bytes(),
            Body::Wiki(bytes) | Body::Skills(bytes) | Body::DesignStage(bytes) => bytes,
            #[cfg(any(target_os = "macos", target_os = "linux", windows))]
            Body::Impact(bytes) => bytes,
            Body::Difficulty(body) => body.bytes(),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct WikiJevDocument<'a> {
    pub(crate) excerpt: &'a str,
    pub(crate) topic: &'a str,
}

pub(crate) struct WikiJevBatch<'a>(&'a [WikiJevDocument<'a>]);

impl<'a> WikiJevBatch<'a> {
    pub(crate) fn new(documents: &'a [WikiJevDocument<'a>]) -> Option<Self> {
        ((1..=12).contains(&documents.len())
            && documents
                .iter()
                .all(|doc| doc.excerpt.chars().count() <= 800 && doc.topic.chars().count() <= 120))
        .then_some(Self(documents))
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }
}

pub(crate) fn wiki_request(token: &Token, model: &str, batch: &WikiJevBatch<'_>) -> Request {
    let questions: BTreeMap<_, _> = (0..batch.len())
        .map(|index| {
            (
                format!("d{index}"),
                json!({
                    "type": "noul",
                    "instructions": format!(
                        "Does `documents[{index}].excerpt` provide clear evidence that \
                         `documents[{index}].topic` is a topic of the document?"
                    ),
                }),
            )
        })
        .collect();
    let payload = json!({"model": model, "state": {"documents": batch.0}, "questions": questions});
    official_post(
        token,
        ROW,
        PostBody(Body::Wiki(payload.to_string().into_bytes())),
        DEADLINE,
    )
}

pub(super) fn difficulty_request(
    token: &Token,
    body: jev_difficulty::DifficultyBody,
    deadline: Duration,
) -> Request {
    official_post(
        token,
        jev_difficulty::ROW,
        PostBody(Body::Difficulty(body)),
        deadline,
    )
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub(crate) fn impact_request(
    token: &Token,
    model: &str,
    candidates: &[ScoringCandidate],
    deadline: Duration,
) -> Request {
    let payload = rerank_payload(
        model,
        "impact",
        "Which of these weakly bound rows should be read first when a change is reviewed?",
        candidates,
    );
    official_post(token, ROW, PostBody(Body::Impact(payload)), deadline)
}

pub(crate) fn skills_request(
    token: &Token,
    model: &str,
    query: &str,
    skills: &[SelectedSkill],
    deadline: Duration,
) -> Request {
    let candidates: Vec<_> = skills
        .iter()
        .map(|skill| {
            let description: String = skill.reasons.join("; ").chars().take(200).collect();
            json!({"name": skill.id, "description": description})
        })
        .collect();
    let payload = rerank_payload(model, "skills", query, &candidates);
    official_post(token, ROW, PostBody(Body::Skills(payload)), deadline)
}

fn rerank_payload(model: &str, kind: &str, query: &str, candidates: &[impl Serialize]) -> Vec<u8> {
    let questions: BTreeMap<_, _> = (0..candidates.len())
        .map(|index| {
            (
                format!("c{index}"),
                json!({
                    "type": "noul",
                    "instructions": format!("Is `candidates[{index}]` relevant to `query` for a `task_kind` task?"),
                    "criteria": {
                        "true": "The candidate directly helps answer or carry out the query.",
                        "false": "The candidate is unrelated to the query, or only loosely related.",
                    },
                }),
            )
        })
        .collect();
    let payload = json!({
        "model": model,
        "state": {
            "task_kind": kind,
            "query": query,
            "candidates": candidates,
        },
        "questions": questions,
    });
    payload.to_string().into_bytes()
}

pub(crate) fn design_stage_request(
    token: &Token,
    payload: &serde_json::Value,
    deadline: Duration,
) -> Request {
    official_post(
        token,
        ROW,
        PostBody(Body::DesignStage(payload.to_string().into_bytes())),
        deadline,
    )
}

fn official_post(token: &Token, row: Row, body: PostBody, deadline: Duration) -> Request {
    Request {
        row,
        url: URL.into(),
        headers: HEADERS
            .iter()
            .map(|&(name, value)| (name.into(), value.into()))
            .collect(),
        limit: LIMIT,
        deadline,
        body: Some(body),
    }
    .bearer(token)
}

pub(super) fn is_jev_row(row: Row) -> bool {
    matches!(row, ROW | jev_difficulty::ROW)
}

pub(super) fn is_jev_request(request: &Request) -> bool {
    let valid_body = match (request.row, request.body.as_ref().map(|body| &body.0)) {
        (ROW, Some(Body::Probe | Body::Wiki(_))) => request.deadline == DEADLINE,
        (ROW, Some(Body::Skills(_) | Body::DesignStage(_))) => {
            !request.deadline.is_zero() && request.deadline <= DEADLINE
        }
        #[cfg(any(target_os = "macos", target_os = "linux", windows))]
        (ROW, Some(Body::Impact(_))) => !request.deadline.is_zero() && request.deadline <= DEADLINE,
        (jev_difficulty::ROW, Some(Body::Difficulty(_))) => {
            !request.deadline.is_zero() && request.deadline <= DEADLINE
        }
        _ => false,
    };
    valid_body
        && request.url == URL
        && request.limit == LIMIT
        && request.headers.len() == HEADERS.len() + 1
        && HEADERS
            .iter()
            .all(|&(name, value)| request.header_value(name) == Some(value))
        && request
            .header_value("authorization")
            .and_then(|value| value.strip_prefix("Bearer "))
            .is_some_and(|value| {
                !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_graphic())
            })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::{Client, NetError, RecordingTransport};

    #[test]
    fn jev_posts_require_the_official_destination_and_headers() {
        let fixed = request(&Token::new("fixture-key").unwrap());
        let mut wrong_host = fixed.clone();
        wrong_host.url = "https://elsewhere.invalid/v1/systemone".into();
        let mut wrong_path = fixed.clone();
        wrong_path.url = format!("{URL}?extra=1");
        let mut wrong_limit = fixed.clone();
        wrong_limit.limit += 1;
        let mut wrong_time = fixed.clone();
        wrong_time.deadline += Duration::from_secs(1);
        let mut wrong_row = fixed.clone();
        wrong_row.row = super::super::GITHUB_API;
        wrong_row.url = "https://api.github.com/repos/example/wiki".into();
        let transport = RecordingTransport::new();
        let client = Client::new(&transport);
        for request in [
            Request::get(ROW, URL, LIMIT, DEADLINE),
            wrong_host,
            wrong_path,
            wrong_limit,
            wrong_time,
            wrong_row,
            fixed.header("cookie", "fixture-other-key"),
        ] {
            assert!(matches!(
                client.send(&request),
                Err(NetError::Refused { .. })
            ));
        }
        assert!(transport.requests().is_empty());
    }
}
