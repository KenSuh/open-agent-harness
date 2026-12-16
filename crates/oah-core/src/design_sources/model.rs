mod register;

use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use crate::review::{
    identity::portable_paths,
    json::{canonical, sha256_hex},
};

pub use register::RegistrationInput;

pub(super) const POLICY: &str = "source-verification-v1";
pub(super) const SELECTION: &str = "release-selection-v2";
const MAX_PATHS: usize = 16;
const MAX_FOR: usize = 16;
const OUTCOMES: &[&str] = &["unchanged", "changed", "unverified", "blocked", "failed"];
pub(super) const PROBLEMS: &[&str] = &[
    "tag-moved",
    "ref-mismatch",
    "path-missing",
    "unsafe-entry",
    "oversize",
    "selection-incomplete",
    "no-matching-release",
    "tag-missing",
    "ref-missing",
    "manifest-missing",
    "release-notes-too-large",
    "changed-during-check",
    "tag-disappeared",
    "release-metadata-invalid",
];
pub(super) const FAILURES: &[&str] = &[
    "timeout",
    "network",
    "dns",
    "rate-limited",
    "not-found",
    "gone",
    "moved",
    "proxy-configured",
    "private-destination",
    "insecure-url",
    "redirect-off-origin",
    "too-many-redirects",
    "oversize",
    "content-type",
    "content-encoding",
    "bad-response",
    "git-failed",
    "http-error",
    "attempt-failed",
];

#[derive(Serialize)]
pub struct SourceSpec {
    #[serde(flatten)]
    pub(super) verification: Verification,
    pub id: String,
    #[serde(rename = "for")]
    pub(super) designs: Vec<String>,
    pub registration: String,
    pub(super) registered_at: String,
    pub spec_digest: String,
}

impl SourceSpec {
    pub(super) fn has_valid_identity(&self) -> bool {
        valid_id(&self.id)
            && hex(&self.registration, 32)
            && self.spec_digest == self.verification.digest()
    }

    pub(super) fn verification(&self) -> Value {
        serde_json::to_value(&self.verification).expect("source verification is serializable")
    }

    pub(super) fn provider(&self) -> &str {
        self.verification.provider
    }

    pub fn locator(&self) -> &str {
        &self.verification.locator
    }

    pub fn track(&self) -> &str {
        &self.verification.track
    }

    pub(super) fn release_policy(&self) -> (&str, &str, &str) {
        (
            &self.verification.tag_prefix,
            &self.verification.channel,
            &self.verification.release_order,
        )
    }

    pub(super) fn parse(key: &str, entry: &Value) -> Option<Self> {
        if !valid_id(key) || !entry.is_object() {
            return None;
        }
        let verification = Verification::parse(entry)?;
        let id = if entry["id"].is_null() {
            derived_id(&verification.locator)
        } else {
            entry["id"].as_str()?.to_owned()
        };
        if id != key
            || entry["verification_policy"] != POLICY
            || entry["selection_policy"].as_str() != verification.selection_policy
            || (verification.selection_policy.is_none() && !entry["selection_policy"].is_null())
        {
            return None;
        }
        let registration = entry["registration"].as_str().filter(|s| hex(s, 32))?;
        timestamp(&entry["registered_at"])?;
        let registered_at = entry["registered_at"].as_str()?;
        let spec_digest = verification.digest();
        let mut designs = sequence(&entry["for"])?;
        if entry["spec_digest"] != spec_digest
            || designs.len() > MAX_FOR
            || designs.iter().any(|item| {
                !item
                    .split_once('/')
                    .is_some_and(|(project, name)| valid_id(project) && valid_id(name))
            })
        {
            return None;
        }
        designs.sort();
        designs.dedup();
        Some(Self {
            verification,
            id,
            designs,
            registration: registration.into(),
            registered_at: registered_at.into(),
            spec_digest,
        })
    }
}

#[derive(Serialize)]
pub(super) struct Verification {
    provider: &'static str,
    locator: String,
    track: String,
    tag_prefix: String,
    channel: String,
    #[serde(rename = "ref")]
    pub(super) reference: String,
    pub(super) paths: Vec<String>,
    pub(super) manifest_path: Option<String>,
    release_order: String,
    selection_policy: Option<&'static str>,
    verification_policy: &'static str,
}

impl Verification {
    fn digest(&self) -> String {
        let value = serde_json::to_value(self).expect("serializable source verification");
        format!("sha256:{}", sha256_hex(canonical(&value).as_bytes()))
    }

