use std::io;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeDelta, Utc};
use ureq::config::{AutoHeaderValue, Config};
use ureq::http::header::{
    CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, HeaderMap, TRANSFER_ENCODING,
};
use ureq::http::{Response, Uri, Version};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    ConnectionDetails, Connector, NextTimeout, RustlsConnector, TcpConnector,
};

use super::model::valid_locator;
use super::observer::{MetadataObservation, TransportError};
use super::release::{API_HEADERS, HttpFailure, MetadataRequest, RESPONSE_LIMIT, tag_endpoint};

#[cfg(test)]
mod tests;

const HOST: &str = "api.github.com";
const PORT: u16 = 443;
const ORIGIN: &str = "https://api.github.com";
const MAX_TIMEOUT: Duration = Duration::from_secs(600);
static DNS_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

/// Unauthenticated GitHub REST metadata for [`MetadataObservation`].
#[derive(Default)]
pub struct GitHubReleaseMetadata;

impl MetadataObservation for GitHubReleaseMetadata {
    fn get(
        &mut self,
        request: MetadataRequest<'_>,
    ) -> Result<Vec<u8>, TransportError<HttpFailure>> {
        observe(
            request,
            |deadline| bounded_lookup(deadline, &DNS_IN_FLIGHT, || (HOST, PORT).to_socket_addrs()),
            |uri, pin, deadline| {
                send(
                    uri,
                    pin,
                    deadline,
                    DeadlineTcp.chain(RustlsConnector::default()),
                )
            },
        )
        .map_err(TransportError::Upstream)
    }
}

fn observe(
    request: MetadataRequest<'_>,
    resolve: impl FnOnce(Instant) -> Result<SocketAddr, HttpFailure>,
    exchange: impl FnOnce(Uri, PinnedAddress, Instant) -> Result<Response<ureq::Body>, HttpFailure>,
) -> Result<Vec<u8>, HttpFailure> {
    let start = Instant::now();
    let uri = admit(&request)?;
    let deadline = start
        .checked_add(request.timeout)
        .ok_or_else(|| failure("timeout", None))?;
    remaining(deadline, None)?;
    let pin = PinnedAddress(resolve(deadline)?);
    remaining(deadline, None)?;
    let answer = exchange(uri, pin, deadline)?;
    let status = Some(answer.status().as_u16());
    remaining(deadline, status)?;
    let bytes = read_response(answer, request.max_bytes as u64, Utc::now())?;
    remaining(deadline, status)?;
    Ok(bytes)
}

fn admit(request: &MetadataRequest<'_>) -> Result<Uri, HttpFailure> {
    let uri: Uri = request
        .url
        .parse()
        .map_err(|_| failure("insecure-url", None))?;
    if !valid_endpoint(request.url) {
        return Err(failure("insecure-url", None));
    }
    if request.headers.len() != API_HEADERS.len()
        || !API_HEADERS.iter().all(|(expected, value)| {
            request
                .headers
                .iter()
                .any(|(name, given)| name.eq_ignore_ascii_case(expected) && given == value)
        })
    {
        return Err(failure("bad-response", None));
    }
    if !(1..=RESPONSE_LIMIT).contains(&request.max_bytes) {
        return Err(failure("oversize", None));
    }
    if request.timeout.is_zero() || request.timeout > MAX_TIMEOUT {
        return Err(failure("timeout", None));
    }
    Ok(uri)
}

fn valid_endpoint(url: &str) -> bool {
    let Some(path) = url
        .strip_prefix(ORIGIN)
        .and_then(|url| url.strip_prefix("/repos/"))
    else {
        return false;
    };
    let Some((_, rest)) = path.split_once('/') else {
        return false;
    };
    let Some((_, suffix)) = rest.split_once('/') else {
        return false;
    };
    let repo = &path[..path.len() - suffix.len() - 1];
    if !valid_locator("github", "github.com", repo) {
        return false;
    }
    if suffix == "releases?per_page=100" {
        return true;
    }
    let Some(item) = suffix.strip_prefix("releases/") else {
        return false;
    };
    if let Some(tag) = item.strip_prefix("tags/") {
        return valid_tag(tag);
    }
    (1..=15).contains(&item.len())
        && !item.starts_with('0')
        && item.bytes().all(|byte| byte.is_ascii_digit())
}

