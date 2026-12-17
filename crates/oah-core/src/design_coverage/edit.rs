use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, SecondsFormat, Utc};
use num_bigint::BigUint;
use serde_json::{Map, Value, json, value::RawValue};

use crate::design_records::MAX_DIGITS;
use crate::intent::{python_repr, python_space, read_source};
use crate::lease_document::source_decode_reason;
use crate::review::json::sha256_hex;
use crate::review::{license::EligibilityStatus, record::Host};

use super::catalog::reach_into;
use super::evaluate::requirements;
use super::semantic::{link_views, review_license, review_pin};
use super::{
    CoverageError, CoverageRecord, Evidence, GAP_HANDLERS, IMPACTS, LIST_LIMIT, MAX_BYTES, STAGES,
    Stage, answer_ref, array, basis, check_of, digests, evaluate, gap_id, hash, ident, invalid,
    keys, list, note, one_of, open_items, optional, render, resolve_by, resolve_ref, stage_of,
    string, tech_value, tech_values, text, validate_check, validate_link, validate_need,
    validate_record, version_one,
};

const EXPECTED: &[&str] = &["project", "design", "revision", "digest"];
const DEFERRAL: &[&str] = &["reason", "resolve_by", "impact"];
const OPERATIONS: &[(&str, &[&str])] = &[
    ("set-applicability", &["op", "stage", "value", "reason"]),
    (
        "set-check",
        &[
            "op",
            "stage",
            "check",
            "status",
            "impact",
            "note",
            "decision",
            "reason",
            "resolve_by",
            "answer_refs",
        ],
    ),
    ("defer-stage", &["op", "stage", "deferral"]),
    ("confirm-stage", &["op", "stage", "user_confirmation"]),
    ("set-tech", &["op", "label", "value", "decision", "note"]),
    ("link-skill", &["op", "stage", "need", "link"]),
    (
        "unlink-skill",
        &["op", "stage", "need_id", "skill", "reason"],
    ),
    (
        "add-gap",
        &[
            "op",
            "stage",
            "need_id",
            "check",
            "handled_by",
            "note",
            "source_refs",
            "decision_ref",
        ],
    ),
    ("clear-recheck", &["op", "stage"]),
];

/// The current design identity resolved from authority by the caller.
pub struct CoverageEditRef<'a> {
    pub project: &'a str,
    pub design: &'a str,
    pub revision: &'a BigUint,
    pub digest: &'a str,
}

#[derive(Debug)]
pub struct CoverageEditV1(Value);

impl CoverageEditV1 {
    pub fn from_file(path: &Path) -> Result<Self, CoverageError> {
        let native_path: PathBuf = path.components().collect();
        let raw = read_source(&native_path).map_err(|error| invalid(error.to_string()))?;
        Self::parse_input(&raw)
    }

    pub fn parse_input(raw: &str) -> Result<Self, CoverageError> {
        if raw.len() > MAX_BYTES {
            return Err(invalid(format!("the edit is over {MAX_BYTES} bytes")));
        }
        let bad_json = |reason: &str| {
            let detail: String = reason.chars().take(80).collect();
            invalid(format!("is not valid JSON ({detail})"))
        };
        if let Some(reason) = source_decode_reason(raw) {
            return Err(bad_json(&reason));
        }
        let deep = || invalid("nests deeper than 32 levels");
        let parsed: Value = serde_json::from_str(raw).map_err(|error| {
            if error.to_string().starts_with("recursion limit exceeded") {
                deep()
            } else {
                bad_json(&error.to_string())
            }
        })?;
        let mut pending = vec![(&parsed, 1)];
        while let Some((item, depth)) = pending.pop() {
            if depth > 32 {
                return Err(deep());
            }
            match item {
                Value::Array(items) => pending.extend(items.iter().map(|value| (value, depth + 1))),
                Value::Object(items) => {
                    pending.extend(items.values().map(|value| (value, depth + 1)))
                }
                _ => {}
            }
        }
        if !parsed.is_object() {
            check_shape(&parsed, false)?;
        }
        Self::parse(raw)
    }