    fn parse(entry: &Value) -> Option<Self> {
        let locator = entry["locator"].as_str()?;
        let (host, path) = locator.strip_prefix("https://")?.split_once('/')?;
        let provider = match &entry["provider"] {
            Value::Null if host == "github.com" => "github",
            Value::Null => "http",
            Value::String(p) if p == "github" => "github",
            Value::String(p) if p == "http" => "http",
            _ => return None,
        };
        if !valid_locator(provider, host, path) {
            return None;
        }
        let track = default_text(
            &entry["track"],
            if provider == "github" {
                "release"
            } else {
                "doc"
            },
        )?;
        if !matches!(
            (provider, track),
            ("github", "release" | "commit") | ("http", "doc")
        ) {
            return None;
        }
        let release = track == "release";
        let channel = entry["channel"].as_str()?;
        if !(channel == "stable" || release && channel == "prerelease") {
            return None;
        }
        let tag_prefix = default_text(&entry["tag_prefix"], "")?;
        if !valid_tag_prefix(tag_prefix) || (!release && !tag_prefix.is_empty()) {
            return None;
        }
        let order = default_text(&entry["release_order"], if release { "auto" } else { "" })?;
        if !(release && matches!(order, "auto" | "semver" | "published")
            || !release && order.is_empty())
        {
            return None;
        }
        let reference = reference(track, &entry["ref"])?;
        let mut paths = sequence(&entry["paths"])?;
        if paths.len() > MAX_PATHS
            || paths.iter().any(|path| !valid_path_syntax(path))
            || portable_paths(&paths).is_err()
        {
            return None;
        }
        paths.sort();
        let manifest_path = if entry["manifest_path"].is_null() {
            None
        } else {
            let path = entry["manifest_path"].as_str()?.to_owned();
            if !matches!(
                path.rsplit('/').next(),
                Some("Cargo.toml" | "package.json" | "pyproject.toml")
            ) || !valid_path_syntax(&path)
                || portable_paths(std::slice::from_ref(&path)).is_err()
            {
                return None;
            }
            Some(path)
        };
        if provider == "http" && (!paths.is_empty() || manifest_path.is_some()) {
            return None;
        }
        Some(Self {
            provider,
            locator: locator.into(),
            track: track.into(),
            tag_prefix: tag_prefix.into(),
            channel: channel.into(),
            reference,
            paths,
            manifest_path,
            release_order: order.into(),
            selection_policy: release.then_some(SELECTION),
            verification_policy: POLICY,
        })
    }
}

pub(super) fn valid_locator(provider: &str, host: &str, path: &str) -> bool {
    static HOST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z][a-z0-9-]{0,62}\z").unwrap()
    });
    if provider == "github" {
        host == "github.com" && valid_github_path(path) && !path.ends_with(".git")
    } else {
        host.len() <= 253
            && HOST.is_match(host)
            && path.len() <= 1999
            && path
                .bytes()
                .all(|b| (b'!'..=b'~').contains(&b) && b != b'?' && b != b'#')
    }
}

fn valid_github_path(path: &str) -> bool {
    static GITHUB: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\A[a-z0-9][a-z0-9-]{0,38}/[a-z0-9._-]{1,100}\z").unwrap());
    GITHUB.is_match(path) && !matches!(path.split_once('/').map(|(_, repo)| repo), Some("." | ".."))
}

fn valid_id(id: &str) -> bool {
    static ID: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\A[a-z0-9]+(?:-[a-z0-9]+)*\z").unwrap());
    id.len() <= 40 && ID.is_match(id) && (!device(id) || matches!(id, "com0" | "lpt0"))
}

fn derived_id(locator: &str) -> String {
    static WORD_BREAK: LazyLock<Regex> = LazyLock::new(|| Regex::new("[^a-z0-9]+").unwrap());
    let (host, path) = locator["https://".len()..].split_once('/').unwrap();
    let word = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let name = if host == "github.com" {
        word.into()
    } else {
        format!("{host} {word}")
    };
    let slug = WORD_BREAK
        .replace_all(&name.to_ascii_lowercase(), "-")
        .into_owned();
    slug.trim_matches('-')
        .chars()
        .take(40)
        .collect::<String>()
        .trim_matches('-')
        .into()
}

