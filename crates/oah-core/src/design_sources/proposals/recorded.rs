use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

use serde_json::{Map, Number, Value, json, value::RawValue};

use crate::Coded;
use crate::config::{SourceConfig, SourceTable, SourceValue};
use crate::design_coverage::{judgement_identity_settings, validated_materials};
use crate::design_records::{AuthorityError, DesignReadError, RevisionInfo};
use crate::lease_document::{DesignContext, read_design_context};
use crate::paths::Env;
use crate::project_tools::jev_project::rerank_settings;
use crate::review::json::{canonical, sha256_hex, spaced};

use super::super::{
    SourceSpec,
    model::{hex, hex_digest},
    state::decode_record,
};
use super::{
    Proposal, ProposalReport, ReadError, SourceReader, StateError, association_digest,
    association_refs, designs, version_one,
};

pub(super) const INDEX: &str = "assessment-index.json";
pub(super) const INDEX_LIMIT: usize = 1 << 20;
pub(super) const INDEX_ENTRIES: usize = 4096;
pub(super) const ASSESSMENT_LIMIT: usize = 256 << 10;
pub(super) const PURPOSE: &str = "source-change-impact";
const RUBRIC: &str = "source-change-assessment/v1";
const CONSTRUCTOR: &str = "judge-fields-v4";
const THRESHOLDS: [&str; 4] = ["yes", "no", "choice_min", "level_min"];
pub(super) const LABELS: [(&str, &str); 3] = [
    (
        "may_break_users",
        "a compatibility change that may break existing users",
    ),
    ("security_fix", "a security vulnerability being fixed"),
    ("drops_platform", "support for a platform being removed"),
];
pub(super) const URGENCY: [&str; 3] = [
    "Can wait for routine review",
    "Review before the next update",
    "Review now for a serious risk",
];
const LEVELS: [&str; 3] = ["0", "1", "2"];
const ROLES: [&str; 4] = ["chosen", "alternative", "candidate", "dependency"];
const DELTAS: [&str; 6] = [
    "major",
    "minor",
    "patch",
    "prerelease",
    "metadata-only",
    "unknown",
];
pub(super) struct Advice {
    pub labels: Map<String, Value>,
    pub urgency: Option<&'static str>,
}

impl Advice {
    pub(super) fn outcome(&self) -> &'static str {
        if self.urgency.is_some() || self.labels.values().any(|reading| reading == "yes") {
            "matched"
        } else {
            "uncertain"
        }
    }
}

pub(super) type Applied = Result<Advice, String>;
pub(super) type Fields = Vec<(Value, String)>;

impl SourceReader {
    pub fn list_recorded_proposals(
        &self,
        env: &Env,
        design: Option<&str>,
    ) -> Result<ProposalReport, ReadError> {
        crate::wiki::design_read_dir(&self.root)
            .map_err(|error| ReadError::environment(error.to_string()))?;
        let command_config = assessment_config_at(env.cwd())?;
        let mut filter = None;
        if let Some(design) = design.filter(|value| !value.is_empty()) {
            let (project, name) = design
                .split_once('/')
                .filter(|(project, name)| !project.is_empty() && !name.is_empty())
                .ok_or_else(|| {
                    ReadError::refuse("OAH_SOURCES_USAGE: --design is PROJECT/DESIGN")
                })?;
            let uid = read_design_context(
                env,
                &self.root,
                &env.cwd().join(self.state.state_dir()),
                project,
                name,
                |view| view.resolved.record.pointer.uid.clone(),
            )
            .map_err(|error| {
                let code = match error {
                    DesignReadError::Authority(AuthorityError::RefUnavailable { .. }) => "ref-unavailable",
                    _ => error.code(),
                };
                ReadError::environment(format!(
                    "OAH_SOURCES_DESIGN_UNAVAILABLE: {code}; design authority is unknown. Retry the read before using design-dependent results."
                ))
            })?;
            filter = Some((uid, name));
        }
        let report = self.proposals(filter.as_ref().map(|(uid, name)| (uid.as_str(), *name)))?;
        self.replay_assessments(env, report, Some(&command_config))
    }

