mod body;
mod task;

use std::cell::OnceCell;
use std::collections::HashSet;
use std::path::Path;

use serde_json::Value;

use super::inventory::{InstalledSet, SkillRoot, casefold, installed};
use super::task_needs::{TaskBasis, TaskSkillNeedV1, answerable};
use super::task_selection::{SelectionError, selection_for};
use crate::capabilities::{Engine, assess::Stage};
use crate::design_coverage::{self as coverage, Evidence, review_pin};
use crate::review::{ReviewedSkillV1, Store, record::ReviewStatus};

pub(super) use task::admit_with_budget;
pub use task::{AdmittedDispatch, DispatchRequest, admit_dispatch};

const MISSING: &str = "OAH_SKILL_MANDATORY_MISSING";
const NOT_DELIVERABLE: &str = "OAH_SKILL_NOT_DELIVERABLE";
const REFERENCE: &str = "OAH_SKILL_REFERENCE_UNAVAILABLE";
const BUDGET: &str = "OAH_SKILLS_BUDGET_EXCEEDED";
const ITEM_LIMIT: usize = 128;
pub(super) const SKILL_BUDGET: usize = 196_608;

pub struct AdmittedSkill {
    pub skill: String,
    pub need_id: String,
    pub stage: Option<String>,
    pub check: Option<String>,
    pub required: bool,
    pub review: ReviewedSkillV1,
    pub pin: Value,
    pub seed: Value,
    pub origin: String,
    pub body: InlineText,
    pub auxiliary: Vec<Auxiliary>,
    pub(super) lf_sha256: String,
    pub(super) note: Option<String>,
    pub(super) installed_body: Option<std::path::PathBuf>,
}

pub struct InlineText {
    pub bytes: usize,
    pub sha256: String,
    pub text: String,
}

pub struct Auxiliary {
    pub path: String,
    pub required: bool,
    pub body: InlineText,
}

#[derive(serde::Serialize)]
pub struct SkippedSkill {
    pub need_id: String,
    pub skill: Option<String>,
    pub reason: String,
}

#[derive(Default)]
struct Items {
    delivered: Vec<AdmittedSkill>,
    skipped: Vec<SkippedSkill>,
}

impl Items {
    fn skip(&mut self, need: &Value, skill: Option<&str>, reason: impl Into<String>) {
        self.skipped.push(SkippedSkill {
            need_id: field(need, "id").into(),
            skill: skill.map(str::to_owned),
            reason: reason.into(),
        });
    }
}

struct Admission<'a> {
    engine: Engine,
    scope: &'a [&'a str],
    exclude: &'a [&'a str],
    roots: &'a [SkillRoot],
    installed: OnceCell<InstalledSet>,
    store: Store,
}

fn field<'a>(value: &'a Value, name: &str) -> &'a str {
    value[name].as_str().unwrap_or_default()
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn required(need: &Value) -> bool {
    need["required"] == true
}

pub(super) fn refusal(code: &str, reason: &str, detail: impl std::fmt::Display) -> SelectionError {
    let suffix = if reason.is_empty() {
        String::new()
    } else {
        format!("({reason})")
    };
    SelectionError::refused(format!("{code}{suffix}: {detail}"))
}

pub(super) fn check_item_limit(items: &[AdmittedSkill]) -> Result<(), SelectionError> {
    let payloads: usize = items.iter().map(|item| 1 + item.auxiliary.len()).sum();
    if payloads > ITEM_LIMIT {
        return Err(refusal(
            BUDGET,
            "items",
            format!(
                "{payloads} skill bodies and auxiliary payloads exceed {ITEM_LIMIT}; split the task"
            ),
        ));
    }
    Ok(())
}

pub(super) fn over_budget<'a>(
    total: usize,
    sizes: impl IntoIterator<Item = (&'a AdmittedSkill, usize)>,
) -> SelectionError {
    use std::fmt::Write as _;

    let mut detail = format!(
        "the skill texts take {total} bytes, over the {SKILL_BUDGET}-byte skill budget; nothing was launched"
    );
    for (item, bytes) in sizes {
        let kind = if item.required {
            "required"
        } else {
            "optional, can be unlinked"
        };
        let _ = write!(detail, "\n  {}: {bytes} bytes ({kind})", item.skill);
    }
    detail.push_str("\n  split the task so each part needs fewer skills, or unlink optional skills in the coverage");
    refusal(BUDGET, "skills", detail)
}

