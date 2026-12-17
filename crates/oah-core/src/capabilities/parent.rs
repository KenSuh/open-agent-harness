use super::configured::{FILE_LIMIT, bounded_bytes};
use super::{CLASSES, Entry, check_id, digest, invalid_id, normalize_z_separator, stable_digest};
use crate::intent::python_repr;
use crate::lease_document::{benchmark_time, lease_expired, source_decode_reason, utc_date};
use crate::review::json::canonical;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

const ENTRY_LIMIT: usize = 512;
const DEPTH_LIMIT: usize = 32;
const EVIDENCE_SECONDS: i64 = 300;
const MISSING: &str = "it is missing";
const UNREADABLE: &str = "it is unreadable, over 1 MiB or not JSON";
const EXPIRED: &str =
    "the inventory's evidence has expired; read the tools again and write a new inventory";

const INVENTORY_KEYS: &[&str] = &[
    "version",
    "target",
    "observed_at",
    "expires_at",
    "entries",
    "completeness",
    "digest",
];
const ENTRY_KEYS: &[&str] = &[
    "version",
    "id",
    "kind",
    "target_digest",
    "source",
    "schema",
    "registered",
    "installed",
    "enabled",
    "connection",
    "approval",
    "callability",
    "permission",
    "class",
    "entry_digest",
];
const SOURCE_KEYS: &[&str] = &[
    "adapter",
    "host_session_digest",
    "evidence_digest",
    "observed_at",
    "expires_at",
];
const SCHEMA_KEYS: &[&str] = &["kind", "sha256", "metadata_digest", "provenance"];
const PERMISSION_KEYS: &[&str] = &["effects", "scope_digest", "policy_digest", "known"];
const STATES: &[&str] = &["yes", "no", "unknown"];
const EFFECTS: &[&str] = &[
    "read-local",
    "read-network",
    "write-local",
    "write-remote",
    "message",
    "payment",
];

#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct ParentInventory(ParentDocument);

#[derive(Debug, Deserialize, Serialize)]
struct ParentDocument {
    version: Value,
    target: Value,
    observed_at: String,
    expires_at: String,
    entries: Vec<Entry>,
    completeness: String,
    digest: String,
}

impl ParentInventory {
    pub fn entries(&self) -> &[Entry] {
        &self.0.entries
    }

    pub fn digest(&self) -> &str {
        &self.0.digest
    }

    pub fn expires_at(&self) -> &str {
        &self.0.expires_at
    }

    pub fn stable_digest(&self) -> String {
        stable_digest(&self.0.target, &self.0.entries, &self.0.completeness)
    }
}

#[derive(Debug)]
pub struct ParentInventoryError {
    path: Option<PathBuf>,
    detail: String,
}

impl ParentInventoryError {
    pub const CODE: &str = "OAH_CAPABILITY_INVENTORY_UNKNOWN";
    pub const EXIT_CODE: u8 = 69;

    pub fn detail(&self) -> &str {
        &self.detail
    }
}

impl fmt::Display for ParentInventoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", Self::CODE)?;
        if let Some(path) = &self.path {
            write!(f, "the parent inventory {}: ", path.display())?;
        }
        f.write_str(&self.detail)
    }
}

impl std::error::Error for ParentInventoryError {}

pub fn read_parent(
    path: &Path,
    now: DateTime<Utc>,
) -> Result<ParentInventory, ParentInventoryError> {
    bounded_bytes(path)
        .map_err(|_| UNREADABLE.into())
        .and_then(|raw| parse_document(&raw.ok_or(MISSING)?, now))
        .map_err(|detail| ParentInventoryError {
            path: Some(path.to_owned()),
            detail,
        })
}

pub fn parse_parent(
    raw: &[u8],
    now: DateTime<Utc>,
) -> Result<ParentInventory, ParentInventoryError> {
    parse_document(raw, now).map_err(|detail| ParentInventoryError { path: None, detail })
}

