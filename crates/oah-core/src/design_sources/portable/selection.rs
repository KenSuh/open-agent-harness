use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};

use crate::review::json::{canonical, sha256_hex};

use super::super::model::{canonical_release_spec, exact, hex, timestamp};
use super::super::state::decode;
use super::{Original, bare_sha, envelope_id};

const CANDIDATE_LIMIT: usize = 20;
const SHORT_LIST_LIMIT: usize = 99;
pub(super) const REQUEST_LIMIT: usize = 42;
pub(super) const RESPONSE_LIMIT: usize = 8 << 20;
const TOTAL_LIMIT: usize = 32 << 20;
const ADVERTISEMENT_LIMIT: usize = 16 << 20;
const REF_LIMIT: usize = 100_000;
const LISTING: &str = "/releases?per_page=100";
const RESIDUAL: &str = "ref advertisements and REST reads are separate observations over an interval; changes that revert between reads, hidden drafts and changes after the last read are not observable";

const INVALID: &str = "ValueError";
const INCOMPLETE: &str = "Incomplete";
const CHANGED: &str = "Changed";
const REF_ERROR: &str = "RefError";
type Replay<T> = Result<T, &'static str>;

pub(super) fn verify(
    record: &Value,
    spec: &Value,
    observed: &Value,
    release_record: &Value,
    blobs: &BTreeMap<String, Original>,
) -> Replay<()> {
    if !exact(
        record,
        &[
            "version",
            "kind",
            "source_registration",
            "spec_digest",
            "policy",
            "universe",
            "ref_observations",
            "candidates",
            "selected",
            "originals",
            "budget",
            "window",
            "outcome",
            "reason",
            "residual_windows",
        ],
    ) || record["version"].as_f64() != Some(2.0)
        || record["kind"] != "oah-release-selection"
    {
        return Err(INVALID);
    }
    let token = record["source_registration"]
        .as_str()
        .filter(|s| hex(s, 32))
        .ok_or(INVALID)?;
    let originals = &record["originals"];
    if !exact(originals, &["advertisements", "metadata"]) {
        return Err(INVALID);
    }
    let advertisements = originals["advertisements"]
        .as_array()
        .filter(|items| items.len() == 2)
        .ok_or(INVALID)?;
    let metadata = originals["metadata"]
        .as_array()
        .filter(|items| (2..=REQUEST_LIMIT).contains(&items.len()))
        .ok_or(INVALID)?;
    let rounds = record["ref_observations"]
        .as_array()
        .filter(|items| items.len() == 2)
        .ok_or(INVALID)?;
    if rounds.iter().any(|row| {
        !exact(
            row,
            &[
                "round",
                "started_at",
                "ended_at",
                "bytes",
                "rows",
                "raw_sha256",
                "relevant_map_sha256",
            ],
        ) || timestamp(&row["started_at"]).is_none()
            || timestamp(&row["ended_at"]).is_none()
    }) {
        return Err(INVALID);
    }
    if !canonical_release_spec(spec).map_err(|_| "SourceError")? {
        return Err(INVALID);
    }
    let window = &record["window"];
    if window
        .as_object()
        .ok_or("TypeError")?
        .get("started_at")
        .is_none()
    {
        return Err("KeyError");
    }
    let prefix = spec["tag_prefix"].as_str().ok_or(INVALID)?;
    let (refs, r0) = advertisement(&advertisements[0], &rounds[0], "R0", prefix, blobs)?;
    let stable = spec["channel"] == "stable";
    let mut excluded = Vec::new();
    let mut ranked = Vec::new();
    for tag in refs.keys() {
        let version = version_of(tag.strip_prefix(prefix).ok_or(INVALID)?);
        if stable
            && version
                .as_ref()
                .is_some_and(|version| matches!(version.1, Stability::Pre(_)))
        {
            excluded.push(json!({"tag": tag, "reason": "prerelease-version"}));
        } else {
            ranked.push((tag, version));
        }
    }
    let semver = spec["release_order"] == "semver"
        || spec["release_order"] == "auto" && ranked.iter().all(|(_, version)| version.is_some());
    if semver {
        ranked.retain(|(tag, version)| {
            if version.is_none() {
                excluded.push(json!({"tag": tag, "reason": "not-semver"}));
            }
            version.is_some()
        });
        ranked.sort_by(|(_, a), (_, b)| b.cmp(a));
    }
    excluded.sort_by(|a, b| a["tag"].as_str().cmp(&b["tag"].as_str()));

    let ranked_count = ranked.len();
    let short_list = !semver && ranked_count > CANDIDATE_LIMIT;
    let mut reader = MetadataReader {
        rows: metadata,
        blobs,
        requests: 0,
        bytes: 0,
    };
    let listing = short_list.then(|| reader.listing()).transpose()?;
    if listing.as_ref().is_some_and(|listing| {
        let tags: BTreeSet<_> = listing
            .iter()
            .filter_map(|row| row["tag"].as_str())
            .collect();
        tags.len() != listing.len()
    }) {
        return Err(INCOMPLETE);
    }
    let mut candidates = Vec::new();
    for (tag, _) in ranked.into_iter().take(if semver {
        CANDIDATE_LIMIT
    } else {
        ranked_count
    }) {
        let response = match &listing {
            Some(listing) => match listing.iter().find(|row| row["tag"] == *tag) {
                Some(fields) => Metadata::found(fields.clone(), None),
                None => continue,
            },
            None => reader.by_tag(tag)?,
        };
        let (eligibility, reason) = response.eligibility(stable);
        candidates.push(Candidate {
            tag,
            reference: &refs[tag],
            m0: response,
            m1: Value::Null,
            eligibility,
            reason,
        });
        if semver && eligibility == "eligible" {
            break;
        }
    }
    let eligible = candidates
        .iter()
        .enumerate()
        .filter(|(_, row)| row.eligibility == "eligible");
    let winner = if semver {
        eligible.map(|(index, _)| index).next()
    } else {
        let mut ranked = Vec::new();
        for (index, row) in eligible {
            let time = row.m0.fields["published_at"].as_str().ok_or(INCOMPLETE)?;
            let id = row.m0.fields["id"].as_u64().ok_or(INVALID)?;
            ranked.push((time, id, Reverse(row.tag), index));
        }
        ranked.into_iter().max().map(|(_, _, _, index)| index)
    };
    if semver && winner.is_none() && ranked_count > CANDIDATE_LIMIT {
        return Err(INCOMPLETE);
    }

    let by_id_0 = winner
        .map(|index| reader.by_id(&candidates[index]))
        .transpose()?;
    if let Some(listing) = listing {
        if reader.listing()? != listing {
            return Err(CHANGED);
        }
        for row in &mut candidates {
            row.m1 = row.m0.observation.clone();
        }
    } else {
        for row in &mut candidates {
            let response = reader.by_tag(row.tag)?;
            if response.observation["identity"] != row.m0.observation["identity"]
                || response.fields != row.m0.fields
            {
                return Err(CHANGED);
            }
            row.m1 = response.observation;
        }
    }
    let by_id_1 = winner
        .map(|index| reader.by_id(&candidates[index]))
        .transpose()?;
    let (again, r1) = advertisement(&advertisements[1], &rounds[1], "R1", prefix, blobs)?;
    if again != refs {
        return Err(CHANGED);
    }
    if reader.requests != metadata.len()
        || !matches!(
            record["outcome"].as_str(),
            Some("latest-observed" | "unverified")
        )
        || !(record["reason"].is_null() || record["reason"] == "tag-disappeared")
    {
        return Err(INVALID);
    }
    let winner = &candidates[winner.ok_or(INVALID)?];
    let fields = &winner.m0.fields;
    let spec_digest = envelope_id(spec);
    let expected_release = json!({
        "version": 1, "kind": "oah-release-observation", "repository": spec["locator"],
        "spec_digest": spec_digest, "release_id": fields["id"], "tag": fields["tag"],
        "draft": fields["draft"], "prerelease": fields["prerelease"], "created_at": fields["created_at"],
        "published_at": fields["published_at"], "updated_at": fields["updated_at"], "html_url": fields["html_url"],
        "body": fields["body"], "notes": (!fields["notes_sha256"].is_null()).then(|| json!({
            "bytes": fields["notes_bytes"], "sha256": fields["notes_sha256"]
        })),
        "metadata_digest": envelope_id(fields), "observations": {
            "by_tag": [winner.m0.observation["response_sha256"], winner.m1["response_sha256"]],
            "by_id": [by_id_0.ok_or(INVALID)?, by_id_1.ok_or(INVALID)?],
        },
    });
    if !json_equal(&expected_release, release_record)
        || fields["id"] != observed["id"]
        || fields["tag"] != observed["tag"]
    {
        return Err(INVALID);
    }
    if !exact(window, &["started_at", "ended_at", "elapsed_monotonic"])
        || timestamp(&window["started_at"]).is_none()
        || timestamp(&window["ended_at"]).is_none()
    {
        return Err(INVALID);
    }
    let deadline = record["budget"]
        .as_object()
        .ok_or("TypeError")?
        .get("deadline_remaining")
        .ok_or("KeyError")?;
    if [deadline, &window["elapsed_monotonic"]]
        .iter()
        .any(|value| {
            value
                .as_f64()
                .is_none_or(|number| !(0.0..=3600.0).contains(&number))
        })
    {
        return Err(INVALID);
    }
    let advertisement_blobs: BTreeSet<_> = advertisements
        .iter()
        .flat_map(|row| row["chunks"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect();
    let expected = json!({
        "version": 2, "kind": "oah-release-selection", "source_registration": token, "spec_digest": spec_digest,
        "policy": { "version": spec["selection_policy"], "release_order": spec["release_order"],
            "effective_order": if semver { "semver" } else { "published" }, "tag_prefix": prefix,
            "channel": spec["channel"], "universe_kind": if short_list { "short-list" } else { "tags" } },
        "universe": { "matching_count": refs.len() - excluded.len(), "syntactic_exclusions_count": excluded.len(),
            "exclusions_digest": envelope_id(&json!(excluded)), "canonical_refs_digest": envelope_id(&json!(refs)),
            "advertisement_blob_refs": advertisement_blobs, "completeness": "observed-complete" },
        "ref_observations": [r0, r1],
        "candidates": candidates.iter().map(|c| json!({
            "tag": c.tag, "sort_key": &c.tag[prefix.len()..], "tag_object": c.reference.object,
            "peeled_commit": c.reference.peeled, "eligibility": c.eligibility, "exclusion_reason": c.reason,
            "metadata_M0": c.m0.observation, "metadata_M1": c.m1,
        })).collect::<Vec<_>>(),
        "selected": { "tag": winner.tag, "release_id": fields["id"],
            "release_observation_digest": observed["release_observation"], "tag_object": winner.reference.object,
            "peeled_commit": winner.reference.peeled, "fetched_commit": observed["commit"], "tree_digest": observed["tree"] },
        "originals": originals,
        "budget": { "candidate_limit": if short_list { SHORT_LIST_LIMIT } else { CANDIDATE_LIMIT },
            "request_limit": REQUEST_LIMIT, "response_bytes_limit": RESPONSE_LIMIT, "total_http_bytes_limit": TOTAL_LIMIT,
            "requests_used": reader.requests, "bytes_used": reader.bytes, "deadline_remaining": deadline },
        "window": window, "outcome": record["outcome"], "reason": record["reason"], "residual_windows": RESIDUAL,
    });
    json_equal(&expected, record).then_some(()).ok_or(INVALID)
}

fn json_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, value)| b.get(key).is_some_and(|other| json_equal(value, other)))
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| json_equal(a, b))
        }
        _ if a.is_f64() || b.is_f64() || a.is_boolean() || b.is_boolean() => {
            let number = |value: &Value| {
                value
                    .as_bool()
                    .map(|b| f64::from(u8::from(b)))
                    .or_else(|| value.as_f64())
            };
            a == b || number(a).zip(number(b)).is_some_and(|(a, b)| a == b)
        }
        _ => a == b,
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct Tag {
    object: String,
    peeled: Option<String>,
}

