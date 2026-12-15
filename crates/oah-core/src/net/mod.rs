// 제한된 HTTPS 클라이언트: §9.3 표의 행으로만 보내고, 환경 프록시·리디렉션 없이 호출마다 기한과 바이트 한도를 둔다.
//! The one bounded HTTPS client (DESIGN-C2 §9.3, CONTRACTS C18).
//!
//! Every request names the [`Row`] of the network table it belongs to. [`Client::send`] checks it before anything
//! leaves the machine: the row is one this build declares, the URL is `https://` with exactly the row's host (no
//! port, user or other host), a row without tokens carries no `Authorization`, and the call has a byte limit and a
//! deadline. A [`Transport`] then sends it: [`HttpsTransport`] over ureq and rustls with the operating system's
//! trust store and no redirects, or [`RecordingTransport`], which answers from
//! memory and records each request. Only a 2xx answer's body is read, uncompressed (`Accept-Encoding: identity`)
//! and within the limit. Other statuses are answers without bodies. The Jev probe interprets its own HTTP statuses.
//!
//! Failures are typed [`NetError`]s. Three carry the stable codes `OAH_NET_OFFLINE`, `OAH_NET_RATE_LIMITED` and
//! `OAH_NET_TOO_LARGE`; each names the v0.4.0 failure word a collector reports. A token is only ever a request
//! header: [`Request`]'s and [`Token`]'s `Debug` write it as `<redacted>`, no error message carries a header, and
//! nothing here logs.

mod https;
pub(crate) mod jev_difficulty;
pub(crate) mod jev_probe;
pub(crate) mod model_benchmarks;
pub(crate) mod plugin_catalogs;
mod recording;
pub mod trending;

pub use https::HttpsTransport;
pub use recording::RecordingTransport;

use crate::error::codes;
use crate::paths::Env;
use std::fmt;
use std::time::{Duration, UNIX_EPOCH};

/// One row of the network table (DESIGN-C2 §9.3) that this build sends requests for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    /// The row's number in this build's network table.
    pub number: u8,
    /// The one host the row reaches.
    pub host: &'static str,
    /// Whether a request of the row may carry the user's token.
    pub token: bool,
}

/// Row 2: `api.github.com`, the commit and tree reads of a review; a token only when the user set one.
pub const GITHUB_API: Row = Row {
    number: 2,
    host: "api.github.com",
    token: true,
};

/// Row 3: `raw.githubusercontent.com`, the file bodies of a skill folder at a commit; never a token.
pub const GITHUB_RAW: Row = Row {
    number: 3,
    host: "raw.githubusercontent.com",
    token: false,
};

const CLAUDE_RELEASES: Row = Row {
    number: 6,
    host: "downloads.claude.ai",
    token: false,
};

const GITHUB_TRENDING: Row = Row {
    number: 7,
    host: "github.com",
    token: false,
};

/// Every row this build sends requests for; [`Client::send`] refuses any other.
pub(crate) const NPM_REGISTRY: Row = Row {
    number: 14,
    host: "registry.npmjs.org",
    token: false,
};

pub const ROWS: [Row; 11] = [
    GITHUB_API,
    GITHUB_RAW,
    CLAUDE_RELEASES,
    GITHUB_TRENDING,
    plugin_catalogs::GEMINI,
    plugin_catalogs::ANTIGRAVITY,
    jev_probe::ROW,
    jev_difficulty::ROW,
    model_benchmarks::AA,
    model_benchmarks::EPOCH,
    NPM_REGISTRY,
];

pub(crate) fn claude_release_channel(stable: bool) -> Request {
    Request::get(
        CLAUDE_RELEASES,
        if stable {
            "https://downloads.claude.ai/claude-code-releases/stable"
        } else {
            "https://downloads.claude.ai/claude-code-releases/latest"
        },
        64,
        Duration::from_secs(10),
    )
}

/// The `User-Agent` of every request: `oah/<version>`.
pub fn user_agent() -> String {
    format!("oah/{}", crate::VERSION)
}

