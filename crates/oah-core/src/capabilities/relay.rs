mod wire;

use super::assess::RelayResult;
use super::select::RELAY_EFFECTS;
use super::{digest, normalize_z_separator, parent::json_repr};
use crate::fsx::{RegularOpenError, open_regular};
use crate::intent::{io_description, python_repr, python_space};
use crate::lease_document::{aware_timestamp, benchmark_time, utc_date};
use crate::paths::{Env, PathsErrorKind, git_run_state};
use crate::privacy::screen_hit;
use crate::review::json::record_bytes;
use caseless::Caseless;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::{fmt, fs};
use wire::Document;

pub(super) const RELAY_MAX_BYTES: usize = 65_536;
const INPUT_LIMIT: usize = 2 << 20;
const RECORD_LIMIT: usize = 1 << 20;
const RELAYS: &str = "relays";
const PAYLOADS: &str = "relay-payloads";
const REQUEST_KEYS: &[&str] = &[
    "version",
    "id",
    "prep_id",
    "run",
    "task",
    "design",
    "target",
    "need_id",
    "capability_id",
    "parent_inventory_digest",
    "entry_digest",
    "schema_digest",
    "permission_digest",
    "result_kind",
    "max_bytes",
    "policy_digest",
    "created_at",
    "expires_at",
];
const RESULT_KEYS: &[&str] = &[
    "version",
    "id",
    "request_id",
    "prep_id",
    "need_id",
    "capability_id",
    "entry_digest",
    "schema_digest",
    "task_fingerprint",
    "permission_digest",
    "invocation",
    "payload",
    "expires_at",
    "attestation",
];
const INVOCATION_KEYS: &[&str] = &["outcome", "at", "arguments_digest"];

pub(super) fn policy_digest() -> String {
    digest(
        json!({"policy": "oah-capability-plan/v1", "relay_effects": RELAY_EFFECTS, "max_bytes": RELAY_MAX_BYTES}),
    )
}

#[derive(Debug)]
pub enum Error {
    Refused {
        reason: &'static str,
        detail: String,
    },
    Recorded(String),
    Input(String),
    Io(String),
}

impl Error {
    pub fn exit_code(&self) -> u8 {
        if matches!(self, Self::Io(_)) { 69 } else { 1 }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused { reason, detail } => {
                write!(f, "OAH_CAPABILITY_RELAY_REQUIRED({reason}): {detail}")
            }
            Self::Recorded(detail) => write!(
                f,
                "OAH_CAPABILITIES_USAGE: {detail}; nothing was sent and the earlier record is kept; prepare again"
            ),
            Self::Input(detail) => write!(
                f,
                "OAH_CAPABILITIES_USAGE: cannot read the request, invocation or result file ({detail})"
            ),
            Self::Io(detail) => f.write_str(detail),
        }
    }
}

impl std::error::Error for Error {}

fn refused(reason: &'static str, detail: impl Into<String>) -> Error {
    Error::Refused {
        reason,
        detail: detail.into(),
    }
}

pub struct StoredRelay {
    pub record: Value,
    pub word: &'static str,
}

#[derive(Debug)]
pub struct LoadedRelay {
    record: Value,
    text: String,
}