    /// Replay saved advisory assessments against the current design and source state.
    ///
    /// Pass the same environment used to open this reader. The report's findings and
    /// proposal facts are retained. A corrupt assessment index or evidence file
    /// returns a read error.
    pub fn recorded_assessments(
        &self,
        env: &Env,
        report: ProposalReport,
    ) -> Result<ProposalReport, ReadError> {
        self.replay_assessments(env, report, None)
    }

    fn replay_assessments(
        &self,
        env: &Env,
        mut report: ProposalReport,
        config: Option<&SourceTable>,
    ) -> Result<ProposalReport, ReadError> {
        let pointers = self.assessment_index()?;
        let policy = self.assessment_policy();
        for proposal in &mut report.proposals {
            proposal.assessment =
                self.recorded_assessment(env, proposal, &pointers, &policy, config)?;
        }
        Ok(report)
    }

    pub(super) fn assessment_policy(&self) -> String {
        digest(&json!({
            "version": "license-policy-v1", "license_allow": self.license_allow,
            "verification_policy": "source-verification-v1",
        }))
    }

    pub(super) fn assessment_index(&self) -> Result<Map<String, Value>, StateError> {
        let Some(mut index) = self.state.json(INDEX, INDEX_LIMIT)? else {
            return Ok(Map::new());
        };
        if exact(&index, &["version", "assessments"])
            && version_one(&index["version"])
            && let Some(pointers) = index["assessments"].as_object_mut()
            && pointers.len() <= INDEX_ENTRIES
            && pointers
                .iter()
                .all(|(key, value)| hex(key, 64) && value.as_str().and_then(hex_digest).is_some())
        {
            return Ok(std::mem::take(pointers));
        }
        Err(StateError::bad(INDEX, "is not a bounded assessment index"))
    }

    fn recorded_assessment(
        &self,
        env: &Env,
        proposal: &Proposal,
        pointers: &Map<String, Value>,
        policy: &str,
        config: Option<&SourceTable>,
    ) -> Result<Value, ReadError> {
        if proposal.status != "open" {
            return Ok(unassessed("dismissed"));
        }
        let Some(address) = pointers.get(&proposal.key).and_then(Value::as_str) else {
            return Ok(unassessed("not-assessed"));
        };
        let Some((rel, bytes)) =
            self.state
                .record_bytes("assessments", address, ASSESSMENT_LIMIT)?
        else {
            return Ok(unassessed("not-assessed"));
        };
        let mut record = decode_record(&bytes, &rel)?;
        let raw = serde_json::from_slice(&bytes).map_err(|error| StateError::bad(&rel, error))?;
        restore_floats(&mut record, raw)
            .ok_or_else(|| StateError::bad(&rel, "cannot read assessment numbers"))?;
        if !exact(
            &record,
            &[
                "version",
                "kind",
                "proposal",
                "input_ref",
                "basis",
                "judgement",
                "applied",
                "at",
            ],
        ) || !version_one(&record["version"])
            || record["kind"] != "oah-proposal-assessment"
            || record["proposal"] != proposal.key
            || !record["basis"].is_object()
            || !record["judgement"].is_object()
            || record["input_ref"] != digest(&record["basis"])
        {
            return Err(StateError::bad(INDEX, "assessment evidence has an unknown shape").into());
        }
        Ok(self
            .with_assessment_basis(env, proposal, policy, |basis, view, row, spec| {
                let request = self.assessment_request(&row, view, &spec)?;
                let judgement = &record["judgement"];
                if judgement.get("status").is_none() {
                    return Err(StateError::bad(INDEX, "assessment judgement has no status").into());
                }
                let applied = self.apply_assessment(judgement, &basis, &request, policy, config)?;
                Ok(assessment_view(judgement, &applied, address))
            })?
            .unwrap_or_else(|| unavailable(address)))
    }