fn device(name: &str) -> bool {
    matches!(name, "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        || matches!(
            name.as_bytes(),
            [b'c', b'o', b'm', b'0'..=b'9'] | [b'l', b'p', b't', b'0'..=b'9']
        )
}

fn valid_path_syntax(path: &str) -> bool {
    !path.is_empty()
        && path.chars().count() <= 300
        && !path.starts_with(['/', '-'])
        && !path.ends_with('/')
        && !path.contains("//")
        && !path
            .chars()
            .any(|c| c.is_ascii_control() || "\\[]:*?\"<>|".contains(c))
}

fn valid_tag_prefix(prefix: &str) -> bool {
    static TAG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\A(?:[A-Za-z0-9._@][A-Za-z0-9._/@-]{0,63})?\z").unwrap());
    TAG.is_match(prefix) && !prefix.contains("..")
}

fn valid_branch(name: &str) -> bool {
    static BRANCH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\A[A-Za-z0-9._][A-Za-z0-9._/-]{0,99}\z").unwrap());
    BRANCH.is_match(name)
        && !name.contains("..")
        && !name.contains("//")
        && !name.ends_with('/')
        && !name.ends_with(".lock")
}

fn reference(track: &str, value: &Value) -> Option<String> {
    let short = if value.is_null() || value == "" {
        None
    } else {
        let text = value.as_str()?;
        Some(if text == "HEAD" {
            text
        } else {
            text.strip_prefix("refs/heads/")?
        })
    };
    if track != "commit" {
        return short.is_none().then(String::new);
    }
    match short {
        None | Some("" | "HEAD") => Some("HEAD".into()),
        Some(name) if valid_branch(name) => Some(format!("refs/heads/{name}")),
        _ => None,
    }
}

pub(super) fn falsy(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(boolean) => !boolean,
        Value::Number(number) => number.as_f64() == Some(0.0),
        Value::String(string) => string.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
    }
}

fn default_text<'a>(value: &'a Value, default: &'a str) -> Option<&'a str> {
    if falsy(value) {
        Some(default)
    } else {
        value.as_str()
    }
}

fn sequence(value: &Value) -> Option<Vec<String>> {
    match value {
        value if falsy(value) => Some(Vec::new()),
        Value::Array(items) => items
            .iter()
            .map(|item| item.as_str().map(str::to_owned))
            .collect(),
        Value::Object(map) => Some(map.keys().cloned().collect()),
        Value::String(text) => Some(text.chars().map(|c| c.to_string()).collect()),
        _ => None,
    }
}

pub(super) fn hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn hex_digest(value: &str) -> Option<&str> {
    value.strip_prefix("sha256:").filter(|text| hex(text, 64))
}

fn digest(value: &Value) -> bool {
    value.as_str().and_then(hex_digest).is_some()
}

pub(super) fn timestamp(value: &Value) -> Option<DateTime<Utc>> {
    static UTC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\A[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]{1,6})?\+00:00\z",
        )
        .unwrap()
    });
    let text = value.as_str()?;
    if !UTC.is_match(text) || text.starts_with("0000") || &text[17..19] == "60" {
        return None;
    }
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

pub(super) fn version_one(value: &Value) -> bool {
    value.as_f64() == Some(1.0) || value == &Value::Bool(true)
}

pub(super) fn exact(value: &Value, fields: &[&str]) -> bool {
    value.as_object().is_some_and(|map| {
        map.len() == fields.len() && fields.iter().all(|key| map.contains_key(*key))
    })
}

pub(super) fn canonical_release_spec(spec: &Value) -> Result<bool, super::ReadError> {
    let parsed = SourceSpec::build(RegistrationInput {
        url: spec["locator"].as_str().unwrap_or_default(),
        track: Some("release"),
        tag_prefix: spec["tag_prefix"].as_str().unwrap_or_default(),
        prerelease: spec["channel"] == "prerelease",
        release_order: spec["release_order"].as_str(),
        paths: sequence(&spec["paths"]).unwrap_or_default(),
        manifest_path: spec["manifest_path"].as_str(),
        ..RegistrationInput::default()
    })?;
    Ok(serde_json::to_value(parsed.verification).is_ok_and(|parsed| parsed == *spec))
}

fn word(value: &Value, options: &[&str]) -> bool {
    value.as_str().is_some_and(|text| options.contains(&text))
}

fn token(value: &Value) -> bool {
    value.as_str().is_some_and(|text| hex(text, 32))
}

