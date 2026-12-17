//! GitHub release selection and evidence for a source check.
//!
//! A check creates one [Selector], calls [Selector::observe], verifies content at the
//! advertised ref, then calls [Selector::confirm] before storing its records. Transport
//! and immutable blob storage are supplied by the caller.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use chrono::{DateTime, SecondsFormat, Utc};
use regex::Regex;
use serde::Serialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::lease_document::{json_tokens, ordered_wtf8_members, source_decode_reason};
use crate::review::json::{canonical, sha256_hex};

use super::{CheckClock, SourceSpec, model};

#[cfg(test)]
mod tests;

const CANDIDATE_LIMIT: usize = 20;
const PER_PAGE: usize = 100;
const REQUEST_LIMIT: usize = 42;
pub(super) const RESPONSE_LIMIT: usize = 8 << 20;
const TOTAL_LIMIT: usize = 32 << 20;
const NOTES_LIMIT: usize = 64 << 10;
pub(super) const ROW_LIMIT: usize = 100_000;
pub(super) const ADVERTISEMENT_LIMIT: usize = 16 << 20;
pub(super) const ADVERTISEMENT_TIMEOUT: Duration = Duration::from_secs(60);
pub(super) const API_HEADERS: [(&str, &str); 2] = [
    ("Accept", "application/vnd.github+json"),
    ("X-GitHub-Api-Version", "2022-11-28"),
];

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Identifier<'a> {
    Numeric(u64),
    Text(&'a str),
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Precedence<'a> {
    Prerelease(Vec<Identifier<'a>>),
    Stable,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Version<'a> {
    pub(super) core: [u64; 3],
    precedence: Precedence<'a>,
}

pub(super) fn version_of<'a>(tag: &'a str, prefix: &str) -> Option<Version<'a>> {
    let version = tag.strip_prefix(prefix)?;
    let version = version.strip_prefix('v').unwrap_or(version);
    let valid_identifier = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    };
    let number = |part: &str| {
        (part == "0"
            || (!part.is_empty()
                && part.len() <= 18
                && !part.starts_with('0')
                && part.bytes().all(|byte| byte.is_ascii_digit())))
        .then(|| part.parse::<u64>().expect("bounded decimal identifier"))
    };
    let (version, build) = version
        .split_once('+')
        .map_or((version, None), |(a, b)| (a, Some(b)));
    if build.is_some_and(|text| !text.split('.').all(valid_identifier)) {
        return None;
    }
    let (core, pre) = version
        .split_once('-')
        .map_or((version, None), |(a, b)| (a, Some(b)));
    let mut parts = core.split('.');
    let core = [
        number(parts.next()?)?,
        number(parts.next()?)?,
        number(parts.next()?)?,
    ];
    if parts.next().is_some() {
        return None;
    }
    let precedence = match pre {
        None => Precedence::Stable,
        Some(text) => Precedence::Prerelease(
            text.split('.')
                .map(|part| {
                    if !valid_identifier(part) {
                        return None;
                    }
                    if part.bytes().all(|byte| byte.is_ascii_digit()) {
                        number(part).map(Identifier::Numeric)
                    } else {
                        Some(Identifier::Text(part))
                    }
                })
                .collect::<Option<_>>()?,
        ),
    };
    Some(Version { core, precedence })
}

/// Options for the injected HTTP reader. Use an unauthenticated JSON GET and
/// report redirects as `moved`. Enforce the time and byte limits while reading.
pub struct MetadataRequest<'a> {
    pub url: &'a str,
    pub headers: &'static [(&'static str, &'static str)],
    pub timeout: Duration,
    pub max_bytes: usize,
}

/// Closed code from the source check transport, with the HTTP status and retry time if known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpFailure {
    pub code: &'static str,
    pub http: Option<u16>,
    pub retry_after: Option<DateTime<Utc>>,
}

/// Exact stdout of a complete tags-only ref advertisement, with its observation window.
pub struct Advertisement {
    pub raw: Vec<u8>,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdvertisementFailure {
    Failed,
    Timeout,
    Overflow,
    Malformed,
}

/// The selector makes every request through this interface. Implementations enforce the
/// source transport policy. Enforce the advertisement byte limit during collection.
pub trait ReleaseTransport {
    fn advertise_tags(
        &mut self,
        git_url: &str,
        timeout: Duration,
        max_bytes: usize,
        max_rows: usize,
    ) -> Result<Advertisement, AdvertisementFailure>;