    pub(super) fn with_assessment_basis<T>(
        &self,
        env: &Env,
        proposal: &Proposal,
        policy: &str,
        consume: impl FnOnce(
            Value,
            &DesignContext<'_, '_>,
            Proposal,
            SourceSpec,
        ) -> Result<T, ReadError>,
    ) -> Result<Option<T>, ReadError> {
        read_design_context(
            env,
            &self.root,
            &env.cwd().join(self.state.state_dir()),
            &proposal.project,
            &proposal.design,
            |view| {
                if let Some((basis, row, spec)) = self.assessment_basis(proposal, &view, policy)? {
                    return consume(basis, &view, row, spec).map(Some);
                }
                Ok(None)
            },
        )
        .unwrap_or(Ok(None))
    }

    fn assessment_basis(
        &self,
        proposal: &Proposal,
        view: &DesignContext<'_, '_>,
        policy: &str,
    ) -> Result<Option<(Value, Proposal, SourceSpec)>, ReadError> {
        let entries = designs(&self.state)?;
        let key = format!("{}/{}", proposal.uid, proposal.design);
        let Some(entry) = entries.get(&key) else {
            return Ok(None);
        };
        if association_refs(entry).is_none()
            || association_digest(entry) != proposal.association
            || !matches_view(entry, view, policy)
        {
            return Ok(None);
        }
        let current = self.proposals(Some((&proposal.uid, &proposal.design)))?;
        let Some(row) = current.proposals.into_iter().find(|row| {
            row.key == proposal.key && row.status == "open" && row.status == proposal.status
        }) else {
            return Ok(None);
        };
        let Some(Some(spec)) = self.registry()?.remove(&row.source) else {
            return Ok(None);
        };
        let status = self.status(spec)?;
        if !status
            .head
            .is_some_and(|head| head["verified"]["snapshot"] == row.to_snapshot)
        {
            return Ok(None);
        }
        let mut fields = serde_json::to_value(&row).expect("proposal is serializable");
        fields
            .as_object_mut()
            .expect("proposal is an object")
            .remove("assessment");
        Ok(Some((
            json!({
                "proposal": fields, "binding": entry["binding"], "materials": entry["materials"],
                "registration": status.source.registration, "spec_digest": status.source.spec_digest,
                "policy": policy, "freshness": status.freshness,
            }),
            row,
            status.source,
        )))
    }

    pub(super) fn assessment_request(
        &self,
        proposal: &Proposal,
        view: &DesignContext<'_, '_>,
        spec: &SourceSpec,
    ) -> Result<Fields, ReadError> {
        let mut fields = Vec::new();
        let mut has_notes = false;
        for (snapshot, tag, notes) in [
            (
                &proposal.from_snapshot,
                "from_tag",
                "old_release_note_excerpt",
            ),
            (&proposal.to_snapshot, "to_tag", "new_release_note_excerpt"),
        ] {
            if let Some(field) = self.assessment_prefix(snapshot, "release-tag", tag)? {
                fields.push(field);
            }
            if let Some(field) = self.assessment_prefix(snapshot, "release-notes", notes)? {
                fields.push(field);
                has_notes = true;
            }
        }
        if !has_notes {
            for snapshot in [&proposal.from_snapshot, &proposal.to_snapshot] {
                if let Some(field) =
                    self.assessment_prefix(snapshot, "document-text", "document_excerpt")?
                {
                    fields.push(field);
                    break;
                }
            }
        }
        let delta = proposal
            .labels
            .iter()
            .find_map(|label| match label.as_str() {
                "semver-major" => Some("major"),
                "semver-minor" => Some("minor"),
                "semver-patch" => Some("patch"),
                _ => None,
            })
            .unwrap_or(if proposal.kind == "release-metadata-changed" {
                "metadata-only"
            } else {
                "unknown"
            });
        for (role, enum_id, value) in [
            ("version_delta", "version-delta", delta),
            ("role", "role", source_role(view, spec)?),
        ] {
            fields.push((
                json!({"role": role, "tag": "public-label", "enum_id": enum_id, "value": value}),
                value.into(),
            ));
        }
        Ok(fields)
    }

