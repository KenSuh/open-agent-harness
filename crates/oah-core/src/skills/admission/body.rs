use std::fs;

use serde_json::Value;

use super::{
    Admission, AdmittedSkill, Auxiliary, BUDGET, ITEM_LIMIT, InlineText, MISSING, NOT_DELIVERABLE,
    REFERENCE, SKILL_BUDGET, SelectionError, array, coverage_location, field, refusal, required,
    short_need,
};
use crate::capabilities::Engine;
use crate::intent::{normalize_newlines, python_space};
use crate::review::{ReviewedSkillV1, json::sha256_hex, license::EligibilityStatus, record::Host};
use crate::skills::inventory::{InstalledSet, InstalledSkill, casefold};

pub(super) struct Delivery<'a> {
    pub(super) need: &'a Value,
    pub(super) stage: Option<&'a str>,
    pub(super) skill: &'a str,
    pub(super) pin: Value,
    pub(super) seed: Value,
    pub(super) review: Option<&'a ReviewedSkillV1>,
}

impl Delivery<'_> {
    pub(super) fn where_(&self) -> String {
        match self.stage {
            Some(stage) => coverage_location(stage, self.need["check"].as_str()),
            None => format!("task need {}", short_need(self.need)),
        }
    }
}

pub(super) struct Problem {
    pub(super) code: &'static str,
    pub(super) reason: &'static str,
    pub(super) detail: String,
}

fn blocked(reason: &'static str, detail: impl Into<String>) -> Problem {
    Problem {
        code: NOT_DELIVERABLE,
        reason,
        detail: detail.into(),
    }
}

fn digest(raw: &[u8]) -> String {
    format!("sha256:{}", sha256_hex(raw))
}

fn matching_lf(raw: &[u8], pin: &Value) -> bool {
    let text = String::from_utf8_lossy(raw);
    let normalized = normalize_newlines(text.trim_start_matches('\u{feff}'));
    pin["lf_sha256"] == digest(normalized.as_bytes())
}

fn marker(text: &str) -> bool {
    text.split('\n')
        .any(|line| casefold(line.trim_start_matches(python_space)).starts_with("<!-- oah"))
}

fn inline(raw: &[u8], mut text: String) -> InlineText {
    if !text.ends_with('\n') {
        text.push('\n');
    }
    InlineText {
        bytes: raw.len(),
        sha256: digest(raw),
        text,
    }
}

pub(super) fn installed<'a>(installed: &'a InstalledSet, name: &str) -> Option<&'a InstalledSkill> {
    installed
        .skills
        .iter()
        .find(|item| item.id == name)
        .or_else(|| installed.skills.iter().find(|item| item.name == name))
}

const fn host_name(host: &Host) -> &'static str {
    match host {
        Host::Claude => "claude",
        Host::Codex => "codex",
    }
}

