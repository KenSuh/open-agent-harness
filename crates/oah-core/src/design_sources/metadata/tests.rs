use std::sync::{Arc, Mutex};

use ureq::unversioned::transport::{Buffers, ConnectionDetails, LazyBuffers, Transport};

use super::*;

const TAG: &str = "https://api.github.com/repos/owner/repo/releases/tags/build%2Fv1.2.3%2Blinux";
const FIXTURE_ADDRESS: &str = "8.8.4.4:443";
const TIMEOUT: Duration = Duration::from_secs(2);

fn request(url: &str) -> MetadataRequest<'_> {
    MetadataRequest {
        url,
        headers: &API_HEADERS,
        timeout: TIMEOUT,
        max_bytes: 32,
    }
}

fn refused(request: MetadataRequest<'_>, code: &str) {
    let error = observe(request, |_| panic!("DNS"), |_, _, _| panic!("HTTPS")).unwrap_err();
    assert_eq!(error.code, code);
    assert_eq!(error.http, None);
}

#[test]
fn only_selector_urls_and_headers_are_admitted() {
    for url in [
        TAG,
        "https://api.github.com/repos/owner/repo/releases/tags/%E5%AE%89%E5%AE%9A%40v1",
        "https://api.github.com/repos/owner/repo/releases/999999999999999",
        "https://api.github.com/repos/owner/repo/releases?per_page=100",
    ] {
        assert_eq!(admit(&request(url)).unwrap().to_string(), url);
    }
    for url in [
        "http://api.github.com/repos/owner/repo/releases/1",
        "https://api.github.com:443/repos/owner/repo/releases/1",
        "https://api.github.com:444/repos/owner/repo/releases/1",
        "https://user@api.github.com/repos/owner/repo/releases/1",
        "https://api.github.com@fixture.invalid/repos/owner/repo/releases/1",
        "https://api.github.com.fixture.invalid/repos/owner/repo/releases/1",
        "https://API.github.com/repos/owner/repo/releases/1",
        "https://api.github.com./repos/owner/repo/releases/1",
        "https://127.0.0.1/repos/owner/repo/releases/1",
        "https://api.github.com/repos/owner/repo/releases/1#",
        "https://api.github.com/repos/owner/repo/releases/01",
        "https://api.github.com/repos/owner/repo/releases/1000000000000000",
        "https://api.github.com/repos/owner/../releases/1",
        "https://api.github.com/repos/owner/repo.git/releases/1",
        "https://api.github.com/repos/owner/repo/releases/1/assets",
        "https://api.github.com/repos/owner/repo/releases?per_page=100&page=2",
        "https://api.github.com/repos/owner/repo/releases/tags/v1?x=y",
        "https://api.github.com/repos/owner/repo/releases/tags/v1/x",
        "https://api.github.com/repos/owner/repo/releases/tags/v1%2fx",
        "https://api.github.com/repos/owner/repo/releases/tags/%76%31",
        "https://api.github.com/repos/owner/repo/releases/tags/v1%2F..%2Fx",
        "https://api.github.com/repos/owner/repo/releases/tags/v1%5Cx",
        "https://api.github.com/repos/owner/repo/releases/tags/v1%0D",
        "https://api.github.com/repos/owner/repo/releases/tags/v1%FF",
    ] {
        refused(request(url), "insecure-url");
    }
    for headers in [
        &[][..],
        &[API_HEADERS[0], API_HEADERS[0]],
        &[API_HEADERS[0], ("Authorization", "synthetic")],
        &[API_HEADERS[0], ("Proxy-Authorization", "synthetic")],
        &[API_HEADERS[0], ("Cookie", "synthetic")],
        &[API_HEADERS[0], ("Host", "fixture.invalid")],
        &[
            API_HEADERS[0],
            ("X-GitHub-Api-Version", "2022-11-28\r\nX: y"),
        ],
    ] {
        refused(
            MetadataRequest {
                headers,
                ..request(TAG)
            },
            "bad-response",
        );
    }
    refused(
        MetadataRequest {
            max_bytes: 0,
            ..request(TAG)
        },
        "oversize",
    );
    refused(
        MetadataRequest {
            max_bytes: RESPONSE_LIMIT + 1,
            ..request(TAG)
        },
        "oversize",
    );
    refused(
        MetadataRequest {
            timeout: Duration::ZERO,
            ..request(TAG)
        },
        "timeout",
    );
    refused(
        MetadataRequest {
            timeout: Duration::MAX,
            ..request(TAG)
        },
        "timeout",
    );
}