impl LoadedRelay {
    pub fn record(&self) -> &Value {
        &self.record
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn assessment(&self) -> Result<RelayResult, serde_json::Error> {
        serde_json::from_value(self.record.clone())
    }
}

pub fn ingest_files(
    env: &Env,
    request: &Path,
    capability: &str,
    result: &Path,
    invocation: &Path,
) -> Result<StoredRelay, Error> {
    let not_repo = || {
        format!(
            "OAH_NOT_A_REPO: {} is not inside a git repository",
            env.cwd().display()
        )
    };
    let state = git_run_state(env)
        .map_err(|error| {
            Error::Io(match error.kind() {
                PathsErrorKind::GitMissing => "OAH_GIT_MISSING: git was not found on PATH".into(),
                PathsErrorKind::GitProbeFailed => not_repo(),
                _ => error.to_string(),
            })
        })?
        .ok_or_else(|| Error::Io(not_repo()))?;
    let request = read_json_input(env.cwd(), request)?;
    let invocation = read_json_input(env.cwd(), invocation)?;
    let (payload, size) = read_input(env.cwd(), result, RELAY_MAX_BYTES)?;
    ingest(
        &env.cwd().join(state),
        &request,
        capability,
        &payload,
        size,
        &invocation,
        Utc::now(),
    )
}

fn check_request(request: &Document, now: DateTime<Utc>) -> Result<usize, Error> {
    let fields = &request.value;
    if !has_keys(fields, REQUEST_KEYS) || !version_one(&fields["version"]) {
        return Err(refused(
            "invalid",
            "the request file is not a RelayRequestV1 that oah capabilities plan printed",
        ));
    }
    if fields["id"] != request.body_digest() {
        return Err(refused("tampered", "the request does not match its own id"));
    }
    if fields["policy_digest"] != policy_digest() {
        return Err(refused(
            "stale",
            "the request was made under another relay policy",
        ));
    }
    relay_time(&fields["created_at"], "created_at")?;
    if relay_time(&fields["expires_at"], "expires_at")? <= now {
        return Err(refused("expired", "the request has expired; plan again"));
    }
    fields["max_bytes"]
        .as_u64()
        .filter(|&size| size <= RELAY_MAX_BYTES as u64)
        .map(|size| size as usize)
        .ok_or_else(|| {
            refused(
                "invalid",
                "the relay request has an invalid result size limit",
            )
        })
}

fn ingest(
    state: &Path,
    request: &Document,
    capability: &str,
    payload: &[u8],
    size: u64,
    invocation: &Document,
    now: DateTime<Utc>,
) -> Result<StoredRelay, Error> {
    let max_bytes = check_request(request, now)?;
    let fields = &request.value;
    if fields["capability_id"] != capability {
        let expected = fields["capability_id"]
            .as_str()
            .map_or_else(|| json_repr(&fields["capability_id"]), str::to_owned);
        return Err(refused(
            "mismatch",
            format!("the request is for {expected}, not {capability}"),
        ));
    }
    if !has_keys(&invocation.value, INVOCATION_KEYS) {
        return Err(refused(
            "invalid",
            "the invocation file is {outcome: ok|error|denied, at: ISO time, arguments_digest: sha256:...}",
        ));
    }
    if size > max_bytes as u64 {
        return Err(refused(
            "too-large",
            format!("the result is {size} bytes, over {max_bytes}"),
        ));
    }
    let text = std::str::from_utf8(payload)
        .map_err(|_| refused("invalid", "the result is not UTF-8 text"))?;
    if text.split('\n').any(|line| {
        line.trim_start_matches(python_space)
            .chars()
            .default_case_fold()
            .take(8)
            .eq("<!-- oah".chars())
    }) {
        return Err(refused(
            "marker",
            "the result has a line starting with <!-- oah",
        ));
    }
    if let Some(rule) = screen_hit(text) {
        return Err(refused(
            "secret",
            format!(
                "the result matches the privacy rule {rule}; remove it before relaying (oah never delivers it to a child)"
            ),
        ));
    }
    let blob = seal(json!({"version": 1, "text": text}));
    let record = seal(json!({
        "version": 1, "request_id": fields["id"], "prep_id": fields["prep_id"],
        "need_id": fields["need_id"], "capability_id": capability, "entry_digest": fields["entry_digest"],
        "schema_digest": fields["schema_digest"], "task_fingerprint": request.field_digest("task"),
        "permission_digest": fields["permission_digest"],
        "invocation": {
            "evidence_ref": invocation.digest(), "source": "parent-attested",
            "at": invocation.value["at"], "outcome": invocation.value["outcome"],
            "arguments_digest": invocation.value["arguments_digest"], "result_digest": digest(text),
        },
        "payload": {"bytes": size, "sha256": wire::digest_bytes(payload), "blob_ref": blob["id"]},
        "expires_at": fields["expires_at"], "attestation": "cooperative",
    }));
    check_result(&record)?;
    put_record(state, PAYLOADS, &blob)?;
    let word = put_record(state, RELAYS, &record)?;
    Ok(StoredRelay { record, word })
}

fn check_result(record: &Value) -> Result<DateTime<Utc>, Error> {
    let hashes = [
        "id",
        "request_id",
        "prep_id",
        "need_id",
        "entry_digest",
        "schema_digest",
        "task_fingerprint",
        "permission_digest",
    ];
    if !has_keys(record, RESULT_KEYS)
        || record["version"].as_u64() != Some(1)
        || !hashes.iter().all(|key| is_digest(&record[key]))
        || !record["capability_id"].is_string()
        || !matches!(
            record["attestation"].as_str(),
            Some("cooperative" | "host-observed")
        )
    {
        return Err(refused("invalid", "the relay result has incomplete fields"));
    }
    let invocation = &record["invocation"];
    let payload = &record["payload"];
    if !has_keys(
        invocation,
        &[
            "evidence_ref",
            "source",
            "at",
            "outcome",
            "arguments_digest",
            "result_digest",
        ],
    ) || !["evidence_ref", "arguments_digest", "result_digest"]
        .iter()
        .all(|key| is_digest(&invocation[key]))
        || !matches!(
            invocation["source"].as_str(),
            Some("parent-attested" | "host-observed")
        )
        || !matches!(
            invocation["outcome"].as_str(),
            Some("ok" | "error" | "denied")
        )
        || !has_keys(payload, &["bytes", "sha256", "blob_ref"])
        || !payload["bytes"].is_u64()
        || !is_digest(&payload["sha256"])
        || !is_digest(&payload["blob_ref"])
    {
        return Err(refused(
            "invalid",
            "the relay invocation or payload is incomplete",
        ));
    }
    relay_time(&invocation["at"], "invocation.at")?;
    relay_time(&record["expires_at"], "expires_at")
}

pub fn load(state: &Path, id: &str, now: DateTime<Utc>) -> Result<LoadedRelay, Error> {
    let missing = || {
        refused(
            "missing",
            format!("no stored relay result {id}; store it with oah capabilities relay"),
        )
    };
    let path = record_path(state, RELAYS, id).ok_or_else(missing)?;
    let record = read_record(&path, id)?.ok_or_else(missing)?;
    let expires = check_result(&record).map_err(|error| match error {
        Error::Refused { detail, .. } => invalid_record(&path, &detail),
        other => other,
    })?;
    let payload = &record["payload"];
    let blob_ref = payload["blob_ref"]
        .as_str()
        .expect("checked blob reference");
    let path = record_path(state, PAYLOADS, blob_ref).expect("checked store digest");
    let blob = read_record(&path, blob_ref)?.ok_or_else(missing)?;
    let text = blob["text"]
        .as_str()
        .filter(|_| has_keys(&blob, &["id", "version", "text"]) && version_one(&blob["version"]))
        .ok_or_else(|| invalid_record(&path, "the stored relay payload is not text"))?;
    if payload["sha256"] != wire::digest_bytes(text.as_bytes()) || payload["bytes"] != text.len() {
        return Err(refused(
            "tampered",
            format!("relay result {id}: its payload changed"),
        ));
    }
    match record["invocation"]["outcome"].as_str() {
        Some("error") => return Err(unsuccessful(id, "error")),
        Some("denied") => return Err(unsuccessful(id, "denied")),
        _ => {}
    }
    if expires <= now {
        return Err(refused(
            "expired",
            format!("relay result {id} has expired; plan and relay again"),
        ));
    }
    Ok(LoadedRelay {
        record,
        text: text.to_owned(),
    })
}

fn unsuccessful(id: &str, reason: &'static str) -> Error {
    refused(
        reason,
        format!(
            "relay result {id} records a tool call that did not succeed; it is kept as evidence but meets no need"
        ),
    )
}

fn relay_time(value: &Value, field: &str) -> Result<DateTime<Utc>, Error> {
    let invalid = |detail| {
        refused(
            "invalid",
            format!("{field}: {field} {detail}; use an ISO time with a time zone"),
        )
    };
    let Some(text) = value.as_str() else {
        return Err(refused(
            "invalid",
            format!("{field}: is not an ISO time; use an ISO time with a time zone"),
        ));
    };
    let text = normalize_z_separator(text);
    let stamp = benchmark_time(&text).ok_or_else(|| invalid("is not an ISO time"))?;
    aware_timestamp(&text).ok_or_else(|| invalid("has no time zone"))?;
    utc_date(&text).ok_or_else(|| invalid("cannot be represented in UTC"))?;
    let epoch = aware_timestamp("1970-01-01T00:00:00+00:00").expect("valid Unix epoch");
    DateTime::from_timestamp_micros(stamp - epoch)
        .ok_or_else(|| invalid("cannot be represented in UTC"))
}

fn version_one(value: &Value) -> bool {
    value == true || value.as_f64() == Some(1.0)
}

fn has_keys(value: &Value, keys: &[&str]) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == keys.len() && keys.iter().all(|key| object.contains_key(*key))
    })
}