    fn assessment_prefix(
        &self,
        snapshot: &str,
        path: &str,
        role: &str,
    ) -> Result<Option<(Value, String)>, StateError> {
        let Some(data) = self.public_bytes(snapshot, path)? else {
            return Ok(None);
        };
        let mut end = data.len().min(4000);
        while end > 0 && data.get(end).is_some_and(|byte| byte & 0xc0 == 0x80) {
            end -= 1;
        }
        let Some(text) = std::str::from_utf8(&data[..end])
            .ok()
            .filter(|text| !text.is_empty())
        else {
            return Ok(None);
        };
        Ok(Some((
            json!({
                "role": role, "tag": "public-snapshot", "snapshot_ref": snapshot, "path_or_field": path,
                "offset": 0, "length": end, "bytes_digest": sha256_hex(text.as_bytes()),
            }),
            text.into(),
        )))
    }

    fn public_bytes(&self, snapshot: &str, path: &str) -> Result<Option<Vec<u8>>, StateError> {
        let Some(manifest) = self.snapshot(snapshot)? else {
            return Ok(None);
        };
        if manifest["verified"] != true
            || !matches!(
                manifest["spec"]["provider"].as_str(),
                Some("github" | "http")
            )
            || !manifest["spec"]["locator"]
                .as_str()
                .is_some_and(|url| url.starts_with("https://"))
        {
            return Ok(None);
        }
        let release = &manifest["observed"]["release"];
        let hash = match path {
            "release-tag" => {
                return Ok(release["tag"]
                    .as_str()
                    .filter(|tag| !tag.is_empty())
                    .map(|tag| tag.as_bytes().to_owned()));
            }
            "release-notes" => release["notes"]["sha256"].as_str(),
            "document-text" => manifest["document"]["text_sha256"].as_str(),
            _ => array(&manifest["files"])
                .iter()
                .chain(array(&manifest["license"]["files"]))
                .rfind(|file| file["path"] == path)
                .and_then(|file| file["sha256"].as_str()),
        };
        hash.map_or(Ok(None), |hash| self.state.blob(hash))
    }

    fn current_slice(&self, field: &Value) -> Option<String> {
        let data = self
            .public_bytes(
                field["snapshot_ref"].as_str()?,
                field["path_or_field"].as_str()?,
            )
            .ok()??;
        let offset = usize::try_from(field["offset"].as_u64()?).ok()?;
        let len = usize::try_from(field["length"].as_u64()?).ok()?;
        if !(1..=4096).contains(&len) {
            return None;
        }
        let text = std::str::from_utf8(data.get(offset..offset.checked_add(len)?)?).ok()?;
        Some(sha256_hex(text.as_bytes()))
    }

    pub(super) fn field_change(&self, field: &Value) -> Option<String> {
        let reason = match field["tag"].as_str() {
            Some("public-snapshot") => match self.current_slice(field) {
                Some(hash) if field["bytes_digest"] == hash => return None,
                Some(_) => "field-changed",
                None => "field-unavailable",
            },
            Some("public-label") if public_label(field) => return None,
            Some("public-label") => "label-changed",
            Some("design-text") => "design-changed",
            Some("task-text") => "task-changed",
            _ => "field-unknown",
        };
        Some(format!(
            "{reason}:{}",
            field["role"].as_str().unwrap_or("None")
        ))
    }

    pub(super) fn assessment_config(&self) -> Result<SourceTable, ReadError> {
        assessment_config_at(&self.root)
    }

