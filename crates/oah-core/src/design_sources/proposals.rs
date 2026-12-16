use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::intent::python_repr;
use crate::review::{
    json::{canonical, sha256_hex},
    license::EligibilityStatus,
};

use super::{
    ReadError, SourceReader,
    model::{falsy, integer, version_one},
    registry::{DISMISSALS, DISMISSALS_LIMIT, dismissal_entries},
    state::{State, StateError},
};

const DESIGNS: &str = "designs.json";
const DESIGNS_LIMIT: usize = 4 << 20;

#[derive(Debug, Serialize)]
pub struct Proposal {
    pub key: String,
    pub project: String,
    pub uid: String,
    pub design: String,
    pub source: String,
    pub locator: String,
    pub from_snapshot: String,
    pub to_snapshot: String,
    pub kind: &'static str,
    pub labels: Vec<String>,
    pub status: &'static str,
    pub reason: Option<Value>,
    pub association: String,
    pub assessment: Value,
}

#[derive(Debug, Serialize)]
pub struct Finding {
    pub kind: &'static str,
    pub project: String,
    pub design: String,
    pub source: String,
    pub detail: String,
}

impl Finding {
    fn corrupt(detail: String) -> Self {
        Self {
            kind: "state-corrupt",
            project: String::new(),
            design: String::new(),
            source: String::new(),
            detail,
        }
    }
}

#[derive(Debug, Default, Serialize)]
pub struct ProposalReport {
    pub proposals: Vec<Proposal>,
    pub findings: Vec<Finding>,
}

impl ProposalReport {
    fn unreadable(error: StateError) -> Result<Self, ReadError> {
        match error {
            StateError::Corrupt(detail) => Ok(Self {
                proposals: Vec::new(),
                findings: vec![Finding::corrupt(detail)],
            }),
            error => Err(error.into()),
        }
    }
}

