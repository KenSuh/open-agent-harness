use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use chrono::{DateTime, TimeDelta, Utc};
use regex::Regex;
use serde_json::{Value, json};
use unicode_general_category::{GeneralCategory, get_general_category};

use crate::Coded;
use crate::design_records::{check_id, valid_digest};
use crate::intent::{normalize_newlines, python_repr, python_space};
use crate::review::json::{canonical, python_float};

use super::super::{FENCE, envelope_id, text_digest};
use super::{Result, invalid};

const LINE: usize = 200;
pub(in crate::design_materials) const TEXT: usize = 1000;
const LIST: usize = 32;
const STATUSES: &str = "untested, tested, incompatible";

pub(super) fn exact(value: &Value, keys: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.len() == keys.len() && keys.iter().all(|k| map.contains_key(*k)))
}

pub(in crate::design_materials) fn subset(value: &Value, keys: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.keys().all(|key| keys.contains(&key.as_str())))
}

pub(super) fn integer(value: &Value) -> bool {
    value.is_i64() || value.is_u64()
}

pub(super) fn version(value: &Value, expected: f64) -> bool {
    value.as_f64() == Some(expected) || (expected == 1.0 && *value == true)
}

pub(super) fn scalar_key(value: &Value) -> String {
    match value {
        Value::Bool(flag) => i32::from(*flag).to_string(),
        Value::Number(n) if integer(value) => n.to_string(),
        Value::Number(n) => {
            let float = n.as_f64().expect("finite JSON number");
            if float.fract() == 0.0 && float.abs() < 1e24 {
                (float as i128).to_string()
            } else {
                python_float(float)
            }
        }
        _ => canonical(value),
    }
}

pub(in crate::design_materials) fn equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| equal(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, item)| b.get(key).is_some_and(|other| equal(item, other)))
        }
        (Value::Bool(_) | Value::Number(_), Value::Bool(_) | Value::Number(_)) => {
            scalar_key(left) == scalar_key(right)
        }
        _ => left == right,
    }
}

pub(super) fn same(stored: &Value, normalized: impl Into<Value>, what: &str) -> Result<()> {
    if equal(stored, &normalized.into()) {
        Ok(())
    } else {
        Err(invalid(format!("{what} is not in its recorded form")))
    }
}

pub(in crate::design_materials) fn id<'a>(value: &'a Value, what: &str) -> Result<&'a str> {
    let Some(text) = value.as_str() else {
        return Err(invalid(format!(
            "{what} ID {}: use lowercase letters and digits joined by single hyphens, up to 40 \
             characters, such as academy-booking (not a Windows device name such as con or nul)",
            repr(value)
        )));
    };
    check_id(text, what).map_err(|error| invalid(error.message()))?;
    Ok(text)
}

fn repr(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::String(text) => python_repr(text),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(repr).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(fields) => format!(
            "{{{}}}",
            fields
                .iter()
                .map(|(key, item)| { format!("{}: {}", python_repr(key), repr(item)) })
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Number(_) => canonical(value),
    }
}

pub(super) fn is_digest(value: &Value) -> bool {
    value.as_str().is_some_and(valid_digest)
}

pub(in crate::design_materials) fn digest<'a>(
    value: &'a Value,
    what: &str,
    optional: bool,
) -> Result<&'a Value> {
    if is_digest(value) || (optional && value.is_null()) {
        Ok(value)
    } else {
        Err(invalid(format!("{what} is a sha256:<hex> digest")))
    }
}

fn unsafe_char(ch: char) -> bool {
    (ch.is_ascii_control() && !matches!(ch, '\t' | '\n'))
        || matches!(ch, '\u{13439}'..='\u{1343f}')
        || matches!(
            get_general_category(ch),
            GeneralCategory::Format
                | GeneralCategory::LineSeparator
                | GeneralCategory::ParagraphSeparator
        )
}

