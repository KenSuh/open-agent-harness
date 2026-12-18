use super::{Request, Row, Token};
use std::time::Duration;

pub(crate) const KEY_NAME: &str = "ARTIFICIAL_ANALYSIS_API_KEY";
pub(crate) const EPOCH_URL: &str = "https://epoch.ai/data/benchmarks.csv";
pub(crate) const AA_URL: &str = "https://artificialanalysis.ai/api/v2/data/llms/models";
pub(crate) const DEADLINE: Duration = Duration::from_secs(10);
pub(crate) const EPOCH: Row = Row {
    number: 13,
    host: "epoch.ai",
    token: false,
};
pub(crate) const AA: Row = Row {
    number: 12,
    host: "artificialanalysis.ai",
    token: true,
};

pub(super) fn policy(row: Row) -> Option<(&'static str, u64)> {
    match row {
        EPOCH => Some((EPOCH_URL, 32 * 1024 * 1024)),
        AA => Some((AA_URL, 8 * 1024 * 1024)),
        _ => None,
    }
}

pub(super) fn allows(request: &Request) -> bool {
    let Some((url, limit)) = policy(request.row) else {
        return false;
    };
    let keyed = request.row == AA;
    let key_ok = request
        .header_value("x-api-key")
        .is_some_and(|key| !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_graphic()));
    request.body().is_none()
        && request.url == url
        && request.limit <= limit
        && request.deadline <= DEADLINE
        && request.headers.len() == 2 + usize::from(keyed)
        && request.header_value("user-agent") == Some(super::user_agent().as_str())
        && request.header_value("accept-encoding") == Some("identity")
        && key_ok == keyed
}

pub(crate) fn request(key: Option<&Token>) -> Request {
    let row = if key.is_some() { AA } else { EPOCH };
    let (url, limit) = policy(row).expect("benchmark row");
    let request = Request::get(row, url, limit, DEADLINE);
    match key {
        Some(key) => request.header("x-api-key", key.0.as_str()),
        None => request,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::{Client, GITHUB_API, NetError, ROWS, RecordingTransport, Response, jev_probe};

    #[test]
    fn network_row_numbers_are_unique_and_stable() {
        // Row 11 (Jev difficulty) retired under OAH v1.9.1 Pure Rust local router policy.
        assert_eq!(
            ROWS.map(|row| row.number),
            [2, 3, 6, 7, 8, 9, 10, 12, 13, 14]
        );
    }

    #[test]
    fn jev_and_benchmark_requests_cannot_cross_policies() {
        let token = Token::new("synthetic-key").unwrap();
        let epoch = request(None);
        let aa = request(Some(&token));
        let probe = jev_probe::request(&token);
        let mut wrong_body = probe.clone();
        wrong_body.row = EPOCH;
        wrong_body.url = EPOCH_URL.into();
        wrong_body.headers.clone_from(&epoch.headers);
        wrong_body.limit = epoch.limit;
        let mut wrong_deadline = aa.clone();
        wrong_deadline.deadline += Duration::from_secs(1);
        let mut wrong_limit = epoch.clone();
        wrong_limit.limit += 1;
        let mut wrong_url = aa.clone();
        wrong_url.url.push_str("?fixture");
        let transport = RecordingTransport::new();
        let client = Client::new(&transport);

        for request in [
            wrong_body,
            wrong_deadline,
            wrong_limit,
            wrong_url,
            Request::get(jev_probe::ROW, jev_probe::URL, epoch.limit, DEADLINE),
            Request::get(AA, AA_URL, aa.limit, DEADLINE).bearer(&token),
            Request::get(GITHUB_API, "https://api.github.com/", 1, DEADLINE)
                .header("x-api-key", "synthetic-key"),
            probe.clone().header("x-api-key", "synthetic-key"),
        ] {
            assert!(matches!(
                client.send(&request),
                Err(NetError::Refused { .. })
            ));
        }
        assert!(transport.requests().is_empty());
        assert!(!format!("{aa:?}").contains("synthetic-key"));

        transport.answer(
            EPOCH_URL,
            Response::new(302, "ignored").with_header("location", AA_URL),
        );
        transport.answer(
            AA_URL,
            Response::new(429, "ignored").with_header("retry-after", "1"),
        );
        transport.answer(
            jev_probe::URL,
            Response::new(403, "ignored").with_header("retry-after", "1"),
        );
        for (request, status) in [(&epoch, 302), (&aa, 429), (&probe, 403)] {
            let response = client.send(request).unwrap();
            assert_eq!(response.status, status);
            assert!(response.body.is_empty());
        }
        assert_eq!(transport.requests(), vec![epoch, aa, probe]);
    }
}