    pub(super) fn apply_assessment(
        &self,
        record: &Value,
        basis: &Value,
        fields: &[(Value, String)],
        policy: &str,
        config: Option<&SourceTable>,
    ) -> Result<Applied, ReadError> {
        let decline = |reason: &str| Ok(Err(reason.into()));
        let status = record["status"].as_str().unwrap_or_default();
        if !matches!(status, "used" | "used(cache)") {
            let reason = status
                .strip_prefix("unused(")
                .map(|tail| {
                    tail.char_indices()
                        .next_back()
                        .map_or("", |(last, _)| &tail[..last])
                })
                .unwrap_or("not-used");
            return decline(reason);
        }
        let saved = &record["identity"];
        let input_ref = digest(basis);
        if saved["input_ref"] != input_ref {
            return decline("stale-input");
        }
        if matches!(
            saved["rubric"].as_str(),
            Some(
                "skill-fit/v1"
                    | "skill-search/v1"
                    | "design-stage/v1"
                    | "capability-needs/v1"
                    | "capability-select/v1"
            )
        ) {
            return decline("admission");
        }
        let loaded;
        let config = match config {
            Some(config) => config,
            None => {
                loaded = self.assessment_config()?;
                &loaded
            }
        };
        if !assessment_enabled(config) {
            return decline("disabled");
        }
        if saved["constructor"] != CONSTRUCTOR {
            return decline("constructor-changed");
        }
        if saved["policy"] != policy {
            return decline("policy-changed");
        }
        let (provider, model) = provider_model(config);
        if saved["provider"] != json!(provider) || saved["requested_model"] != json!(model) {
            return decline("provider-changed");
        }
        let settings = assessment_settings(config)?;
        let thresholds = thresholds(&settings);
        if !equal(&saved["thresholds"], &json!(thresholds)) {
            return decline("thresholds-changed");
        }
        if settings
            .iter()
            .any(|(key, value)| !equal(&saved["settings"][key], value))
        {
            return decline("settings-changed");
        }
        if let Some(reason) = array(&saved["fields"])
            .iter()
            .find_map(|field| self.field_change(field))
        {
            return Ok(Err(reason));
        }
        let request = assessment_identity(fields, &input_ref, policy, (provider, model), &settings);
        if !equal(saved, &request)
            || fields
                .iter()
                .any(|(field, _)| self.field_change(field).is_some())
        {
            return decline("stale-input");
        }
        let Some(advice) = rubric(&record["answers"], &thresholds) else {
            return decline("bad-response");
        };
        if advice.outcome() == "uncertain" {
            return decline("uncertain");
        }
        if basis["freshness"] != "fresh" {
            return decline("source-not-fresh");
        }
        Ok(Ok(advice))
    }
}

fn matches_view(entry: &Value, view: &DesignContext<'_, '_>, policy: &str) -> bool {
    let record = &view.resolved.record;
    let (current, _) = view.current_snapshot();
    let accepted = view.accepted_snapshot().ok().map(|(info, _)| info);
    let Some(current_ref) = design_ref(current) else {
        return false;
    };
    let accepted_ref = match accepted {
        Some(info) => match design_ref(info) {
            Some(value) => value,
            None => return false,
        },
        None => Value::Null,
    };
    let acceptance = match record.acceptances().last() {
        Some(info) => {
            let (Ok(sequence), Ok(revision)) =
                (u64::try_from(&info.sequence), u64::try_from(&info.revision))
            else {
                return false;
            };
            json!({"sequence": sequence, "record": info.record, "revision": revision, "digest": info.digest})
        }
        None => Value::Null,
    };
    let binding = &entry["binding"];
    !record.project.authority.is_empty()
        && view.resolved.freshness.as_str() == "current"
        && view.page_state == "clean"
        && !view.recovery_pending()
        && equal(&binding["current"], &current_ref)
        && equal(&binding["accepted"], &accepted_ref)
        && equal(&binding["acceptance"], &acceptance)
        && binding["authority_observation"]
            == json!({
                "authority": record.project.authority, "source": view.resolved.source.as_str(),
                "freshness": "current", "page_state": "clean", "recovery_pending": false,
            })
        && entry["materials"]["current"] == json!(current.parts.get("materials"))
        && entry["materials"]["accepted"]
            == json!(accepted.and_then(|info| info.parts.get("materials")))
        && entry["conflict"].is_null()
        && !matches!(
            entry["association"]["status"].as_str(),
            Some("invalid" | "unknown" | "superseded")
        )
        && entry["policy"] == policy
}