    pub fn parse(raw: &str) -> Result<Self, CoverageError> {
        let decode_error =
            |error| invalid(format!("the coverage edit is not valid JSON ({error})"));
        let mut envelope: BTreeMap<String, &RawValue> =
            serde_json::from_str(raw).map_err(decode_error)?;
        let expected = envelope
            .remove("expected")
            .map(|raw| {
                let Ok(mut fields) = serde_json::from_str::<BTreeMap<String, &RawValue>>(raw.get())
                else {
                    return serde_json::from_str(raw.get()).map_err(decode_error);
                };
                let revision = fields.remove("revision").map(|raw| {
                    let digits = raw.get();
                    if positive_decimal(digits) {
                        digits
                            .parse::<u64>()
                            .map_or_else(|_| json!(digits), |n| json!(n))
                    } else {
                        Value::Null
                    }
                });
                let mut expected = decode_fields(fields).map_err(decode_error)?;
                if let Some(revision) = revision {
                    expected.insert("revision".into(), revision);
                }
                Ok(Value::Object(expected))
            })
            .transpose()?;
        let mut envelope = decode_fields(envelope).map_err(decode_error)?;
        if let Some(expected) = expected {
            envelope.insert("expected".into(), expected);
        }
        let envelope = Value::Object(envelope);
        let revision = &envelope["expected"]["revision"];
        check_shape(&envelope, positive_u64(revision) || revision.is_string())?;
        Ok(Self(envelope))
    }

    pub fn apply(
        &self,
        record: &CoverageRecord,
        texts: &BTreeMap<String, String>,
        reference: &CoverageEditRef<'_>,
        evidence: &Evidence,
        now: DateTime<Utc>,
    ) -> Result<CoverageRecord, CoverageError> {
        apply_checked(record, &self.0, texts, reference, evidence, now)
    }

    pub fn summary(&self) -> String {
        summary(&self.0)
    }

    pub fn operation_count(&self) -> usize {
        array(&self.0["ops"]).len()
    }

    pub fn render_part(
        &self,
        record: &CoverageRecord,
        texts: &BTreeMap<String, String>,
        reference: &CoverageEditRef<'_>,
        evidence: &Evidence,
    ) -> Result<(String, String), CoverageError> {
        let part = render(&self.apply(record, texts, reference, evidence, Utc::now())?);
        let event = format!(
            "coverage-r{}-{}",
            reference.revision,
            &sha256_hex(part.as_bytes())[..12]
        );
        Ok((part, event))
    }

    pub(super) fn evidence_refs<'a>(
        &'a self,
        reviews: &mut BTreeSet<&'a str>,
        sources: &mut BTreeSet<&'a str>,
    ) {
        for op in array(&self.0["ops"]) {
            match op["op"].as_str() {
                Some("link-skill") => reviews.extend(op["link"]["review"].as_str()),
                Some("add-gap") => {
                    if let Some(refs) = op["source_refs"].as_array() {
                        sources.extend(refs.iter().filter_map(Value::as_str));
                    }
                }
                _ => {}
            }
        }
    }
}

fn decode_fields(
    fields: BTreeMap<String, &RawValue>,
) -> Result<Map<String, Value>, serde_json::Error> {
    fields
        .into_iter()
        .map(|(key, raw)| Ok((key, serde_json::from_str(raw.get())?)))
        .collect()
}

fn positive_decimal(digits: &str) -> bool {
    digits.len() <= MAX_DIGITS
        && digits.starts_with(|c| matches!(c, '1'..='9'))
        && digits.bytes().all(|b| b.is_ascii_digit())
}

fn positive_u64(value: &Value) -> bool {
    value.as_u64().is_some_and(|revision| revision > 0)
}

pub fn check_envelope(value: &Value) -> Result<(), CoverageError> {
    check_shape(value, positive_u64(&value["expected"]["revision"]))
}

