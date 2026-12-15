use super::{PURPOSE, Rules, StageAdvice, digest, read_reply, setting};
use crate::config::{SourceTable, Value as Setting};
use crate::design_records::RevisionInfo;
use crate::fsx::{
    self,
    links::{Entry, inspect},
};
use crate::lease_document::source_decode_reason;
use crate::review::json::{canonical, pretty_bytes, sha256_hex};
use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

const LIMIT: u64 = 256 * 1024;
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
        let (file, meta) = fsx::open_regular(&path).ok()?;
        if meta.len() > LIMIT {
            return None;
        }
        let mut text = String::new();
        file.take(LIMIT + 1).read_to_string(&mut text).ok()?;
        if text.len() as u64 > LIMIT || source_decode_reason(&text).is_some() {
            return None;
        }
        let saved: Value = serde_json::from_str(&text).ok()?;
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
        let days30 = 30.0 * 24.0 * 3600.0;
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
        let Ok(response) = serde_json::from_slice::<Value>(response) else {
            return;
        };
        let Some(model) = response["model"].as_str().filter(|model| versioned(model)) else {
            return;
        };
        let Some(path) = self.path() else { return };
        let Some(folder) = path.parent() else { return };
        let row = json!({
            "version": 1, "kind": "oah-judgement", "status": "used", "purpose": PURPOSE, "identity": self.identity,
            "outcome": advice.reason.as_deref().unwrap_or("chosen"), "choice": advice.choice,
            "labels": null, "answers": response["answers"], "provider": "typesafe", "applied": "not-applied",
            "answered_model": model, "assessed_at": Utc::now().to_rfc3339(), "score_level": null,
        });
        let bytes = pretty_bytes(&row, 2);
        if bytes.len() as u64 <= LIMIT && std::fs::create_dir_all(folder).is_ok() {
            let _ = fsx::write_atomic(&path, bytes.as_bytes());
        }
    }

    fn path(&self) -> Option<PathBuf> {
        let hex = &self.key[7..];
        let rerank = self.state.join("rerank");
        let judgements = rerank.join("judgements");
        let bucket = judgements.join(&hex[..2]);
        if [&self.state, &rerank, &judgements, &bucket]
            .into_iter()
            .all(|path| matches!(inspect(path), Ok(Entry::Directory | Entry::Missing)))
        {
            let path = bucket.join(format!("{hex}.json"));
            matches!(inspect(&path), Ok(Entry::File | Entry::Missing)).then_some(path)
        } else {
            None
        }
    }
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
