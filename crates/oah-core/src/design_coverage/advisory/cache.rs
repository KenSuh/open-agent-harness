use super::{PURPOSE, Rules, StageAdvice, digest, read_reply, setting};
use crate::config::{SourceTable, Value as Setting};
use crate::design_records::RevisionInfo;
use crate::fsx::{self, LockOptions, RegularOpenError};
use crate::lease_document::{
    StateLock, iso_aware_timestamp, ordered_wtf8_members, source_decode_reason, source_string,
};
use crate::review::json::{canonical, pretty_bytes, record_bytes, sha256_hex};
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const LIMIT: u64 = 256 * 1024;
const MAX_PREFIXES: usize = 257;
const MAX_FILES: usize = 4096;
const MAX_AGE: TimeDelta = TimeDelta::days(30);
const LOCK: &str = "sources.lock";
const FIELDS: [&str; 14] = [
    "version",
    "kind",
    "status",
    "purpose",
    "identity",
    "outcome",
    "choice",
    "labels",
    "answers",
    "provider",
    "applied",
    "answered_model",
    "assessed_at",
    "score_level",
];

pub(super) struct Cache {
    pub(super) key: String,
    state: PathBuf,
    identity: Value,
    hours: f64,
}

impl Cache {
    pub(super) fn new(
        state: &Path,
        info: &RevisionInfo,
        payload: &Value,
        policy: &SourceTable,
        options: &BTreeMap<String, &'static str>,
        text: &str,
    ) -> Option<Self> {
        let revision: u64 = info.revision.to_string().parse().ok()?;
        let settings: Map<String, Value> = policy
            .keys()
            .filter_map(|key| {
                let value = match setting(policy, key)? {
                    Setting::Boolean(value) => json!(value),
                    Setting::Integer(value) => json!(value),
                    Setting::Float(value) => json!(value),
                    _ => return None,
                };
                Some((key.into(), value))
            })
            .collect();
        let thresholds: Map<String, Value> = ["yes", "no", "choice_min", "level_min"]
            .into_iter()
            .map(|name| (name.to_owned(), settings[name].clone()))
            .collect();
        let frontier: Vec<_> = options.values().copied().collect();
        let input_ref = hash(&object([
            ("digest", canonical(&json!(info.digest))),
            ("frontier", array(&frontier)),
            ("revision", revision.to_string()),
        ]));
        let mut fields: Vec<_> = options.iter().map(|(key, stage)| json!({
            "role": format!("{key}:stage"), "tag": "public-label", "enum_id": "design-stage", "value": stage,
        })).collect();
        fields.push(json!({
            "role": "context", "tag": "design-text", "design_ref": {
                "project": info.project, "uid": info.uid, "design": info.design,
                "revision": revision, "digest": info.digest,
            },
            "part_or_decision_input": "part:design", "offset": 0, "length": text.len(),
            "bytes_digest": sha256_hex(text.as_bytes()),
        }));
        let source_policy = digest(&json!({"version": "license-policy-v1", "license_allow": [],
                                           "verification_policy": "source-verification-v1"}));
        let identity = json!({
            "version": 1, "constructor": "judge-fields-v4", "purpose": PURPOSE, "rubric": "design-stage/v1",
            "options": options.keys().collect::<Vec<_>>(), "mandatory": [], "input_ref": input_ref,
            "fields": fields, "policy": source_policy, "provider": "typesafe", "requested_model": payload["model"],
            "settings": settings, "thresholds": thresholds, "request_digest": request_digest(payload, options),
        });
        Some(Self {
            key: digest(&identity),
            state: state.into(),
            hours: identity["settings"]["cache_hours"].as_f64()?,
            identity,
        })
    }