fn parse_document(raw: &[u8], now: DateTime<Utc>) -> Result<ParentInventory, String> {
    if raw.len() as u64 > FILE_LIMIT {
        return Err(UNREADABLE.into());
    }
    let text = std::str::from_utf8(raw).map_err(|_| UNREADABLE)?;
    let value = json_value(text, DEPTH_LIMIT).ok_or(UNREADABLE)?;
    if source_decode_reason(text).is_some() {
        return Err(UNREADABLE.into());
    }
    if value.is_null() {
        return Err(MISSING.into());
    }
    validate(&value, now)?;
    serde_json::from_value(value)
        .map(ParentInventory)
        .map_err(|_| UNREADABLE.into())
}

fn json_value(text: &str, left: usize) -> Option<Value> {
    let text = text.trim_ascii();
    let left = left.checked_sub(1)?;
    match text.as_bytes().first()? {
        b'{' => serde_json::from_str::<BTreeMap<String, &RawValue>>(text)
            .ok()?
            .into_iter()
            .map(|(key, value)| Some((key, json_value(value.get(), left)?)))
            .collect::<Option<_>>()
            .map(Value::Object),
        b'[' => serde_json::from_str::<Vec<&RawValue>>(text)
            .ok()?
            .into_iter()
            .map(|value| json_value(value.get(), left))
            .collect::<Option<_>>()
            .map(Value::Array),
        b'-' | b'0'..=b'9' => {
            let raw: &RawValue = serde_json::from_str(text).ok()?;
            let number = raw.get();
            if number.contains(['.', 'e', 'E']) {
                serde_json::Number::from_f64(number.parse().ok()?).map(Value::Number)
            } else if number.starts_with('-') {
                number.parse::<i64>().ok().map(Value::from)
            } else {
                number.parse::<u64>().ok().map(Value::from)
            }
        }
        _ => serde_json::from_str(text).ok(),
    }
}

fn validate(value: &Value, now: DateTime<Utc>) -> Result<(), String> {
    let inventory = closed(value, INVENTORY_KEYS, "the inventory")?;
    if !version_one(&inventory["version"])
        || !one_of(
            &inventory["completeness"],
            &["complete", "partial", "unobservable"],
        )
    {
        return Err(
            "the inventory has version 1 and completeness complete, partial or unobservable".into(),
        );
    }
    let observed = time(&inventory["observed_at"], "observed_at")?;
    let expires = time(&inventory["expires_at"], "expires_at")?;
    if !(0..=EVIDENCE_SECONDS * 1_000_000).contains(&(expires - observed)) {
        return Err(format!(
            "the inventory's evidence window is at most {EVIDENCE_SECONDS} seconds"
        ));
    }
    let entries = inventory["entries"]
        .as_array()
        .filter(|entries| entries.len() <= ENTRY_LIMIT)
        .ok_or_else(|| format!("the inventory's entries are a list of at most {ENTRY_LIMIT}"))?;
    for value in entries {
        validate_entry(value)?;
    }
    if inventory["digest"] != digest_without(inventory, "digest") {
        return Err("the inventory does not match its digest".into());
    }
    let epoch = benchmark_time("1970-01-01").expect("the Unix epoch is a valid date");
    if expires - epoch <= now.timestamp_micros() {
        return Err(EXPIRED.into());
    }
    Ok(())
}

