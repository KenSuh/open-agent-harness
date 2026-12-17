use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::Coded;

use super::parse::fields::{
    TEXT, authored_digests, authored_source, decision_input, digest, equal, id, integration, line,
    lines, narrative, package, resolution, stack, subset, truthy,
};
use super::parse::invalid;
use super::{
    INVALID_CODE, MaterialsInvalid, MaterialsTooLarge, envelope_id, parse, projection, render,
};

const REVIEW_REQUIRED: &str = "OAH_MATERIALS_REVIEW_REQUIRED";
const EVIDENCE_INVALID: &str = "OAH_SOURCES_EVIDENCE_INVALID";
const INPUT_IGNORED: &str = "OAH_MATERIALS_INPUT_IGNORED";
const MATERIALS_PART: &str = "materials";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MaterialsDesignRef {
    pub project: String,
    pub uid: String,
    pub design: String,
    pub revision: u64,
    pub digest: String,
}

pub struct MaterialsSnapshot {
    pub reference: MaterialsDesignRef,
    pub title: String,
    pub parts: BTreeMap<String, String>,
    pub materials_text: Option<String>,
}

pub struct MaterialsDesignView {
    pub current: MaterialsSnapshot,
    pub accepted: Option<MaterialsSnapshot>,
    pub history: Vec<MaterialsDesignRef>,
}

#[derive(Clone, Copy)]
pub enum SnapshotChoice {
    Current,
    Accepted,
}

pub struct BuildOptions<'a> {
    pub now: DateTime<Utc>,
    pub allow_unverified: bool,
    pub title: Option<&'a str>,
    pub parts: Option<&'a BTreeMap<String, String>>,
}

impl BuildOptions<'_> {
    pub fn new(now: DateTime<Utc>) -> Self {
        Self {
            now,
            allow_unverified: false,
            title: None,
            parts: None,
        }
    }
}

pub struct SourceStatus {
    pub spec_digest: String,
    pub freshness: String,
    pub problem: Option<String>,
    pub verified: Option<String>,
    pub discovered: Option<String>,
}

#[derive(Default)]
pub struct SourceHeads {
    pub registered_spec: Option<String>,
    pub verified: Option<String>,
}

pub struct VerifiedEvidence {
    pub envelope: Value,
    pub reviewed: Value,
    pub release: Value,
    pub license: Value,
}

/// Supplies read-only local source data. The adapter must verify the portable
/// envelope and derive the facts and license verdict under the supplied policy
/// before returning it. Selection JSON has no access to this interface.
pub trait MaterialSources {
    fn license_allow(&self) -> &[String];
    fn check_registry(&self) -> Result<(), BuildError>;
    fn status(&self, source: &str) -> Result<Option<SourceStatus>, BuildError>;
    /// Translate an unavailable registry or head to absent fields.
    fn heads(&self, source: &str) -> SourceHeads;
    fn verified_evidence(
        &self,
        source: &str,
        snapshot: &str,
        license_allow: &[String],
    ) -> Result<VerifiedEvidence, BuildError>;
}

#[derive(Debug, PartialEq, Eq)]
pub struct BuildError {
    code: &'static str,
    message: String,
    pub details: Value,
}

impl BuildError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: json!({}),
        }
    }
}

impl From<MaterialsInvalid> for BuildError {
    fn from(error: MaterialsInvalid) -> Self {
        Self::new(INVALID_CODE, error.message())
    }
}

impl From<MaterialsTooLarge> for BuildError {
    fn from(error: MaterialsTooLarge) -> Self {
        Self {
            code: error.code(),
            message: error.message(),
            details: error.details,
        }
    }
}

impl Coded for BuildError {
    fn code(&self) -> &'static str {
        self.code
    }

    fn message(&self) -> String {
        self.message.clone()
    }
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for BuildError {}

#[derive(Debug, Serialize)]
pub struct Finding {
    pub code: &'static str,
    pub level: &'static str,
    pub material: Option<String>,
    pub detail: String,
}