    pub(super) fn load(
        &self,
        options: &BTreeMap<String, &'static str>,
        rules: &Rules,
    ) -> Option<StageAdvice> {
        if self.hours <= 0.0 {
            return None;
        }
        let path = self.path()?;
        let saved: Value = serde_json::from_str(&read_record(&path).ok()??).ok()?;
        let record = saved.as_object()?;
        if record.len() != FIELDS.len()
            || !FIELDS.iter().all(|key| record.contains_key(*key))
            || saved["version"] != 1
            || saved["kind"] != "oah-judgement"
            || saved["status"] != "used"
            || saved["purpose"] != PURPOSE
            || saved["provider"] != "typesafe"
            || saved["applied"] != "not-applied"
            || saved["identity"] != self.identity
        {
            return None;
        }
        let answered = saved["answered_model"].as_str()?;
        let requested = self.identity["requested_model"].as_str()?;
        if !versioned(answered) || (versioned(requested) && requested != answered) {
            return None;
        }
        let assessed = DateTime::parse_from_rfc3339(saved["assessed_at"].as_str()?).ok()?;
        let age = (Utc::now() - assessed.with_timezone(&Utc)).num_milliseconds();
        let days30 = MAX_AGE.num_seconds() as f64;
        let ttl = if versioned(requested) {
            days30
        } else {
            (self.hours * 3600.0).min(days30)
        };
        if age < 0 || age as f64 >= ttl * 1000.0 {
            return None;
        }
        let mut advice = read_reply(
            json!({"model": answered, "answers": saved["answers"]})
                .to_string()
                .as_bytes(),
            options,
            rules,
        )?;
        advice.status = "used(cache)".into();
        Some(advice)
    }

    pub(super) fn save(&self, response: &[u8], advice: &StageAdvice) {
        let _ = self.save_at(response, advice, Utc::now(), LockOptions::default());
    }

    fn save_at(
        &self,
        response: &[u8],
        advice: &StageAdvice,
        now: DateTime<Utc>,
        lock_options: LockOptions,
    ) -> Option<()> {
        if advice.status != "used" {
            return None;
        }
        let response: Value = serde_json::from_slice(response).ok()?;
        let model = response["model"].as_str()?;
        let precision = if now.timestamp_subsec_micros() == 0 {
            SecondsFormat::Secs
        } else {
            SecondsFormat::Micros
        };
        let assessed_at = now.to_rfc3339_opts(precision, false);
        let row = json!({
            "version": 1, "kind": "oah-judgement", "status": "used", "purpose": PURPOSE, "identity": self.identity,
            "outcome": advice.reason.as_deref().unwrap_or("chosen"), "choice": advice.choice,
            "labels": null, "answers": response["answers"], "provider": "typesafe", "applied": "not-applied",
            "answered_model": model, "assessed_at": assessed_at, "score_level": null,
        });
        if record_bytes(&row).len() as u64 > LIMIT {
            return None;
        }
        let cutoff = iso_aware_timestamp(now.checked_sub_signed(MAX_AGE)?.to_rfc3339().as_bytes())?;
        let root = self.root()?;
        fs::create_dir_all(&root).ok()?;
        let lock = StateLock::acquire_named(&self.root()?, OsStr::new(LOCK), lock_options).ok()?;
        self.prune(&root, &lock, cutoff)?;
        let path = self.path()?;
        fs::create_dir_all(path.parent()?).ok()?;
        lock.verify_named(&root, OsStr::new(LOCK)).ok()?;
        fsx::write_atomic(&path, pretty_bytes(&row, 2).as_bytes()).ok()?;
        Some(())
    }

    fn prune(&self, root: &Path, lock: &StateLock, cutoff: i64) -> Option<()> {
        let mut prefixes = fs::read_dir(self.root()?)
            .ok()?
            .take(MAX_PREFIXES + 1)
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<_>>>()
            .ok()?;
        if prefixes.len() > MAX_PREFIXES {
            return None;
        }
        prefixes.sort_unstable();
        let mut seen = 0;
        for prefix in prefixes {
            if !valid_hex_name(&prefix, "", 2) || !matches!(cache_entry(&prefix)?, Entry::Directory)
            {
                continue;
            }
            for entry in fs::read_dir(&prefix).ok()? {
                seen += 1;
                if seen > MAX_FILES {
                    return None;
                }
                let path = entry.ok()?.path();
                if !valid_hex_name(&path, ".json", 64) || matches!(cache_entry(&path)?, Entry::Link)
                {
                    continue;
                }
                let Some(record) = read_record(&path).ok()? else {
                    continue;
                };
                if assessment_time(&record).is_some_and(|assessed| assessed < cutoff) {
                    lock.verify_named(root, OsStr::new(LOCK)).ok()?;
                    self.root()?;
                    if matches!(cache_entry(&prefix)?, Entry::Directory)
                        && matches!(cache_entry(&path)?, Entry::File)
                    {
                        fs::remove_file(path).ok()?;
                    }
                }
            }
        }
        Some(())
    }

    fn root(&self) -> Option<PathBuf> {
        let rerank = self.state.join("rerank");
        let root = rerank.join("judgements");
        let usable = [&self.state, &rerank, &root]
            .into_iter()
            .all(|path| matches!(cache_entry(path), Some(Entry::Directory | Entry::Missing)));
        usable.then_some(root)
    }