    /// Return the original JSON bytes on success and a closed failure code otherwise.
    fn get(&mut self, request: MetadataRequest<'_>) -> Result<Vec<u8>, HttpFailure>;
}

/// Store immutable bytes and return their bare lowercase SHA-256 address.
pub type BlobWriter<'a> = dyn FnMut(&[u8]) -> io::Result<String> + 'a;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IncompleteReason {
    BudgetExhausted,
    CandidateLimit,
    InvalidMetadata,
    PublishedTimeUnknown,
    FullListing,
    AdvertisementTooLarge,
}

impl IncompleteReason {
    /// Persisted selection reason. An incomplete selection uses the check problem
    /// `selection-incomplete`, with this reason retained in the evidence.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BudgetExhausted => "budget-exhausted",
            Self::CandidateLimit => "candidate-limit",
            Self::InvalidMetadata => "release-metadata-invalid",
            Self::PublishedTimeUnknown => "published-time-unknown",
            Self::FullListing => "short-list-full-page",
            Self::AdvertisementTooLarge => "advertisement-too-large",
        }
    }
}

#[derive(Debug)]
pub enum SelectionError {
    Changed,
    Incomplete(IncompleteReason),
    Advertisement(AdvertisementFailure),
    Http(HttpFailure),
    Storage(io::Error),
}

#[derive(Clone, Serialize, PartialEq, Eq)]
pub struct ReleaseFields {
    pub id: u64,
    pub tag: String,
    pub draft: bool,
    pub prerelease: bool,
    pub created_at: String,
    pub published_at: Option<String>,
    pub updated_at: Option<String>,
    pub html_url: String,
    /// "null" or "present". Empty notes have a digest and are present.
    pub body: &'static str,
    pub notes_bytes: usize,
    pub notes_sha256: Option<String>,
}

impl ReleaseFields {
    pub fn metadata_digest(&self) -> String {
        digest(&json!(self))
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Metadata {
    fields: ReleaseFields,
    notes: Option<Vec<u8>>,
}

fn release_fields(text: &str) -> Option<Metadata> {
    static TIME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z\z").unwrap()
    });
    const FIELDS: &[&[u8]] = &[
        b"id",
        b"tag_name",
        b"draft",
        b"prerelease",
        b"created_at",
        b"published_at",
        b"updated_at",
        b"html_url",
        b"body",
    ];
    let data = Value::Object(
        ordered_wtf8_members(text)?
            .into_iter()
            .filter(|(key, _)| FIELDS.contains(&key.as_ref()))
            .map(|(key, raw)| {
                Some((
                    std::str::from_utf8(&key).ok()?.to_owned(),
                    serde_json::from_str(raw).ok()?,
                ))
            })
            .collect::<Option<_>>()?,
    );
    fn valid_text(text: &str, max: usize) -> bool {
        text.chars().count() <= max && !text.chars().any(|c| c < '!' || c == '\u{7f}')
    }
    fn nullable_text(value: &Value) -> Option<Option<&str>> {
        if value.is_null() {
            Some(None)
        } else {
            value.as_str().map(Some)
        }
    }
    let id = data["id"]
        .as_u64()
        .filter(|id| (1..10_u64.pow(15)).contains(id))?;
    let tag = data["tag_name"]
        .as_str()
        .filter(|tag| !tag.is_empty() && valid_text(tag, 255))?;
    let created = data["created_at"]
        .as_str()
        .filter(|time| TIME.is_match(time))?;
    let published = nullable_text(&data["published_at"])?;
    let updated = nullable_text(&data["updated_at"])?;
    if [published, updated]
        .into_iter()
        .flatten()
        .any(|time| !TIME.is_match(time))
    {
        return None;
    }
    let url = data["html_url"]
        .as_str()
        .filter(|url| url.starts_with("https://") && valid_text(url, 2000))?;
    let notes = nullable_text(&data["body"])?.map(|text| text.as_bytes().to_vec());
    Some(Metadata {
        fields: ReleaseFields {
            id,
            tag: tag.into(),
            draft: data["draft"].as_bool()?,
            prerelease: data["prerelease"].as_bool()?,
            created_at: created.into(),
            published_at: published.map(str::to_owned),
            updated_at: updated.map(str::to_owned),
            html_url: url.into(),
            body: if notes.is_some() { "present" } else { "null" },
            notes_bytes: notes.as_ref().map_or(0, Vec::len),
            notes_sha256: notes.as_deref().map(sha256_hex),
        },
        notes,
    })
}

#[derive(Serialize, PartialEq, Eq, Clone)]
struct TagRef {
    object: String,
    peeled: Option<String>,
}