impl Finding {
    fn ignored(material: Option<&str>, detail: impl Into<String>) -> Self {
        Self {
            code: INPUT_IGNORED,
            level: "warning",
            material: material.map(str::to_owned),
            detail: detail.into(),
        }
    }
}

#[derive(Debug)]
pub struct Built {
    pub record: Value,
    pub text: String,
    pub warnings: Vec<Finding>,
    pub projection: Value,
}

pub fn decision_inputs_digest(inputs: &Value) -> String {
    envelope_id(inputs)
}

pub fn policy_digest(license_allow: &[String]) -> String {
    envelope_id(&json!({
        "version": "license-policy-v1",
        "license_allow": license_allow,
        "verification_policy": "source-verification-v1",
    }))
}

pub fn input_basis(
    view: &MaterialsDesignView,
    decision_inputs: &Value,
    which: SnapshotChoice,
    title: Option<&str>,
    parts: Option<&BTreeMap<String, String>>,
) -> Option<Value> {
    let snapshot = match which {
        SnapshotChoice::Current => &view.current,
        SnapshotChoice::Accepted => view.accepted.as_ref()?,
    };
    let design = &view.current.reference;
    let parts: BTreeMap<_, _> = parts
        .unwrap_or(&snapshot.parts)
        .iter()
        .filter(|(name, _)| name.as_str() != MATERIALS_PART)
        .collect();
    Some(json!({
        "version": 1,
        "project": design.project, "uid": design.uid, "design": design.design,
        "title": title.unwrap_or(&snapshot.title), "parts": parts,
        "decision_inputs_digest": decision_inputs_digest(decision_inputs),
    }))
}

type Result<T, E = BuildError> = std::result::Result<T, E>;
pub(super) type Records<'a> = BTreeMap<&'a str, &'a Value>;

fn sequence(value: &Value) -> Option<&[Value]> {
    if truthy(value) {
        value.as_array().map(Vec::as_slice)
    } else {
        Some(&[])
    }
}

fn unknown_fields<'a>(item: &'a Map<String, Value>, allowed: &[&str]) -> Vec<&'a str> {
    let mut unknown: Vec<_> = item
        .keys()
        .map(String::as_str)
        .filter(|key| !allowed.contains(key))
        .collect();
    unknown.sort_unstable();
    unknown
}

pub(super) fn records(items: &Value) -> Records<'_> {
    super::array(items)
        .iter()
        .filter_map(|item| Some((item["id"].as_str()?, item)))
        .collect()
}

