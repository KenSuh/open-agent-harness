use std::{path::Path, time::SystemTime};

use crate::{
    Coded,
    app::Ctx,
    config::{AgentId, SourceConfig, SourceValue, Value},
    dto::{JevApprovalScope, rfc3339_utc},
    lease_document::append_skill_telemetry,
    paths::user_home,
    project_tools::jev_project::{admit_rerank, rerank_settings},
    recommend_request::{DifficultyProbe, breaker::Breaker},
    skills::{
        roots::{DefaultRootOptions, KitCache, default_roots, kit_roots},
        selection::{self, Selection},
    },
    stored_models::stage_settings,
    worker_tier::{Axes, ScoredAxisValues, Tier, recommend, score_axes},
};

use super::{Skill, StagePlan, UnavailableSkill, plan_text};

const DISABLED: &str = "unused(disabled-by-brief)";

#[derive(Clone, Copy, Debug, Default)]
pub struct StagePlanOptions<'a> {
    pub kind: Option<&'a str>,
    pub intensity: Option<&'a str>,
    pub reasoning: Option<&'a str>,
    pub risk: Option<&'a str>,
    pub no_rerank: bool,
}

#[derive(Debug)]
pub struct PacketStagePlans {
    pub stages: Vec<PlannedStage>,
    /// Configuration warnings from resolving the stage assignments, in source order.
    pub warnings: Vec<String>,
}

#[derive(Debug)]
pub struct PlannedStage {
    pub stage: &'static str,
    pub owner: AgentId,
    pub axes: ScoredAxisValues,
    pub tier: Tier,
    pub reasons: Vec<String>,
    pub advice: String,
    pub skills: Vec<Skill>,
    pub unavailable: Vec<UnavailableSkill>,
    pub warnings: Vec<String>,
    pub rerank: String,
}

impl PacketStagePlans {
    pub fn plan_text(&self) -> String {
        let views: Vec<_> = self
            .stages
            .iter()
            .map(|plan| StagePlan {
                stage: plan.stage,
                engine: plan.owner.as_str(),
                tier: plan.tier.as_str(),
                kind: &plan.axes.kind,
                intensity: &plan.axes.intensity,
                reasoning: &plan.axes.reasoning,
                risk: &plan.axes.risk,
                reasons: &plan.reasons,
                advice: &plan.advice,
                skills: &plan.skills,
                unavailable: &plan.unavailable,
                warnings: &plan.warnings,
                rerank: &plan.rerank,
            })
            .collect();
        plan_text(&views)
    }
}