pub(super) fn parse_refs(
    raw: &[u8],
    tags_only: bool,
) -> Result<BTreeMap<&str, &str>, AdvertisementFailure> {
    parse_refs_with_limit(raw, tags_only, ROW_LIMIT)
}

pub(super) fn parse_refs_with_limit(
    raw: &[u8],
    tags_only: bool,
    row_limit: usize,
) -> Result<BTreeMap<&str, &str>, AdvertisementFailure> {
    use AdvertisementFailure::{Malformed, Overflow};
    if raw.is_empty() {
        return Ok(BTreeMap::new());
    }
    let text = std::str::from_utf8(raw)
        .ok()
        .and_then(|text| text.strip_suffix('\n'))
        .ok_or(Malformed)?;
    let rows = text.bytes().filter(|&byte| byte == b'\n').count() + 1;
    if rows > row_limit {
        return Err(Overflow);
    }
    let mut refs = BTreeMap::new();
    let mut width = None;
    for line in text.split('\n') {
        let (oid, name) = line
            .strip_suffix('\r')
            .unwrap_or(line)
            .split_once('\t')
            .ok_or(Malformed)?;
        let valid_ref = name.strip_prefix("refs/").is_some_and(|rest| {
            (1..=1000).contains(&rest.chars().count())
                && !rest.chars().any(|c| c < '!' || c == '\u{7f}')
        });
        if !matches!(oid.len(), 40 | 64)
            || !model::hex(oid, oid.len())
            || oid.len() != *width.get_or_insert(oid.len())
            || !(valid_ref || name == "HEAD")
            || (tags_only && !name.starts_with("refs/tags/"))
            || refs.insert(name, oid).is_some()
        {
            return Err(Malformed);
        }
    }
    if refs.keys().any(|name| {
        name.strip_suffix("^{}")
            .is_some_and(|unpeeled| !refs.contains_key(unpeeled))
    }) {
        return Err(Malformed);
    }
    Ok(refs)
}

fn tag_map(raw: &[u8], prefix: &str) -> Result<(usize, BTreeMap<String, TagRef>), SelectionError> {
    let refs = parse_refs(raw, true).map_err(SelectionError::Advertisement)?;
    let mut tags = BTreeMap::new();
    for (&name, &oid) in &refs {
        let tag = &name["refs/tags/".len()..];
        if !tag.ends_with("^{}") && tag.starts_with(prefix) {
            let peeled = refs
                .get(format!("{name}^{{}}").as_str())
                .map(|oid| (*oid).to_owned());
            tags.insert(
                tag.to_owned(),
                TagRef {
                    object: oid.into(),
                    peeled,
                },
            );
        }
    }
    Ok((refs.len(), tags))
}

/// Identity from the previously verified snapshot. `tag_object` is present for annotated tags.
#[derive(Clone, Copy)]
pub struct PriorRelease<'a> {
    pub tag: &'a str,
    pub commit: Option<&'a str>,
    pub tag_object: Option<&'a str>,
}

/// Candidate established by the first ref, metadata and by-ID reads.
pub struct SelectedRelease<'a> {
    pub fields: &'a ReleaseFields,
    pub notes: Option<&'a [u8]>,
    /// The object advertised for this ref, including for a lightweight tag.
    pub tag_object: &'a str,
    pub peeled_commit: Option<&'a str>,
}

impl SelectedRelease<'_> {
    pub fn commit(&self) -> &str {
        self.peeled_commit.unwrap_or(self.tag_object)
    }

    pub fn tag_moved(&self, prior: PriorRelease<'_>) -> bool {
        prior.tag == self.fields.tag
            && (prior.commit != Some(self.commit())
                || prior.tag_object != self.peeled_commit.map(|_| self.tag_object))
    }

    /// An oversized winner is unverified. The observer records it without fetching
    /// content, confirming, or storing the notes as a release observation.
    pub fn notes_too_large(&self) -> bool {
        self.fields.notes_bytes > NOTES_LIMIT
    }
}

#[derive(Serialize)]
struct Original {
    endpoint: String,
    status: u16,
    bytes: usize,
    sha256: Option<String>,
    chunks: Vec<String>,
}

#[derive(Serialize)]
struct AdvertisementOriginal {
    round: &'static str,
    chunks: Vec<String>,
}

#[derive(Serialize)]
struct RefRound {
    round: &'static str,
    started_at: String,
    ended_at: String,
    bytes: usize,
    rows: usize,
    raw_sha256: String,
    relevant_map_sha256: String,
}

#[derive(Clone, Serialize)]
struct ReadEvidence {
    status: u16,
    identity: String,
    response_sha256: Option<String>,
}