fn check_shape(value: &Value, valid_revision: bool) -> Result<(), CoverageError> {
    let envelope = keys(value, &["version", "expected", "ops"], "the coverage edit")?;
    if !version_one(&envelope["version"]) {
        return Err(invalid("the coverage edit is version 1"));
    }
    let expected = keys(
        &envelope["expected"],
        EXPECTED,
        "the coverage edit's expected design",
    )?;
    for key in ["project", "design"] {
        if ident(&expected[key], usize::MAX, key).is_err() {
            return Err(invalid(format!("expected {key} must be an ID")));
        }
    }
    if !valid_revision {
        return Err(invalid("expected revision is a positive number"));
    }
    hash(&expected["digest"], "expected digest")?;
    let mut confirmed = HashSet::new();
    let mut clear = Vec::new();
    for (index, op) in list(&envelope["ops"], 256, "ops")?.iter().enumerate() {
        let position = index + 1;
        let name = op["op"].as_str().unwrap_or_default();
        let Some((_, fields)) = OPERATIONS.iter().find(|(kind, _)| *kind == name) else {
            let names: Vec<_> = OPERATIONS.iter().map(|(kind, _)| *kind).collect();
            return Err(invalid(format!(
                "op {position}: op is one of {}",
                names.join(", ")
            )));
        };
        keys(op, fields, &format!("op {position} ({name})"))?;
        if fields.contains(&"stage") {
            let stage = stage_of(&op["stage"], &format!("op {position} stage"))?.id;
            if name == "confirm-stage" {
                confirmed.insert(stage);
            }
            if name == "clear-recheck" {
                clear.push(stage);
            }
        }
    }
    for stage in clear {
        if !confirmed.contains(stage) {
            return Err(invalid(format!(
                "clear-recheck {stage} is valid only with confirm-stage {stage} in the same edit; it never repairs a mismatch by itself"
            )));
        }
    }
    Ok(())
}

/// Apply an edit supplied as a JSON value. Use [`CoverageEditV1::parse`] for wide wire revisions.
pub fn apply(
    record: &CoverageRecord,
    envelope: &Value,
    texts: &BTreeMap<String, String>,
    reference: &CoverageEditRef<'_>,
    evidence: &Evidence,
    now: DateTime<Utc>,
) -> Result<CoverageRecord, CoverageError> {
    check_envelope(envelope)?;
    apply_checked(record, envelope, texts, reference, evidence, now)
}