impl Admission<'_> {
    pub(super) fn deliver(&self, delivery: &Delivery<'_>) -> Result<AdmittedSkill, Problem> {
        let review = delivery.review.ok_or_else(|| Problem {
            code: MISSING,
            reason: "",
            detail: "its reviewed record is not in this state folder".into(),
        })?;
        if delivery.need["invocation"] == "user-only"
            || review.frontmatter.model_invocable == Some(false)
        {
            return Err(blocked(
                "user-only",
                "the skill is for explicit use only and is never delivered",
            ));
        }
        if review.license.eligibility != EligibilityStatus::Eligible {
            return Err(blocked(
                "license",
                "its license is not eligible under the policy",
            ));
        }
        let hosts: Vec<_> = review.compatibility.hosts.iter().map(host_name).collect();
        if !hosts.contains(&self.engine.as_str()) {
            return Err(blocked(
                "host",
                format!("the review supports {}", hosts.join(", ")),
            ));
        }
        let marked = || blocked("marker", "its text has a line starting with <!-- oah");
        if review.screening.marker_collision {
            return Err(marked());
        }
        let installed = installed(self.installed(), delivery.skill).and_then(|skill| {
            let raw = fs::read(&skill.path).ok()?;
            matching_lf(&raw, &delivery.pin).then(|| (raw, format!("installed {}", skill.label)))
        });
        let (raw, origin) = match installed {
            Some(found) => found,
            None => {
                let raw = self
                    .store
                    .verified_blob(&review.source.skill_sha256)
                    .ok_or_else(|| {
                        blocked(
                            "pin-mismatch",
                            "neither a matching installed copy nor the reviewed body exists",
                        )
                    })?;
                if delivery.pin["sha256"] != digest(&raw) {
                    return Err(blocked(
                        "pin-mismatch",
                        "the reviewed body no longer matches the link's pin",
                    ));
                }
                (raw, "reviewed".into())
            }
        };
        let text = String::from_utf8_lossy(&raw);
        if marker(&text) {
            return Err(marked());
        }
        let mut auxiliary = Vec::new();
        if delivery.stage.is_some() {
            for aux in array(&delivery.need["auxiliary"]) {
                if let Some(item) = self.auxiliary(review, aux)? {
                    auxiliary.push(item);
                }
            }
        }
        Ok(AdmittedSkill {
            skill: delivery.skill.into(),
            need_id: field(delivery.need, "id").into(),
            stage: delivery.stage.map(str::to_owned),
            check: delivery
                .stage
                .and_then(|_| delivery.need["check"].as_str())
                .map(str::to_owned),
            required: required(delivery.need),
            review: review.clone(),
            pin: delivery.pin.clone(),
            seed: delivery.seed.clone(),
            origin,
            body: inline(&raw, text.into_owned()),
            auxiliary,
        })
    }

    fn auxiliary(
        &self,
        review: &ReviewedSkillV1,
        aux: &Value,
    ) -> Result<Option<Auxiliary>, Problem> {
        let path = field(aux, "path");
        let full = format!("{}/{path}", review.source.path);
        let data = review
            .source
            .files
            .iter()
            .rev()
            .find(|entry| entry.path == full)
            .and_then(|entry| self.store.verified_blob(&entry.sha256))
            .filter(|bytes| field(aux, "sha256").is_empty() || aux["sha256"] == digest(bytes));
        if let Some(raw) = data {
            let text = String::from_utf8_lossy(&raw);
            if !marker(&text) {
                return Ok(Some(Auxiliary {
                    path: path.into(),
                    required: required(aux),
                    body: inline(&raw, text.into_owned()),
                }));
            }
        }
        if required(aux) {
            return Err(Problem {
                code: REFERENCE,
                reason: "inaccessible",
                detail: format!(
                    "required file {path} is not in the reviewed snapshot with its pinned digest"
                ),
            });
        }
        Ok(None)
    }
}

fn item_bytes(item: &AdmittedSkill) -> usize {
    item.body.bytes
        + item
            .auxiliary
            .iter()
            .map(|aux| aux.body.bytes)
            .sum::<usize>()
}

pub(super) fn check_budget(items: &[AdmittedSkill], engine: Engine) -> Result<(), SelectionError> {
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
    let total: usize = items.iter().map(item_bytes).sum();
    if total <= SKILL_BUDGET {
        return Ok(());
    }
    if items.iter().map(|item| item.body.bytes).sum::<usize>() <= SKILL_BUDGET
        && let Some((item, aux)) = items
            .iter()
            .flat_map(|item| item.auxiliary.iter().map(move |aux| (item, aux)))
            .filter(|(_, aux)| aux.required)
            .reduce(|first, next| {
                if next.1.body.bytes > first.1.body.bytes {
                    next
                } else {
                    first
                }
            })
    {
        let detail = match engine {
            Engine::Claude => "this route shows oah no file reads".into(),
            Engine::Codex => format!("{} shows oah no file reads", engine.as_str()),
        };
        let hint = if cfg!(windows) {
            ""
        } else {
            ", or dispatch this stage to a Claude process run with the skill installed in the working directory"
        };
        return Err(refusal(
            REFERENCE,
            "unsupported-engine",
            format!(
                "{} needs {} ({} bytes), which does not fit inline in the {SKILL_BUDGET}-byte skill budget, and {detail}, so it cannot take a required file by reference; nothing was launched. Split the file in the skill{hint}",
                item.skill, aux.path, aux.body.bytes
            ),
        ));
    }
    let mut detail = format!(
        "the skill texts take {total} bytes, over the {SKILL_BUDGET}-byte skill budget; nothing was launched"
    );
    for item in items {
        let kind = if item.required {
            "required"
        } else {
            "optional, can be unlinked"
        };
        detail.push_str(&format!(
            "\n  {}: {} bytes ({kind})",
            item.skill,
            item_bytes(item)
        ));
    }
    detail.push_str("\n  split the task so each part needs fewer skills, or unlink optional skills in the coverage");
    Err(refusal(BUDGET, "skills", detail))
}