pub(in crate::design_materials) fn line(
    value: &Value,
    what: &str,
    limit: usize,
    optional: bool,
) -> Result<String> {
    if optional && value.is_null() {
        return Ok(String::new());
    }
    let error = || {
        invalid(format!(
            "{what} must be text of up to {limit} characters without control characters"
        ))
    };
    let text = value
        .as_str()
        .ok_or_else(error)?
        .split(python_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if (!optional && text.is_empty())
        || text.chars().count() > limit
        || text.chars().any(unsafe_char)
    {
        return Err(error());
    }
    Ok(text)
}

pub(in crate::design_materials) fn lines(value: &Value, what: &str) -> Result<Vec<String>> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    value
        .as_array()
        .filter(|items| items.len() <= LIST)
        .ok_or_else(|| invalid(format!("{what} must be a list of up to {LIST} lines")))?
        .iter()
        .map(|item| line(item, what, LINE, false))
        .collect()
}

pub(in crate::design_materials) fn narrative(value: &Value) -> Result<String> {
    const LIMIT: usize = 64 * 1024;
    if value.is_null() {
        return Ok(String::new());
    }
    let text = value
        .as_str()
        .filter(|text| text.len() <= LIMIT)
        .ok_or_else(|| invalid(format!("narrative is text of up to {LIMIT} bytes")))?;
    let text = normalize_newlines(text);
    let text = text.trim_matches('\n');
    if text.chars().any(unsafe_char) {
        return Err(invalid(
            "narrative holds control, format or line-separator characters",
        ));
    }
    if text.split('\n').any(|line| {
        let line = line.trim_start_matches(python_space);
        line.to_ascii_lowercase().starts_with("<!-- oah") || line.starts_with(FENCE)
    }) {
        return Err(invalid(
            "a narrative line starts with an oah marker or the materials fence; reword or indent it",
        ));
    }
    Ok(text.to_owned())
}

fn time(value: &Value, what: &str, now: Option<DateTime<Utc>>) -> Result<String> {
    static ISO: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]{1,6})?(?:Z|\+00:00)\z").unwrap()
    });
    let error = || invalid(format!("{what} is a UTC time that is not in the future"));
    let text = value
        .as_str()
        .filter(|text| ISO.is_match(text) && !text.starts_with("0000") && &text[17..19] != "60")
        .ok_or_else(error)?;
    let moment = DateTime::parse_from_rfc3339(text).map_err(|_| error())?;
    if now.is_some_and(|now| moment.signed_duration_since(now) > TimeDelta::minutes(5)) {
        return Err(error());
    }
    Ok(moment.format("%Y-%m-%dT%H:%M:%S+00:00").to_string())
}

pub(in crate::design_materials) fn decision_input(value: &Value, ident: &str) -> Result<Value> {
    if !subset(
        value,
        &["need", "constraints", "platform", "kind", "compatibility"],
    ) || value.get("need").is_none()
    {
        return Err(invalid(format!(
            "decision {ident}: decision_inputs has need and optionally constraints, platform, kind and compatibility"
        )));
    }
    Ok(json!({
        "need": line(&value["need"], &format!("decision {ident} need"), TEXT, false)?,
        "constraints": lines(&value["constraints"], &format!("decision {ident} constraints"))?,
        "platform": lines(&value["platform"], &format!("decision {ident} platform"))?,
        "kind": line(&value["kind"], &format!("decision {ident} kind"), 64, true)?,
        "compatibility": lines(&value["compatibility"], &format!("decision {ident} compatibility"))?,
    }))
}

fn field_or<'a>(value: &'a Value, key: &str, default: &'a Value) -> &'a Value {
    value.get(key).unwrap_or(default)
}

pub(in crate::design_materials) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(items) => !items.is_empty(),
    }
}

fn is_status(value: &Value) -> bool {
    matches!(value.as_str(), Some("untested" | "tested" | "incompatible"))
}

