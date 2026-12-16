mod fields;
mod shapes;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;

use serde_json::{Number, Value, json, value::RawValue};

use crate::Coded;
use crate::intent::python_space;
use crate::lease_document::source_decode_reason;

use super::{FENCE, MAX_BYTES, array, envelope_id};
use fields::*;

pub const INVALID_CODE: &str = "OAH_MATERIALS_INVALID";

#[derive(Debug, PartialEq, Eq)]
pub struct MaterialsInvalid(String);

impl Coded for MaterialsInvalid {
    fn code(&self) -> &'static str {
        INVALID_CODE
    }

    fn message(&self) -> String {
        self.0.clone()
    }
}

impl fmt::Display for MaterialsInvalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code(), self.0)
    }
}

impl std::error::Error for MaterialsInvalid {}

type Result<T> = std::result::Result<T, MaterialsInvalid>;

fn invalid(message: impl Into<String>) -> MaterialsInvalid {
    MaterialsInvalid(message.into())
}

/// Parse a version-2 materials part or a legacy version-1 record.
///
/// Portable envelopes are checked by canonical ID and membership. Provenance
/// and original bytes require the separate portable evidence verifier used by
/// Python's materials.check.
///
/// The returned native JSON supports Unicode scalar strings and integers in
/// the combined i64/u64 range. Inputs outside that range or with unpaired
/// surrogate escapes are refused before validation.
pub fn parse(text: &str) -> Result<Value> {
    parse_record(text, None)
}

/// Collect recoverable material errors while parsing. Invalid material IDs or
/// top-level material keys still fail the record, as do decision and stack errors.
/// Errors collected before a later fatal error remain in the caller's map.
pub fn parse_with_material_errors(
    text: &str,
    material_errors: &mut BTreeMap<String, String>,
) -> Result<Value> {
    parse_record(text, Some(material_errors))
}

fn parse_record(
    text: &str,
    material_errors: Option<&mut BTreeMap<String, String>>,
) -> Result<Value> {
    if text.len() >= MAX_BYTES {
        return Err(invalid("the materials text must be under 1 MiB"));
    }
    let text = text.replace("\r\n", "\n");
    let record = decode(data_block(&text)?)?;
    if version(&record["version"], 1.0) {
        validate_legacy(&record)?;
    } else {
        if !version(&record["version"], 2.0)
            || !exact(
                &record,
                &[
                    "version",
                    "lang",
                    "narrative",
                    "decision_inputs",
                    "decisions",
                    "materials",
                    "stacks",
                    "portable_evidence",
                ],
            )
        {
            return Err(invalid(
                "the data block is not a version-2 materials record",
            ));
        }
        validate(&record, material_errors)?;
    }
    Ok(record)
}

fn data_block(text: &str) -> Result<&str> {
    let lines: Vec<_> = text.split('\n').collect();
    let start = lines
        .iter()
        .rposition(|line| *line == FENCE)
        .ok_or_else(|| invalid("the materials text has no ```oah-materials data block"))?;
    match &lines[start + 1..] {
        [body, "```", tail @ ..] if tail.iter().all(|line| line.chars().all(python_space)) => {
            Ok(body)
        }
        _ => Err(invalid(
            "the ```oah-materials data block is not one closed JSON line at the end of the part",
        )),
    }
}

fn decode(body: &str) -> Result<Value> {
    if let Some(reason) = source_decode_reason(body) {
        return Err(json_error(&reason));
    }
    decode_value(json_value::<&RawValue>(body)?, 32)
}

fn json_error(reason: &str) -> MaterialsInvalid {
    invalid(format!(
        "is not valid JSON ({})",
        reason.chars().take(80).collect::<String>()
    ))
}

fn json_value<'a, T: serde::Deserialize<'a>>(text: &'a str) -> Result<T> {
    serde_json::from_str(text).map_err(|error| json_error(&error.to_string()))
}