fn validate_entry(value: &Value) -> Result<(), String> {
    let entry = closed(value, ENTRY_KEYS, "an inventory entry")?;
    let id = check_id(
        entry["id"]
            .as_str()
            .ok_or_else(|| invalid_id(&json_repr(&entry["id"])))?,
    )?;
    let source = closed(&entry["source"], SOURCE_KEYS, "an entry source")?;
    let schema = closed(&entry["schema"], SCHEMA_KEYS, "an entry schema")?;
    let permission = closed(&entry["permission"], PERMISSION_KEYS, "an entry permission")?;
    if !version_one(&entry["version"])
        || entry["kind"] != id.split_once(':').unwrap().0
        || source["adapter"] != "parent-reported"
        || !one_of(
            &schema["kind"],
            &["json-schema", "plugin-feature", "skill-body", "oah-command"],
        )
        || !one_of(
            &schema["provenance"],
            &["runtime", "verified-pin", "unknown"],
        )
        || !["registered", "installed", "enabled"]
            .into_iter()
            .all(|key| one_of(&entry[key], STATES))
        || !one_of(
            &entry["connection"],
            &[
                "connected",
                "disconnected",
                "failed",
                "unknown",
                "not-applicable",
            ],
        )
        || !one_of(
            &entry["approval"],
            &["allowed", "pending", "denied", "unknown"],
        )
        || !one_of(&entry["callability"], &["callable", "blocked", "unknown"])
        || !(entry["class"].is_null() || one_of(&entry["class"], CLASSES))
        || !permission["known"].is_boolean()
        || !permission["effects"]
            .as_array()
            .is_some_and(|items| items.iter().all(|effect| one_of(effect, EFFECTS)))
    {
        return Err(format!(
            "inventory entry {id} has a value outside its closed lists"
        ));
    }
    time(&source["observed_at"], "an entry observed_at")?;
    time(&source["expires_at"], "an entry expires_at")?;
    if entry["entry_digest"] != digest_without(entry, "entry_digest") {
        return Err(format!(
            "inventory entry {id} does not match its entry_digest"
        ));
    }
    Ok(())
}

fn digest_without(fields: &Map<String, Value>, key: &str) -> String {
    digest(
        fields
            .iter()
            .filter(|(field, _)| *field != key)
            .collect::<BTreeMap<_, _>>(),
    )
}

fn closed<'a>(
    value: &'a Value,
    keys: &[&str],
    what: &str,
) -> Result<&'a Map<String, Value>, String> {
    let fields = value.as_object();
    if let Some(fields) = fields
        && fields.len() == keys.len()
        && keys.iter().all(|key| fields.contains_key(*key))
    {
        return Ok(fields);
    }
    let missing = keys
        .iter()
        .copied()
        .filter(|key| !fields.is_some_and(|fields| fields.contains_key(*key)));
    let unknown = fields
        .iter()
        .flat_map(|fields| fields.keys().map(String::as_str))
        .filter(|key| !keys.contains(key));
    Err(format!(
        "{what} has keys {} (missing {}, unknown {})",
        key_list(keys.iter().copied()),
        key_list(missing),
        key_list(unknown)
    ))
}

fn key_list<'a>(keys: impl Iterator<Item = &'a str>) -> String {
    let mut keys: Vec<_> = keys.collect();
    keys.sort_unstable();
    format!(
        "[{}]",
        keys.into_iter()
            .map(python_repr)
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn version_one(value: &Value) -> bool {
    value == true || value.as_f64() == Some(1.0)
}

fn one_of(value: &Value, allowed: &[&str]) -> bool {
    value.as_str().is_some_and(|text| allowed.contains(&text))
}

fn time(value: &Value, what: &str) -> Result<i64, String> {
    let text = value
        .as_str()
        .map_or_else(|| json_repr(value).into(), std::borrow::Cow::Borrowed);
    let text = normalize_z_separator(&text);
    let stamp = benchmark_time(&text).ok_or_else(|| format!("{what} is not an ISO time"))?;
    if lease_expired(text.as_bytes(), b"1970-01-01T00:00:00+00:00").is_err() {
        return Err(format!("{what} has no time zone"));
    }
    if utc_date(&text).is_none() {
        return Err(format!("{what} cannot be represented in UTC"));
    }
    Ok(stamp)
}

pub(super) fn json_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::String(text) => python_repr(text),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(json_repr).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(items) => format!(
            "{{{}}}",
            items
                .iter()
                .map(|(key, value)| format!("{}: {}", python_repr(key), json_repr(value)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Number(_) => canonical(value),
    }
}