fn evidence(
    value: &Value,
    what: &str,
    status: &Value,
    now: Option<DateTime<Utc>>,
) -> Result<Vec<Value>> {
    let items = if value.is_null() {
        &[][..]
    } else {
        value
            .as_array()
            .filter(|runs| runs.len() <= 8)
            .map(Vec::as_slice)
            .ok_or_else(|| invalid(format!("{what}.evidence must be a list of up to 8 runs")))?
    };
    let mut runs = Vec::new();
    for run in items {
        if !subset(
            run,
            &["environment", "command", "exit", "at", "output_sha256"],
        ) {
            return Err(invalid(format!(
                "{what}.evidence entries are objects with environment, command, exit, at, output_sha256"
            )));
        }
        if !integer(&run["exit"])
            || !run["output_sha256"].as_str().is_some_and(|text| {
                text.len() == 64
                    && text
                        .bytes()
                        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            })
        {
            return Err(invalid(format!(
                "{what}.evidence needs exit (a whole number) and output_sha256 (64 hex)"
            )));
        }
        runs.push(json!({
            "environment": line(&run["environment"], &format!("{what}.evidence.environment"), LINE, false)?,
            "command": line(&run["command"], &format!("{what}.evidence.command"), 500, false)?,
            "exit": run["exit"],
            "at": time(&run["at"], &format!("{what}.evidence.at"), now)?,
            "output_sha256": run["output_sha256"],
        }));
    }
    if status == "tested"
        && (runs.is_empty() || runs.iter().any(|run| run["exit"].as_i64() != Some(0)))
    {
        return Err(invalid(format!(
            "{what}: tested needs at least one recorded run, and every run must exit 0"
        )));
    }
    if status == "incompatible" && runs.is_empty() {
        return Err(invalid(format!(
            "{what}: incompatible needs the recorded run that showed it"
        )));
    }
    Ok(runs)
}

pub(in crate::design_materials) fn integration(
    value: &Value,
    what: &str,
    now: Option<DateTime<Utc>>,
) -> Result<Value> {
    if truthy(value) && !subset(value, &["method", "status", "evidence", "claim"]) {
        return Err(invalid(format!(
            "{what}.integration is an object with method, status and evidence"
        )));
    }
    let default_method = json!("dependency");
    let default_status = json!("untested");
    let method = field_or(value, "method", &default_method);
    let status = field_or(value, "status", &default_status);
    if !matches!(
        method.as_str(),
        Some("dependency" | "vendored" | "reference" | "service")
    ) || !is_status(status)
        || field_or(value, "claim", &json!("reported")) != "reported"
    {
        return Err(invalid(format!(
            "{what}.integration: method is one of dependency, vendored, reference, service, status one of {STATUSES}"
        )));
    }
    Ok(json!({
        "method": method, "status": status, "evidence": evidence(&value["evidence"], what, status, now)?,
        "claim": "reported",
    }))
}

pub(in crate::design_materials) fn package(value: &Value, what: &str) -> Result<Value> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    if !subset(value, &["ecosystem", "name", "version", "registry"])
        || field_or(value, "registry", &json!("unverified")) != "unverified"
    {
        return Err(invalid(format!(
            "{what}.package is an object with ecosystem, name and version"
        )));
    }
    Ok(json!({
        "ecosystem": line(&value["ecosystem"], &format!("{what}.package.ecosystem"), 40, false)?,
        "name": line(&value["name"], &format!("{what}.package.name"), LINE, false)?,
        "version": line(&value["version"], &format!("{what}.package.version"), 64, false)?,
        "registry": "unverified",
    }))
}

pub(in crate::design_materials) fn stack(
    value: &Value,
    materials: &BTreeMap<&str, &Value>,
    now: Option<DateTime<Utc>>,
) -> Result<Value> {
    if !subset(
        value,
        &[
            "id",
            "languages",
            "materials",
            "compatibility",
            "evidence",
            "learning_cost",
            "operating_cost",
            "reason",
            "chosen",
        ],
    ) {
        return Err(invalid(
            "each stack is an object with id, languages, materials, compatibility, evidence, learning_cost, operating_cost, reason and chosen",
        ));
    }
    let ident = id(&value["id"], "stack")?;
    let what = format!("stack {ident}");
    let languages = value["languages"]
        .as_array()
        .filter(|items| (1..=16).contains(&items.len()))
        .ok_or_else(|| {
            invalid(format!(
                "{what}: languages lists the 1 to 16 languages it uses"
            ))
        })?;
    let mut names = BTreeSet::new();
    if truthy(&value["materials"]) {
        let error = || {
            invalid(format!(
                "{what}: every material it names must be in the materials"
            ))
        };
        for name in value["materials"].as_array().ok_or_else(error)? {
            let name = id(name, "material")?;
            if !materials.contains_key(name) {
                return Err(error());
            }
            names.insert(name);
        }
    }
    let default_status = json!("untested");
    let compatibility = field_or(value, "compatibility", &default_status);
    if !is_status(compatibility) {
        return Err(invalid(format!(
            "{what}: compatibility is one of {STATUSES}"
        )));
    }
    let chosen = field_or(value, "chosen", &Value::Bool(false));
    if !chosen.is_boolean() {
        return Err(invalid(format!("{what}: chosen is true or false")));
    }
    let languages = languages
        .iter()
        .map(|name| line(name, &format!("{what} language"), 40, false))
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({
        "id": ident, "languages": languages, "materials": names, "compatibility": compatibility,
        "evidence": evidence(&value["evidence"], &what, compatibility, now)?,
        "learning_cost": line(&value["learning_cost"], &format!("{what} learning_cost"), LINE, true)?,
        "operating_cost": line(&value["operating_cost"], &format!("{what} operating_cost"), LINE, true)?,
        "reason": line(&value["reason"], &format!("{what} reason"), TEXT, true)?,
        "chosen": chosen,
    }))
}

