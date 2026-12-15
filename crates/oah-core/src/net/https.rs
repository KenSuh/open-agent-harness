// 실제 HTTPS 전송: ureq 와 rustls 로 운영체제 신뢰 저장소를 쓰고, 환경 프록시·리디렉션·자동 헤더 없이 요청 하나를 보낸다.
//! [`HttpsTransport`]: ureq 3 over rustls (ring) with `rustls-platform-verifier`, so the operating system's trust
//! store checks every certificate. The agent sends HTTPS only and follows no redirect. An explicit proxy can
//! be supplied for the npm registry only. The agent treats every status as an answer and adds no
//! automatic `User-Agent`, `Accept` or `Accept-Encoding`: the request's own headers are all that is sent. Each
//! call is bounded by its deadline (`timeout_global`, connection to last body byte) and its byte limit.

use super::{
    NetError, Offline, Request, Response, Transport, check, check_content_encoding, jev_probe,
    model_benchmarks,
};
use std::io;
use ureq::RequestBuilder;
use ureq::config::AutoHeaderValue;
use ureq::http::header::{CONTENT_ENCODING, HeaderValue};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

/// The real transport. One agent keeps its connections for the transport's lifetime.
#[derive(Debug)]
pub struct HttpsTransport {
    agent: ureq::Agent,
    npm_only: bool,
}

impl HttpsTransport {
    pub fn new() -> HttpsTransport {
        Self::configured(None, false)
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn npm_registry(proxy: Option<ureq::Proxy>) -> HttpsTransport {
        Self::configured(proxy, true)
    }

    fn configured(proxy: Option<ureq::Proxy>, npm_only: bool) -> HttpsTransport {
        let tls = TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .root_certs(RootCerts::PlatformVerifier)
            .build();
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .proxy(proxy)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .save_redirect_history(false)
            .http_status_as_error(false)
            .user_agent(AutoHeaderValue::None)
            .accept(AutoHeaderValue::None)
            .accept_encoding(AutoHeaderValue::None)
            .tls_config(tls)
            .build();
        HttpsTransport {
            agent: ureq::Agent::new_with_config(config),
            npm_only,
        }
    }
}

impl Default for HttpsTransport {
    fn default() -> HttpsTransport {
        HttpsTransport::new()
    }
}

impl Transport for HttpsTransport {
    fn send(&self, request: &Request) -> Result<Response, NetError> {
        if self.npm_only && request.row != super::NPM_REGISTRY {
            return Err(NetError::Refused {
                failure: "insecure-url",
                detail: "the configured proxy is scoped to the npm registry".into(),
            });
        }
        if self.npm_only
            || jev_probe::is_jev_row(request.row)
            || model_benchmarks::policy(request.row).is_some()
            || request.body().is_some()
            || request
                .headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("x-api-key"))
        {
            check(request)?;
        }
        let answer = if let Some(body) = request.body() {
            configured(self.agent.post(request.url.as_str()), request).send(body)
        } else {
            configured(self.agent.get(request.url.as_str()), request).call()
        }
        .map_err(|error| failure(request, error))?;
        read_response(answer, request)
    }
}

fn configured<B>(mut builder: RequestBuilder<B>, request: &Request) -> RequestBuilder<B> {
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    builder
        .config()
        .timeout_global(Some(request.deadline))
        .build()
}

fn read_response(
    mut answer: ureq::http::Response<ureq::Body>,
    request: &Request,
) -> Result<Response, NetError> {
    let host = request.row.host;
    let status = answer.status();
    let body = if status.is_success() {
        if request.row != jev_probe::ROW {
            check_content_encoding(
                host,
                answer
                    .headers()
                    .get_all(CONTENT_ENCODING)
                    .iter()
                    .map(HeaderValue::as_bytes),
            )?;
        }
        answer
            .body_mut()
            .with_config()
            .limit(request.limit)
            .read_to_vec()
            .map_err(|error| failure(request, error))?
    } else {
        Vec::new()
    };
    if request.row == jev_probe::ROW {
        return Ok(Response::new(status.as_u16(), body));
    }
    let headers = answer
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            Some((name.as_str().to_string(), value.to_str().ok()?.to_string()))
        })
        .collect();
    Ok(Response {
        status: status.as_u16(),
        headers,
        body,
    })
}