/// Resolve the Plan for a new packet from its repository and already normalized scope.
/// `state` is the source state directory (the parent of the native `v1` directory). This records
/// local selection telemetry when enabled and uses the session's approved difficulty advice path.
/// The notice callback runs before the first difficulty request whose scope notice was not recorded.
/// This operation leaves packet publication to the caller.
///
/// # Errors
/// Returns a diagnostic if stage or selection settings, overrides, or the user home are invalid,
/// or if the operation is cancelled.
pub fn stage_plans(
    ctx: &Ctx<'_>,
    root: &Path,
    state: &Path,
    scope: &[&str],
    options: StagePlanOptions<'_>,
    mut notice: impl FnMut(&str),
) -> Result<PacketStagePlans, String> {
    let cancelled = |error| crate::Error::from(error).to_string();
    ctx.cancel.check().map_err(cancelled)?;
    let config = SourceConfig::load(root).map_err(|error| error.to_string())?;
    let stages = stage_settings(&config)?;
    if stages.owners().next().is_none() {
        return Ok(PacketStagePlans {
            stages: Vec::new(),
            warnings: stages.warnings,
        });
    }

    let settings = selection::settings_for(&config).map_err(|error| error.to_string())?;
    let leaf = |key| match settings.get(key) {
        Some(SourceValue::Value(leaf)) => Some(leaf.value()),
        _ => None,
    };
    let home = user_home(ctx.env).map_err(|error| error.to_string())?;
    let pins: Vec<_> = leaf("pins")
        .and_then(Value::as_array)
        .unwrap_or_default()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let kit = kit_roots(state, &pins, None);
    let telemetry = leaf("telemetry").and_then(Value::as_bool) == Some(true);
    let rerank_config = rerank_settings(&config).map_err(|error| error.to_string())?;
    let breaker = Breaker::new(state, &rerank_config)?;
    let (rerank, probe) = if options.no_rerank {
        (DISABLED.into(), None)
    } else {
        let status =
            match admit_rerank(ctx, root, &config, &rerank_config, JevApprovalScope::Skills) {
                Ok(_) => "unused(native-skill-ranking-unavailable)".to_owned(),
                Err(reason) => format!("unused({reason})"),
            };
        (
            status,
            Some(DifficultyProbe::for_scope(
                root,
                state,
                &config,
                &rerank_config,
                breaker,
                scope,
            )),
        )
    };
    let overrides: Vec<_> = [
        ("intensity", options.intensity),
        ("reasoning", options.reasoning),
        ("risk", options.risk),
    ]
    .into_iter()
    .filter_map(|(name, value)| Some((name, value.filter(|v| !v.is_empty())?)))
    .collect();

    let mut plans = Vec::new();
    for (stage, owner) in stages.owners() {
        ctx.cancel.check().map_err(cancelled)?;
        let kind = options.kind.filter(|_| stage != "review");
        let scored =
            score_axes(stage, kind, scope, &overrides).map_err(|error| error.to_string())?;
        let axes = Axes {
            kind: &scored.axes.kind,
            intensity: &scored.axes.intensity,
            reasoning: &scored.axes.reasoning,
            risk: &scored.axes.risk,
        };
        let rule = recommend(axes).map_err(|error| error.to_string())?;
        let roots = default_roots(
            root,
            &home,
            ctx.env,
            DefaultRootOptions {
                kit_cache: Some(KitCache::Roots(&kit)),
                codex_plugin_cache: leaf("codex_plugin_cache").and_then(Value::as_bool)
                    == Some(true),
                engine: Some(owner.as_str()),
            },
        );
        let mut selection = selection::select(
            axes.kind,
            stage,
            axes.risk,
            scope,
            &roots,
            Some(&settings),
            Some(root),
        );
        if telemetry {
            record_selection(state, &mut selection);
        }
        let advice = match &probe {
            None => DISABLED.to_owned(),
            Some(probe) => probe.advisory(ctx, axes, &mut notice)?,
        };
        plans.push(PlannedStage {
            stage,
            owner,
            axes: scored.axes,
            tier: rule.tier,
            reasons: scored.reasons.into_iter().chain(rule.reasons).collect(),
            advice,
            skills: selection
                .skills
                .into_iter()
                .map(|skill| Skill {
                    id: skill.id,
                    origin: skill.origin,
                    reasons: skill.reasons,
                })
                .collect(),
            unavailable: selection
                .unavailable
                .into_iter()
                .map(|item| UnavailableSkill {
                    skill: item.skill,
                    reason: item.reason,
                })
                .collect(),
            warnings: selection.warnings,
            rerank: rerank.clone(),
        });
    }
    Ok(PacketStagePlans {
        stages: plans,
        warnings: stages.warnings,
    })
}

fn record_selection(state: &Path, selection: &mut Selection) {
    let mut record = selection.to_record();
    record["at"] = rfc3339_utc(SystemTime::now()).into();
    if let Err(error) = append_skill_telemetry(state, &record) {
        selection.warnings.push(format!(
            "OAH_SKILLS_TELEMETRY_FAILED: the local selection log was not updated ({}); selection still worked. Repair or remove {}",
            error.code(), state.join("skills-telemetry.jsonl").display()
        ));
    }
}