#[test]
fn refuses_the_whole_dns_answer_if_any_address_is_unsuitable() {
    let public = FIXTURE_ADDRESS.parse().unwrap();
    for private in [
        "0.0.0.0:443",
        "10.1.2.3:443",
        "100.64.2.1:443",
        "127.0.0.1:443",
        "169.254.169.254:443",
        "172.31.0.1:443",
        "192.0.0.170:443",
        "192.0.2.1:443",
        "192.88.99.1:443",
        "192.168.1.1:443",
        "198.18.0.1:443",
        "198.51.100.1:443",
        "203.0.113.1:443",
        "224.0.0.1:443",
        "240.0.0.1:443",
        "255.255.255.255:443",
        "[::]:443",
        "[::1]:443",
        "[::127.0.0.1]:443",
        "[::ffff:10.1.2.3]:443",
        "[64:ff9b::a01:203]:443",
        "[100::1]:443",
        "[2001::1]:443",
        "[2001:db8::1]:443",
        "[2002:a00:1::]:443",
        "[3fff::1]:443",
        "[fd00::1]:443",
        "[fe80::1%1]:443",
        "[fec0::1]:443",
        "[ff02::1]:443",
        "[2606:4700::1%1]:443",
        "8.8.4.4:80",
    ] {
        let address = private.parse().unwrap();
        let error = observe(
            request(TAG),
            |_| vet_addresses([public, address]),
            |_, _, _| panic!("mixed answer reached HTTPS"),
        )
        .unwrap_err();
        assert_eq!(error, failure("private-destination", None), "{private}");
    }
    assert_eq!(vet_addresses([]).unwrap_err(), failure("dns", None));
    let ipv6 = "[2606:4700::1]:443".parse().unwrap();
    let mapped = "[::ffff:8.8.4.4]:443".parse().unwrap();
    assert_eq!(vet_addresses([ipv6, mapped, public]).unwrap(), ipv6);
    assert_eq!(vet_addresses([mapped, public]).unwrap(), mapped);
}