fn advertisement(
    row: &Value,
    recorded: &Value,
    round: &str,
    prefix: &str,
    blobs: &BTreeMap<String, Original>,
) -> Replay<(BTreeMap<String, Tag>, Value)> {
    if !exact(row, &["round", "chunks"]) || row["round"] != round {
        return Err(INVALID);
    }
    let raw = chunks(&row["chunks"], ADVERTISEMENT_LIMIT, blobs)?;
    let mut refs = BTreeMap::new();
    let mut width = None;
    if !raw.is_empty() {
        let text = std::str::from_utf8(&raw).map_err(|_| REF_ERROR)?;
        for line in text.strip_suffix('\n').ok_or(REF_ERROR)?.split('\n') {
            let (oid, name) = line
                .strip_suffix('\r')
                .unwrap_or(line)
                .split_once('\t')
                .ok_or(REF_ERROR)?;
            let tail = name.strip_prefix("refs/").ok_or(REF_ERROR)?;
            let tag = tail.strip_prefix("tags/").ok_or(REF_ERROR)?;
            if tail.chars().count() > 1000
                || !tail.chars().all(|c| c >= '!' && c != '\u{7f}')
                || !matches!(oid.len(), 40 | 64)
                || !hex(oid, oid.len())
                || *width.get_or_insert(oid.len()) != oid.len()
                || refs.insert(tag, oid).is_some()
                || refs.len() > REF_LIMIT
            {
                return Err(REF_ERROR);
            }
        }
        if refs.keys().any(|name| {
            name.strip_suffix("^{}")
                .is_some_and(|base| !refs.contains_key(base))
        }) {
            return Err(REF_ERROR);
        }
    }
    let tags: BTreeMap<_, _> = refs
        .iter()
        .filter(|(tag, _)| tag.starts_with(prefix) && !tag.ends_with("^{}"))
        .map(|(&tag, &oid)| {
            (
                tag.into(),
                Tag {
                    object: oid.into(),
                    peeled: refs
                        .get(format!("{tag}^{{}}").as_str())
                        .map(|oid| (*oid).into()),
                },
            )
        })
        .collect();
    let observed = json!({
        "round": round, "started_at": recorded["started_at"], "ended_at": recorded["ended_at"],
        "bytes": raw.len(), "rows": refs.len(), "raw_sha256": sha256_hex(&raw),
        "relevant_map_sha256": sha256_hex(canonical(&json!(tags)).as_bytes()),
    });
    Ok((tags, observed))
}