struct Visit {
    tag: String,
    initial: ReadEvidence,
    confirmation: Option<ReadEvidence>,
    metadata: Option<Metadata>,
    exclusion: Option<&'static str>,
}

#[derive(Serialize)]
struct Exclusion {
    tag: String,
    reason: &'static str,
}

/// Content and the stored release observation for a confirmed candidate. Use the fetched
/// identity here even if it disagrees with the advertised tag.
pub struct ContentEvidence<'a> {
    pub commit: &'a str,
    pub tree: &'a str,
    pub release_observation_digest: &'a str,
}

/// The observer's disposition of a selection attempt.
pub enum SelectionOutcome<'a> {
    LatestObserved(ContentEvidence<'a>),
    Unverified(ContentEvidence<'a>),
    NotesTooLarge,
    NoMatchingRelease,
    Failed(&'a SelectionError),
    /// An upstream failure outside selection, such as a failed content fetch.
    Unavailable,
}

pub struct SelectorOptions<'a> {
    /// Trusted API origin. Normally `https://api.github.com`.
    pub api_base: &'a str,
    pub git_url: &'a str,
    pub deadline: Instant,
    pub http_timeout: Duration,
}

/// One release selection attempt. Use a new selector for each check. After an error,
/// produce the partial evidence with [Self::record] and stop the attempt.
pub struct Selector<'a> {
    spec: &'a SourceSpec,
    options: SelectorOptions<'a>,
    transport: &'a mut dyn ReleaseTransport,
    put_blob: &'a mut BlobWriter<'a>,
    clock: &'a dyn CheckClock,
    repo_api: String,
    started_at: String,
    started: Instant,
    requests: usize,
    bytes: usize,
    relevant: BTreeMap<String, TagRef>,
    exclusions: Vec<Exclusion>,
    order: Option<&'static str>,
    tag_disappeared: bool,
    visits: Vec<Visit>,
    short_list: bool,
    listing: Vec<Metadata>,
    selected: Option<usize>,
    by_id: Vec<ReadEvidence>,
    ref_rounds: Vec<RefRound>,
    advertisements: Vec<AdvertisementOriginal>,
    originals: Vec<Original>,
    complete: bool,
}

impl<'a> Selector<'a> {
    /// Returns `None` for a source that does not track GitHub releases.
    pub fn new(
        spec: &'a SourceSpec,
        options: SelectorOptions<'a>,
        transport: &'a mut dyn ReleaseTransport,
        put_blob: &'a mut BlobWriter<'a>,
        clock: &'a dyn CheckClock,
    ) -> Option<Self> {
        if spec.track() != "release" {
            return None;
        }
        let repository = spec.locator().strip_prefix("https://github.com/")?;
        let repo_api = format!(
            "{}/repos/{repository}",
            options.api_base.trim_end_matches('/')
        );
        Some(Self {
            spec,
            options,
            transport,
            put_blob,
            clock,
            repo_api,
            started_at: wall_time(clock.now()),
            started: clock.monotonic(),
            requests: 0,
            bytes: 0,
            relevant: BTreeMap::new(),
            exclusions: Vec::new(),
            order: None,
            tag_disappeared: false,
            visits: Vec::new(),
            short_list: false,
            listing: Vec::new(),
            selected: None,
            by_id: Vec::new(),
            ref_rounds: Vec::new(),
            advertisements: Vec::new(),
            originals: Vec::new(),
            complete: false,
        })
    }

    /// Remaining monotonic budget shared by all reads and the observer's content verification.
    pub fn remaining(&self) -> Duration {
        self.options
            .deadline
            .saturating_duration_since(self.clock.monotonic())
    }

    /// Whether the previous matching tag was absent from the first ref advertisement.
    pub fn tag_disappeared(&self) -> bool {
        self.tag_disappeared
    }