pub(super) fn design_ref(value: &Value, what: &str) -> Result<Value> {
    if !exact(value, &["project", "uid", "design", "revision", "digest"])
        || !value["revision"]
            .as_u64()
            .is_some_and(|revision| revision >= 1)
    {
        return Err(invalid(format!(
            "{what} is a design reference with project, uid, design, revision and digest"
        )));
    }
    Ok(json!({
        "project": id(&value["project"], "project")?,
        "uid": line(&value["uid"], &format!("{what} uid"), 80, false)?,
        "design": id(&value["design"], "design")?,
        "revision": value["revision"],
        "digest": digest(&value["digest"], &format!("{what} digest"), false)?,
    }))
}

fn dependency(value: &Value) -> Result<Value> {
    const KEYS: &[&str] = &[
        "material",
        "source",
        "spec_digest",
        "snapshot",
        "registered_spec",
        "head",
    ];
    if !exact(value, KEYS) {
        return Err(invalid(format!(
            "a source dependency has {}",
            KEYS.join(", ")
        )));
    }
    Ok(json!({
        "material": id(&value["material"], "material")?,
        "source": id(&value["source"], "source")?,
        "spec_digest": digest(&value["spec_digest"], "a source dependency spec_digest", false)?,
        "snapshot": digest(&value["snapshot"], "a source dependency snapshot", false)?,
        "registered_spec": digest(&value["registered_spec"], "a source dependency registered_spec", true)?,
        "head": digest(&value["head"], "a source dependency head", true)?,
    }))
}

pub(in crate::design_materials) fn resolution(
    value: &Value,
    now: Option<DateTime<Utc>>,
) -> Result<Value> {
    const KEYS: &[&str] = &[
        "actor",
        "at",
        "decision_id",
        "from_basis",
        "kind",
        "old_and_new_design_refs",
        "policy_digest",
        "reason",
        "source_dependencies",
        "to_basis",
    ];
    if !exact(value, KEYS) {
        return Err(invalid(format!(
            "a resolution has exactly {}",
            KEYS.join(", ")
        )));
    }
    if !matches!(value["kind"].as_str(), Some("carry" | "reselected")) {
        return Err(invalid("a resolution kind is carry or reselected"));
    }
    let refs = &value["old_and_new_design_refs"];
    if !exact(refs, &["old", "new"]) {
        return Err(invalid(
            "old_and_new_design_refs has old and new design references",
        ));
    }
    let mut deps = value["source_dependencies"]
        .as_array()
        .filter(|items| items.len() <= 64)
        .ok_or_else(|| invalid("source_dependencies is a list"))?
        .iter()
        .map(dependency)
        .collect::<Result<Vec<_>>>()?;
    fn key(item: &Value) -> (Option<&str>, Option<&str>) {
        (item["material"].as_str(), item["source"].as_str())
    }
    deps.sort_by(|a, b| key(a).cmp(&key(b)));
    Ok(json!({
        "kind": value["kind"], "decision_id": id(&value["decision_id"], "decision")?,
        "from_basis": digest(&value["from_basis"], "from_basis", false)?,
        "to_basis": digest(&value["to_basis"], "to_basis", false)?,
        "old_and_new_design_refs": {
            "old": design_ref(&refs["old"], "the old design")?, "new": design_ref(&refs["new"], "the new design")?,
        },
        "source_dependencies": deps, "policy_digest": digest(&value["policy_digest"], "policy_digest", false)?,
        "reason": line(&value["reason"], "a resolution reason", TEXT, false)?,
        "actor": line(&value["actor"], "actor", LINE, false)?,
        "at": time(&value["at"], "a resolution time", now)?,
    }))
}