fn chunks(refs: &Value, limit: usize, blobs: &BTreeMap<String, Original>) -> Replay<Vec<u8>> {
    let refs = refs
        .as_array()
        .filter(|refs| refs.len() <= limit.div_ceil(RESPONSE_LIMIT))
        .ok_or(INVALID)?;
    let mut raw = Vec::new();
    for (i, sha) in refs.iter().enumerate() {
        let data = bare_sha(sha)
            .and_then(|sha| blobs.get(sha))
            .map(|blob| &blob.data)
            .ok_or(INVALID)?;
        if data.is_empty()
            || data.len() > RESPONSE_LIMIT
            || raw.len() + data.len() > limit
            || i + 1 < refs.len() && data.len() != RESPONSE_LIMIT
        {
            return Err(INVALID);
        }
        raw.extend(data);
    }
    Ok(raw)
}

struct Candidate<'a> {
    tag: &'a str,
    reference: &'a Tag,
    m0: Metadata,
    m1: Value,
    eligibility: &'static str,
    reason: Option<&'static str>,
}

struct Metadata {
    fields: Value,
    observation: Value,
}

impl Metadata {
    fn found(fields: Value, sha: Option<String>) -> Self {
        let identity = envelope_id(&json!({"status": 200, "fields": fields}));
        Self {
            fields,
            observation: json!({"status": 200, "identity": identity, "response_sha256": sha}),
        }
    }