fn design_ref(info: &RevisionInfo) -> Option<Value> {
    Some(
        json!({"project": info.project, "uid": info.uid, "design": info.design,
        "revision": u64::try_from(&info.revision).ok()?, "digest": info.digest}),
    )
}

fn source_role(view: &DesignContext<'_, '_>, spec: &SourceSpec) -> Result<&'static str, ReadError> {
    let mut source = spec.verification();
    source["id"] = json!(spec.id);
    let mut alternative = false;
    for (_, texts) in std::iter::once(view.current_snapshot()).chain(view.accepted_snapshot().ok())
    {
        let Some(text) = texts.get("materials") else {
            continue;
        };
        let record: Value = validated_materials(text)
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .ok_or_else(|| {
                ReadError::environment(
                    "OAH_MATERIALS_INVALID: the materials part has no valid saved record",
                )
            })?;
        let identities: std::collections::HashSet<_> = array(&record["materials"])
            .iter()
            .filter(|item| item["source"] == source && item["spec_digest"] == spec.spec_digest)
            .filter_map(|item| item["id"].as_str())
            .collect();
        let includes = |id: &Value| id.as_str().is_some_and(|id| identities.contains(id));
        for decision in array(&record["decisions"]) {
            if includes(&decision["chosen"]) {
                return Ok("chosen");
            }
            alternative |= array(&decision["alternatives"]).iter().any(includes);
        }
    }
    Ok(if alternative {
        "alternative"
    } else {
        "dependency"
    })
}

static QUESTIONS: LazyLock<(String, Value)> = LazyLock::new(|| {
    let raw = object(LABELS.map(|(name, meaning)| {
        let criteria = object([
            ("true", spaced(&json!(format!("The excerpts give concrete evidence of {meaning}.")))),
            ("false", spaced(&json!(format!("The excerpts show no evidence of {meaning}; do not infer it merely from the version number.")))),
        ]);
        (name, object([
            ("type", spaced(&json!("noul"))),
            ("instructions", spaced(&json!(format!("Do the public change excerpts show {meaning}?")))),
            ("criteria", criteria),
        ]))
    }).into_iter().chain([("urgency", object([
        ("type", spaced(&json!("score"))),
        ("instructions", spaced(&json!("How urgently should a user of this source review this public change?"))),
        ("criteria", spaced(&json!(URGENCY))),
    ]))]));
    let value = serde_json::from_str(&raw).expect("the closed questions are valid JSON");
    (raw, value)
});

pub(super) fn questions() -> &'static Value {
    &QUESTIONS.1
}

fn request_digest(fields: &[(Value, String)]) -> String {
    // The request digest uses Python's insertion order and default separators.
    let fields = object(fields.iter().map(|(field, text)| {
        (
            field["role"].as_str().expect("field has a role"),
            spaced(&json!(text)),
        )
    }));
    let state = object([("purpose", spaced(&json!(PURPOSE))), ("fields", fields)]);
    format!(
        "sha256:{}",
        sha256_hex(object([("state", state), ("questions", QUESTIONS.0.clone())]).as_bytes())
    )
}

fn object<'a>(fields: impl IntoIterator<Item = (&'a str, String)>) -> String {
    let members: Vec<_> = fields
        .into_iter()
        .map(|(key, value)| format!("\"{key}\": {value}"))
        .collect();
    format!("{{{}}}", members.join(", "))
}

pub(super) fn thresholds(settings: &Map<String, Value>) -> Map<String, Value> {
    THRESHOLDS
        .into_iter()
        .map(|name| (name.into(), settings[name].clone()))
        .collect()
}

