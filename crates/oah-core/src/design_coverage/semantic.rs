mod materials;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Serialize, Serializer, ser::SerializeMap};
use serde_json::{Map, Value, json, value::RawValue};

use super::catalog::{condition, reach_into, require_stage, tech_labels};
use super::{CATALOG, CoverageError, CoverageRecord, PART, STAGES, array, string};
use crate::design_sources::evidence_snapshot;
use crate::intent::normalize_newlines;
use crate::review::ReviewedSkillV1;
use crate::review::Store;
use crate::review::json::{canonical, sha256_hex};
use crate::review::license::EligibilityStatus;
use crate::review::record::ReviewStatus;

pub use materials::materials_projection;
pub(crate) use materials::validated_materials;

#[derive(Debug, Default)]
pub struct Evidence {
    pub reviews: BTreeMap<String, ReviewedSkillV1>,
    pub sources: BTreeMap<String, Map<String, Value>>,
}

impl Evidence {
    pub fn read(
        cwd: &Path,
        state: &Path,
        record: &CoverageRecord,
        edit: Option<&super::CoverageEditV1>,
    ) -> Self {
        let mut reviews = BTreeSet::new();
        let mut sources = BTreeSet::new();
        for stage in array(&record.0["stages"]) {
            reviews.extend(
                array(&stage["skills"])
                    .iter()
                    .filter_map(|link| link["review"].as_str()),
            );
            for gap in array(&stage["gaps"]) {
                sources.extend(array(&gap["source_refs"]).iter().filter_map(Value::as_str));
            }
        }
        if let Some(edit) = edit {
            edit.evidence_refs(&mut reviews, &mut sources);
        }
        let skills = state.join("skills");
        let store = Store::new(&skills);
        reviews.extend(sources.iter().copied());
        Self {
            reviews: reviews
                .into_iter()
                .filter_map(|id| {
                    let review = store.clone_review(id).ok()??;
                    (review.status == ReviewStatus::Reviewed).then(|| (id.to_owned(), review))
                })
                .collect(),
            sources: sources
                .into_iter()
                .filter_map(|id| {
                    evidence_snapshot(cwd, state, id)
                        .or_else(|| evidence_snapshot(cwd, &skills, id))
                        .map(|snapshot| (id.to_owned(), snapshot))
                })
                .collect(),
        }
    }
}

fn semantic_digest(value: &Value) -> String {
    format!("sha256:{}", sha256_hex(canonical(value).as_bytes()))
}

fn region_body<'a>(text: &'a str, region: &str) -> Option<&'a str> {
    let heading = format!("### [decision:{region}]");
    let mut offset = 0;
    let mut begin = None;
    let mut end = None;
    for line in text.split_inclusive('\n') {
        let content = line.strip_suffix('\n').unwrap_or(line);
        if content == heading {
            if begin.is_some() {
                return None;
            }
            begin = Some(offset + line.len());
        } else if begin.is_some() && end.is_none() && content.starts_with("### [decision:") {
            end = Some(offset);
        }
        offset += line.len();
    }
    Some(&text[begin?..end.unwrap_or(text.len())])
}

pub fn resolve_ref(texts: &BTreeMap<String, String>, reference: &Value) -> Option<String> {
    let part = reference["part"].as_str()?;
    if matches!(part, PART | "materials") {
        return None;
    }
    let text = normalize_newlines(texts.get(part)?);
    let body = match reference["region"].as_str()? {
        "whole" => &text,
        region => region_body(&text, region)?,
    };
    Some(format!("sha256:{}", sha256_hex(body.as_bytes())))
}

pub(super) fn effective(need: &Value, links: &[Value], gaps: &[Value]) -> &'static str {
    match string(&need["resolution"]) {
        "skill"
            if links
                .iter()
                .any(|link| link["need_id"] == need["id"] && link["status"] == "linked") =>
        {
            "skill"
        }
        "gap" if gaps.iter().any(|gap| gap["need_id"] == need["id"]) => "gap",
        _ => "unresolved",
    }
}

pub(super) fn review_pin(review: &ReviewedSkillV1) -> Value {
    let source = &review.source;
    json!({"locator": source.locator, "commit": source.commit, "path": source.path,
           "sha256": source.skill_sha256, "lf_sha256": source.skill_lf_sha256})
}

pub(super) fn review_license(review: &ReviewedSkillV1) -> Value {
    let license = &review.license;
    json!({"expression": license.expression, "eligibility": license.eligibility})
}