pub(super) fn basis(value: &Value) -> Result<Value> {
    let error = || invalid("input_basis is not a version-1 material input basis");
    if !exact(
        value,
        &[
            "version",
            "project",
            "uid",
            "design",
            "title",
            "parts",
            "decision_inputs_digest",
        ],
    ) || !version(&value["version"], 1.0)
        || !value["title"].is_string()
    {
        return Err(error());
    }
    for (name, hash) in value["parts"].as_object().ok_or_else(error)? {
        if name == "materials" {
            return Err(invalid(
                "input_basis names the materials part or a malformed part",
            ));
        }
        digest(hash, &format!("input_basis part {name}"), false)?;
    }
    Ok(json!({
        "version": 1, "project": id(&value["project"], "project")?,
        "uid": line(&value["uid"], "input_basis uid", 80, false)?,
        "design": id(&value["design"], "design")?, "title": value["title"], "parts": value["parts"],
        "decision_inputs_digest": digest(&value["decision_inputs_digest"], "input_basis decision_inputs_digest", false)?,
    }))
}

pub(in crate::design_materials) fn authored_source(
    source: &Value,
    ident: &str,
    origin_key: &str,
    now: Option<DateTime<Utc>>,
) -> Result<Value> {
    if (origin_key == "origin"
        && !exact(
            source,
            &[
                "at",
                "author",
                "evidence",
                "kind",
                "limitations",
                "origin",
                "revision",
                "text",
            ],
        ))
        || !matches!(
            source["kind"].as_str(),
            Some("authored" | "local-unverified")
        )
    {
        return Err(invalid(format!(
            "material {ident}: an authored source has exactly at, author, evidence, kind, limitations, origin, revision, text"
        )));
    }
    let limitations = lines(&source["limitations"], "authored source limitations")?;
    let text = narrative(&source["text"])?;
    if limitations.is_empty() || text.is_empty() {
        return Err(invalid(format!(
            "material {ident}: an authored source needs substantive inline text and limitations"
        )));
    }
    Ok(json!({
        "id": ident, "provider": "authored", "kind": source["kind"],
        "locator": line(&source[origin_key], "authored source origin", TEXT, false)?,
        "revision": line(&source["revision"], "authored source revision", LINE, true)?,
        "author": line(&source["author"], "authored source author", LINE, true)?,
        "at": if source["at"].is_null() { None } else { Some(time(&source["at"], "authored source time", now)?) },
        "limitations": limitations,
        "evidence": lines(&source["evidence"], "authored source evidence")?,
        "text": text,
    }))
}

pub(in crate::design_materials) fn authored_digests(source: &Value) -> (String, String) {
    let mut spec = source
        .as_object()
        .expect("validated authored source")
        .clone();
    spec.remove("text");
    (
        envelope_id(&Value::Object(spec)),
        text_digest(source["text"].as_str().expect("validated authored text")),
    )
}

pub(super) fn validate_authored_facts(material: &Value, source: &Value, what: &str) -> Result<()> {
    let (spec, snapshot) = authored_digests(source);
    let matches = material["spec_digest"] == spec
        && material["snapshot"] == snapshot
        && material["observation"] == "unverified"
        && ["reviewed", "release", "license", "portable_evidence_id"]
            .iter()
            .all(|field| material[*field].is_null())
        && material["checked"]["historical"] == "unverified"
        && [
            "observation",
            "attempted_at",
            "observed_at",
            "verified_at",
            "confirmed_at",
        ]
        .iter()
        .all(|field| material["checked"][*field].is_null());
    if matches {
        Ok(())
    } else {
        Err(invalid(format!(
            "{what} authored facts is not in its recorded form"
        )))
    }
}