fn apply_checked(
    record: &CoverageRecord,
    envelope: &Value,
    texts: &BTreeMap<String, String>,
    reference: &CoverageEditRef<'_>,
    evidence: &Evidence,
    now: DateTime<Utc>,
) -> Result<CoverageRecord, CoverageError> {
    let expected = &envelope["expected"];
    let project = string(&expected["project"]);
    let design = string(&expected["design"]);
    let digest = string(&expected["digest"]);
    let revision = &expected["revision"];
    let expected_revision = revision
        .as_str()
        .map_or_else(|| revision.to_string(), str::to_owned);
    if project != reference.project
        || design != reference.design
        || digest != reference.digest
        || expected_revision != reference.revision.to_string()
    {
        return Err(CoverageError {
            code: "OAH_DESIGN_CONTEXT_STALE",
            detail: format!(
                "the edit was built from {project}/{design} r{expected_revision} {digest}, but the design is now r{} {}; read the coverage again and rebuild the edit",
                reference.revision, reference.digest
            ),
        });
    }
    let at = now.to_rfc3339_opts(SecondsFormat::Secs, false);
    let before = digests(record, texts, evidence);
    let mut work = record.clone();
    let mut confirmed = HashSet::new();
    for (index, op) in array(&envelope["ops"]).iter().enumerate() {
        let kind = string(&op["op"]);
        let where_ = format!("op {} ({kind})", index + 1);
        if kind == "set-tech" {
            set_tech(&mut work.0["tech"], op, &where_)?;
            continue;
        }
        let stage = stage_of(&op["stage"], "stage")?;
        if kind == "confirm-stage" {
            let confirmation = keys(
                &op["user_confirmation"],
                &["source_ref", "confirmed"],
                &format!("{where_} user_confirmation"),
            )?;
            hash(&confirmation["source_ref"], &format!("{where_} source_ref"))?;
            if confirmation["confirmed"] != true {
                return Err(invalid(format!(
                    "{where_}: a confirmation records the user's yes (confirmed: true)"
                )));
            }
            confirm(&mut work, stage, texts, revision, evidence, &at)?;
            confirmed.insert(stage.id);
            continue;
        }
        let row = row_mut(&mut work, stage.id);
        match kind {
            "set-applicability" => set_applicability(row, stage, op, &where_)?,
            "set-check" => set_check(row, stage, op, texts, &where_)?,
            "defer-stage" => {
                optional(&op["deferral"], |deferral| {
                    let deferral = keys(deferral, DEFERRAL, &format!("{where_} deferral"))?;
                    text(
                        &deferral["reason"],
                        4096,
                        &format!("{where_} deferral reason"),
                    )?;
                    resolve_by(
                        &deferral["resolve_by"],
                        &format!("{where_} deferral resolve_by"),
                    )?;
                    if !deferral["impact"]
                        .as_str()
                        .is_some_and(|impact| IMPACTS.contains(&impact))
                    {
                        return Err(invalid(format!(
                            "{where_}: deferral impact is minor or outcome"
                        )));
                    }
                    Ok(())
                })?;
                row["deferral"] = op["deferral"].clone();
            }
            "clear-recheck" => row["recheck"] = json!([]),
            "link-skill" => link_skill(row, stage, op, evidence)?,
            "unlink-skill" => {
                text(&op["reason"], 4096, &format!("{where_} reason"))?;
                let skills = items_mut(row, "skills");
                let count = skills.len();
                skills.retain(|link| {
                    link["need_id"] != op["need_id"] || link["skill"] != op["skill"]
                });
                if skills.len() == count {
                    return Err(invalid(format!(
                        "{where_}: {} is not linked to need {} in {}",
                        shown(&op["skill"]),
                        shown(&op["need_id"]),
                        stage.id
                    )));
                }
            }
            "add-gap" => add_gap(row, stage, op, texts, evidence, &where_)?,
            _ => unreachable!("checked coverage operation"),
        }
    }
    let wide = std::array::from_fn(|i| work.0["stages"][i]["confirmation"]["revision"].is_string());
    validate_record(&work.0, &wide)?;
    let after = digests(&work, texts, evidence);
    for stage in STAGES {
        let row = row_mut(&mut work, stage.id);
        if row["confirmation"].is_null() || confirmed.contains(stage.id) {
            continue;
        }
        let reach = reach_into(stage.id);
        let recheck = items_mut(row, "recheck");
        for input in STAGES.iter().filter(|input| reach.contains(&input.id)) {
            let old = before
                .get(input.id)
                .expect("digest for every stage")
                .0
                .as_deref();
            let new = after
                .get(input.id)
                .expect("digest for every stage")
                .0
                .as_deref();
            if old == new {
                continue;
            }
            let prefix = |digest: Option<&str>| {
                digest
                    .unwrap_or("unknown")
                    .chars()
                    .take(19)
                    .collect::<String>()
            };
            let because = format!("input:{}", input.id);
            let to = prefix(new);
            if !recheck
                .iter()
                .any(|item| item["because"] == because && item["to"] == to)
            {
                recheck.push(
                    json!({"because": because, "from": prefix(old), "to": to, "noted_at": at}),
                );
                if recheck.len() > 64 {
                    recheck.remove(0);
                }
            }
        }
    }
    if render(&work).len() > MAX_BYTES {
        return Err(invalid(format!(
            "the new coverage part would be over {MAX_BYTES} bytes"
        )));
    }
    Ok(work)
}

fn row_mut<'a>(record: &'a mut CoverageRecord, stage: &str) -> &'a mut Value {
    items_mut(&mut record.0, "stages")
        .iter_mut()
        .find(|row| row["id"] == stage)
        .expect("record contains each catalog stage")
}

fn items_mut<'a>(row: &'a mut Value, field: &str) -> &'a mut Vec<Value> {
    row[field]
        .as_array_mut()
        .expect("record contains the validated list")
}

fn shown(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        _ => value.to_string(),
    }
}