pub fn build(
    selection: &Value,
    sources: &impl MaterialSources,
    view: &MaterialsDesignView,
    options: BuildOptions<'_>,
) -> Result<Built> {
    let selection_fields = selection.as_object().ok_or_else(|| invalid(
        "the selection must be a JSON object with decisions, decision_inputs, materials and stacks",
    ))?;
    let unknown = unknown_fields(
        selection_fields,
        &[
            "lang",
            "narrative",
            "decision_inputs",
            "decisions",
            "materials",
            "stacks",
            "resolutions",
        ],
    );
    if !unknown.is_empty() {
        return Err(invalid(format!(
            "the selection has unknown fields {}",
            unknown.join(", ")
        ))
        .into());
    }
    let lang = selection.get("lang").map_or(Some("en"), Value::as_str);
    let lang = lang
        .filter(|lang| matches!(*lang, "en" | "ko"))
        .ok_or_else(|| invalid("lang is en or ko"))?;
    let narrative = narrative(&selection["narrative"])?;
    let bad_sections = || {
        invalid(
            "decision_inputs is an object; decisions, materials, stacks and resolutions are lists",
        )
    };
    let empty_inputs = Map::new();
    let inputs = if truthy(&selection["decision_inputs"]) {
        selection["decision_inputs"]
            .as_object()
            .ok_or_else(bad_sections)?
    } else {
        &empty_inputs
    };
    let decisions_in = sequence(&selection["decisions"]).ok_or_else(bad_sections)?;
    let materials_in = sequence(&selection["materials"]).ok_or_else(bad_sections)?;
    let stacks_in = sequence(&selection["stacks"]).ok_or_else(bad_sections)?;
    let resolutions_in = sequence(&selection["resolutions"]).ok_or_else(bad_sections)?;
    if decisions_in.len() > 64
        || materials_in.len() > 64
        || stacks_in.len() > 16
        || resolutions_in.len() > 64
    {
        return Err(
            invalid("at most 64 decisions, 64 materials, 16 stacks and 64 resolutions").into(),
        );
    }

    let allow = sources.license_allow();
    let policy = policy_digest(allow);
    let previous = view
        .current
        .materials_text
        .as_deref()
        .and_then(|text| parse(text).ok())
        .and_then(|raw| serde_json::from_str::<Value>(raw.get()).ok())
        .filter(|record| record["version"].as_f64() == Some(2.0));
    let mut warnings = Vec::new();
    if view.current.materials_text.is_some() && previous.is_none() {
        warnings.push(Finding::ignored(None,
            "the saved materials part is not a valid version-2 record; its decisions are recorded fresh"));
    }
    let previous = previous.as_ref().unwrap_or(&Value::Null);
    let previous_decisions = records(&previous["decisions"]);
    let previous_materials = records(&previous["materials"]);

    sources.check_registry()?;
    let mut materials = BTreeMap::new();
    let mut material_order = Vec::new();
    let mut envelopes = BTreeMap::new();
    for item in materials_in {
        if !item.is_object() {
            return Err(invalid("each material is an object").into());
        }
        let ident = id(&item["id"], "material")?;
        if materials.contains_key(ident) {
            return Err(invalid(format!("material {ident} appears twice")).into());
        }
        let (material, envelope) = build_material(
            item,
            ident,
            sources,
            allow,
            &policy,
            &options,
            &mut warnings,
        )?;
        if let Some(envelope) = envelope {
            let evidence_id = material["portable_evidence_id"]
                .as_str()
                .expect("collected evidence id");
            envelopes.insert(evidence_id.to_owned(), envelope);
        }
        materials.insert(ident, material);
        material_order.push(ident);
    }
    let materials_by_id: Records = materials.iter().map(|(&key, value)| (key, value)).collect();

    let mut decision_inputs = BTreeMap::new();
    for (key, value) in inputs {
        id(&json!(key), "decision")?;
        decision_inputs.insert(key.as_str(), decision_input(value, key)?);
    }
    let mut resolutions: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut resolution_order = Vec::new();
    for item in resolutions_in {
        let resolution = resolution(item, Some(options.now))?;
        let decision = resolution["decision_id"]
            .as_str()
            .expect("validated decision id");
        if !resolutions.contains_key(decision) {
            resolution_order.push(decision.to_owned());
        }
        resolutions
            .entry(decision.to_owned())
            .or_default()
            .push(resolution);
    }
    let mut heads = BTreeMap::new();
    for material in materials
        .values()
        .filter(|material| material["source"]["provider"] != "authored")
    {
        let source = material["source"]["id"]
            .as_str()
            .expect("validated source id");
        heads.entry(source).or_insert_with(|| sources.heads(source));
    }

    let mut decisions = BTreeMap::new();
    let mut decision_order = Vec::new();
    for item in decisions_in {
        if !subset(
            item,
            &[
                "id",
                "need",
                "status",
                "chosen",
                "alternatives",
                "reason",
                "unverified",
                "based_on",
            ],
        ) {
            return Err(invalid("each decision is an object with id, status, chosen, alternatives, reason and unverified").into());
        }
        let ident = id(&item["id"], "decision")?;
        if decisions.contains_key(ident) {
            return Err(invalid(format!("decision {ident} appears twice")).into());
        }
        let inputs = decision_inputs.get(ident).ok_or_else(|| invalid(format!(
            "decision {ident} has no decision_inputs entry (need, constraints, platform, kind, compatibility)",
        )))?;
        if item.get("based_on").is_some() {
            warnings.push(Finding::ignored(
                None,
                format!("decision {ident}: based_on is filled from the design, not the input",),
            ));
        }
        decisions.insert(ident, build_decision(item, ident, inputs)?);
        decision_order.push(ident);
    }
    if let Some(ident) = decision_inputs
        .keys()
        .find(|ident| !decisions.contains_key(*ident))
    {
        return Err(invalid(format!(
            "decision_inputs names {ident}, which is not a decision"
        ))
        .into());
    }
    if let Some(ident) = resolution_order
        .iter()
        .find(|ident| !decisions.contains_key(ident.as_str()))
    {
        return Err(invalid(format!(
            "a resolution names decision {ident}, which is not a decision"
        ))
        .into());
    }
    for ident in material_order {
        let material = &materials[ident];
        if let Some(decision) = material["decision"].as_str() {
            if !decisions.contains_key(decision) {
                return Err(invalid(format!(
                    "material {ident}: decision {decision} is not in the decisions"
                ))
                .into());
            }
        } else if material["choice"] == "selected" {
            return Err(invalid(format!(
                "material {ident}: a selected material names the decision it answers"
            ))
            .into());
        }
    }
    let history = History {
        materials: &materials_by_id,
        previous_materials: &previous_materials,
        heads,
        view,
        policy,
    };
    for ident in decision_order {
        let decision = decisions.get_mut(ident).expect("recorded decision");
        check_choice(decision, ident, &materials_by_id)?;
        let basis = input_basis(
            view,
            &decision_inputs[ident],
            SnapshotChoice::Current,
            options.title,
            options.parts,
        )
        .expect("a current snapshot is required");
        history.record(
            decision,
            basis,
            previous_decisions.get(ident).copied(),
            resolutions.get(ident).map_or(&[], Vec::as_slice),
        )?;
    }

    let mut stacks = BTreeMap::new();
    for item in stacks_in {
        let stack = stack(item, &materials_by_id, Some(options.now))?;
        let ident = stack["id"].as_str().expect("validated stack id").to_owned();
        if stacks.insert(ident.clone(), stack).is_some() {
            return Err(invalid(format!("stack {ident} appears twice")).into());
        }
    }
    let record = json!({
        "version": 2, "lang": lang, "narrative": narrative, "decision_inputs": decision_inputs,
        "decisions": decisions.into_values().collect::<Vec<_>>(),
        "materials": materials.into_values().collect::<Vec<_>>(),
        "stacks": stacks.into_values().collect::<Vec<_>>(),
        "portable_evidence": envelopes.into_values().collect::<Vec<_>>(),
    });
    let text = render(&record)?;
    let projection = projection(&text, &record);
    Ok(Built {
        record,
        text,
        warnings,
        projection,
    })
}