impl Admission<'_> {
    fn installed(&self) -> &InstalledSet {
        self.installed.get_or_init(|| installed(self.roots))
    }

    fn restriction(&self, skill: &str, need: &Value) -> Option<&'static str> {
        if self.exclude.iter().any(|entry| {
            let excluded = casefold(entry);
            excluded == casefold(skill)
                || body::installed(self.installed(), skill)
                    .is_some_and(|item| excluded == casefold(&item.id))
        }) {
            return Some("excluded");
        }
        let hosts = array(&need["host"]);
        if !hosts.is_empty() && !hosts.iter().any(|host| host == self.engine.as_str()) {
            return Some("host");
        }
        let allowed = array(&need["scope"]);
        if !allowed.is_empty()
            && (self.scope.is_empty()
                || self.scope.iter().any(|path| {
                    !allowed.iter().filter_map(Value::as_str).any(|entry| {
                        entry == "repo"
                            || *path == entry
                            || path
                                .strip_prefix(entry.trim_end_matches('/'))
                                .is_some_and(|tail| tail.starts_with('/'))
                    })
                }))
        {
            return Some("scope");
        }
        None
    }

    fn try_link(
        &self,
        items: &mut Items,
        need: &Value,
        delivery: body::Delivery<'_>,
    ) -> Result<bool, SelectionError> {
        if let Some(reason) = self.restriction(delivery.skill, need) {
            if required(need) {
                let prefix = delivery
                    .stage
                    .map(|_| format!("{}: ", delivery.where_()))
                    .unwrap_or_default();
                return Err(refusal(
                    NOT_DELIVERABLE,
                    reason,
                    format!(
                        "{prefix}the mandatory skill {} does not meet the current local {reason} policy",
                        delivery.skill
                    ),
                ));
            }
            items.skip(need, Some(delivery.skill), reason);
            return Ok(false);
        }
        match self.deliver(&delivery) {
            Ok(item) => {
                items.delivered.push(item);
                Ok(true)
            }
            Err(problem) if required(need) => Err(refusal(
                problem.code,
                problem.reason,
                format!(
                    "{} for {}: {}; nothing was launched",
                    delivery.skill,
                    delivery.where_(),
                    problem.detail
                ),
            )),
            Err(problem) => {
                items.skip(
                    need,
                    Some(delivery.skill),
                    format!("{}: {}", problem.reason, problem.detail),
                );
                Ok(false)
            }
        }
    }

    fn selected(
        &self,
        basis: &TaskBasis<'_>,
        needs: &[TaskSkillNeedV1],
        state: &Path,
    ) -> Result<Items, SelectionError> {
        let mut items = Items::default();
        let mut seen = HashSet::new();
        for need in needs {
            let value = need.as_value();
            let selection = if basis.bound {
                None
            } else {
                selection_for(state, need, basis.lease.0)?
            };
            let Some(selection) = selection else {
                if required(value) {
                    let (missing, action) = if basis.bound {
                        ("accepted coverage link", "Link a reviewed skill in the design's coverage, save and accept the design".to_owned())
                    } else {
                        (
                            "task selection under this lease",
                            format!(
                                "Find and review one (oah skills find --task {} --out FILE), choose it with oah skills select --needs FILE --review ID",
                                basis.task
                            ),
                        )
                    };
                    return Err(refusal(
                        MISSING,
                        "",
                        format!(
                            "task need {} is required and has no {missing}; nothing was launched. {action}, then call again",
                            short_need(value)
                        ),
                    ));
                }
                if answerable(need) {
                    items.skip(value, None, "no-current-selection");
                }
                continue;
            };
            for id in selection.review_ids() {
                if seen.contains(id) {
                    continue;
                }
                let review = self.review(id);
                let skill = review
                    .as_ref()
                    .and_then(|review| review.frontmatter.name.as_deref())
                    .unwrap_or(id);
                let link = body::Delivery {
                    need: value,
                    stage: None,
                    skill,
                    pin: review.as_ref().map_or(Value::Null, review_pin),
                    seed: Value::Null,
                    review: review.as_ref(),
                };
                if self.try_link(&mut items, value, link)? {
                    seen.insert(id.clone());
                }
            }
        }
        Ok(items)
    }

    fn review(&self, id: &str) -> Option<ReviewedSkillV1> {
        self.store
            .review(id)
            .ok()?
            .filter(|review| review.status == ReviewStatus::Reviewed)
    }

    fn coverage(
        &self,
        record: &coverage::CoverageRecord,
        needs: &[TaskSkillNeedV1],
        stage: Stage,
    ) -> Result<Items, SelectionError> {
        let mut evidence = Evidence::default();
        for row in array(&record.as_value()["stages"]) {
            for link in array(&row["skills"]) {
                if let Some(id) = link["review"].as_str()
                    && !evidence.reviews.contains_key(id)
                    && let Some(review) = self.review(id)
                {
                    evidence.reviews.insert(id.into(), review);
                }
            }
        }
        let links = coverage::links(record, &evidence);
        let mut items = Items::default();
        for row in array(&record.as_value()["stages"]) {
            for need in array(&row["needs"]) {
                if need["resolution"] == "gap"
                    || !array(&need["dispatch_stages"])
                        .iter()
                        .any(|value| value == stage.as_str())
                {
                    continue;
                }
                let stage_id = field(row, "id");
                let where_ = || coverage_location(stage_id, need["check"].as_str());
                if need["invocation"] == "user-only" {
                    if required(need) {
                        return Err(refusal(
                            NOT_DELIVERABLE,
                            "user-only",
                            format!(
                                "{} requires a skill that is for explicit use only, which oah never delivers to a {} dispatch; nothing was launched. Drop that dispatch stage from the need, or link a skill the model may use",
                                where_(),
                                stage.as_str()
                            ),
                        ));
                    }
                    items.skip(need, None, "user-only");
                    continue;
                }
                if record.condition_holds(field(need, "condition")) == Some(false) {
                    items.skip(need, None, "condition-false");
                    continue;
                }
                let mut linked = links
                    .iter()
                    .map(|link| &link.link)
                    .filter(|link| link["need_id"] == need["id"])
                    .peekable();
                let first = linked.peek().copied();
                let mut live = linked.filter(|link| link["status"] == "linked").peekable();
                if live.peek().is_none() {
                    let why = first.map_or("no linked skill", |link| field(link, "reason"));
                    if required(need) {
                        return Err(refusal(
                            MISSING,
                            "",
                            format!(
                                "{} needs a skill ({why}); nothing was launched. Link a reviewed skill in the accepted coverage, or record a gap, then accept the design again",
                                where_()
                            ),
                        ));
                    }
                    items.skip(need, first.and_then(|link| link["skill"].as_str()), why);
                }
                for link in live {
                    self.try_link(
                        &mut items,
                        need,
                        body::Delivery {
                            need,
                            stage: Some(stage_id),
                            skill: field(link, "skill"),
                            pin: link["pin"].clone(),
                            seed: link["seed"].clone(),
                            review: evidence.reviews.get(field(link, "review")),
                        },
                    )?;
                }
            }
        }
        for wanted in needs.iter().map(TaskSkillNeedV1::as_value) {
            let bound = &wanted["design"];
            if required(wanted)
                && !bound.is_null()
                && !items.delivered.iter().any(|item| {
                    item.stage.as_deref() == bound["stage"].as_str()
                        && (bound["check"].is_null()
                            || item.check.as_deref() == bound["check"].as_str())
                })
            {
                return Err(refusal(
                    MISSING,
                    "",
                    format!(
                        "the task needs a skill for {} that the accepted coverage does not link; nothing was launched. A reviewed skill is only a proposal until it is linked: link it in the design's coverage, save and accept the design, then call again",
                        coverage_location(field(bound, "stage"), bound["check"].as_str())
                    ),
                ));
            }
        }
        Ok(items)
    }
}

fn coverage_location(stage: &str, check: Option<&str>) -> String {
    format!(
        "{stage}.{}",
        check.filter(|text| !text.is_empty()).unwrap_or("*")
    )
}

fn short_need(need: &Value) -> &str {
    &field(need, "id")[7..19]
}