fn set_tech(tech: &mut Value, op: &Value, where_: &str) -> Result<(), CoverageError> {
    let label = op["label"].as_str().unwrap_or_default();
    if tech_values(label).is_none() {
        let label = op["label"]
            .as_str()
            .map_or_else(|| shown(&op["label"]), python_repr);
        return Err(invalid(format!("{where_}: unknown tech label {label}")));
    }
    optional(&op["decision"], |value| {
        ident(value, 64, &format!("{where_} decision"))
    })?;
    note(&op["note"], &format!("{where_} note"))?;
    if op["value"] == "undecided" {
        tech.as_object_mut()
            .expect("validated tech object")
            .remove(label);
    } else {
        tech_value(label, &op["value"])?;
        tech[label] = json!({"value": op["value"], "decision": op["decision"], "note": op["note"]});
    }
    Ok(())
}

fn set_applicability(
    row: &mut Value,
    stage: &Stage,
    op: &Value,
    where_: &str,
) -> Result<(), CoverageError> {
    let value = op["value"].as_str().unwrap_or_default();
    if !matches!(value, "applies" | "not-applicable" | "undecided") {
        return Err(invalid(format!(
            "{where_}: value is applies, not-applicable or undecided"
        )));
    }
    if !stage.may_be_na && value != "applies" {
        return Err(invalid(format!(
            "{where_}: {} always applies; only access, server and payment may be not-applicable",
            stage.id
        )));
    }
    if value == "not-applicable" {
        text(&op["reason"], 4096, &format!("{where_} reason"))?;
    } else if !op["reason"].is_null() {
        return Err(invalid(format!(
            "{where_}: only not-applicable takes a reason"
        )));
    }
    row["applicability"] = op["value"].clone();
    row["reason"] = op["reason"].clone();
    Ok(())
}

fn set_check(
    row: &mut Value,
    stage: &Stage,
    op: &Value,
    texts: &BTreeMap<String, String>,
    where_: &str,
) -> Result<(), CoverageError> {
    check_of(stage, &op["check"])?;
    let id = string(&op["check"]);
    let mut new = op.as_object().expect("checked operation").clone();
    new.remove("op");
    new.remove("stage");
    new.remove("check");
    new.insert("id".into(), json!(id));
    let new = Value::Object(new);
    validate_check(&new, stage, id)?;
    for reference in array(&new["answer_refs"]) {
        check_ref_now(texts, reference, where_)?;
    }
    *items_mut(row, "checks")
        .iter_mut()
        .find(|check| check["id"] == id)
        .expect("record contains each catalog check") = new;
    Ok(())
}

fn check_ref_now(
    texts: &BTreeMap<String, String>,
    reference: &Value,
    where_: &str,
) -> Result<(), CoverageError> {
    let part = string(&reference["part"]);
    let region = string(&reference["region"]);
    let Some(fresh) = resolve_ref(texts, reference) else {
        return Err(invalid(format!(
            "{where_}: {part}:{region} is not in this revision (a missing part, or a missing or repeated `### [decision:<stage>.<check>]` heading)"
        )));
    };
    if reference["sha256"] != fresh {
        return Err(invalid(format!(
            "{where_}: {part}:{region} has sha256 {fresh}, not {}; read the design again",
            string(&reference["sha256"])
        )));
    }
    Ok(())
}