fn valid_tag(encoded: &str) -> bool {
    let mut input = encoded.as_bytes().iter().copied();
    let mut bytes = Vec::with_capacity(encoded.len());
    while let Some(byte) = input.next() {
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let Some(high) = input.next().and_then(|byte| char::from(byte).to_digit(16)) else {
            return false;
        };
        let Some(low) = input.next().and_then(|byte| char::from(byte).to_digit(16)) else {
            return false;
        };
        bytes.push((high * 16 + low) as u8);
    }
    let Ok(tag) = std::str::from_utf8(&bytes) else {
        return false;
    };
    !tag.ends_with('.')
        && !tag.contains("..")
        && !tag.contains("@{")
        && !tag
            .bytes()
            .any(|byte| byte <= b' ' || b"\x7f~^:?*[\\".contains(&byte))
        && tag
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
        && tag_endpoint(tag).strip_prefix("/releases/tags/") == Some(encoded)
}

fn remaining(deadline: Instant, status: Option<u16>) -> Result<Duration, HttpFailure> {
    let time = deadline.saturating_duration_since(Instant::now());
    if time.is_zero() {
        Err(failure("timeout", status))
    } else {
        Ok(time)
    }
}

struct LookupSlot(&'static AtomicBool);

impl Drop for LookupSlot {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn bounded_lookup<I: IntoIterator<Item = SocketAddr>>(
    deadline: Instant,
    in_flight: &'static AtomicBool,
    lookup: impl FnOnce() -> io::Result<I> + Send + 'static,
) -> Result<SocketAddr, HttpFailure> {
    remaining(deadline, None)?;
    // The OS resolver cannot be interrupted portably. A timeout discards its
    // answer, and one process-wide slot bounds abandoned lookups across retries.
    in_flight
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .map_err(|_| failure("timeout", None))?;
    let slot = LookupSlot(in_flight);
    let (tx, rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("github-release-dns".into())
        .spawn(move || {
            let result = lookup()
                .map_err(|_| failure("dns", None))
                .and_then(vet_addresses);
            drop(slot);
            let _ = tx.send(result);
        })
        .map_err(|_| failure("dns", None))?;
    rx.recv_timeout(remaining(deadline, None)?)
        .map_err(|error| match error {
            mpsc::RecvTimeoutError::Timeout => failure("timeout", None),
            mpsc::RecvTimeoutError::Disconnected => failure("dns", None),
        })?
}

fn vet_addresses(
    addresses: impl IntoIterator<Item = SocketAddr>,
) -> Result<SocketAddr, HttpFailure> {
    let mut first = None;
    for address in addresses {
        if address.port() != PORT || !public_address(address) {
            return Err(failure("private-destination", None));
        }
        first.get_or_insert(address);
    }
    first.ok_or_else(|| failure("dns", None))
}

fn public_address(address: SocketAddr) -> bool {
    if matches!(address, SocketAddr::V6(addr) if addr.scope_id() != 0) {
        return false;
    }
    match address.ip().to_canonical() {
        std::net::IpAddr::V4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        std::net::IpAddr::V6(ip) => {
            matches!(ip.segments()[0], 0x2000..=0x3fff)
                && !matches!(
                    ip.segments(),
                    [0x2001, 0..=0x01ff | 0x0db8, ..] | [0x2002 | 0x3ffe | 0x3fff, ..]
                )
        }
    }
}

#[derive(Debug)]
struct PinnedAddress(SocketAddr);

impl Resolver for PinnedAddress {
    fn resolve(
        &self,
        uri: &Uri,
        _: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        if uri.scheme_str() != Some("https")
            || uri.authority().map(|value| value.as_str()) != Some(HOST)
        {
            return Err(ureq::Error::HostNotFound);
        }
        if timeout.after.is_not_happening() || timeout.after.is_zero() {
            return Err(ureq::Error::Timeout(timeout.reason));
        }
        let mut addresses = self.empty();
        addresses.push(self.0);
        Ok(addresses)
    }
}

#[derive(Debug)]
struct DeadlineTcp;

impl Connector for DeadlineTcp {
    type Out = <TcpConnector as Connector>::Out;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<()>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        let timeout = details.timeout;
        // ureq's TCP connector floors short dial budgets at 10 ms and replaces zero with 1 s.
        if timeout.after.is_not_happening() || *timeout.after < Duration::from_millis(10) {
            return Err(ureq::Error::Timeout(timeout.reason));
        }
        TcpConnector::default().connect(details, chained)
    }
}

fn send(
    uri: Uri,
    pin: PinnedAddress,
    deadline: Instant,
    connector: impl Connector,
) -> Result<Response<ureq::Body>, HttpFailure> {
    // Use the bundled public roots. Platform verifiers can fetch certificates or
    // revocation data from other hosts outside the pinned connection's deadline.
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::WebPki)
        .build();
    let config = Config::builder()
        .https_only(true)
        .proxy(None)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .max_response_header_size(64 * 1024)
        .http_status_as_error(false)
        .user_agent(AutoHeaderValue::None)
        .accept(AutoHeaderValue::None)
        .accept_encoding(AutoHeaderValue::None)
        .tls_config(tls)
        .build();
    let agent = ureq::Agent::with_parts(config, connector, pin);
    let mut get = agent
        .get(uri)
        .header("User-Agent", "open-agent-harness-sources")
        .header("Accept-Encoding", "identity");
    for (name, value) in API_HEADERS {
        get = get.header(name, value);
    }
    get.config()
        .timeout_global(Some(remaining(deadline, None)?))
        .build()
        .call()
        .map_err(|error| http_io(error, None))
}

fn read_response(
    mut answer: Response<ureq::Body>,
    limit: u64,
    now: DateTime<Utc>,
) -> Result<Vec<u8>, HttpFailure> {
    let status = answer.status().as_u16();
    let headers = answer.headers();
    if status != 200 {
        return Err(status_failure(status, headers, now));
    }
    let fail = |code| failure(code, Some(status));
    let mut encodings = headers.get_all(CONTENT_ENCODING).iter();
    if encodings.next().is_some_and(|value| {
        !value.to_str().is_ok_and(|text| {
            let text = text.trim();
            text.is_empty() || text.eq_ignore_ascii_case("identity")
        })
    }) || encodings.next().is_some()
    {
        return Err(fail("content-encoding"));
    }
    let mut types = headers.get_all(CONTENT_TYPE).iter();
    let is_json = types
        .next()
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .eq_ignore_ascii_case("application/json")
        });
    if !is_json || types.next().is_some() {
        return Err(fail("content-type"));
    }
    let mut lengths = headers.get_all(CONTENT_LENGTH).iter();
    let length = lengths
        .next()
        .map(|value| {
            value
                .to_str()
                .ok()
                .and_then(decimal)
                .filter(|&length| length <= limit)
                .ok_or_else(|| fail("oversize"))
        })
        .transpose()?;
    if lengths.next().is_some() {
        return Err(fail("oversize"));
    }
    let mut transfers = headers.get_all(TRANSFER_ENCODING).iter();
    if let Some(transfer) = transfers.next()
        && (length.is_some()
            || answer.version() != Version::HTTP_11
            || !transfer
                .to_str()
                .is_ok_and(|value| value.trim().eq_ignore_ascii_case("chunked"))
            || transfers.next().is_some())
    {
        return Err(fail("network"));
    }
    // The selector records these bytes before checking JSON syntax and schema.
    let bytes = answer
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|error| http_io(error, Some(status)))?;
    if length.is_some_and(|length| length != bytes.len() as u64) {
        return Err(fail("network"));
    }
    Ok(bytes)
}