/// A bearer token as a header value only; its `Debug` never shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(zeroize::Zeroizing<String>);

impl Token {
    /// `value` when it is a non-empty run of visible ASCII characters; anything else is no token.
    pub fn new(value: &str) -> Option<Token> {
        (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_graphic()))
            .then(|| Token(zeroize::Zeroizing::new(value.to_string())))
    }

    /// `GITHUB_TOKEN`, else `GH_TOKEN`, read from `env` now (§5.2) without surrounding white space. It is never
    /// stored or logged.
    pub fn from_env(env: &Env) -> Option<Token> {
        ["GITHUB_TOKEN", "GH_TOKEN"].into_iter().find_map(|name| {
            env.var(name)
                .and_then(|value| value.to_str())
                .and_then(|value| Token::new(value.trim()))
        })
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(<redacted>)")
    }
}

/// One GET request or a dedicated Jev POST.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    pub row: Row,
    pub url: String,
    /// Header names in lowercase, in the order they were added.
    pub headers: Vec<(String, String)>,
    /// The most body bytes the call accepts.
    pub limit: u64,
    /// The whole call, from the connection to the last body byte.
    pub deadline: Duration,
    body: Option<jev_probe::PostBody>,
}

impl Request {
    /// A GET of `url` under `row`, with `oah/<version>` as its `User-Agent` and `Accept-Encoding: identity`.
    pub fn get(row: Row, url: impl Into<String>, limit: u64, deadline: Duration) -> Request {
        Request {
            row,
            url: url.into(),
            headers: vec![
                ("user-agent".to_string(), user_agent()),
                ("accept-encoding".to_string(), "identity".to_string()),
            ],
            limit,
            deadline,
            body: None,
        }
    }

    /// The POST body, or `None` for a GET.
    pub fn body(&self) -> Option<&[u8]> {
        self.body.as_ref().map(jev_probe::PostBody::bytes)
    }

    /// Adds a header; its name is kept in lowercase.
    pub fn header(mut self, name: &str, value: impl Into<String>) -> Request {
        self.headers.push((name.to_ascii_lowercase(), value.into()));
        self
    }

    /// Adds `Authorization: Bearer <token>`; [`Client::send`] refuses it on a row without tokens.
    pub fn bearer(self, token: &Token) -> Request {
        let value = format!("Bearer {}", token.0.as_str());
        self.header("authorization", value)
    }

    /// The value of the first header called `name`, in any case.
    pub fn header_value(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.as_str())
    }
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let headers: Vec<(&str, &str)> = self
            .headers
            .iter()
            .map(|(name, value)| {
                let shown = if name.eq_ignore_ascii_case("authorization")
                    || name.eq_ignore_ascii_case("x-api-key")
                {
                    "<redacted>"
                } else {
                    value.as_str()
                };
                (name.as_str(), shown)
            })
            .collect();
        f.debug_struct("Request")
            .field("row", &self.row.number)
            .field("method", &if self.body.is_some() { "POST" } else { "GET" })
            .field("url", &self.url)
            .field("headers", &headers)
            .field("limit", &self.limit)
            .field("deadline", &self.deadline)
            .finish()
    }
}