pub(super) fn rubric(answers: &Value, thresholds: &Map<String, Value>) -> Option<Advice> {
    if !exact(
        answers,
        &[
            "may_break_users",
            "security_fix",
            "drops_platform",
            "urgency",
        ],
    ) {
        return None;
    }
    let yes = thresholds["yes"].as_f64()?;
    let no = thresholds["no"].as_f64()?;
    let mut labels = Map::new();
    for (label, _) in LABELS {
        let answer = &answers[label];
        if !exact(answer, &["type", "noul"]) || answer["type"] != "noul" {
            return None;
        }
        let p = probability(&answer["noul"])?;
        let reading = if p >= yes {
            "yes"
        } else if p <= no {
            "no"
        } else {
            "uncertain"
        };
        labels.insert(label.into(), json!(reading));
    }
    let answer = &answers["urgency"];
    if !exact(
        answer,
        &["type", "score", "confidence", "legend", "probabilities"],
    ) || answer["type"] != "score"
        || answer["legend"] != json!({"0": URGENCY[0], "1": URGENCY[1], "2": URGENCY[2]})
        || !exact(&answer["probabilities"], &LEVELS)
    {
        return None;
    }
    probability(&answer["confidence"])?;
    let score = answer["score"]
        .as_f64()
        .filter(|score| (0.0..=2.0).contains(score))?;
    let [p0, p1, p2] = LEVELS.map(|key| probability(&answer["probabilities"][key]));
    let (p0, p1, p2) = (p0?, p1?, p2?);
    let scores = [p0, p1, p2];
    if (probability_sum(scores) - 1.0).abs() > 0.01 || (p1 + 2.0 * p2 - score).abs() > 0.05 {
        return None;
    }
    let minimum = thresholds["level_min"].as_f64()?;
    let urgency = scores.iter().enumerate().find_map(|(index, p)| {
        (*p >= minimum
            && scores
                .iter()
                .enumerate()
                .all(|(other, q)| index == other || p > q))
        .then_some(LEVELS[index])
    });
    Some(Advice { labels, urgency })
}

fn probability_sum(scores: [f64; 3]) -> f64 {
    // Keep the rounding residuals, as math.fsum does at the rubric's tolerance boundary.
    let mut partials = [0.0_f64; 3];
    let mut used = 0;
    for mut value in scores {
        let previous = partials;
        let mut next = 0;
        for mut part in previous[..used].iter().copied() {
            if value.abs() < part.abs() {
                std::mem::swap(&mut value, &mut part);
            }
            let sum = value + part;
            let residual = part - (sum - value);
            if residual != 0.0 {
                partials[next] = residual;
                next += 1;
            }
            value = sum;
        }
        partials[next] = value;
        used = next + 1;
    }
    let mut sum = partials[used - 1];
    for (index, part) in partials[..used - 1].iter().copied().enumerate().rev() {
        let previous = sum;
        sum += part;
        let residual = part - (sum - previous);
        if residual != 0.0 {
            if index > 0 && residual.is_sign_positive() == partials[index - 1].is_sign_positive() {
                let twice = 2.0 * residual;
                let rounded = sum + twice;
                if rounded - sum == twice {
                    sum = rounded;
                }
            }
            break;
        }
    }
    sum
}

fn probability(value: &Value) -> Option<f64> {
    value.as_f64().filter(|value| (0.0..=1.0).contains(value))
}

fn restore_floats(value: &mut Value, raw: &RawValue) -> Option<()> {
    match value {
        Value::Number(number) if number.is_f64() => {
            *number = Number::from_f64(raw.get().parse().ok()?)?;
        }
        Value::Object(fields) => {
            let raw: BTreeMap<String, &RawValue> = serde_json::from_str(raw.get()).ok()?;
            for (key, value) in fields {
                restore_floats(value, raw.get(key)?)?;
            }
        }
        Value::Array(items) => {
            let raw: Vec<&RawValue> = serde_json::from_str(raw.get()).ok()?;
            for (value, raw) in items.iter_mut().zip(raw) {
                restore_floats(value, raw)?;
            }
        }
        _ => {}
    }
    Some(())
}