/// A ureq failure as a [`NetError`]. A TLS handshake failure arrives as an I/O error of kind `InvalidData`.
pub(super) fn failure(request: &Request, error: ureq::Error) -> NetError {
    let host = request.row.host;
    let limit = request.limit;
    let probe = request.row == jev_probe::ROW;
    let jev = jev_probe::is_jev_row(request.row);
    let detail = if probe {
        "the connection probe failed".into()
    } else if jev {
        "the difficulty advice request failed".into()
    } else {
        error.to_string()
    };
    let offline = |reason| NetError::Offline {
        host,
        reason,
        detail: detail.clone(),
    };
    if jev {
        let tls = match &error {
            ureq::Error::Rustls(error) => Some(error),
            ureq::Error::Io(error) => error.get_ref().and_then(|inner| inner.downcast_ref()),
            _ => None,
        };
        if matches!(tls, Some(rustls::Error::InvalidCertificate(_))) {
            return NetError::TlsCertificate { host };
        }
        if matches!(error, ureq::Error::Rustls(rustls::Error::General(_))) {
            return NetError::TlsTrust { host };
        }
    }
    match error {
        ureq::Error::HostNotFound => offline(Offline::Dns),
        ureq::Error::Timeout(_) => offline(Offline::Timeout),
        ureq::Error::Io(io) => match io.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => offline(Offline::Timeout),
            io::ErrorKind::InvalidData
                if !probe
                    || io
                        .get_ref()
                        .is_some_and(|inner| inner.is::<rustls::Error>()) =>
            {
                NetError::Tls { host, detail }
            }
            _ => offline(Offline::Network),
        },
        ureq::Error::ConnectionFailed => offline(Offline::Network),
        ureq::Error::BodyExceedsLimit(_) => NetError::TooLarge { host, limit },
        ureq::Error::Tls(_)
        | ureq::Error::Rustls(_)
        | ureq::Error::Pem(_)
        | ureq::Error::TlsRequired => NetError::Tls { host, detail },
        ureq::Error::TooManyRedirects | ureq::Error::RedirectFailed => NetError::BadResponse {
            host,
            failure: "too-many-redirects",
            detail,
        },
        ureq::Error::Protocol(_) | ureq::Error::LargeResponseHeader(..) if probe => {
            offline(Offline::Network)
        }
        ureq::Error::Protocol(_) | ureq::Error::LargeResponseHeader(..) => NetError::BadResponse {
            host,
            failure: "bad-response",
            detail,
        },
        ureq::Error::RequireHttpsOnly(_) => NetError::Refused {
            failure: "insecure-url",
            detail,
        },
        _ => NetError::BadResponse {
            host,
            failure: "attempt-failed",
            detail,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::GITHUB_API;
    use std::time::Duration;

    #[test]
    fn every_content_encoding_is_checked_before_reading_the_success_body() {
        let request = Request::get(
            GITHUB_API,
            "https://api.github.com/",
            1,
            Duration::from_secs(1),
        );
        let answer = ureq::http::Response::builder()
            .status(200)
            .header("content-encoding", "identity")
            .header("content-encoding", "gzip")
            .body(ureq::Body::builder().data("abc"))
            .expect("a response with a body longer than the limit");

        let error = read_response(answer, &request).expect_err("unsupported content encoding");
        assert!(
            matches!(
                error,
                NetError::BadResponse {
                    failure: "content-encoding",
                    ..
                }
            ),
            "{error:?}"
        );
    }

    #[test]
    fn tls_required_is_a_tls_failure() {
        let request = Request::get(
            GITHUB_API,
            "https://api.github.com/",
            1,
            Duration::from_secs(1),
        );
        let error = failure(&request, ureq::Error::TlsRequired);
        assert!(
            matches!(
                error,
                NetError::Tls {
                    host: "api.github.com",
                    ..
                }
            ),
            "{error:?}"
        );
    }

    #[test]
    fn jev_probe_uses_direct_https_and_the_native_body_cap() {
        let transport = HttpsTransport::new();
        assert!(transport.agent.config().https_only());
        assert!(transport.agent.config().proxy().is_none());
        assert_eq!(transport.agent.config().max_redirects(), 0);
        assert!(!transport.agent.config().http_status_as_error());
        assert!(log::STATIC_MAX_LEVEL <= log::LevelFilter::Info);

        let request = jev_probe::request(&crate::net::Token::new("fixture-key").unwrap());
        let exact = vec![b'x'; request.limit as usize];
        let answer = ureq::http::Response::builder()
            .status(200)
            .body(ureq::Body::builder().data(exact))
            .unwrap();
        assert_eq!(
            read_response(answer, &request).unwrap().body.len() as u64,
            request.limit
        );

        let oversized = vec![b'x'; request.limit as usize + 1];
        let answer = ureq::http::Response::builder()
            .status(200)
            .body(ureq::Body::builder().data(oversized))
            .unwrap();
        assert!(matches!(
            read_response(answer, &request),
            Err(NetError::TooLarge { .. })
        ));
    }

    #[test]
    fn jev_probe_tls_and_network_diagnostics_are_typed_and_redacted() {
        let request = jev_probe::request(&crate::net::Token::new("fixture-key").unwrap());
        let error = rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
        for error in [
            ureq::Error::Rustls(error.clone()),
            ureq::Error::Io(io::Error::new(io::ErrorKind::InvalidData, error)),
        ] {
            assert!(matches!(
                failure(&request, error),
                NetError::TlsCertificate { .. }
            ));
        }
        let trust = ureq::Error::Rustls(rustls::Error::General("fixture-key".into()));
        assert!(matches!(
            failure(&request, trust),
            NetError::TlsTrust { .. }
        ));
        let network = ureq::Error::Io(io::Error::new(
            io::ErrorKind::ConnectionReset,
            "fixture-key",
        ));
        assert!(!format!("{:?}", failure(&request, network)).contains("fixture-key"));
    }
}