fn build_material(
    item: &Value,
    ident: &str,
    sources: &impl MaterialSources,
    allow: &[String],
    policy: &str,
    options: &BuildOptions<'_>,
    warnings: &mut Vec<Finding>,
) -> Result<(Value, Option<Value>)> {
    const IGNORED: &[&str] = &[
        "checked",
        "eligibility",
        "jev",
        "license",
        "observation",
        "portable_evidence_id",
        "release",
        "reviewed",
        "score",
        "spec_digest",
        "tested",
        "verified",
    ];
    const FIELDS: &[&str] = &[
        "id",
        "source",
        "snapshot",
        "choice",
        "decision",
        "package",
        "integration",
        "services",
        "unverified",
        "notes",
    ];
    let what = format!("material {ident}");
    warnings.extend(
        IGNORED
            .iter()
            .filter(|key| item.get(**key).is_some())
            .map(|key| {
                Finding::ignored(
                    Some(ident),
                    format!("{key} comes from the verified snapshot, not from the input"),
                )
            }),
    );
    let extra: Vec<_> = unknown_fields(item.as_object().expect("material is an object"), FIELDS)
        .into_iter()
        .filter(|key| !IGNORED.contains(key))
        .collect();
    if !extra.is_empty() {
        return Err(invalid(format!("{what} has unknown fields {}", extra.join(", "))).into());
    }

    let (mut facts, envelope) = if item["source"].is_object() {
        if !options.allow_unverified || !item["snapshot"].is_null() {
            return Err(invalid(format!(
                "{what}: authored sources require --allow-unverified and no collector snapshot",
            ))
            .into());
        }
        let source = authored_source(&item["source"], ident, "origin", Some(options.now))?;
        let (spec, snapshot) = authored_digests(&source);
        (
            json!({
                "source": source, "spec_digest": spec, "snapshot": snapshot, "observation": "unverified",
                "reviewed": null, "release": null, "license": null, "portable_evidence_id": null,
                "checked": {
                    "observation": null, "attempted_at": null, "observed_at": null, "verified_at": null,
                    "confirmed_at": null, "historical": "unverified", "freshness_when_recorded": "unknown",
                },
            }),
            None,
        )
    } else {
        let source_id = id(&item["source"], "source")?;
        let (facts, envelope) = collected(
            item,
            &what,
            source_id,
            sources,
            allow,
            policy,
            options.allow_unverified,
        )?;
        (facts, Some(envelope))
    };
    if facts["observation"] == "unverified" && !options.allow_unverified {
        let snapshot = facts["snapshot"]
            .as_str()
            .expect("selected snapshot digest");
        return Err(invalid(format!(
            "{what}: snapshot {snapshot} is an unverified observation; pass \
            --allow-unverified to record it as such"
        ))
        .into());
    }
    let choice = item
        .get("choice")
        .map_or(Some("candidate"), Value::as_str)
        .filter(|choice| matches!(*choice, "candidate" | "proposed" | "selected"))
        .ok_or_else(|| {
            invalid(format!(
                "{what}: choice is one of candidate, proposed, selected"
            ))
        })?;
    let decision = optional_id(&item["decision"], "decision")?;
    let package = package(&item["package"], &what)?;
    let integration = integration(&item["integration"], &what, Some(options.now))?;

    let mut unverified = Vec::new();
    if let Some(envelope) = &envelope {
        if facts["observation"] == "unverified" {
            let problems = super::array(&envelope["snapshot"]["manifest"]["problems"])
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>();
            unverified.push(format!(
                "the snapshot is an unverified observation: {}",
                problems.join(", ")
            ));
        }
    } else {
        unverified.extend(
            super::array(&facts["source"]["limitations"])
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned),
        );
    }
    if !package.is_null() {
        unverified.push("the published package was not compared with the source".into());
    }
    if facts["source"]["provider"] == "github" {
        unverified.push("transitive dependencies and their licenses were not reviewed".into());
    }
    if integration["status"] == "untested" {
        unverified.push("build and runtime compatibility were not tested".into());
    }
    unverified.extend(lines(&item["unverified"], &format!("{what} unverified"))?);
    facts["id"] = json!(ident);
    facts["decision"] = json!(decision);
    facts["choice"] = json!(choice);
    facts["package"] = package;
    facts["integration"] = integration;
    facts["services"] = json!(lines(&item["services"], &format!("{what} services"))?);
    facts["unverified"] = json!(unverified);
    facts["notes"] = json!(line(&item["notes"], &format!("{what} notes"), TEXT, true)?);
    Ok((facts, envelope))
}