pub(super) fn validate_head(head: &Value, id: &str) -> Result<(), String> {
    if !version_one(&head["version"]) || head["kind"] != "oah-source-head" {
        return Err("not a version-1 source head".into());
    }
    if !exact(
        head,
        &[
            "version",
            "kind",
            "id",
            "registration",
            "spec_digest",
            "generation",
            "attempted_at",
            "confirmed_at",
            "outcome",
            "problems",
            "failure",
            "retry_after",
            "verified",
            "discovered",
            "seen",
            "observation",
            "selection",
        ],
    ) {
        return Err("has missing or unknown fields".into());
    }
    if head["id"] != id || !token(&head["registration"]) || !digest(&head["spec_digest"]) {
        return Err("id, registration or spec digest is malformed".into());
    }
    if head["generation"]
        .as_u64()
        .is_none_or(|n| n >= 10_u64.pow(12))
    {
        return Err("generation is not a whole number".into());
    }
    for key in ["attempted_at", "confirmed_at", "retry_after"] {
        if !head[key].is_null() && timestamp(&head[key]).is_none() {
            return Err(format!("{key} is not a UTC time"));
        }
    }
    if !head["outcome"].is_null() && !word(&head["outcome"], OUTCOMES) {
        return Err("outcome is not a known word".into());
    }
    if !head["problems"].as_array().is_some_and(|items| {
        items
            .iter()
            .all(|item| word(item, PROBLEMS) || word(item, FAILURES))
    }) {
        return Err("problems hold an unknown code".into());
    }
    let failure = &head["failure"];
    if !failure.is_null()
        && !(exact(failure, &["code", "http", "count", "since"])
            && word(&failure["code"], FAILURES)
            && (failure["http"].is_null() || integer(&failure["http"]))
            && failure["count"].as_u64().is_some_and(|n| n >= 1)
            && timestamp(&failure["since"]).is_some())
    {
        return Err("failure is malformed".into());
    }
    if !head["seen"].is_null()
        && !head["seen"]
            .as_str()
            .is_some_and(|s| hex(s, 40) || hex(s, 64))
    {
        return Err("seen is malformed".into());
    }
    for key in ["observation", "selection"] {
        if !head[key].is_null() && !digest(&head[key]) {
            return Err(format!("{key} is not a record digest"));
        }
    }
    for key in ["verified", "discovered"] {
        let pointer = &head[key];
        let valid = exact(pointer, &["snapshot", "at"])
            && digest(&pointer["snapshot"])
            && timestamp(&pointer["at"]).is_some();
        if !(pointer.is_null() || valid) {
            return Err("has a malformed pointer".into());
        }
    }
    Ok(())
}

pub(super) fn integer(value: &Value) -> bool {
    value.is_i64() || value.is_u64()
}

pub(super) fn validate_observation(record: &Value) -> Result<(), String> {
    let fields = [
        "version",
        "kind",
        "source",
        "attempted_at",
        "observed_at",
        "outcome",
        "confirmed_at",
        "verified_at",
        "snapshot",
        "head_generation",
        "selection_observation",
        "verification_policy",
        "previous",
    ];
    if !exact(record, &fields)
        || !version_one(&record["version"])
        || record["kind"] != "oah-source-observation"
    {
        return Err("is not a version-1 source observation".into());
    }
    let source = &record["source"];
    if !exact(source, &["id", "registration", "spec_digest"])
        || !source["id"].is_string()
        || !token(&source["registration"])
        || !digest(&source["spec_digest"])
    {
        return Err("source is malformed".into());
    }
    if !word(
        &record["outcome"],
        &["established", "confirmed", "recovered"],
    ) {
        return Err("outcome is not a known word".into());
    }
    for key in ["attempted_at", "observed_at", "confirmed_at", "verified_at"] {
        if timestamp(&record[key]).is_none() {
            return Err(format!("{key} is not a UTC time"));
        }
    }
    if !digest(&record["snapshot"]) || record["head_generation"].as_u64().is_none_or(|n| n < 1) {
        return Err("snapshot or generation is malformed".into());
    }
    for key in ["selection_observation", "previous"] {
        if !record[key].is_null() && !digest(&record[key]) {
            return Err(format!("{key} is not a record digest"));
        }
    }
    if record["verification_policy"] != POLICY {
        return Err("names an unknown verification policy".into());
    }
    Ok(())
}