#[test]
fn stalled_dns_obeys_the_request_deadline_and_holds_only_one_lookup_slot() {
    static SLOT: AtomicBool = AtomicBool::new(false);
    let (unblock, blocked) = mpsc::channel();
    let error = observe(
        MetadataRequest {
            timeout: Duration::from_millis(35),
            ..request(TAG)
        },
        |deadline| {
            bounded_lookup(deadline, &SLOT, move || {
                let _ = blocked.recv_timeout(TIMEOUT);
                Ok([FIXTURE_ADDRESS.parse().unwrap()])
            })
        },
        |_, _, _| panic!("late DNS answer reached HTTPS"),
    )
    .unwrap_err();
    assert_eq!(error, failure("timeout", None));
    let deadline = Instant::now() + TIMEOUT;
    assert_eq!(
        bounded_lookup::<[SocketAddr; 0]>(deadline, &SLOT, || panic!("second lookup")).unwrap_err(),
        failure("timeout", None)
    );
    unblock.send(()).unwrap();
    while SLOT.load(Ordering::Acquire) {
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    let error = bounded_lookup::<[SocketAddr; 0]>(deadline, &SLOT, || {
        Err(io::Error::other("synthetic provider detail"))
    })
    .unwrap_err();
    assert_eq!(error, failure("dns", None));
}

#[derive(Debug)]
struct FixtureConnector {
    response: &'static [u8],
    captured: Arc<Mutex<Vec<u8>>>,
    timeout_after_response: bool,
}

impl Connector for FixtureConnector {
    type Out = FixtureTransport;

    fn connect(
        &self,
        details: &ConnectionDetails,
        _: Option<()>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        assert_eq!(details.uri.authority().unwrap().as_str(), HOST);
        assert_eq!(
            details.addrs.iter().copied().collect::<Vec<_>>(),
            [FIXTURE_ADDRESS.parse::<SocketAddr>().unwrap()]
        );
        assert!(details.needs_tls());
        assert!(details.config.proxy().is_none());
        assert_eq!(details.config.max_redirects(), 0);
        assert!(details.config.https_only());
        assert!(*details.timeout.after <= TIMEOUT);
        let tls = details.config.tls_config();
        assert!(tls.use_sni() && !tls.disable_verification());
        assert!(matches!(tls.root_certs(), RootCerts::WebPki));
        assert!(log::STATIC_MAX_LEVEL <= log::LevelFilter::Info);
        assert!(
            self.captured.lock().unwrap().is_empty(),
            "unexpected second request"
        );
        Ok(Some(FixtureTransport {
            response: self.response,
            captured: self.captured.clone(),
            timeout_after_response: self.timeout_after_response,
            buffers: LazyBuffers::new(1024, 1024),
        }))
    }
}

#[derive(Debug)]
struct FixtureTransport {
    response: &'static [u8],
    captured: Arc<Mutex<Vec<u8>>>,
    timeout_after_response: bool,
    buffers: LazyBuffers,
}

impl Transport for FixtureTransport {
    fn is_tls(&self) -> bool {
        true
    }

    fn is_open(&mut self) -> bool {
        false
    }

    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        assert!(*timeout.after <= TIMEOUT);
        self.captured
            .lock()
            .unwrap()
            .extend_from_slice(&self.buffers.output()[..amount]);
        Ok(())
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        assert!(*timeout.after <= TIMEOUT);
        if self.response.is_empty() && self.timeout_after_response {
            return Err(ureq::Error::Timeout(timeout.reason));
        }
        let input = self.buffers.input_append_buf();
        let amount = input.len().min(self.response.len());
        input[..amount].copy_from_slice(&self.response[..amount]);
        self.response = &self.response[amount..];
        self.buffers.input_appended(amount);
        Ok(amount > 0)
    }
}

fn replay(
    response: &'static [u8],
    limit: usize,
    timeout_after_response: bool,
) -> (Result<Vec<u8>, HttpFailure>, String) {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let result = observe(
        MetadataRequest {
            max_bytes: limit,
            ..request(TAG)
        },
        |_| vet_addresses([FIXTURE_ADDRESS.parse().unwrap()]),
        |uri, pin, deadline| {
            send(
                uri,
                pin,
                deadline,
                FixtureConnector {
                    response,
                    timeout_after_response,
                    captured: captured.clone(),
                },
            )
        },
    );
    let written = String::from_utf8(captured.lock().unwrap().clone()).unwrap();
    (result, written)
}

#[test]
fn pinned_http_path_emits_only_safe_headers_and_returns_exact_json_bytes() {
    let (result, written) = replay(
        b"HTTP/1.1 200 OK\r\nContent-Type: Application/JSON; charset=UTF-8\r\nContent-Length: 9\r\n\r\n{\"x\": 0}\n", 9, false,
    );
    assert_eq!(result.unwrap(), b"{\"x\": 0}\n");
    let (chunked, _) = replay(
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n",
        2,
        false,
    );
    assert_eq!(chunked.unwrap(), b"{}");
    let mut lines: Vec<_> = written
        .trim_end()
        .lines()
        .map(str::to_ascii_lowercase)
        .collect();
    assert_eq!(
        lines.remove(0),
        "get /repos/owner/repo/releases/tags/build%2fv1.2.3%2blinux http/1.1"
    );
    assert!(
        written
            .starts_with("GET /repos/owner/repo/releases/tags/build%2Fv1.2.3%2Blinux HTTP/1.1\r\n")
    );
    lines.sort_unstable();
    assert_eq!(
        lines,
        [
            "accept-encoding: identity",
            "accept: application/vnd.github+json",
            "host: api.github.com",
            "user-agent: open-agent-harness-sources",
            "x-github-api-version: 2022-11-28",
        ]
    );
}