fn collected(
    item: &Value,
    what: &str,
    source: &str,
    sources: &impl MaterialSources,
    allow: &[String],
    policy: &str,
    allow_unverified: bool,
) -> Result<(Value, Value)> {
    let status = sources.status(source)?.ok_or_else(|| {
        invalid(format!(
            "{what}: source {source} is not registered here; oah sources register it first",
        ))
    })?;
    if let Some(problem) = status.problem {
        return Err(invalid(format!(
            "{what}: the state of source {source} cannot be read ({problem})"
        ))
        .into());
    }
    let snapshot = if item["snapshot"].is_null() {
        status
            .verified
            .as_deref()
            .or(if allow_unverified {
                status.discovered.as_deref()
            } else {
                None
            })
            .ok_or_else(|| {
                invalid(format!(
                    "{what}: source {source} has no verified snapshot yet; run oah sources check \
                {source}, or pass --allow-unverified to record an unverified observation"
                ))
            })?
    } else {
        digest(&item["snapshot"], &format!("{what} snapshot"), false)?
            .as_str()
            .expect("validated digest")
    };
    let evidence = sources
        .verified_evidence(source, snapshot, allow)
        .map_err(|err| BuildError::new(err.code(), format!("{what}: {}", err.message())))?;
    let envelope = evidence.envelope;
    let manifest = &envelope["snapshot"]["manifest"];
    let verified = manifest["verified"].as_bool();
    if envelope["source"]["id"] != source
        || !matches!(
            envelope["source"]["provider"].as_str(),
            Some("github" | "http")
        )
        || envelope["spec_digest"] != status.spec_digest
        || envelope["snapshot"]["digest"] != snapshot
        || verified.is_none()
        || (!evidence.license.is_null() && evidence.license["policy_digest"] != policy)
    {
        return Err(BuildError::new(
            EVIDENCE_INVALID,
            format!("{what}: evidence differs from the selected source, snapshot or policy"),
        ));
    }
    let verified = verified == Some(true);
    let provenance = &envelope["provenance"];
    let observation = &provenance["observation"];
    let facts = json!({
        "source": envelope["source"], "spec_digest": status.spec_digest, "snapshot": snapshot,
        "observation": if verified { "verified" } else { "unverified" },
        "reviewed": evidence.reviewed, "release": evidence.release, "license": evidence.license,
        "portable_evidence_id": envelope_id(&envelope),
        "checked": {
            "observation": provenance["observation_digest"], "attempted_at": observation["attempted_at"],
            "observed_at": observation["observed_at"], "verified_at": observation["verified_at"],
            "confirmed_at": observation["confirmed_at"],
            "historical": if verified && !observation.is_null() { "verified" } else { "unverified" },
            "freshness_when_recorded": status.freshness,
        },
    });
    Ok((facts, envelope))
}

