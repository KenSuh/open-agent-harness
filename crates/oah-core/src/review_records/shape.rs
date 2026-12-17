use super::{Kind, digest};
use crate::intent::python_space;
use serde_json::Value;
use std::collections::HashSet;

pub(super) const RECEIPT_OUTCOMES: &[&str] = &["converged", "changes-requested", "needs-decision"];
const ENGINES: &[&str] = &["claude", "codex", "human"];

pub(super) fn name(name: &str) -> Option<(Kind, &str)> {
    let stem = name.strip_suffix(".json")?;
    if let Some(round) = stem.strip_prefix('R').filter(|id| valid_number(id)) {
        return Some((Kind::Receipt, round));
    }
    let (attempt, suffix) = stem.split_once('-')?;
    if !attempt.strip_prefix('A').is_some_and(valid_number) {
        return None;
    }
    let kind = match suffix {
        "start" => Kind::AttemptStart,
        "outcome" => Kind::AttemptOutcome,
        "head" => Kind::AttemptHead,
        _ => return None,
    };
    Some((kind, attempt))
}

fn valid_number(id: &str) -> bool {
    id.len() <= 9
        && id.starts_with(|c| matches!(c, '1'..='9'))
        && id.bytes().all(|b| b.is_ascii_digit())
}

pub(super) fn receipt_name(value: &Value) -> bool {
    matches!(value.as_str().and_then(name), Some((Kind::Receipt, _)))
}

pub(super) fn is_digest(value: &str) -> bool {
    value
        .strip_prefix("sha256:")
        .is_some_and(|value| value.len() == 64 && lower_hex(value))
}

pub(super) fn sha(value: &Value) -> bool {
    value.as_str().is_some_and(valid_sha)
}

pub(super) fn valid_sha(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && lower_hex(value)
}

fn lower_hex(text: &str) -> bool {
    text.bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

pub(super) fn one_of(value: &Value, choices: &[&str]) -> bool {
    value.as_str().is_some_and(|value| choices.contains(&value))
}

pub(super) fn text(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|value| !value.trim_matches(python_space).is_empty())
}

pub(super) fn count(value: &Value) -> bool {
    value.as_u64().is_some_and(|count| count > 0)
}

fn ids(value: &Value) -> bool {
    let Some(items) = value.as_array() else {
        return false;
    };
    let mut seen = HashSet::new();
    !items.is_empty()
        && items
            .iter()
            .all(|item| text(item) && seen.insert(item.as_str()))
}

pub(super) fn check_record(
    record: &Value,
    kind: Kind,
    ident: &str,
    task: &str,
) -> Result<(), &'static str> {
    if !record.is_object() {
        return Err("expected a JSON object");
    }
    if record["kind"] != kind.wire() || record["schema"].as_u64() != Some(1) {
        return Err("kind or schema does not match");
    }
    if record["task"] != task
        && (kind == Kind::Receipt || record["task"] != digest(task.as_bytes()))
    {
        return Err("task does not match");
    }
    if kind == Kind::Receipt {
        if record["round"].as_u64() != ident.parse::<u64>().ok() {
            return Err("round does not match the file name");
        }
        return receipt_shape(record);
    }
    if record["attempt_id"] != ident {
        return Err("attempt id does not match the file name");
    }
    attempt_shape(record, kind)
}

fn receipt_shape(record: &Value) -> Result<(), &'static str> {
    if !sha(&record["base"]) || !sha(&record["head"]) {
        return Err("base and head must be full commit SHAs");
    }
    if !count(&record["series_round"]) {
        return Err("series_round must be a round number");
    }
    if !one_of(&record["verdict"], &["approve", "request_changes"])
        || !one_of(&record["outcome"], RECEIPT_OUTCOMES)
    {
        return Err("unknown verdict or outcome");
    }
    let (Some(findings), Some(classes)) =
        (record["findings"].as_array(), record["classes"].as_array())
    else {
        return Err("findings and classes must be lists");
    };
    if !findings.iter().all(|item| {
        text(&item["finding_id"])
            && text(&item["class_id"])
            && one_of(&item["severity"], &["P0", "P1", "P2", "P3"])
    }) {
        return Err("findings need a finding_id, a class_id and a P0-P3 severity");
    }
    if !classes.iter().all(|item| {
        ["class_id", "mechanism", "rule"]
            .iter()
            .all(|&key| text(&item[key]))
    }) {
        return Err("classes need a class_id, a mechanism and a rule");
    }
    Ok(())
}

fn attempt_shape(record: &Value, kind: Kind) -> Result<(), &'static str> {
    let (required, optional): (&[&str], &[&str]) = match kind {
        Kind::AttemptStart => (
            &[
                "source_receipt",
                "source_receipt_digest",
                "finding_ids",
                "class_ids",
                "before_head",
                "engine",
                "manual",
                "started_at",
            ],
            &["run_id"],
        ),
        Kind::AttemptOutcome => (
            &["outcome", "after_head", "evidence", "finished_at"],
            &["run_id"],
        ),
        Kind::AttemptHead => (
            &["after_head", "evidence", "bound_at"],
            &["run_id", "engine"],
        ),
        Kind::Receipt => unreachable!(),
    };
    let members = record.as_object().unwrap();
    if required.iter().any(|&key| !members.contains_key(key)) {
        return Err("required fields are missing");
    }
    if members.keys().any(|key| {
        let key = key.as_str();
        !matches!(key, "schema" | "kind" | "task" | "attempt_id")
            && !required.contains(&key)
            && !optional.contains(&key)
    }) {
        return Err("unknown fields");
    }
    if record.get("run_id").is_some_and(|value| !text(value)) {
        return Err("run_id must be text");
    }
    if record
        .get("engine")
        .is_some_and(|value| !one_of(value, ENGINES))
    {
        return Err("engine must be a known author engine");
    }
    match kind {
        Kind::AttemptStart => {
            if !receipt_name(&record["source_receipt"])
                || !record["source_receipt_digest"]
                    .as_str()
                    .is_some_and(is_digest)
            {
                return Err("invalid source receipt name or digest");
            }
            if !ids(&record["finding_ids"]) || !ids(&record["class_ids"]) {
                return Err("finding_ids and class_ids must be non-empty lists of unique ids");
            }
            if !sha(&record["before_head"])
                || !record["manual"].is_boolean()
                || !text(&record["started_at"])
            {
                return Err("invalid before_head, manual or started_at");
            }
        }
        Kind::AttemptOutcome => {
            if !one_of(
                &record["outcome"],
                &["applied", "no-change", "failed", "aborted"],
            ) {
                return Err("unknown attempt outcome");
            }
            let after = &record["after_head"];
            if !after.is_null() && (!sha(after) || record["outcome"] != "applied") {
                return Err("after_head must be null or a full commit SHA for an applied outcome");
            }
            if !text(&record["evidence"]) || !text(&record["finished_at"]) {
                return Err("evidence and finished_at must be non-empty text");
            }
        }
        Kind::AttemptHead => {
            if !sha(&record["after_head"])
                || !text(&record["evidence"])
                || !text(&record["bound_at"])
            {
                return Err("invalid after_head, evidence or bound_at");
            }
        }
        Kind::Receipt => unreachable!(),
    }
    Ok(())
}