    /// First ref and metadata reads, including a by-ID check of the chosen release.
    /// Call [Self::confirm] even when the result is `None`.
    pub fn observe(
        &mut self,
        prior_tag: Option<&str>,
    ) -> Result<Option<SelectedRelease<'_>>, SelectionError> {
        self.relevant = self.advertise("R0")?;
        let (prefix, channel, order) = self.spec.release_policy();
        let mut matching = Vec::new();
        for tag in self.relevant.keys() {
            let version = version_of(tag, prefix);
            if channel == "stable"
                && version
                    .as_ref()
                    .is_some_and(|version| matches!(version.precedence, Precedence::Prerelease(_)))
            {
                self.exclusions.push(Exclusion {
                    tag: tag.clone(),
                    reason: "prerelease-version",
                });
            } else {
                matching.push((tag.clone(), version));
            }
        }
        let semver = order == "semver"
            || (order == "auto" && matching.iter().all(|(_, version)| version.is_some()));
        self.order = Some(if semver { "semver" } else { "published" });
        if semver {
            matching.retain(|(tag, version)| {
                if version.is_none() {
                    self.exclusions.push(Exclusion {
                        tag: tag.clone(),
                        reason: "not-semver",
                    });
                }
                version.is_some()
            });
            matching.sort_by(|(a, av), (b, bv)| bv.cmp(av).then_with(|| a.cmp(b)));
        }
        self.tag_disappeared = prior_tag
            .is_some_and(|tag| tag.starts_with(prefix) && !self.relevant.contains_key(tag));
        self.short_list = !semver && matching.len() > CANDIDATE_LIMIT;
        let ranked: Vec<_> = matching.into_iter().map(|(tag, _)| tag).collect();
        let matching_count = ranked.len();
        if self.short_list {
            self.observe_short_list(ranked.into_iter())?;
        } else {
            for tag in ranked.into_iter().take(CANDIDATE_LIMIT) {
                let (initial, metadata) = self.metadata(&tag_endpoint(&tag), &tag)?;
                let exclusion = self.exclusion(metadata.as_ref());
                self.visits.push(Visit {
                    tag,
                    initial,
                    confirmation: None,
                    metadata,
                    exclusion,
                });
                if semver && exclusion.is_none() {
                    self.selected = Some(self.visits.len() - 1);
                    break;
                }
            }
            if semver && self.selected.is_none() && matching_count > CANDIDATE_LIMIT {
                return Err(SelectionError::Incomplete(IncompleteReason::CandidateLimit));
            }
        }
        if !semver {
            self.choose_published()?;
        }
        self.read_by_id()?;
        Ok(self.selected())
    }

    /// Repeat the visited metadata and selected by-ID reads, then compare the relevant refs.
    pub fn confirm(&mut self) -> Result<(), SelectionError> {
        if self.short_list {
            if self.read_listing()? != self.listing {
                return Err(SelectionError::Changed);
            }
            for visit in &mut self.visits {
                visit.confirmation = Some(visit.initial.clone());
            }
        } else {
            for index in 0..self.visits.len() {
                let tag = self.visits[index].tag.clone();
                let (evidence, metadata) = self.metadata(&tag_endpoint(&tag), &tag)?;
                let visit = &mut self.visits[index];
                let changed = evidence.identity != visit.initial.identity
                    || metadata.as_ref().and_then(|item| item.notes.as_ref())
                        != visit.metadata.as_ref().and_then(|item| item.notes.as_ref());
                visit.confirmation = Some(evidence);
                if changed {
                    return Err(SelectionError::Changed);
                }
            }
        }
        self.read_by_id()?;
        if self.advertise("R1")? != self.relevant {
            return Err(SelectionError::Changed);
        }
        self.complete = true;
        Ok(())
    }

    /// The first candidate, if one was chosen. Compare its identity to the verified
    /// snapshot with [SelectedRelease::tag_moved].
    pub fn selected(&self) -> Option<SelectedRelease<'_>> {
        let visit = &self.visits[self.selected?];
        let metadata = visit.metadata.as_ref()?;
        let reference = &self.relevant[&visit.tag];
        Some(SelectedRelease {
            fields: &metadata.fields,
            notes: metadata.notes.as_deref(),
            tag_object: &reference.object,
            peeled_commit: reference.peeled.as_deref(),
        })
    }

    fn advertise(
        &mut self,
        round: &'static str,
    ) -> Result<BTreeMap<String, TagRef>, SelectionError> {
        let timeout = self.remaining().min(ADVERTISEMENT_TIMEOUT);
        let advertisement = self
            .transport
            .advertise_tags(
                self.options.git_url,
                timeout,
                ADVERTISEMENT_LIMIT,
                ROW_LIMIT,
            )
            .map_err(SelectionError::Advertisement)?;
        if advertisement.raw.len() > ADVERTISEMENT_LIMIT {
            return Err(SelectionError::Incomplete(
                IncompleteReason::AdvertisementTooLarge,
            ));
        }
        let (rows, relevant) = tag_map(&advertisement.raw, self.spec.release_policy().0)?;
        let chunks = self.chunks(&advertisement.raw)?;
        self.advertisements
            .push(AdvertisementOriginal { round, chunks });
        self.ref_rounds.push(RefRound {
            round,
            started_at: wall_time(advertisement.started_at),
            ended_at: wall_time(advertisement.ended_at),
            bytes: advertisement.raw.len(),
            rows,
            raw_sha256: sha256_hex(&advertisement.raw),
            relevant_map_sha256: sha256_hex(canonical(&json!(relevant)).as_bytes()),
        });
        Ok(relevant)
    }

    fn chunks(&mut self, bytes: &[u8]) -> Result<Vec<String>, SelectionError> {
        bytes
            .chunks(RESPONSE_LIMIT)
            .map(|chunk| (self.put_blob)(chunk).map_err(SelectionError::Storage))
            .collect()
    }

    fn get(&mut self, endpoint: &str) -> Result<Vec<u8>, SelectionError> {
        let exhausted = || SelectionError::Incomplete(IncompleteReason::BudgetExhausted);
        let left = TOTAL_LIMIT.saturating_sub(self.bytes);
        let remaining = self.remaining();
        if self.requests >= REQUEST_LIMIT || left == 0 || remaining.is_zero() {
            return Err(exhausted());
        }
        self.requests += 1;
        let max_bytes = left.min(RESPONSE_LIMIT);
        let result = self.transport.get(MetadataRequest {
            url: &format!("{}{endpoint}", self.repo_api),
            headers: &API_HEADERS,
            max_bytes,
            timeout: self
                .options
                .http_timeout
                .min(remaining)
                .max(Duration::from_millis(1)),
        });
        match result {
            Ok(body) => {
                self.bytes += body.len();
                if body.len() > max_bytes || self.remaining().is_zero() {
                    return Err(exhausted());
                }
                Ok(body)
            }
            Err(error)
                if (error.code == "oversize" && left < RESPONSE_LIMIT)
                    || (error.code == "timeout" && self.remaining().is_zero()) =>
            {
                Err(exhausted())
            }
            Err(error) => Err(SelectionError::Http(error)),
        }
    }

    fn original(
        &mut self,
        endpoint: &str,
        status: u16,
        body: &[u8],
    ) -> Result<Option<String>, SelectionError> {
        let sha256 = (status != 404).then(|| sha256_hex(body));
        let chunks = self.chunks(body)?;
        self.originals.push(Original {
            endpoint: endpoint.into(),
            status,
            bytes: body.len(),
            sha256: sha256.clone(),
            chunks,
        });
        Ok(sha256)
    }

    fn metadata(
        &mut self,
        endpoint: &str,
        tag: &str,
    ) -> Result<(ReadEvidence, Option<Metadata>), SelectionError> {
        let body = match self.get(endpoint) {
            Ok(body) => body,
            Err(SelectionError::Http(error)) if error.code == "not-found" => {
                self.original(endpoint, 404, &[])?;
                return Ok((
                    ReadEvidence {
                        status: 404,
                        identity: digest(&json!({"status": 404})),
                        response_sha256: None,
                    },
                    None,
                ));
            }
            Err(error) => return Err(error),
        };
        let response_sha256 = self.original(endpoint, 200, &body)?;
        let metadata = release_fields(metadata_json(&body)?)
            .filter(|item| item.fields.tag == tag)
            .ok_or_else(invalid_metadata)?;
        let evidence = ReadEvidence {
            status: 200,
            identity: digest(&json!({"status": 200, "fields": metadata.fields})),
            response_sha256,
        };
        Ok((evidence, Some(metadata)))
    }

    fn exclusion(&self, metadata: Option<&Metadata>) -> Option<&'static str> {
        match metadata {
            None => Some("no-public-release"),
            Some(item) if item.fields.draft => Some("draft"),
            Some(item) if self.spec.release_policy().1 == "stable" && item.fields.prerelease => {
                Some("channel")
            }
            Some(_) => None,
        }
    }

    fn read_listing(&mut self) -> Result<Vec<Metadata>, SelectionError> {
        let endpoint = format!("/releases?per_page={PER_PAGE}");
        let body = self.get(&endpoint)?;
        self.original(&endpoint, 200, &body)?;
        let items: Vec<&RawValue> =
            serde_json::from_str(metadata_json(&body)?).map_err(|_| invalid_metadata())?;
        if items.len() >= PER_PAGE {
            return Err(SelectionError::Incomplete(IncompleteReason::FullListing));
        }
        items
            .iter()
            .map(|item| release_fields(item.get()).ok_or_else(invalid_metadata))
            .collect()
    }

    fn observe_short_list(
        &mut self,
        ranked: impl Iterator<Item = String>,
    ) -> Result<(), SelectionError> {
        self.listing = self.read_listing()?;
        let mut by_tag = BTreeMap::new();
        for entry in &self.listing {
            if by_tag.insert(entry.fields.tag.as_str(), entry).is_some() {
                return Err(invalid_metadata());
            }
        }
        for tag in ranked {
            let Some(&metadata) = by_tag.get(tag.as_str()) else {
                continue;
            };
            let exclusion = self.exclusion(Some(metadata));
            let initial = ReadEvidence {
                status: 200,
                identity: digest(&json!({"status": 200, "fields": metadata.fields})),
                response_sha256: None,
            };
            self.visits.push(Visit {
                tag,
                initial,
                confirmation: None,
                metadata: Some(metadata.clone()),
                exclusion,
            });
        }
        Ok(())
    }

    fn choose_published(&mut self) -> Result<(), SelectionError> {
        let mut best = None;
        for (index, visit) in self.visits.iter().enumerate() {
            if visit.exclusion.is_some() {
                continue;
            }
            let fields = &visit
                .metadata
                .as_ref()
                .expect("eligible release metadata")
                .fields;
            let time = fields
                .published_at
                .as_deref()
                .ok_or(SelectionError::Incomplete(
                    IncompleteReason::PublishedTimeUnknown,
                ))?;
            let rank = (time, fields.id);
            // Published candidates are visited in tag byte order, and ties keep the first.
            if best.is_none_or(|(_, previous)| rank > previous) {
                best = Some((index, rank));
            }
        }
        self.selected = best.map(|(index, _)| index);
        Ok(())
    }

    fn read_by_id(&mut self) -> Result<(), SelectionError> {
        let Some(index) = self.selected else {
            return Ok(());
        };
        let visit = &self.visits[index];
        let tag = visit.tag.clone();
        let id = visit
            .metadata
            .as_ref()
            .expect("eligible release metadata")
            .fields
            .id;
        let (evidence, metadata) = self.metadata(&format!("/releases/{id}"), &tag)?;
        if metadata != self.visits[index].metadata {
            return Err(SelectionError::Changed);
        }
        self.by_id.push(evidence);
        Ok(())
    }

    /// Store the selected notes and return ReleaseObservationV1 for the observer to
    /// persist. Call after successful confirmation of a candidate within the notes limit.
    pub fn release_observation_record(&mut self) -> Result<Option<Value>, SelectionError> {
        let Some(index) = self.selected else {
            return Ok(None);
        };
        let visit = &self.visits[index];
        let metadata = visit.metadata.as_ref().expect("eligible release metadata");
        let fields = &metadata.fields;
        let notes = metadata
            .notes
            .as_deref()
            .map(|notes| {
                (self.put_blob)(notes).map(|sha| json!({"bytes": notes.len(), "sha256": sha}))
            })
            .transpose()
            .map_err(SelectionError::Storage)?;
        let by_tag: Vec<_> = std::iter::once(&visit.initial)
            .chain(visit.confirmation.iter())
            .map(|item| &item.response_sha256)
            .collect();
        let by_id: Vec<_> = self
            .by_id
            .iter()
            .map(|item| &item.response_sha256)
            .collect();
        Ok(Some(json!({
            "version": 1, "kind": "oah-release-observation", "repository": self.spec.locator(),
            "spec_digest": self.spec.spec_digest, "release_id": fields.id, "tag": fields.tag,
            "draft": fields.draft, "prerelease": fields.prerelease, "created_at": fields.created_at,
            "published_at": fields.published_at, "updated_at": fields.updated_at, "html_url": fields.html_url,
            "body": fields.body, "notes": notes, "metadata_digest": fields.metadata_digest(),
            "observations": {"by_tag": by_tag, "by_id": by_id},
        })))
    }

    /// Return ReleaseSelectionV2, including partial evidence for attempts that failed.
    pub fn record(&self, outcome: SelectionOutcome<'_>) -> Value {
        let disappeared = self.tag_disappeared.then_some("tag-disappeared");
        let (outcome, reason, content) = match outcome {
            SelectionOutcome::LatestObserved(content) => {
                ("latest-observed", disappeared, Some(content))
            }
            SelectionOutcome::Unverified(content) => ("unverified", disappeared, Some(content)),
            SelectionOutcome::NotesTooLarge => {
                ("unverified", Some("release-notes-too-large"), None)
            }
            SelectionOutcome::NoMatchingRelease => ("no-matching-release", disappeared, None),
            SelectionOutcome::Failed(SelectionError::Incomplete(reason)) => {
                ("selection-incomplete", Some(reason.as_str()), None)
            }
            SelectionOutcome::Failed(SelectionError::Changed) => {
                ("changed-during-check", disappeared, None)
            }
            SelectionOutcome::Failed(_) | SelectionOutcome::Unavailable => {
                ("unavailable", disappeared, None)
            }
        };
        let (prefix, channel, order) = self.spec.release_policy();
        let mut excluded: Vec<_> = self.exclusions.iter().collect();
        excluded.sort_by(|a, b| a.tag.cmp(&b.tag));
        let candidates: Vec<_> = self.visits.iter().map(|visit| {
            let tag = &self.relevant[&visit.tag];
            json!({
                "tag": visit.tag, "sort_key": &visit.tag[prefix.len()..], "tag_object": tag.object,
                "peeled_commit": tag.peeled, "eligibility": if visit.exclusion.is_some() { "excluded" } else { "eligible" },
                "exclusion_reason": visit.exclusion, "metadata_M0": visit.initial, "metadata_M1": visit.confirmation,
            })
        }).collect();
        let selected = self.selected().filter(|_| matches!(outcome, "latest-observed" | "unverified")).map(|visit| {
            json!({
                "tag": visit.fields.tag, "release_id": visit.fields.id, "tag_object": visit.tag_object,
                "peeled_commit": visit.peeled_commit,
                "release_observation_digest": content.as_ref().map(|item| item.release_observation_digest),
                "fetched_commit": content.as_ref().map(|item| item.commit),
                "tree_digest": content.as_ref().map(|item| item.tree),
            })
        });
        let refs: BTreeSet<_> = self
            .advertisements
            .iter()
            .flat_map(|item| &item.chunks)
            .collect();
        json!({
            "version": 2, "kind": "oah-release-selection", "source_registration": self.spec.registration,
            "spec_digest": self.spec.spec_digest,
            "policy": {"version": model::SELECTION, "release_order": order, "effective_order": self.order,
                "tag_prefix": prefix, "channel": channel, "universe_kind": if self.short_list { "short-list" } else { "tags" }},
            "universe": {"matching_count": self.relevant.len() - excluded.len(), "syntactic_exclusions_count": excluded.len(),
                "exclusions_digest": digest(&json!(excluded)), "canonical_refs_digest": digest(&json!(self.relevant)),
                "advertisement_blob_refs": refs, "completeness": if self.complete { "observed-complete" } else { "incomplete" }},
            "ref_observations": self.ref_rounds, "candidates": candidates, "selected": selected,
            "originals": {"advertisements": self.advertisements, "metadata": self.originals},
            "budget": {"candidate_limit": if self.short_list { PER_PAGE - 1 } else { CANDIDATE_LIMIT },
                "request_limit": REQUEST_LIMIT, "response_bytes_limit": RESPONSE_LIMIT, "total_http_bytes_limit": TOTAL_LIMIT,
                "requests_used": self.requests, "bytes_used": self.bytes, "deadline_remaining": rounded(self.remaining())},
            "window": {"started_at": self.started_at, "ended_at": wall_time(self.clock.now()),
                "elapsed_monotonic": rounded(self.clock.monotonic().saturating_duration_since(self.started))},
            "outcome": outcome, "reason": reason, "residual_windows":
                "ref advertisements and REST reads are separate observations over an interval; changes that revert between reads, hidden drafts and changes after the last read are not observable",
        })
    }
}