fn seal(mut value: Value) -> Value {
    value["id"] = Value::String(digest(&value));
    value
}

fn is_digest(value: &Value) -> bool {
    value.as_str().and_then(digest_hex).is_some()
}

fn digest_hex(id: &str) -> Option<&str> {
    id.strip_prefix("sha256:").filter(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn record_path(state: &Path, folder: &str, id: &str) -> Option<PathBuf> {
    let hex = digest_hex(id)?;
    Some(
        state
            .join("skills")
            .join(folder)
            .join(format!("{hex}.json")),
    )
}

fn filename(path: &Path) -> &OsStr {
    path.file_name().unwrap_or(path.as_os_str())
}

fn invalid_record(path: &Path, detail: &str) -> Error {
    recorded(path, format!("has invalid content ({detail})"))
}

fn recorded(path: &Path, detail: impl fmt::Display) -> Error {
    Error::Recorded(format!(
        "the recorded {} {detail}",
        filename(path).to_string_lossy()
    ))
}

fn io_record(path: &Path, error: &io::Error) -> Error {
    Error::Io(format!(
        "OAH_STATE_IO: the recorded {} cannot be read ({}); check permissions and free disk space, then retry",
        filename(path).to_string_lossy(),
        io_description(error, Some(path))
    ))
}

fn read_record(path: &Path, id: &str) -> Result<Option<Value>, Error> {
    let classify = |error: io::Error| match error.kind() {
        io::ErrorKind::PermissionDenied => {
            recorded(path, "cannot be read with the current permissions")
        }
        io::ErrorKind::InvalidData | io::ErrorKind::IsADirectory | io::ErrorKind::NotADirectory => {
            recorded(path, "is not a regular file")
        }
        _ => io_record(path, &error),
    };
    let (file, metadata) = match open_regular(path) {
        Ok(open) => open,
        Err(RegularOpenError::Inspect(error) | RegularOpenError::Open(error))
            if error.kind() == io::ErrorKind::NotFound =>
        {
            return Ok(None);
        }
        Err(RegularOpenError::Inspect(error) | RegularOpenError::Open(error)) => {
            return Err(classify(error));
        }
    };
    let oversized = || recorded(path, "exceeds its bounded record size");
    if metadata.len() > RECORD_LIMIT as u64 {
        return Err(oversized());
    }
    let mut raw = Vec::new();
    file.take(RECORD_LIMIT as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(classify)?;
    if raw.len() > RECORD_LIMIT {
        return Err(oversized());
    }
    let document = Document::parse(&raw).map_err(|detail| recorded(path, detail))?;
    if !document.value.is_object() {
        return Err(recorded(path, "is not a bounded JSON object"));
    }
    if document.value["id"] != id || document.body_digest() != id {
        return Err(invalid_record(
            path,
            "does not match its own digest (changed after it was stored)",
        ));
    }
    Ok(Some(document.value))
}

fn put_record(state: &Path, folder: &str, record: &Value) -> Result<&'static str, Error> {
    let id = record["id"].as_str().expect("sealed record");
    let path = record_path(state, folder, id).expect("sealed store digest");
    let present = |existing| {
        if existing == *record {
            Ok("present")
        } else {
            Err(Error::Io(format!(
                "OAH_SKILL_STATE_CORRUPT: {}: already holds a different record under the same name; oah never repairs or resets it. Move the file aside to start that part again",
                path.display()
            )))
        }
    };
    if let Some(existing) = read_record(&path, id)? {
        return present(existing);
    }
    let parent = path.parent().expect("relay record has a parent");
    let storage = |error: io::Error| {
        Error::Io(format!(
            "OAH_STATE_IO: cannot access {}: {}. Check permissions and free disk space, then retry.",
            path.display(),
            io_description(&error, Some(&path))
        ))
    };
    fs::create_dir_all(parent).map_err(storage)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent).map_err(storage)?;
    staged
        .write_all(record_bytes(record).as_bytes())
        .map_err(storage)?;
    staged.as_file().sync_all().map_err(storage)?;
    match staged.persist_noclobber(&path) {
        Ok(_) => {
            #[cfg(unix)]
            fs::File::open(parent)
                .and_then(|dir| dir.sync_all())
                .map_err(storage)?;
            Ok("stored")
        }
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            let existing = read_record(&path, id)?.ok_or_else(|| recorded(&path, "is missing"))?;
            present(existing)
        }
        Err(error) => Err(storage(error.error)),
    }
}

