use std::{borrow::Cow, path::Path};

use crate::{
    intent::{Problem, normalize_newlines},
    packet_check,
    packet_design::{PacketDesign, replace_section},
};

mod stages;
pub use stages::{PacketStagePlans, PlannedStage, StagePlanOptions, stage_plans};

const TEMPLATE: &str = include_str!("../../../src/oah/templates/packet/PACKET.md");
const TASK: &str = "{{TASK}}";
const PLAN: &str = "{{PLAN}}";
const SCOPE: &str = "{{SCOPE}}";
const DEFAULT_PLAN: &str =
    "- initial implementation → claude\n- review → codex\n- correction → codex\n";

/// One stage's engine, difficulty, tier and skill selection.
#[derive(Clone, Debug)]
pub struct StagePlan<'a> {
    pub stage: &'a str,
    pub engine: &'a str,
    pub tier: &'a str,
    pub kind: &'a str,
    pub intensity: &'a str,
    pub reasoning: &'a str,
    pub risk: &'a str,
    pub reasons: &'a [String],
    pub advice: &'a str,
    pub skills: &'a [Skill],
    pub unavailable: &'a [UnavailableSkill],
    pub warnings: &'a [String],
    pub rerank: &'a str,
}

/// A selected skill and the reasons for choosing it.
#[derive(Clone, Debug)]
pub struct Skill {
    pub id: String,
    pub origin: String,
    pub reasons: Vec<String>,
}

/// A requested skill and the reason it was unavailable.
#[derive(Clone, Debug)]
pub struct UnavailableSkill {
    pub skill: String,
    pub reason: String,
}

/// Render the Plan body from already resolved stages.
pub fn plan_text(plans: &[StagePlan<'_>]) -> String {
    let mut lines: Vec<String> = plans
        .iter()
        .map(|plan| format!("- {} → {} → {}", plan.stage, plan.engine, plan.tier))
        .collect();
    lines.push(String::new());
    lines.push("Scored by rules when oah packet new made this packet. Change a tier above to override it; oah call records that as tier source packet.".into());
    for plan in plans {
        lines.push(format!(
            "- {}: kind={} intensity={} reasoning={} risk={} → {} (advice={})",
            plan.stage,
            plan.kind,
            plan.intensity,
            plan.reasoning,
            plan.risk,
            plan.tier,
            plan.advice
        ));
        lines.push(format!("  - why: {}", plan.reasons.join("; ")));
        lines.push(format!("  - skills (rerank={}):", plan.rerank));
        for skill in plan.skills {
            lines.push(format!(
                "    - `{}` ({}): {}",
                skill.id,
                skill.origin,
                skill.reasons.join("; ")
            ));
        }
        if plan.skills.is_empty() {
            lines.push("    - none selected".into());
        }
        for item in plan.unavailable {
            lines.push(format!(
                "    - wanted, not used: `{}`: {}",
                item.skill, item.reason
            ));
        }
        for warning in plan.warnings {
            lines.push(format!("    - warning: {warning}"));
        }
    }
    lines.join("\n") + "\n"
}

/// Render a draft packet for `task` with the supplied Plan, Scope and optional design.
///
/// # Errors
///
/// Returns an `OAH_TASK_INVALID` problem for an invalid task ID.
pub fn render(
    task: &str,
    plan: Option<&str>,
    scope: &[String],
    design: Option<&PacketDesign>,
) -> Result<String, Problem> {
    packet_check::packet_path(Path::new("."), task)?;
    let body = plan.unwrap_or(DEFAULT_PLAN);
    let body = if body.ends_with('\n') {
        Cow::Borrowed(body)
    } else {
        Cow::Owned(format!("{body}\n"))
    };
    let rendered_scope = scope.iter().map(|s| format!("- {s}\n")).collect::<String>();
    let text = normalize_newlines(TEMPLATE)
        .replace(TASK, task)
        .replace(PLAN, &body)
        .replace(SCOPE, &rendered_scope);
    match design {
        Some(design) => Ok(replace_section(text, design)),
        None => Ok(text),
    }
}
