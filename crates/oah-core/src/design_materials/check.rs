use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::{Value, json, value::RawValue, value::to_raw_value};

use crate::design_records::{pages, valid_digest};
use crate::design_sources::portable::{self, Evidence, PortableError};
use crate::intent::python_space;

use super::build::{Records, dependencies, records};
use super::parse::{CheckRecord, fields::equal, parse_for_check};
use super::{
    BuildError, MAX_BYTES, MaterialSources, MaterialsDesignView, SnapshotChoice, SourceHeads,
    array, decision_inputs_digest, envelope_id, input_basis, policy_digest, render, text_digest,
};

pub struct CheckContext<'a> {
    pub view: &'a MaterialsDesignView,
    pub project: &'a str,
    pub uid: &'a str,
    pub design: &'a str,
    pub authority: &'a str,
    pub source: &'a str,
    pub freshness: &'a str,
    pub page_state: &'a str,
    pub recovery_pending: bool,
    pub acceptance: Option<&'a Value>,
}

impl CheckContext<'_> {
    fn checked_view(&self) -> Value {
        json!({
            "accepted": self.view.accepted.as_ref().map(|snapshot| &snapshot.reference),
            "working": self.view.current.reference,
            "authority_observation": {
                "status": "read", "source": self.source, "freshness": self.freshness,
                "page_state": self.page_state, "recovery_pending": self.recovery_pending,
                "acceptance": self.acceptance,
            },
        })
    }

    fn problems(&self) -> Vec<&'static str> {
        let mut problems = Vec::new();
        if self.authority.is_empty() || !matches!(self.source, "worktree" | "authority" | "reader")
        {
            problems.push("authority-unknown");
        }
        if self.freshness != "current" {
            problems.push("freshness-unknown");
        }
        if self.page_state != "clean" {
            problems.push("page-not-clean");
        }
        if self.recovery_pending {
            problems.push("recovery-pending");
        }
        for snapshot in std::iter::once(&self.view.current).chain(&self.view.accepted) {
            let reference = &snapshot.reference;
            if reference.project != self.project
                || reference.uid != self.uid
                || reference.design != self.design
                || reference.revision == 0
                || !valid_digest(&reference.digest)
            {
                problems.push("design-ref-invalid");
            }
        }
        let acceptance_valid = match &self.view.accepted {
            None => self.acceptance.is_none_or(Value::is_null),
            Some(snapshot) => self.acceptance.is_some_and(|acceptance| {
                acceptance.as_object().is_some_and(|map| map.len() == 4)
                    && acceptance["sequence"].as_u64().is_some_and(|n| n > 0)
                    && acceptance["record"].as_str().is_some_and(valid_digest)
                    && equal(&acceptance["revision"], &json!(snapshot.reference.revision))
                    && acceptance["digest"] == snapshot.reference.digest
            }),
        };
        if !acceptance_valid {
            problems.push("acceptance-invalid");
        }
        problems
    }
}

#[derive(Default)]
pub struct CheckOptions<'a> {
    pub sources: Option<&'a dyn MaterialSources>,
    pub license_allow: Option<&'a [String]>,
    pub context: Option<CheckContext<'a>>,
    pub unavailable: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CheckStatus {
    Invalid,
    Unknown,
    Stale,
    NeedsReview,
    #[default]
    Current,
}

#[derive(Debug, Serialize)]
pub struct DecisionCheck {
    pub id: Box<RawValue>,
    pub selection_status: Box<RawValue>,
    pub input_status: CheckStatus,
    pub current_basis: Option<String>,
    pub recorded_basis: Option<String>,
    pub execution_relevance: &'static str,
    pub problems: Vec<String>,
    pub resolution_ref: Option<String>,
}