fn review_problem(link: &Value, review: Option<&ReviewedSkillV1>) -> Option<&'static str> {
    let Some(review) = review else {
        return Some("review-missing: the reviewed record is not in this state folder");
    };
    if !link["pin"].is_null() && link["pin"] != review_pin(review) {
        return Some("tampered: the link's pin differs from its review");
    }
    if review.license.eligibility != EligibilityStatus::Eligible
        || link["license"] != review_license(review)
    {
        return Some("license: the link's license differs from its review or is not eligible");
    }
    None
}

pub(super) fn link_views(record: &Value, row: &Value, evidence: &Evidence) -> Vec<Value> {
    array(&row["skills"])
        .iter()
        .map(|link| {
            let (holds, why) = condition(record, string(&link["condition"]));
            let changed = match holds {
                Some(false) => Some(("omitted", format!("condition-false: {why}"))),
                None if link["required"] == true || link["required"].as_f64() == Some(1.0) => {
                    Some(("unavailable", format!("condition-unknown: {why}")))
                }
                _ if link["status"] == "linked" => {
                    let review = link["review"]
                        .as_str()
                        .and_then(|id| evidence.reviews.get(id));
                    review_problem(link, review).map(|why| ("unavailable", why.to_owned()))
                }
                _ => None,
            };
            let mut view = link.clone();
            if let Some((status, reason)) = changed {
                view["status"] = json!(status);
                view["reason"] = json!(reason);
            }
            view
        })
        .collect()
}

#[derive(Debug, Serialize)]
pub struct NeedView {
    pub need: Value,
    pub applies: Option<bool>,
    pub why: String,
    pub effective: &'static str,
    pub links: Vec<Value>,
    pub gap: Option<Value>,
}

pub fn needs(record: &CoverageRecord, evidence: &Evidence) -> Vec<NeedView> {
    let mut result = Vec::new();
    for row in array(&record.0["stages"]) {
        let links = link_views(&record.0, row, evidence);
        let gaps = array(&row["gaps"]);
        for need in array(&row["needs"]) {
            let (applies, why) = condition(&record.0, string(&need["condition"]));
            result.push(NeedView {
                need: need.clone(),
                applies,
                why,
                effective: effective(need, &links, gaps),
                links: links
                    .iter()
                    .filter(|link| link["need_id"] == need["id"])
                    .cloned()
                    .collect(),
                gap: gaps
                    .iter()
                    .find(|gap| gap["need_id"] == need["id"])
                    .cloned(),
            });
        }
    }
    result
}

#[derive(Debug, Serialize)]
pub struct LinkedSkill {
    #[serde(flatten)]
    pub link: Value,
    pub stage: &'static str,
}

pub fn links(record: &CoverageRecord, evidence: &Evidence) -> Vec<LinkedSkill> {
    STAGES
        .iter()
        .zip(array(&record.0["stages"]))
        .flat_map(|(stage, row)| {
            link_views(&record.0, row, evidence)
                .into_iter()
                .map(|link| LinkedSkill {
                    link,
                    stage: stage.id,
                })
        })
        .collect()
}

type StageInput = (Option<String>, Vec<String>);

#[derive(Debug)]
pub struct StageDigests(Vec<(&'static str, StageInput)>);

impl StageDigests {
    pub fn get(&self, id: &str) -> Option<&StageInput> {
        self.0
            .iter()
            .find_map(|(name, input)| (*name == id).then_some(input))
    }
}

impl Serialize for StageDigests {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (id, input) in &self.0 {
            map.serialize_entry(id, input)?;
        }
        map.end()
    }
}

pub fn basis(
    id: &str,
    fresh: &StageDigests,
) -> Result<Option<BTreeMap<&'static str, String>>, CoverageError> {
    let id = require_stage(id)?.id;
    Ok(reach_into(id)
        .into_iter()
        .map(|name| Some((name, fresh.get(name)?.0.clone()?)))
        .collect())
}