/// An answer with any status: header names in lowercase; the body of a 2xx answer, at most the request's limit of
/// bytes, and no body for any other status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    /// An answer without headers.
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Response {
        Response {
            status,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    /// The answer with one more header; its name is kept in lowercase.
    pub fn with_header(mut self, name: &str, value: impl Into<String>) -> Response {
        self.headers.push((name.to_ascii_lowercase(), value.into()));
        self
    }

    /// The value of the first header called `name`, in any case.
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// Why a connection gave no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offline {
    /// The host name did not resolve.
    Dns,
    /// The deadline passed.
    Timeout,
    /// The connection could not be made or broke off.
    Network,
}

/// Why a call has no usable answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetError {
    /// No answer: the name did not resolve, the connection failed or broke off, or the deadline passed.
    Offline {
        host: &'static str,
        reason: Offline,
        detail: String,
    },
    /// The host's rate limit: a 429, or a 403 with no requests left or a `Retry-After`. `reset_at` is GitHub's
    /// `X-RateLimit-Reset` (Unix seconds) and `retry_after` its `Retry-After` (seconds), when sent.
    RateLimited {
        host: &'static str,
        reset_at: Option<u64>,
        retry_after: Option<u64>,
    },
    /// The body is longer than the call's limit; reading stopped there.
    TooLarge { host: &'static str, limit: u64 },
    /// The secure connection could not be set up, or its certificate is not trusted by the system.
    Tls { host: &'static str, detail: String },
    /// The presented certificate could not be verified for the Jev endpoint.
    TlsCertificate { host: &'static str },
    /// The trust verifier for the Jev connection could not be initialized.
    TlsTrust { host: &'static str },
    /// An answer whose status the call does not accept.
    Status { host: &'static str, status: u16 },
    /// An answer that breaks the call's rules; `failure` is its v0.4.0 failure word.
    BadResponse {
        host: &'static str,
        failure: &'static str,
        detail: String,
    },
    /// Nothing was sent: the request breaks a rule of the client.
    Refused {
        failure: &'static str,
        detail: String,
    },
}

impl NetError {
    /// The stable code of the three failures the UI shows as states (`OAH_NET_*`); `None` for the others.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            NetError::Offline { .. } => Some(codes::NET_OFFLINE),
            NetError::RateLimited { .. } => Some(codes::NET_RATE_LIMITED),
            NetError::TooLarge { .. } => Some(codes::NET_TOO_LARGE),
            _ => None,
        }
    }

    /// The v0.4.0 failure word a collector reports for this failure.
    pub fn failure(&self) -> &'static str {
        match self {
            NetError::Offline { reason, .. } => match reason {
                Offline::Dns => "dns",
                Offline::Timeout => "timeout",
                Offline::Network => "network",
            },
            NetError::RateLimited { .. } => "rate-limited",
            NetError::TooLarge { .. } => "oversize",
            NetError::Tls { .. } | NetError::TlsCertificate { .. } | NetError::TlsTrust { .. } => {
                "network"
            }
            NetError::Status { status, .. } => match status {
                404 => "not-found",
                410 => "gone",
                300..=399 => "moved",
                _ => "http-error",
            },
            NetError::BadResponse { failure, .. } | NetError::Refused { failure, .. } => failure,
        }
    }
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NetError::Offline {
                host,
                reason: Offline::Dns,
                ..
            } => write!(
                f,
                "{host} could not be found; check the internet connection"
            ),
            NetError::Offline {
                host,
                reason: Offline::Timeout,
                ..
            } => write!(f, "{host} did not answer in time"),
            NetError::Offline {
                host,
                reason: Offline::Network,
                detail,
            } => write!(f, "{host} could not be reached ({detail})"),
            NetError::RateLimited {
                host,
                reset_at,
                retry_after,
            } => {
                write!(f, "{host} refused more requests for now (rate limit)")?;
                const LAST_RFC3339_SECOND: u64 = 253_402_300_799;
                let reset_time = reset_at
                    .filter(|&seconds| seconds <= LAST_RFC3339_SECOND)
                    .and_then(|seconds| UNIX_EPOCH.checked_add(Duration::from_secs(seconds)));
                match (reset_time, retry_after) {
                    (Some(reset), _) => {
                        write!(f, "; try again after {}", crate::dto::rfc3339_utc(reset))
                    }
                    (None, Some(seconds)) => write!(f, "; try again in {seconds} seconds"),
                    (None, None) => write!(f, "; try again later"),
                }
            }
            NetError::TooLarge { host, limit } => {
                write!(f, "the answer from {host} is larger than {limit} bytes")
            }
            NetError::Tls { host, detail } => {
                write!(
                    f,
                    "the secure connection to {host} could not be verified ({detail})"
                )
            }
            NetError::TlsCertificate { host } => {
                write!(f, "the certificate for {host} could not be verified")
            }
            NetError::TlsTrust { host } => {
                write!(f, "the trust verifier for {host} could not be initialized")
            }
            NetError::Status { host, status } => match status {
                404 => write!(f, "{host} answered HTTP 404: not found, or private"),
                300..=399 => write!(
                    f,
                    "{host} answered HTTP {status}: the address moved, and redirects are not followed"
                ),
                _ => write!(f, "{host} answered HTTP {status}"),
            },
            NetError::BadResponse {
                host,
                failure,
                detail,
            } => write!(f, "{host} sent an unusable answer ({failure}: {detail})"),
            NetError::Refused { detail, .. } => write!(f, "the request was not sent: {detail}"),
        }
    }
}