impl DecisionCheck {
    fn new(id: Box<RawValue>, selection_status: Box<RawValue>) -> Self {
        let selected = serde_json::from_str::<String>(selection_status.get())
            .is_ok_and(|status| status == "selected");
        Self {
            id,
            selection_status,
            input_status: CheckStatus::Current,
            current_basis: None,
            recorded_basis: None,
            execution_relevance: if selected { "selected" } else { "not-selected" },
            problems: Vec::new(),
            resolution_ref: None,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct CheckReport {
    pub version: u8,
    pub checked_view: Value,
    pub materials_digest: Option<String>,
    pub policy_digest: String,
    pub source_reads: Vec<Value>,
    pub decisions: Vec<DecisionCheck>,
    pub overall: CheckStatus,
    pub problems: Vec<String>,
}

/// Check stored materials against a caller-supplied read-only design observation.
///
/// The CLI supplies the stored UTF-8 text, the view and its authority observation
/// (or an unavailable code), and optionally local sources and a license override.
/// Pass the adapter's `design_sources::material_facts` as `facts`. It is called
/// only with verified portable evidence and the effective license policy. Adapter
/// errors propagate, while invalid or missing input is reported as MaterialCheckV1.
/// Serialize the report directly to JSON to retain opaque legacy decision fields.
/// Version-2 records use the integrated parser's native integer range. The view
/// and its acceptance sequence use unsigned 64-bit revision and sequence numbers.
pub fn check(
    text: Option<&str>,
    options: CheckOptions<'_>,
    facts: impl Fn(&Evidence, &[String]) -> Result<Value, BuildError>,
) -> Result<CheckReport, BuildError> {
    use CheckStatus::{Invalid, Unknown};

    let CheckOptions {
        sources,
        license_allow,
        context,
        unavailable,
    } = options;
    let default_allow = ["MIT".to_owned()];
    let allow = license_allow
        .or_else(|| sources.map(MaterialSources::license_allow))
        .unwrap_or(&default_allow);
    let unavailable_problem = format!(
        "authority-unavailable:{}",
        unavailable
            .filter(|code| !code.is_empty())
            .unwrap_or("unknown")
    );
    let mut report = CheckReport {
        version: 1,
        checked_view: context.as_ref().map_or_else(
            || {
                json!({"accepted": null, "working": null,
                      "authority_observation": {"status": "unavailable", "code": unavailable}})
            },
            CheckContext::checked_view,
        ),
        materials_digest: None,
        policy_digest: policy_digest(allow),
        source_reads: Vec::new(),
        decisions: Vec::new(),
        overall: Invalid,
        problems: Vec::new(),
    };
    if text.is_none() && context.is_none() {
        report.overall = Unknown;
        report.problems.push(unavailable_problem);
        return Ok(report);
    }
    let Some(text) = text.and_then(normalized_part) else {
        report.problems.push("materials-not-a-design-part".into());
        return Ok(report);
    };
    report.materials_digest = Some(text_digest(&text));
    let mut errors = BTreeMap::new();
    let record = match parse_for_check(&text, &mut errors) {
        Ok(CheckRecord::Current(record)) => record,
        Ok(CheckRecord::Legacy(decisions)) => {
            report.decisions = decisions
                .into_iter()
                .map(|(id, selection_status)| {
                    let mut row = DecisionCheck::new(id, selection_status);
                    row.input_status = Unknown;
                    row.problems.push("missing-input-basis".into());
                    row
                })
                .collect();
            report.overall = Unknown;
            report.problems.push("legacy-version-1-record".into());
            return Ok(report);
        }
        Err(error) => {
            report.problems.push(error.to_string());
            return Ok(report);
        }
    };
    let edited = if errors.is_empty() {
        render(&record).ok().map(|rendered| rendered != text)
    } else {
        None
    };
    match edited {
        None => report.problems.push("OAH_MATERIALS_EDIT_UNKNOWN".into()),
        Some(true) => report.problems.push("OAH_MATERIALS_EDITED".into()),
        Some(false) => {}
    }
    let envelopes: BTreeMap<_, _> = array(&record["portable_evidence"])
        .iter()
        .map(|envelope| (portable::envelope_id(envelope), portable::verify(envelope)))
        .collect();
    let materials = records(&record["materials"]);
    let heads = source_heads(sources, &materials, &errors);
    let mut invalid_materials = BTreeSet::new();
    for (&ident, material) in &materials {
        let row = if let Some(error) = errors.get(ident) {
            json!({
                "material": ident, "source": null, "spec_digest": null, "snapshot": null,
                "envelope": null, "historical_evidence": "invalid", "historical_times": {},
                "recorded_eligibility": null, "eligibility": null, "integration": null,
                "registration": "unknown", "registered_head": null, "upstream_freshness": "unknown",
                "problems": [error],
            })
        } else {
            let envelope = material["portable_evidence_id"]
                .as_str()
                .and_then(|id| envelopes.get(id));
            material_read(ident, material, envelope, sources, &heads, allow, &facts)?
        };
        if !array(&row["problems"]).is_empty() {
            invalid_materials.insert(ident);
        }
        report.source_reads.push(row);
    }

    let authority_problems = context.as_ref().map_or_else(
        || vec![unavailable_problem],
        |context| {
            context
                .problems()
                .into_iter()
                .map(|p| format!("authority-invalid:{p}"))
                .collect()
        },
    );
    let history = context
        .iter()
        .flat_map(|context| &context.view.history)
        .map(|reference| (reference.revision, reference.digest.as_str()))
        .collect();
    for decision in array(&record["decisions"]) {
        let ident = decision["id"].as_str().expect("validated decision ID");
        let inputs = &record["decision_inputs"][ident];
        let mut row = decision_check(decision, inputs, edited, &materials, &invalid_materials);
        if let Some(context) = &context {
            check_refs(decision, context, &history, &mut row.problems);
        }
        if !row.problems.is_empty() {
            row.input_status = if row.problems == ["materials-edit-unknown"] {
                Unknown
            } else {
                Invalid
            };
        } else if !authority_problems.is_empty() {
            row.input_status = Unknown;
            row.problems.extend_from_slice(&authority_problems);
        } else if let Some(context) = &context {
            compare_bases(&mut row, decision, inputs, context.view);
            compare_sources(
                &mut row,
                decision,
                &materials,
                &heads,
                &report.policy_digest,
            );
        }
        report.decisions.push(row);
    }
    report.overall = worst(
        report.decisions.iter().map(|row| row.input_status).chain(
            [
                (!invalid_materials.is_empty() || edited == Some(true)).then_some(Invalid),
                (context.is_some() && !authority_problems.is_empty()).then_some(Unknown),
            ]
            .into_iter()
            .flatten(),
        ),
    );
    Ok(report)
}

fn normalized_part(text: &str) -> Option<String> {
    let text = pages::normal(text.as_bytes())?;
    if text.len() >= MAX_BYTES
        || text.contains('\0')
        || text.trim_matches(python_space).is_empty()
        || text.split('\n').any(|line| {
            caseless::default_case_fold_str(line.trim_start_matches(python_space))
                .starts_with("<!-- oah")
        })
    {
        return None;
    }
    Some(text)
}

fn source_heads<'a>(
    sources: Option<&dyn MaterialSources>,
    materials: &Records<'a>,
    errors: &BTreeMap<String, String>,
) -> BTreeMap<&'a str, SourceHeads> {
    let mut heads = BTreeMap::new();
    if let Some(sources) = sources.filter(|sources| sources.check_registry().is_ok()) {
        for (&ident, material) in materials {
            if !errors.contains_key(ident) && material["source"]["provider"] != "authored" {
                let source = material["source"]["id"]
                    .as_str()
                    .expect("validated source ID");
                heads.entry(source).or_insert_with(|| sources.heads(source));
            }
        }
    }
    heads
}

fn freshness(sources: &dyn MaterialSources, source: &str) -> String {
    sources
        .status(source)
        .ok()
        .flatten()
        .map_or_else(|| "unknown".into(), |status| status.freshness)
}

fn material_read(
    ident: &str,
    material: &Value,
    envelope: Option<&Result<Evidence, PortableError>>,
    sources: Option<&dyn MaterialSources>,
    heads: &BTreeMap<&str, SourceHeads>,
    allow: &[String],
    facts: &impl Fn(&Evidence, &[String]) -> Result<Value, BuildError>,
) -> Result<Value, BuildError> {
    let mut read = json!({
        "material": ident, "source": material["source"]["id"], "spec_digest": material["spec_digest"],
        "snapshot": material["snapshot"], "envelope": material["portable_evidence_id"],
        "historical_evidence": "invalid",
        "historical_times": {"verified_at": material["checked"]["verified_at"],
                             "confirmed_at": material["checked"]["confirmed_at"]},
        "recorded_eligibility": material["license"]["eligibility"], "eligibility": null,
        "integration": material["integration"]["status"], "registration": "unknown",
        "registered_head": null, "upstream_freshness": portable::OFFLINE_FRESHNESS, "problems": [],
    });
    if material["source"]["provider"] == "authored" {
        read["historical_evidence"] = json!("unverified(authored)");
        read["eligibility"] = json!("unknown");
        read["registration"] = json!("not-applicable(authored)");
        return Ok(read);
    }
    match envelope {
        Some(Ok(evidence)) => {
            let facts = facts(evidence, allow)?;
            if claims_match(material, &facts) {
                read["historical_evidence"] = json!(portable::HISTORICAL);
            } else {
                read["problems"] = json!(["claim-unsupported"]);
            }
            read["eligibility"] = facts["license"]["eligibility"].clone();
        }
        Some(Err(PortableError::Invalid(detail) | PortableError::Missing(detail))) => {
            read["problems"] = json!([format!("portable-evidence-invalid: {detail}")]);
        }
        None => {}
    }
    let source = material["source"]["id"]
        .as_str()
        .expect("validated source ID");
    if let Some((sources, head)) = sources.zip(heads.get(source)) {
        read["registration"] = json!(match head.registered_spec.as_deref() {
            None => "unregistered",
            Some(spec) if material["spec_digest"] != spec => "other-spec",
            Some(_) => {
                read["registered_head"] = json!(head.verified);
                read["upstream_freshness"] = json!(freshness(sources, source));
                "same-spec"
            }
        });
    }
    Ok(read)
}

fn claims_match(material: &Value, facts: &Value) -> bool {
    fn without(value: &Value, omit: &[&str]) -> Value {
        value.as_object().map_or_else(
            || value.clone(),
            |object| {
                Value::Object(
                    object
                        .iter()
                        .filter(|(key, _)| !omit.contains(&key.as_str()))
                        .map(|(key, item)| (key.clone(), item.clone()))
                        .collect(),
                )
            },
        )
    }
    let recorded = &material["license"];
    let actual = &facts["license"];
    let policy_keys = [
        "eligibility",
        "usable_under",
        "policy",
        "policy_digest",
        "reason",
    ];
    let same_policy = !recorded.is_null()
        && !actual.is_null()
        && recorded["policy_digest"] == actual["policy_digest"];
    [
        "source",
        "spec_digest",
        "snapshot",
        "observation",
        "reviewed",
        "release",
        "portable_evidence_id",
    ]
    .into_iter()
    .all(|key| equal(&material[key], &facts[key]))
        && equal(
            &without(&material["checked"], &["freshness_when_recorded"]),
            &without(&facts["checked"], &["freshness_when_recorded"]),
        )
        && if same_policy {
            equal(recorded, actual)
        } else {
            equal(
                &without(recorded, &policy_keys),
                &without(actual, &policy_keys),
            )
        }
}

fn worst(statuses: impl IntoIterator<Item = CheckStatus>) -> CheckStatus {
    statuses.into_iter().min().unwrap_or_default()
}

fn chain_ok(decision: &Value, recorded: &str) -> bool {
    let supported = array(&decision["supported_bases"]);
    let history = array(&decision["resolutions"]);
    let (first, remaining) = match history
        .iter()
        .rposition(|item| item["kind"] == "reselected")
    {
        Some(last) => (&history[last]["to_basis"], &history[last + 1..]),
        None => (&supported[0], history),
    };
    let mut expected = vec![first];
    let mut seen = BTreeSet::from([first.as_str().expect("validated basis digest")]);
    for resolution in remaining {
        let from = resolution["from_basis"]
            .as_str()
            .expect("validated basis digest");
        if !seen.contains(from) {
            return false;
        }
        let to = &resolution["to_basis"];
        if seen.insert(to.as_str().expect("validated basis digest")) {
            expected.push(to);
        }
    }
    expected.into_iter().eq(supported) && seen.contains(recorded)
}

fn decision_check(
    decision: &Value,
    inputs: &Value,
    edited: Option<bool>,
    materials: &Records<'_>,
    invalid_materials: &BTreeSet<&str>,
) -> DecisionCheck {
    let mut row = DecisionCheck::new(
        to_raw_value(&decision["id"]).expect("validated decision ID"),
        to_raw_value(&decision["status"]).expect("validated decision status"),
    );
    match edited {
        None => row.problems.push("materials-edit-unknown".into()),
        Some(true) => row.problems.push("materials-edited".into()),
        Some(false) => {}
    }
    row.problems.extend(
        invalid_materials
            .iter()
            .filter(|&&name| {
                materials[name]["decision"] == decision["id"]
                    || decision["chosen"] == name
                    || array(&decision["alternatives"])
                        .iter()
                        .any(|item| item == name)
            })
            .map(|name| format!("material-invalid:{name}")),
    );
    if decision["input_basis"]["decision_inputs_digest"] != decision_inputs_digest(inputs) {
        row.problems.push("decision-inputs-edited".into());
    }
    let recorded = envelope_id(&decision["input_basis"]);
    if !chain_ok(decision, &recorded) {
        row.problems.push("resolution-chain-broken".into());
    }
    row.recorded_basis = Some(recorded);
    row
}

fn check_refs(
    decision: &Value,
    context: &CheckContext<'_>,
    history: &BTreeMap<u64, &str>,
    problems: &mut Vec<String>,
) {
    let based = &decision["based_on"];
    if [&decision["input_basis"], based]
        .into_iter()
        .any(|item| item["uid"] != context.uid || item["design"] != context.design)
    {
        problems.push("wrong-design-identity".into());
    }
    let known = |reference: &Value| {
        reference["revision"]
            .as_u64()
            .and_then(|r| history.get(&r))
            .copied()
    };
    match known(based) {
        None => problems.push("based-on-unknown-revision".into()),
        Some(digest) if based["digest"] != digest => {
            problems.push("same-revision-different-digest".into())
        }
        Some(_) => {}
    }
    for resolution in array(&decision["resolutions"]) {
        for key in ["old", "new"] {
            let reference = &resolution["old_and_new_design_refs"][key];
            if reference["uid"] != context.uid || known(reference) != reference["digest"].as_str() {
                problems.push("resolution-ref-unknown".into());
            }
        }
    }
}

fn compare_bases(
    row: &mut DecisionCheck,
    decision: &Value,
    inputs: &Value,
    view: &MaterialsDesignView,
) {
    let current = envelope_id(
        &input_basis(view, inputs, SnapshotChoice::Current, None, None)
            .expect("a current snapshot is required"),
    );
    let supported = array(&decision["supported_bases"]);
    if input_basis(view, inputs, SnapshotChoice::Accepted, None, None).is_some_and(|basis| {
        let digest = envelope_id(&basis);
        !supported.iter().any(|item| item == &digest)
    }) {
        row.input_status = CheckStatus::Stale;
        row.problems.push("accepted-input-changed".into());
    } else if !supported.iter().any(|item| item == &current) {
        row.input_status = CheckStatus::NeedsReview;
        row.problems.push("working-input-changed".into());
    }
    row.current_basis = Some(current);
}

fn compare_sources(
    row: &mut DecisionCheck,
    decision: &Value,
    materials: &Records<'_>,
    heads: &BTreeMap<&str, SourceHeads>,
    policy: &str,
) {
    let dependencies = dependencies(decision, materials, heads);
    let mut problems = BTreeSet::new();
    for item in array(&dependencies) {
        let material = materials[item["material"].as_str().expect("validated material ID")];
        if !item["registered_spec"].is_null() && item["registered_spec"] != item["spec_digest"] {
            problems.insert("source-spec-changed");
        } else if !item["head"].is_null() && item["head"] != item["snapshot"] {
            problems.insert("source-snapshot-changed");
        }
        if !material["license"].is_null() && material["license"]["policy_digest"] != policy {
            problems.insert("policy-changed");
        }
    }
    if problems.is_empty() {
        return;
    }
    if let Some(covering) = array(&decision["resolutions"])
        .iter()
        .rev()
        .find(|item| item["source_dependencies"] == dependencies && item["policy_digest"] == policy)
    {
        row.resolution_ref = Some(envelope_id(covering));
    } else {
        row.problems.extend(problems.into_iter().map(str::to_owned));
        row.input_status = row.input_status.min(CheckStatus::NeedsReview);
    }
}
