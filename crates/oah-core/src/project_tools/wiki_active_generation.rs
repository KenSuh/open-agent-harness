//! Classify decoded wiki index records before trust verification.
//!
//! The profile is JSON values with Unicode scalar strings and keys, integers
//! that fit `i64` or `u64`, and finite binary64 floats with their decoded Python
//! values. Arrays and objects can contain any of these alongside booleans and
//! null. Views use JSON object semantics with unordered members. A future state
//! reader owns decoding, byte and nesting limits, and policy for lone surrogates,
//! larger integers, and non-finite floats. It supplies `None` for absent or
//! unreadable state and provides the manifest-presence predicate.
//!
//! Shape and reported presence confer no trust in directory identity, ownership,
//! ACLs, or manifest integrity. The stored digest string needs later verification.

use serde_json::{Map, Value};

type Record = Map<String, Value>;

const ACTIVE_KEYS: &[&str] = &[
    "generation",
    "commit",
    "wiki_dir",
    "exclude",
    "manifest_digest",
    "files",
    "bytes",
    "pages",
    "chunks",
    "unindexed",
    "model",
    "ollama_url",
    "tool",
    "built_at",
];
const PENDING_KEYS: &[&str] = &[
    "generation",
    "commit",
    "wiki_dir",
    "exclude",
    "manifest_digest",
    "files",
    "phase",
    "done",
    "started_at",
    "updated_at",
    "attempts",
    "error",
];

pub(super) struct SelectedRecords<'a> {
    pub(super) active: Option<&'a Record>,
    pub(super) pending: Option<&'a Record>,
}

impl SelectedRecords<'_> {
    pub(super) fn active_view(&self) -> Option<Record> {
        self.active.map(|record| view(record, ACTIVE_KEYS))
    }

    pub(super) fn pending_view(&self) -> Option<Record> {
        self.pending.map(|record| view(record, PENDING_KEYS))
    }
}

pub(super) fn select_records<'a>(
    current: Option<&'a Value>,
    pending: Option<&'a Value>,
    manifest_present: impl FnOnce(&str) -> bool,
) -> SelectedRecords<'a> {
    let active = candidate(current).filter(|(record, generation)| {
        record.get("model").is_some_and(Value::is_object)
            && record.get("manifest_digest").is_some_and(Value::is_string)
            && manifest_present(generation)
    });
    let pending = candidate(pending).filter(|(record, generation)| {
        record.get("fingerprint").is_some_and(Value::is_string)
            && active.is_none_or(|(_, active_generation)| *generation != active_generation)
    });
    SelectedRecords {
        active: active.map(|(record, _)| record),
        pending: pending.map(|(record, _)| record),
    }
}

fn candidate(value: Option<&Value>) -> Option<(&Record, &str)> {
    let record = value?.as_object()?;
    let schema = record.get("schema");
    // Python's `schema == 1` admits True and numbers equal to one.
    if !matches!(schema, Some(Value::Bool(true))) && schema.and_then(Value::as_f64) != Some(1.0) {
        return None;
    }
    let generation = record.get("generation")?.as_str()?;
    valid_generation_name(generation).then_some((record, generation))
}

pub(super) fn valid_generation_name(name: &str) -> bool {
    name.strip_prefix("g-").is_some_and(|suffix| {
        (1..=40).contains(&suffix.len())
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    })
}

fn view(record: &Record, keys: &[&str]) -> Record {
    keys.iter()
        .map(|&key| {
            let value = if key == "exclude" {
                let strings = stored_exclude(record).map(Value::from).collect();
                Value::Array(strings)
            } else {
                record.get(key).cloned().unwrap_or(Value::Null)
            };
            (key.to_owned(), value)
        })
        .collect()
}

pub(super) fn stored_exclude(record: &Record) -> impl Iterator<Item = &str> {
    record
        .get("exclude")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}
