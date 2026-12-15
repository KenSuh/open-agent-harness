use std::collections::{BTreeMap, HashSet};

use serde::{Serialize, Serializer, ser::SerializeMap};
use serde_json::{Value, json, value::RawValue};

use super::catalog::{
    SEEDS, WantedQuery, check_required, condition, prerequisites, reach_into, require_stage, wanted,
};
use super::semantic::{Evidence, StageDigests, basis, digests, effective, link_views};
use super::{CATALOG, CoverageError, CoverageRecord, STAGES, Stage, array, open_items, string};

pub fn required_checks(
    record: &CoverageRecord,
    id: &str,
) -> Result<Vec<&'static str>, CoverageError> {
    let stage = require_stage(id)?;
    Ok(stage
        .checks
        .iter()
        .copied()
        .filter(|check| check_required(&record.0, check))
        .collect())
}

#[derive(Debug, Serialize)]
pub struct SeedView {
    pub seed: &'static str,
    pub skill: &'static str,
    pub mode: &'static str,
    pub condition: &'static str,
    pub status: &'static str,
    pub reason: String,
    pub required: bool,
    pub research_pin: String,
}

fn seed_views(
    record: &Value,
    row: &Value,
    id: &str,
    links: &[Value],
) -> impl Iterator<Item = SkillView> {
    SEEDS.iter().filter(move |seed| {
        seed.stages.contains(&id)
            && !links.iter().any(|link| link["seed"] == seed.id || link["skill"] == seed.skill)
    }).map(move |seed| {
        let (holds, why) = if row["applicability"] == "not-applicable" {
            (Some(false), format!("{id} is not applicable"))
        } else {
            condition(record, seed.condition)
        };
        let (status, reason) = match holds {
            Some(false) => ("omitted", format!("condition-false: {why}")),
            None => ("omitted", format!("condition-unknown: {why}")),
            Some(true) => ("unavailable", "no reviewed or installed copy is linked yet; `oah skills find` and `oah skills review` can supply one".into()),
        };
        let (repo, commit) = seed.repository;
        SkillView::Seed(SeedView {
            seed: seed.id,
            skill: seed.skill,
            mode: seed.mode,
            condition: seed.condition,
            status,
            reason,
            required: false,
            research_pin: format!("{repo}@{commit}:{}", seed.path),
        })
    })
}

pub(super) fn requirements(
    record: &Value,
    row: &Value,
    id: &str,
    links: &[Value],
    open: &[&str],
) -> Vec<String> {
    if row["applicability"] == "undecided" {
        return vec![format!("{id}: applicability undecided")];
    }
    let mut result: Vec<_> = array(&row["checks"])
        .iter()
        .filter_map(|check| {
            let name = string(&check["id"]);
            let status = string(&check["status"]);
            open.contains(&name).then(|| {
                let impact = if status == "open" {
                    ""
                } else {
                    " with outcome impact"
                };
                format!("{id}.{name}: {status}{impact}")
            })
        })
        .collect();
    for need in array(&row["needs"]) {
        if need["required"] != true {
            continue;
        }
        let (holds, why) = condition(record, string(&need["condition"]));
        let short = &string(&need["id"])[7..19];
        match holds {
            None => result.push(format!(
                "{id}: need {short} has an unknown condition ({why})"
            )),
            Some(true) if effective(need, links, array(&row["gaps"])) == "unresolved" => {
                result.push(format!("{id}: need {short} is unresolved"));
            }
            _ => {}
        }
    }
    result
}

