//! The wiki index's three local Ollama requests. Only the model spelling and a
//! fixed sentence leave the caller. The general HTTPS client stays separate.
//!
//! Responses use [the metadata decoder's strict UTF-8 JSON profile](super::wiki_ollama_metadata),
//! excluding Python's non-finite extensions, out-of-range numbers, lone surrogates
//! and excessive nesting. Errors omit Python's messages, response data and
//! underlying network diagnostics.
//!
//! HTTP framing follows `ureq`. An incomplete `Content-Length` body yields
//! `OAH_WIKI_INDEX_OLLAMA_DOWN`. Released Python can process the bytes received
//! before EOF. Rust accepted 101 response headers in loopback comparisons.
//! Python enforces a 100-header limit. Both handled `100 Continue` before
//! `200 OK`. Rust also continued past `103 Early Hints`. Python reported
//! `OAH_WIKI_INDEX_OLLAMA_DOWN` for the 101 headers and the `103` reply.
//!
//! The typed endpoint accepts literal IPv4 loopback or unscoped `::1` with a
//! nonzero port. IPv4-mapped IPv6 loopback and port zero yield
//! `OAH_WIKI_INDEX_NOT_LOCAL`. Released Python accepted the mapped address in
//! the tested CPython versions and reported `OAH_WIKI_INDEX_OLLAMA_DOWN` after
//! a port-zero connection failed. Public URL normalization belongs to the
//! future routing layer.

use std::{net::SocketAddr, time::Duration};

#[cfg(any(target_os = "macos", windows))]
use super::wiki_ollama_metadata::ListedModel;
use super::wiki_ollama_metadata::{self as metadata, CheckedModel, MetadataError};
use ureq::{Agent, Body, config::AutoHeaderValue, http::Response};

const BODY_LIMIT: u64 = 8_388_608;
const PROBE_TEXT: &str = "oah wiki index connection check";

/// Each GET gets its own HTTP budget. The POST has a longer budget for model
/// loading. Callers can shorten the release defaults. Each deadline covers
/// the entire exchange through the body read. Released Python applies a
/// socket timeout.
#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    pub http: Duration,
    pub probe_embed: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            http: Duration::from_secs(5),
            probe_embed: Duration::from_secs(120),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeError {
    InvalidEndpoint,
    Transport,
    Timeout,
    TooLarge,
    HttpStatus(u16),
    EmbedStatus(u16),
    Metadata(MetadataError),
}

impl ProbeError {
    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidEndpoint => "OAH_WIKI_INDEX_NOT_LOCAL",
            Self::Transport | Self::Timeout | Self::TooLarge | Self::HttpStatus(_) => {
                "OAH_WIKI_INDEX_OLLAMA_DOWN"
            }
            Self::EmbedStatus(_) => "OAH_WIKI_INDEX_MODEL_UNUSABLE",
            Self::Metadata(error) => error.code(),
        }
    }
}

impl From<MetadataError> for ProbeError {
    fn from(error: MetadataError) -> Self {
        Self::Metadata(error)
    }
}

impl From<ureq::Error> for ProbeError {
    fn from(error: ureq::Error) -> Self {
        match error {
            ureq::Error::Timeout(_) => Self::Timeout,
            ureq::Error::BodyExceedsLimit(_) => Self::TooLarge,
            _ => Self::Transport,
        }
    }
}

/// A literal loopback endpoint. No URL, host name or request path is configurable.
#[derive(Debug)]
pub struct Ollama(SocketAddr);

impl Ollama {
    pub fn new(endpoint: SocketAddr) -> Result<Self, ProbeError> {
        if endpoint.port() == 0
            || !endpoint.ip().is_loopback()
            || matches!(endpoint, SocketAddr::V6(addr) if addr.scope_id() != 0)
        {
            return Err(ProbeError::InvalidEndpoint);
        }
        Ok(Self(endpoint))
    }

    /// Check the running server, its local listing and the measured vector length in order.
    pub fn checked_model<'a>(
        &self,
        name: &'a str,
        configured: Option<usize>,
        timeouts: Timeouts,
    ) -> Result<CheckedModel<'a>, ProbeError> {
        self.checked_model_with_budget(name, configured, timeouts, Ok)
    }

    pub(super) fn checked_model_with_budget<'a>(
        &self,
        name: &'a str,
        configured: Option<usize>,
        timeouts: Timeouts,
        budget: impl Fn(Duration) -> Result<Duration, ProbeError>,
    ) -> Result<CheckedModel<'a>, ProbeError> {
        let agent = agent(timeouts.http);
        let base = format!("http://{}", self.0);
        let get = |path: &str| {
            let response = agent
                .get(format!("{base}{path}"))
                .config()
                .timeout_global(Some(budget(timeouts.http.min(Timeouts::default().http))?))
                .build()
                .call()?;
            body(response, ProbeError::HttpStatus)
        };

        let version = metadata::version(&get("/api/version")?)?;
        // The release validates the name after version and before the tags request.
        metadata::model_names(name)?;
        let model = metadata::listed_model(name, &get("/api/tags")?)?;
        let payload = serde_json::json!({"model": model.name, "input": PROBE_TEXT});
        let response = agent
            .post(format!("{base}/api/embed"))
            .header("Content-Type", "application/json")
            .config()
            .timeout_global(Some(budget(
                timeouts.probe_embed.min(Timeouts::default().probe_embed),
            )?))
            .build()
            .send(payload.to_string())?;
        let dimensions = metadata::measure(&body(response, ProbeError::EmbedStatus)?, configured)?;
        Ok(CheckedModel {
            version,
            model,
            dimensions,
        })
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn listed_model<'a>(&self, name: &'a str) -> Result<ListedModel<'a>, ProbeError> {
        metadata::model_names(name)?;
        let response = agent(Timeouts::default().http)
            .get(format!("http://{}/api/tags", self.0))
            .call()?;
        Ok(metadata::listed_model(
            name,
            &body(response, ProbeError::HttpStatus)?,
        )?)
    }
}

fn agent(timeout: Duration) -> Agent {
    let config = Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .user_agent(AutoHeaderValue::None)
        .accept("application/json")
        .accept_encoding("identity")
        .timeout_global(Some(timeout.min(Timeouts::default().http)))
        .build();
    Agent::new_with_config(config)
}

fn body(
    mut response: Response<Body>,
    bad_status: fn(u16) -> ProbeError,
) -> Result<Vec<u8>, ProbeError> {
    if !response.status().is_success() {
        return Err(bad_status(response.status().as_u16()));
    }
    response
        .body_mut()
        .with_config()
        .limit(BODY_LIMIT)
        .read_to_vec()
        .map_err(ProbeError::from)
}