impl std::error::Error for NetError {}

/// Sends one checked request within `request.deadline`. Any status is an answer; only a call without an answer
/// is an error. The body of a 2xx answer is read up to `request.limit` bytes (a longer one is
/// [`NetError::TooLarge`]); the body of any other answer is not read.
pub trait Transport: Send + Sync {
    fn send(&self, request: &Request) -> Result<Response, NetError>;
}

/// The one way out (§9.3): every request is checked against its row, then sent through a transport.
#[derive(Clone, Copy)]
pub struct Client<'a> {
    transport: &'a dyn Transport,
}

impl<'a> Client<'a> {
    pub fn new(transport: &'a dyn Transport) -> Client<'a> {
        Client { transport }
    }

    /// Checks and sends the request. GitHub-style rate-limit answers are converted to
    /// [`NetError::RateLimited`]. Jev and benchmark callers handle their own HTTP statuses.
    pub fn send(&self, request: &Request) -> Result<Response, NetError> {
        check(request)?;
        let mut response = self.transport.send(request)?;
        let host = request.row.host;
        if !(200..300).contains(&response.status) {
            response.body.clear();
            if request.row != NPM_REGISTRY
                && !jev_probe::is_jev_row(request.row)
                && model_benchmarks::policy(request.row).is_none()
                && let Some(limited) = rate_limit(host, &response)
            {
                return Err(limited);
            }
            return Ok(response);
        }
        if request.row != jev_probe::ROW {
            check_content_encoding(
                host,
                response
                    .headers
                    .iter()
                    .filter(|(name, _)| name.eq_ignore_ascii_case("content-encoding"))
                    .map(|(_, value)| value.as_bytes()),
            )?;
        }
        let length = u64::try_from(response.body.len()).unwrap_or(u64::MAX);
        if length > request.limit {
            return Err(NetError::TooLarge {
                host,
                limit: request.limit,
            });
        }
        Ok(response)
    }
}

fn check_content_encoding<'a>(
    host: &'static str,
    mut values: impl Iterator<Item = &'a [u8]>,
) -> Result<(), NetError> {
    if values.all(|value| {
        std::str::from_utf8(value).is_ok_and(|value| {
            value.split(',').all(|coding| {
                coding
                    .trim_matches([' ', '\t'])
                    .eq_ignore_ascii_case("identity")
            })
        })
    }) {
        return Ok(());
    }
    Err(NetError::BadResponse {
        host,
        failure: "content-encoding",
        detail: "the answer has an unsupported or invalid content encoding".to_string(),
    })
}

fn refused(failure: &'static str, detail: impl Into<String>) -> NetError {
    NetError::Refused {
        failure,
        detail: detail.into(),
    }
}