    fn absent() -> Self {
        let identity = envelope_id(&json!({"status": 404}));
        Self {
            fields: Value::Null,
            observation: json!({"status": 404, "identity": identity, "response_sha256": null}),
        }
    }

    fn eligibility(&self, stable: bool) -> (&'static str, Option<&'static str>) {
        let reason = if self.fields.is_null() {
            "no-public-release"
        } else if self.fields["draft"] == true {
            "draft"
        } else if stable && self.fields["prerelease"] == true {
            "channel"
        } else {
            return ("eligible", None);
        };
        ("excluded", Some(reason))
    }
}

struct MetadataReader<'a> {
    rows: &'a [Value],
    blobs: &'a BTreeMap<String, Original>,
    bytes: usize,
    requests: usize,
}

impl MetadataReader<'_> {
    fn get(&mut self, endpoint: &str) -> Replay<Option<Vec<u8>>> {
        if self.requests >= REQUEST_LIMIT || self.bytes >= TOTAL_LIMIT {
            return Err(INCOMPLETE);
        }
        let row = self.rows.get(self.requests).ok_or(INVALID)?;
        self.requests += 1;
        let limit = RESPONSE_LIMIT.min(TOTAL_LIMIT - self.bytes);
        if !exact(row, &["endpoint", "status", "bytes", "sha256", "chunks"])
            || row["endpoint"] != endpoint
            || row["bytes"].as_u64().is_none_or(|n| n > limit as u64)
        {
            return Err(INVALID);
        }
        let body = chunks(&row["chunks"], limit, self.blobs)?;
        if row["status"].as_f64() == Some(404.0)
            && row["bytes"] == 0
            && row["sha256"].is_null()
            && body.is_empty()
        {
            return Ok(None);
        }
        if row["status"].as_f64() != Some(200.0)
            || row["bytes"] != body.len()
            || row["sha256"] != sha256_hex(&body)
        {
            return Err(INVALID);
        }
        self.bytes += body.len();
        Ok(Some(body))
    }

    fn release(&mut self, endpoint: &str, tag: &str) -> Replay<Metadata> {
        let Some(body) = self.get(endpoint)? else {
            return Ok(Metadata::absent());
        };
        let parsed = decode(&body, "a GitHub release").map_err(|_| INCOMPLETE)?;
        let fields = release_fields(&parsed)
            .filter(|fields| fields["tag"] == tag)
            .ok_or(INCOMPLETE)?;
        Ok(Metadata::found(fields, Some(sha256_hex(&body))))
    }

    fn by_tag(&mut self, tag: &str) -> Replay<Metadata> {
        let mut endpoint = String::from("/releases/tags/");
        for b in tag.bytes() {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                endpoint.push(char::from(b));
            } else {
                write!(&mut endpoint, "%{b:02X}").expect("writing to a String");
            }
        }
        self.release(&endpoint, tag)
    }

    fn by_id(&mut self, candidate: &Candidate<'_>) -> Replay<Value> {
        let metadata = self.release(
            &format!("/releases/{}", candidate.m0.fields["id"]),
            candidate.tag,
        )?;
        if metadata.fields != candidate.m0.fields {
            return Err(CHANGED);
        }
        Ok(metadata.observation["response_sha256"].clone())
    }

    fn listing(&mut self) -> Replay<Vec<Value>> {
        let body = self.get(LISTING)?.ok_or("WebFailure")?;
        let parsed = decode(&body, "the GitHub release listing").map_err(|_| INCOMPLETE)?;
        let rows = parsed
            .as_array()
            .filter(|rows| rows.len() <= SHORT_LIST_LIMIT)
            .ok_or(INCOMPLETE)?;
        rows.iter()
            .map(|row| release_fields(row).ok_or(INCOMPLETE))
            .collect()
    }
}