fn decode_value(raw: &RawValue, depth: usize) -> Result<Value> {
    if depth == 0 {
        return Err(invalid("nests deeper than 32 levels"));
    }
    let text = raw.get();
    match text.as_bytes()[0] {
        b'{' => json_value::<BTreeMap<String, &RawValue>>(text)?
            .into_iter()
            .map(|(key, item)| Ok((key, decode_value(item, depth - 1)?)))
            .collect::<Result<_>>()
            .map(Value::Object),
        b'[' => json_value::<Vec<&RawValue>>(text)?
            .into_iter()
            .map(|item| decode_value(item, depth - 1))
            .collect::<Result<_>>()
            .map(Value::Array),
        b'-' | b'0'..=b'9' if text.contains(['.', 'e', 'E']) => text
            .parse::<f64>()
            .ok()
            .and_then(Number::from_f64)
            .map(Value::Number)
            .ok_or_else(|| json_error("a number is not finite")),
        b'-' | b'0'..=b'9' => text
            .parse::<i64>()
            .map(Number::from)
            .or_else(|_| text.parse::<u64>().map(Number::from))
            .map(Value::Number)
            .map_err(|_| json_error("an integer is outside the native JSON range")),
        _ => json_value(text),
    }
}

fn validate_legacy(record: &Value) -> Result<()> {
    for key in ["decisions", "materials", "stacks"] {
        if !record[key].is_array() {
            return Err(invalid(format!(
                "the version-1 data block has no {key} list"
            )));
        }
    }
    for material in array(&record["materials"]) {
        if !material["source"].is_object()
            || !is_digest(&material["snapshot"])
            || !is_digest(&material["spec_digest"])
        {
            return Err(invalid(
                "a version-1 material has no source, snapshot or spec digest",
            ));
        }
        id(&material["id"], "material")?;
        id(&material["source"]["id"], "source")?;
    }
    Ok(())
}

fn validate(record: &Value, mut errors: Option<&mut BTreeMap<String, String>>) -> Result<()> {
    if !matches!(record["lang"].as_str(), Some("en" | "ko")) {
        return Err(invalid("lang is en or ko"));
    }
    same(
        &record["narrative"],
        narrative(&record["narrative"])?,
        "narrative",
    )?;
    let inputs = record["decision_inputs"]
        .as_object()
        .ok_or_else(|| invalid("decision_inputs is an object"))?;
    for (key, input) in inputs {
        id(&json!(key), "decision")?;
        same(
            input,
            decision_input(input, key)?,
            &format!("decision_inputs {key}"),
        )?;
    }
    let list = |key: &str| {
        record[key]
            .as_array()
            .ok_or_else(|| invalid(format!("{key} is a list")))
    };
    let decision_items = list("decisions")?;
    let material_items = list("materials")?;
    let stacks = list("stacks")?;
    let envelopes = list("portable_evidence")?;
    let envelope_error = || invalid("portable_evidence is a sorted list of distinct envelopes");
    let mut envelope_ids = BTreeSet::new();
    for envelope in envelopes {
        if !envelope.is_object() {
            return Err(envelope_error());
        }
        let key = envelope_id(envelope);
        if envelope_ids.last().is_some_and(|previous| previous >= &key) {
            return Err(envelope_error());
        }
        envelope_ids.insert(key);
    }

    let mut materials = BTreeMap::new();
    let mut invalid_materials = HashSet::new();
    for material in material_items {
        if !exact(material, MATERIAL_KEYS) {
            return Err(invalid(
                "a material does not have exactly the version-2 fields",
            ));
        }
        let ident = id(&material["id"], "material")?;
        if materials.insert(ident, material).is_some() {
            return Err(invalid(format!("material {ident} appears twice")));
        }
        if let Err(error) = material_fields(material, ident, &envelope_ids) {
            let Some(errors) = errors.as_deref_mut() else {
                return Err(error);
            };
            invalid_materials.insert(ident);
            errors.insert(ident.to_owned(), error.to_string());
        }
    }

    let mut decisions = BTreeSet::new();
    for decision in decision_items {
        if !exact(decision, DECISION_KEYS) {
            return Err(invalid(
                "a decision does not have exactly the version-2 fields",
            ));
        }
        let ident = id(&decision["id"], "decision")?;
        if !decisions.insert(ident) {
            return Err(invalid(format!("decision {ident} appears twice")));
        }
        validate_decision_fields(
            decision,
            ident,
            inputs.get(ident),
            &materials,
            &invalid_materials,
        )?;
    }
    if !inputs
        .keys()
        .map(String::as_str)
        .eq(decisions.iter().copied())
    {
        return Err(invalid(
            "decision_inputs and decisions name different decisions",
        ));
    }
    for material in material_items {
        let ident = stored_id(material);
        if invalid_materials.contains(ident) {
            continue;
        }
        if let Some(decision) = material["decision"].as_str() {
            if !decisions.contains(decision) {
                return Err(invalid(format!(
                    "material {ident}: its decision is not in the record"
                )));
            }
        } else if material["choice"] == "selected" {
            return Err(invalid(format!(
                "material {ident}: a selected material names its decision"
            )));
        }
    }
    let mut stack_ids = BTreeSet::new();
    for item in stacks {
        same(item, stack(item, &materials)?, "a stack")?;
        let ident = stored_id(item);
        if !stack_ids.insert(ident) {
            return Err(invalid(format!("stack {ident} appears twice")));
        }
    }
    if !material_items
        .iter()
        .map(stored_id)
        .eq(materials.keys().copied())
        || !decision_items.iter().map(stored_id).eq(decisions)
        || !stacks.iter().map(stored_id).eq(stack_ids)
    {
        return Err(invalid("decisions, materials and stacks are sorted by id"));
    }
    Ok(())
}