fn confirm(
    work: &mut CoverageRecord,
    stage: &Stage,
    texts: &BTreeMap<String, String>,
    revision: &Value,
    evidence: &Evidence,
    at: &str,
) -> Result<(), CoverageError> {
    let id = stage.id;
    let row = row_mut(work, id);
    if row["applicability"] == "not-applicable" {
        return Err(invalid(format!(
            "{id} is not applicable; there is nothing to confirm"
        )));
    }
    if !row["deferral"].is_null() {
        return Err(invalid(format!(
            "{id} is deferred; clear the deferral (defer-stage with null) before confirming it"
        )));
    }
    for check in items_mut(row, "checks") {
        let check_id = string(&check["id"]).to_owned();
        for reference in items_mut(check, "answer_refs") {
            let fresh = resolve_ref(texts, reference).ok_or_else(|| {
                invalid(format!(
                    "confirm {id}: the answer of {id}.{check_id} ({}:{}) is not in this revision",
                    string(&reference["part"]),
                    string(&reference["region"])
                ))
            })?;
            reference["sha256"] = json!(fresh);
        }
    }
    let row = array(&work.0["stages"])
        .iter()
        .find(|row| row["id"] == id)
        .expect("record contains each catalog stage");
    let links = link_views(&work.0, row, evidence);
    let problems = requirements(&work.0, row, id, &links, &open_items(&work.0, row));
    if !problems.is_empty() {
        return Err(invalid(format!(
            "confirm {id}: not confirmable yet: {}",
            problems.join("; ")
        )));
    }
    if id == "confirm" {
        let report = evaluate(work, texts, evidence);
        let waiting: Vec<_> = report
            .stages
            .iter()
            .filter(|view| {
                view.id != id
                    && !(matches!(view.status, "confirmed" | "not-applicable") && !view.recheck
                        || view.status == "deferred" && view.deferral["impact"] == "minor")
            })
            .map(|view| view.id)
            .collect();
        if !waiting.is_empty() {
            return Err(invalid(format!(
                "confirm the design only after every other stage is resolved; waiting: {}",
                waiting.join(", ")
            )));
        }
    }
    let fresh = digests(work, texts, evidence);
    let Some(current) = basis(id, &fresh)? else {
        let unknown: BTreeSet<_> = reach_into(id)
            .into_iter()
            .flat_map(|name| {
                fresh
                    .get(name)
                    .expect("digest for every stage")
                    .1
                    .iter()
                    .map(String::as_str)
            })
            .collect();
        let detail = unknown.into_iter().collect::<Vec<_>>().join("; ");
        let detail = if detail.is_empty() {
            "unknown"
        } else {
            &detail
        };
        return Err(invalid(format!(
            "confirm {id}: an input it depends on cannot be read ({detail})"
        )));
    };
    row_mut(work, id)["confirmation"] = json!({"revision": revision, "basis": current, "at": at});
    Ok(())
}

fn link_skill(
    row: &mut Value,
    stage: &Stage,
    op: &Value,
    evidence: &Evidence,
) -> Result<(), CoverageError> {
    let need = &op["need"];
    let link = &op["link"];
    let (id, _) = validate_need(need, stage)?;
    if need["resolution"] != "skill" {
        return Err(invalid(
            "link-skill stores a need resolved by the skill it links",
        ));
    }
    let (_, skill) = validate_link(link, &HashMap::from([(id, need)]))?;
    let review = link["review"].as_str().and_then(|id| evidence.reviews.get(id)).ok_or_else(|| invalid(format!(
        "link-skill {skill}: review {} is not a reviewed skill in this state folder; review it first (`oah skills review`)",
        shown(&link["review"])
    )))?;
    if link["pin"] != review_pin(review) {
        return Err(invalid(format!(
            "link-skill {skill}: the pin differs from its review"
        )));
    }
    if link["license"] != review_license(review) {
        return Err(invalid(format!(
            "link-skill {skill}: the license differs from its review"
        )));
    }
    if review.license.eligibility != EligibilityStatus::Eligible {
        return Err(invalid(format!(
            "link-skill {skill}: its license is not eligible under the policy"
        )));
    }
    let hosts: Vec<_> = review
        .compatibility
        .hosts
        .iter()
        .map(|host| match host {
            Host::Claude => "claude",
            Host::Codex => "codex",
        })
        .collect();
    let required: Vec<_> = array(&need["host"]).iter().map(string).collect();
    if required.iter().any(|host| !hosts.contains(host)) {
        let supported = if hosts.is_empty() {
            "no host".into()
        } else {
            hosts.join(", ")
        };
        return Err(invalid(format!(
            "link-skill {skill}: the review supports {supported}, not {}",
            required.join(", ")
        )));
    }
    if review.frontmatter.model_invocable == Some(false) && need["invocation"] != "user-only" {
        return Err(invalid(format!(
            "link-skill {skill}: the skill disables model invocation; its need is user-only"
        )));
    }
    let needs = items_mut(row, "needs");
    needs.retain(|item| item["id"] != id);
    needs.push(need.clone());
    let skills = items_mut(row, "skills");
    skills.retain(|item| item["need_id"] != id || item["skill"] != skill);
    skills.push(link.clone());
    items_mut(row, "gaps").retain(|gap| gap["need_id"] != id);
    Ok(())
}

