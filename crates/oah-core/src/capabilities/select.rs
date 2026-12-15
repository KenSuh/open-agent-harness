use super::{Entry, digest, qualified};
use crate::lease_document::LeaseExpiryError;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

const OPTION_LIMIT: usize = 8;
pub(super) const RELAY_EFFECTS: &[&str] = &["read-local", "read-network"];

pub(super) fn permits_relay(entry: &Entry) -> bool {
    entry
        .permission
        .effects
        .iter()
        .all(|effect| RELAY_EFFECTS.contains(&effect.as_str()))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Route {
    Direct,
    ParentRelay,
}

pub type Candidate<'a> = (&'a Entry, Route);

pub fn candidates<'a>(
    class: &str,
    child: &'a [Entry],
    parent: Option<&'a [Entry]>,
    now: DateTime<Utc>,
) -> Result<Vec<Candidate<'a>>, LeaseExpiryError> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for (entries, route) in [
        (child, Route::Direct),
        (parent.unwrap_or_default(), Route::ParentRelay),
    ] {
        for entry in entries {
            if entry.class.as_deref() == Some(class)
                && qualified(entry, now)?
                && (route == Route::Direct || permits_relay(entry))
                && seen.insert(entry.id.as_str())
            {
                found.push((entry, route));
            }
        }
    }
    Ok(found)
}

pub struct ClassNeed<'a> {
    pub id: &'a str,
    pub class: &'a str,
}

#[derive(Deserialize, Serialize)]
pub struct PublicSnapshotField {
    pub snapshot_ref: String,
    pub path_or_field: String,
    pub offset: usize,
    pub length: usize,
    pub bytes_digest: String,
    pub text: String,
}

#[derive(Serialize)]
pub struct PublicEvidenceRef {
    pub snapshot_ref: String,
    pub path_digest: String,
    pub slice_digest: String,
}

#[derive(Serialize)]
pub struct CapabilityOption<'a> {
    pub option: String,
    pub need_id: &'a str,
    pub capability_id: &'a str,
    pub entry_digest: &'a str,
    pub schema_digest: Option<&'a Value>,
    pub target_digest: &'a Value,
    pub permission_digest: String,
    pub public_evidence: PublicEvidenceRef,
}

#[derive(Serialize)]
pub struct AdviceRequest<'a> {
    pub class: &'a str,
    pub options: Vec<CapabilityOption<'a>>,
    pub fields: BTreeMap<String, PublicSnapshotField>,
    pub option_map_digest: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Advice {
    pub status: Option<String>,
    pub applied: bool,
    pub choice: Option<String>,
    pub reason: Option<String>,
    pub judgement_ref: Option<String>,
}

/// An advisor sets `applied` only after rechecking its answer against the same request.
pub type Advisor<'a> = dyn FnMut(&AdviceRequest<'_>) -> Advice + 'a;

#[derive(Debug, Serialize)]
pub struct SelectionRecord {
    pub version: u8,
    pub prep_id: String,
    pub need_id: String,
    pub class: String,
    pub option_map_digest: Option<String>,
    pub inventory_digest: String,
    pub policy_digest: String,
    pub judgement_ref: Option<String>,
    pub outcome: &'static str,
    pub selected_option: Option<String>,
    pub selected_entry_digest: Option<String>,
    pub rule_entry_digest: Option<String>,
    pub reason: Option<String>,
    pub applied: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
}

pub struct Selection<'a> {
    pub record: SelectionRecord,
    pub choice: Option<Candidate<'a>>,
    pub deferred: Vec<&'a str>,
}

impl Selection<'_> {
    fn finish(mut self, outcome: &'static str, reason: Option<String>) -> Self {
        self.record.outcome = outcome;
        self.record.reason = reason;
        self.record.id = digest(&self.record);
        self
    }
}