fn optional_id<'a>(value: &'a Value, what: &str) -> Result<Option<&'a str>, MaterialsInvalid> {
    if value.is_null() {
        Ok(None)
    } else {
        id(value, what).map(Some)
    }
}

fn alternatives(value: &Value) -> Result<BTreeSet<String>, MaterialsInvalid> {
    let mut names = BTreeSet::new();
    if let Some(items) = sequence(value) {
        for item in items {
            names.insert(id(item, "material")?.to_owned());
        }
    } else if let Some(items) = value.as_object() {
        for key in items.keys() {
            names.insert(id(&json!(key), "material")?.to_owned());
        }
    } else if let Some(text) = value.as_str() {
        for ch in text.chars() {
            names.insert(id(&json!(ch.to_string()), "material")?.to_owned());
        }
    } else {
        return Err(invalid("decision alternatives is a list of material IDs"));
    }
    Ok(names)
}

fn build_decision(item: &Value, ident: &str, inputs: &Value) -> Result<Value, MaterialsInvalid> {
    let what = format!("decision {ident}");
    if !item["need"].is_null()
        && inputs["need"] != line(&item["need"], &format!("{what} need"), TEXT, false)?
    {
        return Err(invalid(format!(
            "{what}: need differs from its decision_inputs need"
        )));
    }
    let status = item
        .get("status")
        .map_or(Some("open"), Value::as_str)
        .filter(|status| matches!(*status, "open" | "proposed" | "selected"))
        .ok_or_else(|| invalid(format!("{what}: status is one of open, proposed, selected")))?;
    Ok(json!({
        "id": ident, "need": inputs["need"], "status": status,
        "chosen": optional_id(&item["chosen"], "material")?,
        "alternatives": alternatives(&item["alternatives"])?,
        "reason": line(&item["reason"], &format!("{what} reason"), TEXT, true)?,
        "unverified": lines(&item["unverified"], &format!("{what} unverified"))?,
    }))
}