fn add_gap(
    row: &mut Value,
    stage: &Stage,
    op: &Value,
    texts: &BTreeMap<String, String>,
    evidence: &Evidence,
    where_: &str,
) -> Result<(), CoverageError> {
    let need_id = &op["need_id"];
    let need = items_mut(row, "needs")
        .iter_mut()
        .find(|item| item["id"] == *need_id)
        .ok_or_else(|| {
            invalid(format!(
                "{where_}: need {} is not stored in {}",
                shown(need_id),
                stage.id
            ))
        })?;
    let check = &op["check"];
    check_of(stage, check)?;
    if !need["check"].is_null() && need["check"] != *check {
        return Err(invalid(format!(
            "{where_}: need {} belongs to {}.{}, not {}",
            shown(need_id),
            stage.id,
            string(&need["check"]),
            string(check)
        )));
    }
    let handler = one_of(
        &op["handled_by"],
        GAP_HANDLERS,
        &format!("{where_}: handled_by"),
    )?;
    let refs = list(
        &op["source_refs"],
        LIST_LIMIT,
        &format!("{where_} source refs"),
    )?;
    for reference in refs {
        hash(reference, &format!("{where_} source ref"))?;
    }
    for reference in refs.iter().map(string) {
        if !evidence.sources.contains_key(reference) && !evidence.reviews.contains_key(reference) {
            return Err(invalid(format!(
                "{where_}: source ref {reference} is not a verified source or review in this state folder"
            )));
        }
    }
    let decision = &op["decision_ref"];
    answer_ref(decision, &format!("{where_} decision_ref"))?;
    check_ref_now(texts, decision, where_)?;
    let note = &op["note"];
    text(note, 4096, &format!("{where_} note"))?;
    if refs.is_empty() && handler != "oah-questions" {
        return Err(invalid(format!(
            "{where_}: only an oah-questions gap may have no source refs"
        )));
    }
    need["resolution"] = json!("gap");
    need["review"] = Value::Null;
    need["gap"] =
        json!({"handler": handler, "reason": note, "source_refs": refs, "decision_ref": decision});
    let mut gap = json!({"version": 1, "need_id": need_id, "check": check, "handled_by": handler,
        "note": note, "source_refs": refs, "decision_ref": decision});
    gap["id"] = json!(gap_id(gap.as_object().expect("gap object")));
    let gaps = items_mut(row, "gaps");
    gaps.retain(|item| item["need_id"] != *need_id);
    gaps.push(gap);
    items_mut(row, "skills").retain(|item| item["need_id"] != *need_id);
    Ok(())
}

pub fn summary(envelope: &Value) -> String {
    let mut seen = HashSet::new();
    let mut parts = Vec::new();
    for op in array(&envelope["ops"]) {
        let kind = string(&op["op"]);
        let stage = op["stage"].as_str().unwrap_or_default();
        let target = if kind == "set-check" {
            format!("{stage}.{}", shown(&op["check"]))
        } else if !stage.is_empty() {
            stage.to_owned()
        } else {
            op["label"].as_str().unwrap_or_default().to_owned()
        };
        let part = format!("{kind} {target}");
        let part = part.trim_matches(python_space).to_owned();
        if seen.insert(part.clone()) {
            parts.push(part);
        }
    }
    let reason = if parts.is_empty() {
        "re-render".into()
    } else {
        parts.join(", ")
    };
    let reason = format!("Coverage: {reason}");
    if reason.chars().count() <= 160 {
        reason
    } else {
        format!("{}...", reason.chars().take(157).collect::<String>())
    }
}