impl SourceReader {
    /// Derive proposals from saved source state, optionally filtering by project UID and design key.
    pub fn proposals(&self, design: Option<(&str, &str)>) -> Result<ProposalReport, ReadError> {
        let designs = match designs(&self.state) {
            Ok(designs) => designs,
            Err(error) => return ProposalReport::unreadable(error),
        };
        let bytes = match self.state.read(DISMISSALS, DISMISSALS_LIMIT) {
            Ok(bytes) => bytes,
            Err(error) => return ProposalReport::unreadable(error),
        };
        let dismissed = match dismissal_entries(bytes.as_deref()) {
            Ok(dismissed) => dismissed,
            Err(error) => return ProposalReport::unreadable(error),
        };
        let registry = self.registry()?;
        let mut report = ProposalReport::default();
        let mut entries: Vec<_> = designs.iter().collect();
        entries.sort_unstable_by_key(|(key, _)| *key);
        for (key, entry) in entries {
            let Some(refs) = association_refs(entry) else {
                let key: String = key.chars().take(80).collect();
                report.findings.push(Finding::corrupt(format!(
                    "designs.json entry {} is malformed",
                    python_repr(&key),
                )));
                continue;
            };
            let project = python_text(&entry["project"], false);
            let uid = python_text(&entry["project_uid"], false);
            let name = python_text(&entry["design"], false);
            if design.is_some_and(|filter| filter != (uid.as_str(), name.as_str())) {
                continue;
            }
            let association = association_digest(entry);
            for reference in refs {
                if !reference.is_object() {
                    let key: String = key.chars().take(80).collect();
                    report.findings.push(Finding::corrupt(format!(
                        "designs.json entry {} has a malformed source reference",
                        python_repr(&key),
                    )));
                    continue;
                }
                let source = python_text(&reference["id"], false);
                let mut finding = |kind, detail| {
                    report.findings.push(Finding {
                        kind,
                        project: project.clone(),
                        design: name.clone(),
                        source: source.clone(),
                        detail,
                    });
                };
                let Some(Some(spec)) = registry.get(&source) else {
                    finding("unregistered", "the design names a source this clone has not registered; oah sources register adds it".into());
                    continue;
                };
                if reference["locator"] != spec.locator()
                    || reference["spec_digest"] != spec.spec_digest
                {
                    finding(
                        "locator-mismatch",
                        format!(
                            "{source} here tracks {} with other settings than the design recorded",
                            spec.locator(),
                        ),
                    );
                    continue;
                }
                let (head, verified) = match self.head_and_verified(spec) {
                    Ok(result) => result,
                    Err(StateError::Corrupt(detail)) => {
                        finding("state-corrupt", detail);
                        continue;
                    }
                    Err(error) => return Err(error.into()),
                };
                let Some(head) = head else { continue };
                if let Some(problems) = head["problems"]
                    .as_array()
                    .filter(|items| !items.is_empty())
                {
                    let detail = problems
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ");
                    finding("attention", detail);
                }
                let (Some(target), Some(after)) = (head["verified"]["snapshot"].as_str(), verified)
                else {
                    continue;
                };
                let from = &reference["snapshot"];
                if from == target {
                    continue;
                }
                let from_snapshot = python_text(from, false);
                let before = match self.snapshot(&from_snapshot) {
                    Ok(value) => value,
                    Err(StateError::Corrupt(_)) => None,
                    Err(error) => return Err(error.into()),
                };
                if let Some(before) = &before {
                    if before["content_key"] == after["content_key"] {
                        continue;
                    }
                } else {
                    finding(
                        "snapshot-missing",
                        "the snapshot the design references is not stored in this clone".into(),
                    );
                }
                let kind = kind(spec.track(), before.as_ref(), &after);
                let key = sha256_hex(
                    canonical(&json!({
                        "uid": uid, "design": name, "source": source, "locator": spec.locator(),
                        "from": from, "to": target, "kind": kind,
                    }))
                    .as_bytes(),
                );
                let note = dismissed.get(&key).map_or(Value::Null, |note| {
                    serde_json::from_str(note.get()).expect("validated dismissal entry")
                });
                report.proposals.push(Proposal {
                    key,
                    project: project.clone(),
                    uid: uid.clone(),
                    design: name.clone(),
                    source,
                    locator: spec.locator().into(),
                    from_snapshot,
                    to_snapshot: target.into(),
                    kind,
                    labels: self.proposal_labels(before.as_ref(), &after)?,
                    status: if falsy(&note) { "open" } else { "dismissed" },
                    reason: note.get("reason").cloned().filter(|value| !value.is_null()),
                    association: association.clone(),
                    assessment: json!({
                        "jev": "unused(not-assessed)", "applied": "no(not-assessed)",
                        "labels": [], "urgency": null, "record": null,
                    }),
                });
            }
        }
        Ok(report)
    }

    fn proposal_labels(
        &self,
        before: Option<&Value>,
        after: &Value,
    ) -> Result<Vec<String>, ReadError> {
        let mut labels = Vec::new();
        let new = &after["observed"]["release"];
        if let Some(tag) = new["tag"].as_str().filter(|tag| !tag.is_empty()) {
            let prefix = after["spec"]["tag_prefix"].as_str().unwrap_or_default();
            let old_tag = before.and_then(|value| value["observed"]["release"]["tag"].as_str());
            if let (Some(old), Some(new)) = (
                old_tag.and_then(|tag| version(tag, prefix)),
                version(tag, prefix),
            ) {
                labels.push(
                    match old.iter().zip(new).position(|(a, b)| *a != b) {
                        Some(0) => "semver-major",
                        Some(1) => "semver-minor",
                        Some(2) => "semver-patch",
                        _ => "semver-pre",
                    }
                    .into(),
                );
            }
            if new["prerelease"] == true {
                labels.push("prerelease".into());
            }
        }
        if let Some(before) = before {
            let was = self.eligibility(&before["license"])?;
            let now = self.eligibility(&after["license"])?;
            if was != now {
                labels.push(format!(
                    "license {} -> {}",
                    eligibility_name(was),
                    eligibility_name(now)
                ));
            }
        }
        Ok(labels)
    }
}

fn designs(state: &State) -> Result<Map<String, Value>, StateError> {
    let Some(mut value) = state.json(DESIGNS, DESIGNS_LIMIT)? else {
        return Ok(Map::new());
    };
    if version_one(&value["version"])
        && value["kind"] == "oah-sources-designs"
        && let Some(designs) = value.get_mut("designs").and_then(Value::as_object_mut)
    {
        return Ok(std::mem::take(designs));
    }
    Err(StateError::bad(
        DESIGNS,
        "is not a version-1 design association cache",
    ))
}