/// The client's rules, checked before a request is sent: a declared row, an `https://` URL of exactly the row's
/// host with a path, a byte limit and a deadline, plain header names and values, and no token on a row without
/// tokens.
pub fn check(request: &Request) -> Result<(), NetError> {
    let row = request.row;
    if !ROWS.contains(&row) {
        return Err(refused(
            "attempt-failed",
            format!("{} is not a row of the network table", row.host),
        ));
    }
    let Some(rest) = request.url.strip_prefix("https://") else {
        return Err(refused("insecure-url", "only https:// addresses are sent"));
    };
    if !request.url.bytes().all(|byte| byte.is_ascii_graphic()) || request.url.contains('\\') {
        return Err(refused(
            "insecure-url",
            "the address holds characters an address may not hold",
        ));
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host != row.host || !rest[host.len()..].starts_with('/') {
        return Err(refused(
            "insecure-url",
            format!("only {} is reached for row {}", row.host, row.number),
        ));
    }
    if request.limit == 0 || request.deadline.is_zero() {
        return Err(refused(
            "attempt-failed",
            "every request needs a byte limit and a deadline",
        ));
    }
    let plain_name = |name: &str| {
        !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    };
    let plain_value = |value: &str| {
        value
            .bytes()
            .all(|byte| byte == b' ' || byte.is_ascii_graphic())
    };
    if request
        .headers
        .iter()
        .any(|(name, value)| !plain_name(name) || !plain_value(value))
    {
        return Err(refused(
            "attempt-failed",
            "a header name or value holds characters a header may not hold",
        ));
    }
    if model_benchmarks::policy(row).is_some() && !model_benchmarks::allows(request) {
        return Err(refused(
            "attempt-failed",
            "only the canonical model benchmark requests are allowed",
        ));
    }
    if row != model_benchmarks::AA && request.header_value("x-api-key").is_some() {
        return Err(refused(
            "attempt-failed",
            "the benchmark key is only sent to Artificial Analysis",
        ));
    }
    if !row.token && request.header_value("authorization").is_some() {
        return Err(refused(
            "attempt-failed",
            format!("row {} never carries a token", row.number),
        ));
    }
    if (jev_probe::is_jev_row(row) || request.body.is_some()) && !jev_probe::is_jev_request(request)
    {
        return Err(refused(
            "attempt-failed",
            "only Jev connection checks, Wiki judgments, and difficulty advice are allowed for POST",
        ));
    }
    if row == CLAUDE_RELEASES
        && (!matches!(
            &rest[host.len()..],
            "/claude-code-releases/stable" | "/claude-code-releases/latest"
        ) || request.limit > 64
            || request.deadline > Duration::from_secs(10)
            || request
                .headers
                .iter()
                .any(|(name, _)| !matches!(name.as_str(), "user-agent" | "accept-encoding")))
    {
        return Err(refused(
            "attempt-failed",
            "only the public Claude release channels are allowed",
        ));
    }
    if row == GITHUB_TRENDING
        && (request.url != trending::DAILY_URL
            || request.limit > trending::BODY_LIMIT
            || request.deadline > trending::DEADLINE
            || request.headers.iter().any(|(name, _)| {
                !matches!(
                    name.as_str(),
                    "user-agent" | "accept-encoding" | "accept" | "accept-language"
                )
            }))
    {
        return Err(refused(
            "attempt-failed",
            "only the public GitHub daily Trending page is allowed",
        ));
    }
    if let Some(url) = plugin_catalogs::public_url(row)
        && (request.url != url
            || request.limit > plugin_catalogs::LIMIT
            || request.deadline > plugin_catalogs::DEADLINE
            || request.headers.iter().any(|(name, _)| {
                !matches!(name.as_str(), "user-agent" | "accept-encoding" | "accept")
            }))
    {
        return Err(refused(
            "attempt-failed",
            "only the canonical public plugin catalogs are allowed",
        ));
    }
    Ok(())
}

/// A 429, or a 403 with no requests left or a `Retry-After`, as GitHub reports its limits; another 403 is a
/// refusal the caller reads.
fn rate_limit(host: &'static str, response: &Response) -> Option<NetError> {
    if !matches!(response.status, 403 | 429) {
        return None;
    }
    let number = |name: &str| {
        response
            .header(name)
            .and_then(|value| value.trim().parse::<u64>().ok())
    };
    let exhausted = number("x-ratelimit-remaining") == Some(0);
    let retry_after = number("retry-after");
    if response.status == 403 && !exhausted && retry_after.is_none() {
        return None;
    }
    Some(NetError::RateLimited {
        host,
        reset_at: number("x-ratelimit-reset"),
        retry_after,
    })
}