#[derive(Debug, Serialize)]
pub struct Confirmation {
    pub at: String,
    pub basis: Value,
    pub revision: Box<RawValue>,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum SkillView {
    Link(Value),
    Seed(SeedView),
}

#[derive(Debug, Serialize)]
pub struct ReportedNeed {
    #[serde(flatten)]
    pub need: Value,
    pub applies: Option<bool>,
    pub effective: &'static str,
}

#[derive(Debug, Serialize)]
pub struct StageView {
    pub id: &'static str,
    pub name: &'static str,
    pub status: &'static str,
    pub recheck: bool,
    pub recheck_reasons: Vec<String>,
    pub applicability: String,
    pub reason: Value,
    pub deferral: Value,
    pub open: Vec<&'static str>,
    pub blocking: Vec<String>,
    pub skills: Vec<SkillView>,
    pub gaps: Vec<Value>,
    pub needs: Vec<ReportedNeed>,
    pub digest: Option<String>,
    pub problems: Vec<String>,
    pub confirmation: Option<Confirmation>,
}

fn stage_view(
    record: &Value,
    row: &Value,
    stage: &'static Stage,
    fresh: &StageDigests,
    evidence: &Evidence,
) -> StageView {
    let id = stage.id;
    let applicability = string(&row["applicability"]);
    let confirmation = &row["confirmation"];
    let (digest, problems) = fresh.get(id).expect("digest computed for each stage");
    let mut reasons = Vec::new();
    let recheck = applicability != "not-applicable"
        && !confirmation.is_null()
        && basis(id, fresh)
            .expect("known stage")
            .is_none_or(|current| json!(current) != confirmation["basis"]);
    if recheck {
        let upstream = reach_into(id).into_iter().filter(|name| *name != id);
        for upstream in std::iter::once(id).chain(upstream) {
            let (digest, problems) = fresh.get(upstream).expect("digest computed for each stage");
            if let Some(digest) = digest {
                if confirmation["basis"][upstream] != *digest {
                    reasons.push(format!("input-changed: {upstream}"));
                }
            } else {
                reasons.extend(
                    problems
                        .iter()
                        .filter(|problem| *problem == "unknown-materials")
                        .cloned(),
                );
                reasons.push(format!("unknown-input: {upstream}"));
            }
        }
        reasons.extend(
            problems
                .iter()
                .filter(|problem| problem.starts_with("answer-changed"))
                .cloned(),
        );
        let mut seen = HashSet::new();
        reasons.retain(|reason| seen.insert(reason.clone()));
    }
    let links = link_views(record, row, evidence);
    let open = open_items(record, row);
    let requirements = requirements(record, row, id, &links, &open);
    let deferral = &row["deferral"];
    let status = if applicability == "not-applicable" {
        "not-applicable"
    } else if !deferral.is_null() {
        "deferred"
    } else if confirmation.is_null()
        && array(&row["checks"])
            .iter()
            .all(|check| check["status"] == "open")
    {
        "unreviewed"
    } else if !confirmation.is_null() && !recheck && requirements.is_empty() {
        "confirmed"
    } else {
        "in-progress"
    };
    let mut blocking = Vec::new();
    if status == "deferred" {
        blocking.push(format!(
            "{id}: deferred ({}): {}",
            string(&deferral["resolve_by"]),
            string(&deferral["reason"])
        ));
    } else if !matches!(status, "confirmed" | "not-applicable") {
        blocking.push(format!("{id}: not confirmed"));
    }
    if recheck {
        let why = if reasons.is_empty() {
            "inputs changed".into()
        } else {
            reasons.join(", ")
        };
        blocking.push(format!("{id}: re-check needed ({why})"));
    }
    if status != "not-applicable" {
        for item in requirements {
            if !blocking.contains(&item) {
                blocking.push(item);
            }
        }
    }
    let skills = links
        .iter()
        .cloned()
        .map(SkillView::Link)
        .chain(seed_views(record, row, id, &links))
        .collect();
    let gaps = array(&row["gaps"]).to_vec();
    let needs = array(&row["needs"])
        .iter()
        .map(|need| ReportedNeed {
            need: need.clone(),
            applies: condition(record, string(&need["condition"])).0,
            effective: effective(need, &links, &gaps),
        })
        .collect();
    StageView {
        id,
        name: if record["lang"] == "ko" {
            stage.ko
        } else {
            stage.en
        },
        status,
        recheck,
        recheck_reasons: reasons,
        applicability: applicability.into(),
        reason: row["reason"].clone(),
        deferral: deferral.clone(),
        open: stage
            .checks
            .iter()
            .copied()
            .filter(|check| open.contains(check))
            .collect(),
        blocking,
        skills,
        gaps,
        needs,
        digest: digest.clone(),
        problems: problems.clone(),
        confirmation: (!confirmation.is_null()).then(|| {
            let revision = &confirmation["revision"];
            let raw = revision
                .as_str()
                .map_or_else(|| revision.to_string(), str::to_owned);
            Confirmation {
                revision: RawValue::from_string(raw).expect("validated confirmation revision"),
                basis: confirmation["basis"].clone(),
                at: string(&confirmation["at"]).into(),
            }
        }),
    }
}

#[derive(Debug, Serialize)]
pub struct CoverageReport {
    pub catalog: &'static str,
    pub complete: bool,
    pub stages: Vec<StageView>,
    pub blocking: Vec<String>,
    pub frontier: Vec<&'static str>,
    #[serde(serialize_with = "serialize_digest_summary")]
    pub digests: BTreeMap<&'static str, Option<String>>,
    pub wanted: Vec<WantedQuery>,
}

fn serialize_digest_summary<S: Serializer>(
    digests: &BTreeMap<&str, Option<String>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut map = serializer.serialize_map(Some(digests.len()))?;
    for stage in STAGES {
        if let Some(digest) = digests.get(stage.id) {
            map.serialize_entry(stage.id, digest)?;
        }
    }
    map.end()
}

pub fn evaluate(
    record: &CoverageRecord,
    texts: &BTreeMap<String, String>,
    evidence: &Evidence,
) -> CoverageReport {
    let fresh = digests(record, texts, evidence);
    let rows = array(&record.0["stages"]);
    let stages: Vec<_> = STAGES
        .iter()
        .zip(rows)
        .map(|(stage, row)| stage_view(&record.0, row, stage, &fresh, evidence))
        .collect();
    let resolved: HashSet<_> = stages
        .iter()
        .filter(|view| {
            matches!(view.status, "confirmed" | "not-applicable" | "deferred") && !view.recheck
        })
        .map(|view| view.id)
        .collect();
    let frontier = STAGES
        .iter()
        .filter(|stage| {
            !resolved.contains(stage.id)
                && prerequisites(stage.id)
                    .iter()
                    .all(|before| resolved.contains(before))
        })
        .map(|stage| stage.id)
        .collect();
    let complete = stages.iter().zip(rows).all(|(view, row)| {
        matches!(view.status, "confirmed" | "not-applicable")
            && !view.recheck
            && !array(&row["checks"]).iter().any(|check| {
                check["impact"] == "outcome" && view.open.contains(&string(&check["id"]))
            })
    });
    CoverageReport {
        catalog: CATALOG,
        complete,
        blocking: stages
            .iter()
            .flat_map(|view| view.blocking.iter().cloned())
            .collect(),
        frontier,
        digests: stages
            .iter()
            .map(|view| (view.id, view.digest.clone()))
            .collect(),
        wanted: STAGES
            .iter()
            .zip(rows)
            .flat_map(|(stage, row)| wanted(&record.0, row, stage))
            .collect(),
        stages,
    }
}

#[derive(Debug)]
pub struct StageAdvice {
    pub status: String,
    pub applied: bool,
    pub choice: Option<String>,
    pub reason: Option<String>,
}

pub type StageAdvisor<'a> = dyn FnMut(&BTreeMap<String, &'static str>) -> StageAdvice + 'a;