fn stored_id(value: &Value) -> &str {
    value["id"].as_str().expect("validated record ID")
}

const MATERIAL_KEYS: &[&str] = &[
    "id",
    "decision",
    "choice",
    "source",
    "spec_digest",
    "snapshot",
    "observation",
    "reviewed",
    "release",
    "package",
    "license",
    "integration",
    "services",
    "checked",
    "unverified",
    "notes",
    "portable_evidence_id",
];

fn material_fields(material: &Value, ident: &str, envelope_ids: &BTreeSet<String>) -> Result<()> {
    let what = format!("material {ident}");
    let source = &material["source"];
    shapes::material(material, &what)?;
    if !source.is_object() {
        return Err(invalid(format!("{what}: source is an object")));
    }
    let authored = source["provider"] == "authored";
    if !authored {
        shapes::source(source, &format!("{what}.source"))?;
    }
    if !matches!(
        material["choice"].as_str(),
        Some("candidate" | "proposed" | "selected")
    ) || !matches!(
        material["observation"].as_str(),
        Some("verified" | "unverified")
    ) {
        return Err(invalid(format!(
            "{what}: choice or observation is not a known word"
        )));
    }
    if !material["decision"].is_null() {
        id(&material["decision"], "decision")?;
    }
    same(
        &material["integration"],
        integration(&material["integration"], &what)?,
        &format!("{what} integration"),
    )?;
    same(
        &material["package"],
        package(&material["package"], &what)?,
        &format!("{what} package"),
    )?;
    for key in ["services", "unverified"] {
        same(
            &material[key],
            lines(&material[key], key)?,
            &format!("{what} {key}"),
        )?;
    }
    same(
        &material["notes"],
        line(&material["notes"], "notes", 1000, true)?,
        &format!("{what} notes"),
    )?;
    if authored {
        same(
            source,
            authored_source(source, ident)?,
            &format!("{what} authored source"),
        )?;
        authored_facts(material, source, &what)?;
    } else if !material["portable_evidence_id"]
        .as_str()
        .is_some_and(|id| envelope_ids.contains(id))
    {
        return Err(invalid(format!(
            "{what}: its portable evidence is not in the record"
        )));
    }
    id(&source["id"], "source")?;
    digest(&material["spec_digest"], "spec_digest", false)?;
    digest(&material["snapshot"], "snapshot", false)?;
    Ok(())
}

const DECISION_KEYS: &[&str] = &[
    "id",
    "need",
    "status",
    "chosen",
    "alternatives",
    "reason",
    "based_on",
    "unverified",
    "input_basis",
    "supported_bases",
    "resolutions",
];