fn stage_input(
    record: &Value,
    row: &Value,
    texts: &BTreeMap<String, String>,
    projection: Option<&RawValue>,
    evidence: &Evidence,
) -> StageInput {
    let id = string(&row["id"]);
    let mut problems = Vec::new();
    let mut unknown = false;
    let checks: Vec<_> = array(&row["checks"]).iter().map(|check| {
        let check_id = string(&check["id"]);
        let answers: Vec<_> = array(&check["answer_refs"]).iter().filter_map(|reference| {
            let fresh = resolve_ref(texts, reference);
            let Some(fresh) = fresh else {
                let part = string(&reference["part"]);
                let region = string(&reference["region"]);
                problems.push(format!("answer-missing: {id}.{check_id} ({part}:{region})"));
                unknown = true;
                return None;
            };
            if reference["sha256"] != fresh {
                problems.push(format!("answer-changed: {id}.{check_id}"));
            }
            Some(json!({"part": reference["part"], "region": reference["region"], "sha256": fresh}))
        }).collect();
        json!({"id": check_id, "status": check["status"], "impact": check["impact"], "reason": check["reason"],
               "resolve_by": check["resolve_by"], "decision": check["decision"], "answers": answers})
    }).collect();
    let tech: Map<_, _> = tech_labels(id)
        .iter()
        .filter_map(|&label| {
            let entry = record["tech"].get(label)?;
            Some((
                label.into(),
                json!({"value": entry["value"], "decision": entry["decision"]}),
            ))
        })
        .collect();
    let views = link_views(record, row, evidence);
    let gaps = array(&row["gaps"]);
    let needs: Vec<_> = array(&row["needs"])
        .iter()
        .map(|need| {
            json!({"need": need, "applies": condition(record, string(&need["condition"])).0,
               "effective": effective(need, &views, gaps)})
        })
        .collect();
    let gaps: Vec<_> = gaps
        .iter()
        .map(|gap| {
            let check = string(&gap["check"]);
            let sources: Vec<_> = array(&gap["source_refs"])
                .iter()
                .filter_map(|reference| {
                    let reference = string(reference);
                    let found = evidence
                        .sources
                        .get(reference)
                        .filter(|source| !source.is_empty())
                        .map(|source| Value::Object(source.clone()))
                        .or_else(|| {
                            evidence
                                .reviews
                                .get(reference)
                                .map(ReviewedSkillV1::to_json)
                        });
                    if found.is_none() {
                        problems.push(format!("gap-source-missing: {check}"));
                        unknown = true;
                    }
                    found.as_ref().map(semantic_digest)
                })
                .collect();
            let decision = resolve_ref(texts, &gap["decision_ref"]);
            if decision.is_none() {
                problems.push(format!("gap-decision-missing: {check}"));
                unknown = true;
            }
            json!({"gap": gap, "sources": sources, "decision": decision})
        })
        .collect();
    let links: Vec<_> = views
        .iter()
        .map(|link| {
            [
                "skill",
                "need_id",
                "required",
                "review",
                "installed",
                "pin",
                "license",
                "invocation",
                "status",
                "condition",
                "mode",
            ]
            .into_iter()
            .map(|key| (key.into(), link[key].clone()))
            .collect::<Map<_, _>>()
        })
        .collect();
    let semantic = json!({"catalog": CATALOG, "stage": id, "applicability": row["applicability"],
        "reason": row["reason"], "deferral": row["deferral"], "checks": checks, "tech": tech,
        "needs": needs, "gaps": gaps, "links": links});
    if id == "materials" && projection.is_none() {
        problems.push("unknown-materials".into());
        unknown = true;
    }
    let digest = (!unknown).then(|| {
        if id != "materials" {
            return semantic_digest(&semantic);
        }
        let mut fields: BTreeMap<_, _> = semantic
            .as_object()
            .expect("semantic object")
            .iter()
            .map(|(key, value)| (key.as_str(), canonical(value)))
            .collect();
        let mut materials = String::new();
        materials::canonical_raw(projection.expect("known materials"), &mut materials, 32)
            .expect("validated materials projection");
        fields.insert("materials", materials);
        let mut raw = String::from("{");
        for (index, (key, value)) in fields.into_iter().enumerate() {
            if index > 0 {
                raw.push(',');
            }
            raw.push_str(&format!("\"{key}\":{value}"));
        }
        raw.push('}');
        format!("sha256:{}", sha256_hex(raw.as_bytes()))
    });
    (digest, problems)
}

pub fn digests(
    record: &CoverageRecord,
    texts: &BTreeMap<String, String>,
    evidence: &Evidence,
) -> StageDigests {
    let projection = materials_projection(texts);
    StageDigests(
        STAGES
            .iter()
            .zip(array(&record.0["stages"]))
            .map(|(stage, row)| {
                (
                    stage.id,
                    stage_input(&record.0, row, texts, projection.as_deref(), evidence),
                )
            })
            .collect(),
    )
}