fn decimal(text: &str) -> Option<u64> {
    (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| text.parse().unwrap_or(u64::MAX))
}

fn status_failure(status: u16, headers: &HeaderMap, now: DateTime<Utc>) -> HttpFailure {
    let header = |name: &str| {
        let mut values = headers.get_all(name).iter();
        let value = values.next()?.to_str().ok()?;
        values.next().is_none().then_some(value)
    };
    if status == 429
        || (status == 403
            && (header("x-ratelimit-remaining") == Some("0")
                || headers.contains_key("retry-after")))
    {
        let ceiling = now + TimeDelta::days(7);
        let retry = if let Some(seconds) = header("retry-after").and_then(decimal) {
            now + TimeDelta::seconds(seconds.min(7 * 86_400) as i64)
        } else if let Some(seconds) = header("x-ratelimit-reset").and_then(decimal) {
            DateTime::from_timestamp(seconds.min(i64::MAX as u64) as i64, 0)
                .unwrap_or(ceiling)
                .clamp(now, ceiling)
        } else {
            now + TimeDelta::hours(1)
        };
        return HttpFailure {
            code: "rate-limited",
            http: Some(status),
            retry_after: Some(retry),
        };
    }
    let code = match status {
        301 | 302 | 303 | 307 | 308 => "moved",
        404 => "not-found",
        410 => "gone",
        _ => "http-error",
    };
    failure(code, Some(status))
}

fn http_io(error: ureq::Error, status: Option<u16>) -> HttpFailure {
    let code = match error {
        ureq::Error::Timeout(_) => "timeout",
        ureq::Error::Io(error)
            if matches!(
                error.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ) =>
        {
            "timeout"
        }
        ureq::Error::BodyExceedsLimit(_) => "oversize",
        ureq::Error::HostNotFound => "dns",
        _ => "network",
    };
    failure(code, status)
}

fn failure(code: &'static str, http: Option<u16>) -> HttpFailure {
    HttpFailure {
        code,
        http,
        retry_after: None,
    }
}