    fn path(&self) -> Option<PathBuf> {
        let hex = &self.key[7..];
        let bucket = self.root()?.join(&hex[..2]);
        if !matches!(cache_entry(&bucket)?, Entry::Directory | Entry::Missing) {
            return None;
        }
        let path = bucket.join(format!("{hex}.json"));
        matches!(cache_entry(&path)?, Entry::File | Entry::Missing).then_some(path)
    }
}

enum Entry {
    Missing,
    Directory,
    File,
    Link,
    Other,
}

fn cache_entry(path: &Path) -> Option<Entry> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Some(Entry::Missing),
        Err(_) => return None,
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Some(Entry::Link);
        }
    }
    Some(if meta.is_dir() {
        Entry::Directory
    } else if meta.is_file() {
        Entry::File
    } else if meta.is_symlink() {
        Entry::Link
    } else {
        Entry::Other
    })
}

fn valid_hex_name(path: &Path, suffix: &str, digits: usize) -> bool {
    path.file_name()
        .and_then(OsStr::to_str)
        .and_then(|name| name.strip_suffix(suffix))
        .is_some_and(|name| {
            name.len() == digits
                && name
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

fn assessment_time(record: &str) -> Option<i64> {
    let (_, raw) = ordered_wtf8_members(record)?
        .into_iter()
        .find(|(name, _)| name.as_ref() == b"assessed_at")?;
    iso_aware_timestamp(&source_string(raw)?)
}

fn read_record(path: &Path) -> Result<Option<String>, ()> {
    let (file, meta) = match fsx::open_regular(path) {
        Ok(opened) => opened,
        Err(RegularOpenError::Open(error) | RegularOpenError::Inspect(error))
            if error.kind() == io::ErrorKind::NotFound =>
        {
            return Ok(None);
        }
        Err(_) => return Err(()),
    };
    if meta.len() > LIMIT {
        return Err(());
    }
    let mut text = String::new();
    file.take(LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(|_| ())?;
    if text.len() as u64 > LIMIT || source_decode_reason(&text).is_some() {
        return Err(());
    }
    Ok(Some(text))
}

fn versioned(model: &str) -> bool {
    model.strip_prefix("jev-").is_some_and(|version| {
        let fields: Vec<_> = version.split('.').collect();
        fields.len() == 3
            && fields
                .iter()
                .all(|field| !field.is_empty() && field.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn request_digest(payload: &Value, options: &BTreeMap<String, &'static str>) -> String {
    let state = &payload["state"];
    let fields = &state["fields"];
    let field_keys: Vec<_> = options.keys().map(|key| format!("{key}:stage")).collect();
    let fields = members(
        fields,
        field_keys.iter().map(String::as_str).chain(["context"]),
    );
    let questions = &payload["questions"];
    let question = |name: &str, criteria| {
        object([
            ("type", canonical(&questions[name]["type"])),
            ("instructions", canonical(&questions[name]["instructions"])),
            ("criteria", criteria),
        ])
    };
    hash(&object([
        (
            "state",
            object([
                ("purpose", canonical(&state["purpose"])),
                ("fields", fields),
            ]),
        ),
        (
            "questions",
            object([
                (
                    "choice",
                    question(
                        "choice",
                        members(
                            &questions["choice"]["criteria"],
                            options.keys().map(String::as_str),
                        ),
                    ),
                ),
                (
                    "fits",
                    question(
                        "fits",
                        members(&questions["fits"]["criteria"], ["true", "false"]),
                    ),
                ),
            ]),
        ),
    ]))
}

fn members<'a>(value: &Value, names: impl IntoIterator<Item = &'a str>) -> String {
    object(names.into_iter().map(|key| (key, canonical(&value[key]))))
}

fn object<'a>(fields: impl IntoIterator<Item = (&'a str, String)>) -> String {
    let fields = fields
        .into_iter()
        .map(|(key, value)| format!("\"{key}\": {value}"))
        .collect::<Vec<_>>();
    format!("{{{}}}", fields.join(", "))
}

fn array(values: &[&str]) -> String {
    let values = values
        .iter()
        .map(|value| canonical(&json!(value)))
        .collect::<Vec<_>>();
    format!("[{}]", values.join(", "))
}

fn hash(text: &str) -> String {
    format!("sha256:{}", sha256_hex(text.as_bytes()))
}

#[cfg(test)]
#[path = "cache/tests.rs"]
mod tests;