#[test]
fn refuses_redirects_and_invalid_or_incomplete_response_content() {
    type Case<'a> = (&'a [u8], usize, bool, &'a str, Option<u16>);
    let cases: &[Case<'_>] = &[
        (b"HTTP/1.1 302 Found\r\nLocation: https://fixture.invalid/private\r\nContent-Length: 100\r\n\r\n", 5, true, "moved", Some(302)),
        (b"HTTP/1.1 304 Not Modified\r\n\r\n", 5, true, "http-error", Some(304)),
        (b"HTTP/1.1 404 Not Found\r\nContent-Length: 100\r\n\r\n", 5, true, "not-found", Some(404)),
        (b"HTTP/1.1 410 Gone\r\nContent-Length: 100\r\n\r\n", 5, true, "gone", Some(410)),
        (b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n", 5, true, "content-type", Some(200)),
        (b"HTTP/1.1 200 OK\r\n\r\n", 5, true, "content-type", Some(200)),
        (b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Encoding: identity\r\nContent-Encoding: gzip\r\n\r\n", 5, true, "content-encoding", Some(200)),
        (b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 6\r\n\r\n", 5, true, "oversize", Some(200)),
        (b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: junk\r\n\r\n", 5, true, "network", None),
        (b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 4\r\n\r\n{}", 5, false, "network", Some(200)),
        (b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n", 5, true, "network", Some(200)),
        (b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: gzip, chunked\r\n\r\n", 5, true, "network", Some(200)),
        (b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n6\r\n[1234]\r\n0\r\n\r\n", 5, false, "oversize", Some(200)),
        (b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 4\r\n\r\n{", 5, true, "timeout", Some(200)),
    ];
    for &(wire, limit, stall, code, status) in cases {
        assert_eq!(
            replay(wire, limit, stall).0.unwrap_err(),
            failure(code, status)
        );
    }
}

#[test]
fn rate_limit_retry_times_are_closed_and_bounded() {
    let now = DateTime::from_timestamp(1_800_000_000, 125_000_000).unwrap();
    for (status, headers, offset) in [
        (429, vec![], TimeDelta::hours(1)),
        (403, vec![("retry-after", "0")], TimeDelta::zero()),
        (
            429,
            vec![("retry-after", "0010"), ("x-ratelimit-reset", "1")],
            TimeDelta::seconds(10),
        ),
        (
            403,
            vec![
                ("x-ratelimit-remaining", "0"),
                ("x-ratelimit-reset", "1800000005"),
            ],
            TimeDelta::milliseconds(4875),
        ),
        (429, vec![("x-ratelimit-reset", "1")], TimeDelta::zero()),
        (
            403,
            vec![("retry-after", "synthetic invalid value")],
            TimeDelta::hours(1),
        ),
        (
            429,
            vec![("retry-after", "9999999999999999999999999")],
            TimeDelta::days(7),
        ),
        (
            429,
            vec![("x-ratelimit-reset", "9999999999999999999")],
            TimeDelta::days(7),
        ),
    ] {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.insert(name, value.parse().unwrap());
        }
        let error = status_failure(status, &map, now);
        assert_eq!(error.code, "rate-limited");
        assert_eq!(error.http, Some(status));
        assert_eq!(error.retry_after, Some(now + offset));
    }
    assert_eq!(
        status_failure(403, &HeaderMap::new(), now),
        failure("http-error", Some(403))
    );
}