fn invalid_metadata() -> SelectionError {
    SelectionError::Incomplete(IncompleteReason::InvalidMetadata)
}

fn metadata_json(body: &[u8]) -> Result<&str, SelectionError> {
    let text = std::str::from_utf8(body).map_err(|_| invalid_metadata())?;
    if source_decode_reason(text).is_some() {
        return Err(invalid_metadata());
    }
    let mut containers = 0;
    for token in json_tokens(text) {
        match token {
            "}" | "]" => containers -= 1,
            ":" | "," => (),
            _ if containers == 32 => return Err(invalid_metadata()),
            "{" | "[" => containers += 1,
            _ => (),
        }
    }
    Ok(text)
}

pub(super) fn tag_endpoint(tag: &str) -> String {
    let mut endpoint = String::from("/releases/tags/");
    for byte in tag.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            endpoint.push(char::from(byte));
        } else {
            write!(endpoint, "%{byte:02X}").expect("writing to a string");
        }
    }
    endpoint
}

pub(super) fn digest(value: &Value) -> String {
    format!("sha256:{}", sha256_hex(canonical(value).as_bytes()))
}

fn wall_time(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Secs, false)
}

fn rounded(duration: Duration) -> f64 {
    format!("{:.3}", duration.as_secs_f64())
        .parse()
        .expect("decimal duration")
}