fn validate_decision_fields(
    decision: &Value,
    ident: &str,
    input: Option<&Value>,
    materials: &BTreeMap<&str, &Value>,
    invalid_materials: &HashSet<&str>,
) -> Result<()> {
    let what = format!("decision {ident}");
    if input.is_none_or(|input| input["need"] != decision["need"]) {
        return Err(invalid(format!(
            "{what}: its need differs from its decision inputs"
        )));
    }
    if !matches!(
        decision["status"].as_str(),
        Some("open" | "proposed" | "selected")
    ) {
        return Err(invalid(format!("{what}: status is not a known word")));
    }
    same(
        &decision["reason"],
        line(&decision["reason"], "reason", 1000, true)?,
        &format!("{what} reason"),
    )?;
    same(
        &decision["unverified"],
        lines(&decision["unverified"], "unverified")?,
        &format!("{what} unverified"),
    )?;
    same(
        &decision["based_on"],
        design_ref(&decision["based_on"], "based_on")?,
        &format!("{what} based_on"),
    )?;
    same(
        &decision["input_basis"],
        basis(&decision["input_basis"])?,
        &format!("{what} input_basis"),
    )?;
    let supported_error = || {
        invalid(format!(
            "{what}: supported_bases is a list of distinct digests"
        ))
    };
    let supported = decision["supported_bases"]
        .as_array()
        .filter(|items| !items.is_empty())
        .ok_or_else(supported_error)?;
    let mut seen = HashSet::new();
    for item in supported {
        if item.is_array() || item.is_object() || !seen.insert(scalar_key(item)) {
            return Err(supported_error());
        }
    }
    for item in supported {
        digest(item, "a supported basis", false)?;
    }
    let resolutions = decision["resolutions"]
        .as_array()
        .ok_or_else(|| invalid(format!("{what}: resolutions is a list")))?;
    for item in resolutions {
        same(item, resolution(item)?, &format!("{what} resolution"))?;
        if item["decision_id"] != ident {
            return Err(invalid(format!(
                "{what}: a resolution names another decision"
            )));
        }
    }
    let alternatives = decision["alternatives"]
        .as_array()
        .and_then(|items| items.iter().map(Value::as_str).collect::<Option<Vec<_>>>());
    if alternatives.is_none_or(|items| {
        items.windows(2).any(|pair| pair[0] >= pair[1])
            || items.iter().any(|item| !materials.contains_key(item))
    }) {
        return Err(invalid(format!(
            "{what}: alternatives are sorted materials of this record"
        )));
    }
    let chosen = &decision["chosen"];
    let mut selected = false;
    if !chosen.is_null() {
        let (name, material) = chosen
            .as_str()
            .and_then(|name| materials.get_key_value(name))
            .ok_or_else(|| invalid(format!("{what}: chosen is not a material of this record")))?;
        selected = invalid_materials.contains(name)
            || (material["decision"] == ident && material["choice"] == "selected");
    }
    if decision["status"] == "selected" && !selected {
        return Err(invalid(format!(
            "{what}: a selected decision names its selected material"
        )));
    }
    Ok(())
}

/// Return distinct external source, locator, spec digest and snapshot references.
/// References sharing a source and snapshot retain their original order.
pub fn refs_of(text: &str) -> Result<Vec<Value>> {
    let record = parse(text)?;
    let mut groups = BTreeMap::<_, Vec<Value>>::new();
    for material in array(&record["materials"]) {
        let source = &material["source"];
        if source["provider"] == "authored" {
            continue;
        }
        let key = (
            source["id"].as_str().expect("validated source ID"),
            material["snapshot"].as_str().expect("validated snapshot"),
        );
        let references = groups.entry(key).or_default();
        if !references.iter().any(|item| {
            item["spec_digest"] == material["spec_digest"]
                && equal(&item["locator"], &source["locator"])
        }) {
            references.push(json!({
                "source": key.0, "locator": source["locator"],
                "spec_digest": material["spec_digest"], "snapshot": key.1,
            }));
        }
    }
    Ok(groups.into_values().flatten().collect())
}