fn association_refs(entry: &Value) -> Option<&[Value]> {
    if !version_one(&entry["version"])
        || entry["kind"] != "oah-source-association"
        || !integer(&entry["current"]["revision"])
        || !integer(&entry["generation"])
        || (!entry["accepted"].is_null() && !integer(&entry["accepted"]["revision"]))
    {
        return None;
    }
    entry["sources"].as_array().map(Vec::as_slice)
}

fn association_digest(entry: &Value) -> String {
    let data: Map<_, _> = entry
        .as_object()
        .expect("validated association")
        .iter()
        .filter(|(key, _)| !matches!(key.as_str(), "generation" | "observed_at"))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    format!(
        "sha256:{}",
        sha256_hex(canonical(&Value::Object(data)).as_bytes())
    )
}

fn kind(track: &str, before: Option<&Value>, after: &Value) -> &'static str {
    if track != "release" {
        return "content-changed";
    }
    if let Some(before) = before {
        let old = &before["observed"]["release"];
        let new = &after["observed"]["release"];
        if old["tag"] == new["tag"]
            && old["commit"] == new["commit"]
            && before["files"] == after["files"]
            && before["license"] == after["license"]
            && old["metadata_digest"] != new["metadata_digest"]
        {
            return "release-metadata-changed";
        }
    }
    "new-release"
}

fn version<'a>(tag: &'a str, prefix: &str) -> Option<[&'a str; 3]> {
    let tag = tag.strip_prefix(prefix)?;
    let tag = tag.strip_prefix('v').unwrap_or(tag);
    let (core, build) = tag
        .split_once('+')
        .map_or((tag, None), |(a, b)| (a, Some(b)));
    let (core, pre) = core
        .split_once('-')
        .map_or((core, None), |(a, b)| (a, Some(b)));
    let number = |part: &str| {
        part == "0"
            || (!part.is_empty()
                && part.len() <= 18
                && !part.starts_with('0')
                && part.bytes().all(|byte| byte.is_ascii_digit()))
    };
    let identifiers = |text: &str, prerelease: bool| {
        text.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && (!prerelease || !part.bytes().all(|byte| byte.is_ascii_digit()) || number(part))
        })
    };
    if build.is_some_and(|text| !identifiers(text, false))
        || pre.is_some_and(|text| !identifiers(text, true))
    {
        return None;
    }
    let mut parts = core.split('.');
    let triple = [parts.next()?, parts.next()?, parts.next()?];
    (parts.next().is_none() && triple.iter().all(|part| number(part))).then_some(triple)
}

fn eligibility_name(status: EligibilityStatus) -> &'static str {
    match status {
        EligibilityStatus::Eligible => "eligible",
        EligibilityStatus::EligibleByChoice => "eligible-by-choice",
        EligibilityStatus::Excluded => "excluded",
        EligibilityStatus::Unknown => "unknown",
    }
}

fn python_text(value: &Value, nested: bool) -> String {
    match value {
        Value::String(text) if nested => python_repr(text),
        Value::String(text) => text.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(_) => canonical(value),
        Value::Array(values) => format!(
            "[{}]",
            values
                .iter()
                .map(|item| python_text(item, true))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(values) => format!(
            "{{{}}}",
            values
                .iter()
                .map(|(key, value)| format!("{}: {}", python_repr(key), python_text(value, true)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::version;

    #[test]
    fn release_version_uses_literal_prefix_and_strict_semver() {
        assert_eq!(
            version("pkg@v1.2.3-rc.1+001", "pkg@"),
            Some(["1", "2", "3"])
        );
        assert!(version("pkg@1.2.123456789012345678", "pkg@").is_some());
        for tag in [
            "wrong@v1.2.3",
            "pkg@v01.2.3",
            "pkg@v1.2.3-rc.01",
            "pkg@v1.2.3+",
            "pkg@v1.2.1234567890123456789",
        ] {
            assert_eq!(version(tag, "pkg@"), None, "{tag}");
        }
    }
}
