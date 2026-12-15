use super::{Request, Row, Token};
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
    Request {
        row: ROW,
        url: URL.into(),
        headers: HEADERS
            .iter()
            .map(|&(name, value)| (name.into(), value.into()))
            .collect(),
        limit: LIMIT,
        deadline: DEADLINE,
        body: Some(PAYLOAD.as_bytes()),
    }
    .bearer(token)
}

pub(super) fn is_fixed_request(request: &Request) -> bool {
    request.row == ROW
        && request.url == URL
        && request.limit == LIMIT
        && request.deadline == DEADLINE
        && request.body == Some(PAYLOAD.as_bytes())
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
    fn jev_probe_admits_only_the_fixed_post() {
        let fixed = request(&Token::new("fixture-key").unwrap());
        let mut wrong_host = fixed.clone();
        wrong_host.url = "https://elsewhere.invalid/v1/systemone".into();
        let mut wrong_path = fixed.clone();
        wrong_path.url = format!("{URL}?extra=1");
        let mut wrong_limit = fixed.clone();
        wrong_limit.limit += 1;
        let mut wrong_time = fixed.clone();
        wrong_time.deadline += Duration::from_secs(1);
        let mut wrong_body = fixed.clone();
        wrong_body.body = Some(b"{}");
        let transport = RecordingTransport::new();
        let client = Client::new(&transport);
        for request in [
            Request::get(ROW, URL, LIMIT, DEADLINE),
            wrong_host,
            wrong_path,
            wrong_limit,
            wrong_time,
            wrong_body,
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