#[derive(Debug, Serialize)]
pub struct StageChoice {
    pub version: u8,
    pub frontier: Vec<&'static str>,
    pub stage: Option<&'static str>,
    pub fallback: Option<&'static str>,
    pub jev: String,
    pub applied: bool,
    pub reason: Option<String>,
    pub complete: bool,
}

pub fn choose_stage(report: &CoverageReport, advise: Option<&mut StageAdvisor<'_>>) -> StageChoice {
    let advise = advise.map(|advise| {
        |options: &BTreeMap<String, &'static str>| {
            Ok::<_, std::convert::Infallible>(advise(options))
        }
    });
    try_choose_stage(report, advise).unwrap()
}

pub fn try_choose_stage<E>(
    report: &CoverageReport,
    advise: Option<impl FnOnce(&BTreeMap<String, &'static str>) -> Result<StageAdvice, E>>,
) -> Result<StageChoice, E> {
    let frontier = &report.frontier;
    let mut choice = StageChoice {
        version: 1,
        frontier: frontier.clone(),
        stage: frontier.first().copied(),
        fallback: frontier.first().copied(),
        jev: String::new(),
        applied: false,
        reason: None,
        complete: report.complete,
    };
    choice.jev = match (frontier.len(), advise) {
        (0, _) => {
            choice.reason = Some(
                if report.complete {
                    "complete"
                } else {
                    "blocked"
                }
                .into(),
            );
            "unused(no-candidate)".into()
        }
        (1, _) => "unused(single-option)".into(),
        (_, None) => "unused(judgement-off)".into(),
        (_, Some(advise)) => {
            let options = frontier
                .iter()
                .enumerate()
                .map(|(index, &stage)| (format!("o{index}"), stage))
                .collect();
            let advice = advise(&options)?;
            let picked = advice
                .choice
                .filter(|_| advice.applied)
                .and_then(|key| options.get(&key));
            if let Some(&stage) = picked {
                choice.stage = Some(stage);
                choice.applied = true;
            } else {
                choice.reason = Some(
                    advice
                        .reason
                        .filter(|reason| !reason.is_empty())
                        .unwrap_or_else(|| "not-applied".into()),
                );
            }
            advice.status
        }
    };
    Ok(choice)
}
