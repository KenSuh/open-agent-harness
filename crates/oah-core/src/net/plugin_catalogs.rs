use super::{Request, Row};
use std::time::Duration;

const GEMINI_URL: &str = "https://geminicli.com/extensions.json";
const ANTIGRAVITY_URL: &str = "https://antigravity.google/docs/marketplace";
pub(super) const LIMIT: u64 = 3 * 1024 * 1024;
pub(super) const DEADLINE: Duration = Duration::from_secs(10);
pub(super) const GEMINI: Row = Row {
    number: 8,
    host: "geminicli.com",
    token: false,
};
pub(super) const ANTIGRAVITY: Row = Row {
    number: 9,
    host: "antigravity.google",
    token: false,
};

pub(super) fn public_url(row: Row) -> Option<&'static str> {
    match row {
        GEMINI => Some(GEMINI_URL),
        ANTIGRAVITY => Some(ANTIGRAVITY_URL),
        _ => None,
    }
}

pub(crate) fn gemini() -> Request {
    Request::get(GEMINI, GEMINI_URL, LIMIT, DEADLINE).header("accept", "application/json")
}

pub(crate) fn antigravity() -> Request {
    Request::get(ANTIGRAVITY, ANTIGRAVITY_URL, LIMIT, DEADLINE).header("accept", "text/html")
}