fn exact(value: &Value, names: &[&str]) -> bool {
    value.as_object().is_some_and(|fields| {
        fields.len() == names.len() && names.iter().all(|name| fields.contains_key(*name))
    })
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

pub(super) fn digest(value: &Value) -> String {
    format!("sha256:{}", sha256_hex(canonical(value).as_bytes()))
}

fn public_label(field: &Value) -> bool {
    let values: &[&str] = match field["enum_id"].as_str() {
        Some("role") => &ROLES,
        Some("version-delta") => &DELTAS,
        _ => return false,
    };
    field["value"]
        .as_str()
        .is_some_and(|value| values.contains(&value))
}

fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) if a.is_f64() || b.is_f64() => {
            a.as_f64() == b.as_f64()
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, value)| b.get(key).is_some_and(|other| equal(value, other)))
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| equal(a, b))
        }
        _ => a == b,
    }
}

fn text_setting<'a>(table: &'a SourceTable, key: &str) -> Option<&'a str> {
    match table.get(key)? {
        SourceValue::Value(value) => value.value().as_str(),
        _ => None,
    }
}

pub(super) fn assessment_enabled(config: &SourceTable) -> bool {
    matches!(config.get("enabled"), Some(SourceValue::Value(value)) if value.value().as_bool() == Some(true))
}

pub(super) fn provider_model(config: &SourceTable) -> (Option<&str>, Option<&str>) {
    let provider = text_setting(config, "provider");
    let model = match config.get("typesafe") {
        Some(SourceValue::Table(typesafe)) => text_setting(typesafe, "model"),
        _ => None,
    };
    let model = if provider == Some("typesafe") && model.is_none_or(str::is_empty) {
        Some("jev-latest")
    } else {
        model
    };
    (provider, model)
}

pub(super) fn assessment_settings(config: &SourceTable) -> Result<Map<String, Value>, ReadError> {
    let Some(SourceValue::Table(settings)) = config.get("judgement") else {
        return Err(ReadError::environment(
            "OAH_CONFIG_INVALID: rerank.judgement must be a table with only supported settings",
        ));
    };
    judgement_identity_settings(settings).map_err(ReadError::environment)
}

pub(super) fn assessment_identity(
    fields: &[(Value, String)],
    input_ref: &str,
    policy: &str,
    (provider, model): (Option<&str>, Option<&str>),
    settings: &Map<String, Value>,
) -> Value {
    json!({
        "version": 1, "constructor": CONSTRUCTOR, "purpose": PURPOSE, "rubric": RUBRIC,
        "options": [], "mandatory": [], "input_ref": input_ref, "policy": policy,
        "provider": provider, "requested_model": model, "settings": settings, "thresholds": thresholds(settings),
        "fields": fields.iter().map(|(field, _)| field).collect::<Vec<_>>(),
        "request_digest": request_digest(fields),
    })
}

pub(super) fn assessment_view(record: &Value, applied: &Applied, address: &str) -> Value {
    let (status, labels, urgency) = match applied {
        Ok(advice) => {
            let labels = LABELS.into_iter()
                .filter(|(label, _)| advice.labels[*label] == "yes")
                .map(|(label, _)| json!({"label": label, "probability": record["answers"][label]["noul"]}))
                .collect();
            ("yes".into(), labels, advice.urgency)
        }
        Err(reason) => (format!("no({reason})"), Vec::new(), None),
    };
    json!({"jev": record["status"], "applied": status, "labels": labels, "urgency": urgency, "record": address})
}

fn assessment_config_at(root: &Path) -> Result<SourceTable, ReadError> {
    let config =
        SourceConfig::load(root).map_err(|error| ReadError::environment(error.to_string()))?;
    rerank_settings(&config).map_err(|error| ReadError::environment(error.to_string()))
}

fn unavailable(address: &str) -> Value {
    let mut view = unassessed("stale-or-unknown");
    view["record"] = json!(address);
    view
}

pub(super) fn unassessed(reason: &str) -> Value {
    json!({
        "jev": format!("unused({reason})"), "applied": format!("no({reason})"),
        "labels": [], "urgency": null, "record": null,
    })
}