fn release_fields(raw: &Value) -> Option<Value> {
    static TIME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z\z").unwrap()
    });
    let id = raw["id"]
        .as_u64()
        .filter(|id| (1..10_u64.pow(15)).contains(id))?;
    let readable = |text: &str, limit| {
        !text.is_empty()
            && text.chars().count() <= limit
            && text.chars().all(|c| c >= '!' && c != '\u{7f}')
    };
    let tag = raw["tag_name"].as_str().filter(|tag| readable(tag, 255))?;
    let url = raw["html_url"]
        .as_str()
        .filter(|url| url.starts_with("https://") && readable(url, 2000))?;
    let draft = raw["draft"].as_bool()?;
    let pre = raw["prerelease"].as_bool()?;
    let time = |v: &Value| v.as_str().is_some_and(|s| TIME.is_match(s));
    if !time(&raw["created_at"])
        || ["published_at", "updated_at"]
            .iter()
            .any(|key| !raw[*key].is_null() && !time(&raw[*key]))
        || !raw["body"].is_null() && !raw["body"].is_string()
    {
        return None;
    }
    let notes = raw["body"].as_str();
    Some(json!({
        "id": id, "tag": tag, "draft": draft, "prerelease": pre, "created_at": raw["created_at"],
        "published_at": raw["published_at"], "updated_at": raw["updated_at"], "html_url": url,
        "body": if notes.is_some() { "present" } else { "null" },
        "notes_bytes": notes.map_or(0, str::len), "notes_sha256": notes.map(|notes| sha256_hex(notes.as_bytes())),
    }))
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
enum Identifier<'a> {
    Number(u64),
    Text(&'a str),
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
enum Stability<'a> {
    Pre(Vec<Identifier<'a>>),
    Stable,
}

fn version_of(tag: &str) -> Option<([u64; 3], Stability<'_>)> {
    fn identifier(text: &str) -> bool {
        !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }
    fn number(text: &str) -> Option<u64> {
        (text.len() <= 18
            && (text.len() == 1 || !text.starts_with('0'))
            && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
    }
    let rest = tag.strip_prefix('v').unwrap_or(tag);
    let core = match rest.split_once('+') {
        Some((core, build)) if build.split('.').all(identifier) => core,
        Some(_) => return None,
        None => rest,
    };
    let (core, stability) = match core.split_once('-') {
        Some((core, pre)) => {
            let parts = pre
                .split('.')
                .map(|part| {
                    if !identifier(part) {
                        return None;
                    }
                    if part.bytes().all(|b| b.is_ascii_digit()) {
                        number(part).map(Identifier::Number)
                    } else {
                        Some(Identifier::Text(part))
                    }
                })
                .collect::<Option<Vec<_>>>()?;
            (core, Stability::Pre(parts))
        }
        None => (core, Stability::Stable),
    };
    let mut parts = core.split('.');
    let core = [
        number(parts.next()?)?,
        number(parts.next()?)?,
        number(parts.next()?)?,
    ];
    parts.next().is_none().then_some((core, stability))
}