fn read_json_input(cwd: &Path, path: &Path) -> Result<Document, Error> {
    let (raw, _) = read_input(cwd, path, INPUT_LIMIT)?;
    if raw.len() > INPUT_LIMIT {
        return Err(Error::Input(
            "the JSON input exceeds its bounded size".into(),
        ));
    }
    Document::parse(&raw).map_err(Error::Input)
}

fn read_input(cwd: &Path, path: &Path, limit: usize) -> Result<(Vec<u8>, u64), Error> {
    let classify = |error: io::Error| match error.kind() {
        io::ErrorKind::NotFound
        | io::ErrorKind::NotADirectory
        | io::ErrorKind::IsADirectory
        | io::ErrorKind::PermissionDenied => Error::Input(input_io_description(&error, path)),
        _ => io_record(path, &error),
    };
    let absolute = fs::canonicalize(cwd.join(path)).map_err(classify)?;
    let (file, _) = open_regular(&absolute).map_err(|error| {
        let (RegularOpenError::Inspect(error) | RegularOpenError::Open(error)) = error;
        if error.kind() != io::ErrorKind::InvalidData {
            return classify(error);
        }
        if absolute.is_dir() {
            return Error::Input(format!(
                "{}: {}",
                if cfg!(windows) {
                    "[Errno 13] Permission denied"
                } else {
                    "[Errno 21] Is a directory"
                },
                python_repr(&path.to_string_lossy())
            ));
        }
        Error::Input(format!("{} is not a regular file", path.display()))
    })?;
    let mut bytes = Vec::new();
    (&file)
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(classify)?;
    let mut size = bytes.len() as u64;
    if bytes.len() > limit {
        size = size.max(file.metadata().map_err(classify)?.len());
    }
    Ok((bytes, size))
}

fn input_io_description(error: &io::Error, path: &Path) -> String {
    if cfg!(windows) {
        let detail = match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => {
                Some("[Errno 2] No such file or directory")
            }
            io::ErrorKind::PermissionDenied => Some("[Errno 13] Permission denied"),
            _ => None,
        };
        if let Some(detail) = detail {
            return format!("{detail}: {}", python_repr(&path.to_string_lossy()));
        }
    }
    io_description(error, Some(path))
}