fn check_choice(
    decision: &Value,
    ident: &str,
    materials: &Records<'_>,
) -> Result<(), MaterialsInvalid> {
    let chosen = decision["chosen"].as_str();
    if decision["status"] == "selected" {
        if !chosen
            .and_then(|name| materials.get(name))
            .is_some_and(|chosen| chosen["decision"] == ident && chosen["choice"] == "selected")
        {
            return Err(invalid(format!(
                "decision {ident}: a selected decision names its chosen material, \
                which is selected for that decision"
            )));
        }
    } else if let Some(name) = chosen.filter(|name| !materials.contains_key(name)) {
        return Err(invalid(format!(
            "decision {ident}: chosen {name} is not in the materials"
        )));
    }
    for name in super::array(&decision["alternatives"])
        .iter()
        .filter_map(Value::as_str)
    {
        if !materials.contains_key(name) {
            return Err(invalid(format!(
                "decision {ident}: alternative {name} is not in the materials"
            )));
        }
    }
    Ok(())
}

struct History<'a> {
    materials: &'a Records<'a>,
    previous_materials: &'a Records<'a>,
    heads: BTreeMap<&'a str, SourceHeads>,
    view: &'a MaterialsDesignView,
    policy: String,
}

pub(super) fn dependencies(
    decision: &Value,
    materials: &Records<'_>,
    heads: &BTreeMap<&str, SourceHeads>,
) -> Value {
    let Some((chosen, material)) = decision["chosen"]
        .as_str()
        .and_then(|chosen| materials.get(chosen).map(|material| (chosen, material)))
    else {
        return json!([]);
    };
    let source = material["source"]["id"]
        .as_str()
        .expect("validated source id");
    let heads = heads.get(source);
    json!([{
        "material": chosen, "source": source, "spec_digest": material["spec_digest"],
        "snapshot": material["snapshot"], "registered_spec": heads.and_then(|head| head.registered_spec.as_deref()),
        "head": heads.and_then(|head| head.verified.as_deref()),
    }])
}