pub fn select<'a>(
    need: ClassNeed<'_>,
    found: &[Candidate<'a>],
    prep: &str,
    inventory_digest: &str,
    mut evidence: impl FnMut(&str) -> Option<PublicSnapshotField>,
    advise: Option<&mut Advisor<'_>>,
) -> Selection<'a> {
    let (shortlist, deferred) = found.split_at(found.len().min(OPTION_LIMIT));
    let rule = shortlist.first().copied();
    let mut result = Selection {
        record: SelectionRecord {
            version: 1,
            prep_id: prep.into(),
            need_id: need.id.into(),
            class: need.class.into(),
            option_map_digest: None,
            inventory_digest: inventory_digest.into(),
            policy_digest: digest(
                json!({"policy": "oah-capability-select/v1", "options": OPTION_LIMIT}),
            ),
            judgement_ref: None,
            outcome: "",
            selected_option: None,
            selected_entry_digest: None,
            rule_entry_digest: rule.map(|(entry, _)| entry.entry_digest.clone()),
            reason: None,
            applied: false,
            id: String::new(),
        },
        choice: rule,
        deferred: deferred
            .iter()
            .map(|(entry, _)| entry.id.as_str())
            .collect(),
    };
    match shortlist.len() {
        0 => return result.finish("no-candidate", Some("no-qualified-entry".into())),
        1 => return result.finish("single-option", None),
        _ => {}
    }
    let mut fields = BTreeMap::new();
    let mut options = Vec::with_capacity(shortlist.len());
    for (index, (entry, _)) in shortlist.iter().enumerate() {
        let key = format!("o{index}");
        let Some(field) = evidence(&entry.id) else {
            return result.finish(
                "no-public-candidate-evidence",
                Some(format!("no linked public documentation for option {key}")),
            );
        };
        options.push(CapabilityOption {
            option: key.clone(),
            need_id: need.id,
            capability_id: &entry.id,
            entry_digest: &entry.entry_digest,
            schema_digest: entry.schema.sha256.as_ref(),
            target_digest: &entry.target_digest,
            permission_digest: digest(&entry.permission),
            public_evidence: PublicEvidenceRef {
                snapshot_ref: field.snapshot_ref.clone(),
                path_digest: digest(&field.path_or_field),
                slice_digest: field.bytes_digest.clone(),
            },
        });
        fields.insert(key, field);
    }
    let option_map_digest = digest(&options);
    result.record.option_map_digest = Some(option_map_digest.clone());
    let Some(advise) = advise else {
        return result.finish("off", Some("judgement-off".into()));
    };
    let request = AdviceRequest {
        class: need.class,
        options,
        fields,
        option_map_digest,
    };
    let answer = advise(&request);
    result.record.judgement_ref = answer.judgement_ref;
    if answer.applied {
        let Some(index) = request
            .options
            .iter()
            .position(|option| Some(option.option.as_str()) == answer.choice.as_deref())
        else {
            return result.finish("error", Some("choice-outside-options".into()));
        };
        result.choice = Some(shortlist[index]);
        result.record.selected_option = answer.choice;
        result.record.selected_entry_digest = Some(request.options[index].entry_digest.into());
        result.record.applied = true;
        return result.finish("selected", None);
    }
    let (outcome, reason) = unapplied(answer.status.as_deref().unwrap_or_default(), answer.reason);
    result.finish(outcome, Some(reason))
}

fn unapplied(status: &str, reason: Option<String>) -> (&'static str, String) {
    if status.starts_with("used") {
        let word = reason
            .filter(|word| !word.is_empty())
            .unwrap_or_else(|| "not-applied".into());
        let outcome = match word.as_str() {
            "no-match" => "no-match",
            "uncertain" => "uncertain",
            "bad-response" => "error",
            _ => "stale",
        };
        return (outcome, word);
    }
    let word = status
        .strip_prefix("unused(")
        .and_then(|word| word.strip_suffix(')'))
        .unwrap_or(if status.is_empty() {
            "not-used"
        } else {
            status
        });
    (
        if word.starts_with("error") {
            "error"
        } else {
            "off"
        },
        word.into(),
    )
}