impl History<'_> {
    fn dependencies(&self, decision: &Value) -> Value {
        dependencies(decision, self.materials, &self.heads)
    }

    fn record(
        &self,
        decision: &mut Value,
        basis: Value,
        previous: Option<&Value>,
        resolutions: &[Value],
    ) -> Result<()> {
        let ident = decision["id"].as_str().expect("validated decision id");
        let current = envelope_id(&basis);
        let origin = json!(self.view.current.reference);
        let (supported, history, based_on) = if let Some(previous) = previous {
            self.reconcile(decision, ident, &current, &origin, previous, resolutions)?
        } else {
            if !resolutions.is_empty() {
                return Err(invalid(format!(
                    "decision {ident}: a resolution needs the decision recorded in the saved materials part",
                )).into());
            }
            (vec![json!(current)], Vec::new(), origin)
        };
        decision["input_basis"] = basis;
        decision["supported_bases"] = json!(supported);
        decision["resolutions"] = json!(history);
        decision["based_on"] = based_on;
        Ok(())
    }

    fn reconcile(
        &self,
        decision: &Value,
        ident: &str,
        current: &str,
        origin: &Value,
        previous: &Value,
        resolutions: &[Value],
    ) -> Result<(Vec<Value>, Vec<Value>, Value)> {
        let mut supported = super::array(&previous["supported_bases"]).to_vec();
        let mut history = super::array(&previous["resolutions"]).to_vec();
        let based_on = previous["based_on"].clone();
        let current_supported = supported.iter().any(|basis| basis == current);

        if !resolutions.is_empty() {
            let dependencies = self.dependencies(decision);
            for resolution in resolutions {
                self.check_resolution(
                    ident,
                    current,
                    origin,
                    &supported,
                    &dependencies,
                    resolution,
                )?;
            }
            history.extend_from_slice(resolutions);
            if resolutions.iter().any(|item| item["kind"] == "reselected") {
                return Ok((vec![json!(current)], history, origin.clone()));
            }
            for name in choices(decision).collect::<BTreeSet<_>>() {
                if self.material_changed(
                    name,
                    &["spec_digest", "snapshot", "integration", "decision"],
                    false,
                ) {
                    return Err(invalid(format!("decision {ident}: a carry keeps the chosen source bytes and \
                        integration claims; material {name} changed, so record a reselected resolution instead")).into());
                }
            }
            if !current_supported {
                supported.push(json!(current));
            }
        } else if current_supported {
            if fields_changed(previous, decision, &["chosen", "alternatives", "status"])
                || choices(previous).chain(choices(decision)).any(|name| {
                    self.material_changed(
                        name,
                        &[
                            "source",
                            "spec_digest",
                            "snapshot",
                            "integration",
                            "decision",
                        ],
                        true,
                    )
                })
            {
                return Err(BuildError::new(
                    REVIEW_REQUIRED,
                    format!(
                        "decision {ident}: source, policy or \
                    selection changed; record an explicit carry or reselected resolution"
                    ),
                ));
            }
        } else {
            let mut err = BuildError::new(
                REVIEW_REQUIRED,
                format!(
                    "decision {ident} was recorded for other \
                design inputs; review the old and new design and record a carry or reselected resolution"
                ),
            );
            err.details =
                json!({"decision": ident, "current_basis": current, "supported_bases": supported});
            return Err(err);
        }
        Ok((supported, history, based_on))
    }

    fn check_resolution(
        &self,
        ident: &str,
        current: &str,
        origin: &Value,
        supported: &[Value],
        dependencies: &Value,
        resolution: &Value,
    ) -> Result<(), MaterialsInvalid> {
        let refs = &resolution["old_and_new_design_refs"];
        let old = &refs["old"];
        let problem = if !supported.contains(&resolution["from_basis"]) {
            "from_basis is not one of the recorded supported bases".into()
        } else if resolution["to_basis"] != current {
            format!("to_basis is not the decision's current input basis {current}")
        } else if !equal(&refs["new"], origin) {
            "the new design reference is not the current revision".into()
        } else if old["uid"] != self.view.current.reference.uid
            || old["design"] != self.view.current.reference.design
            || !self
                .view
                .history
                .iter()
                .rev()
                .find(|reference| old["revision"] == reference.revision)
                .is_some_and(|reference| old["digest"] == reference.digest)
        {
            "the old design reference is not in this design's history".into()
        } else if !equal(&resolution["source_dependencies"], dependencies) {
            "source_dependencies differ from the chosen material's current source identities".into()
        } else if resolution["policy_digest"] != self.policy {
            format!(
                "policy_digest is not the current license policy {}",
                self.policy
            )
        } else {
            return Ok(());
        };
        Err(invalid(format!("decision {ident}: {problem}")))
    }

    fn material_changed(&self, name: &str, fields: &[&str], compare_policy: bool) -> bool {
        let (Some(before), Some(after)) =
            (self.previous_materials.get(name), self.materials.get(name))
        else {
            return true;
        };
        fields_changed(before, after, fields)
            || (compare_policy
                && before["license"]["policy_digest"] != after["license"]["policy_digest"])
    }
}

fn choices(decision: &Value) -> impl Iterator<Item = &str> {
    decision["chosen"].as_str().into_iter().chain(
        super::array(&decision["alternatives"])
            .iter()
            .filter_map(Value::as_str),
    )
}

fn fields_changed(before: &Value, after: &Value, keys: &[&str]) -> bool {
    keys.iter().any(|key| !equal(&before[*key], &after[*key]))
}
