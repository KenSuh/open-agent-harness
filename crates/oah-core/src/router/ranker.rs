//! Stage 3: 6-factor bounded ranking with profile support and fallback chain.
//!
//! Factors: `task_quality`, `capability`, `estimated_cost` (inverted: lower cost = higher score),
//! `speed`, `reliability`, `curated_order`. Any non-finite (`NaN` / `±inf`) factor is rejected
//! fail-closed before ranking.

use super::filter::{AgentFamily, CandidateModel};
use super::signals::{RouterEffort, RouterTier, Stage1Result};
use serde::{Deserialize, Serialize};

/// Routing profile controlling factor weights.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RouterProfile {
    #[default]
    Auto,
    Eco,
    Premium,
    Agentic,
}

impl RouterProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Eco => "eco",
            Self::Premium => "premium",
            Self::Agentic => "agentic",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "eco" => Some(Self::Eco),
            "premium" => Some(Self::Premium),
            "agentic" => Some(Self::Agentic),
            _ => None,
        }
    }
}

/// A ranked candidate in the fallback chain.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RankedCandidate {
    pub agent: AgentFamily,
    pub model_id: String,
    pub effort: RouterEffort,
    pub score: f64,
    pub reasoning: String,
}

#[derive(Clone, Copy)]
struct ProfileWeights {
    task_quality: f64,
    capability: f64,
    cost_saving: f64,
    speed: f64,
    reliability: f64,
    curated_order: f64,
}

fn weights_for(profile: RouterProfile, tier: RouterTier) -> ProfileWeights {
    match profile {
        RouterProfile::Auto => match tier {
            RouterTier::Simple => ProfileWeights {
                task_quality: 0.20,
                capability: 0.10,
                cost_saving: 0.30,
                speed: 0.25,
                reliability: 0.10,
                curated_order: 0.05,
            },
            RouterTier::Medium => ProfileWeights {
                task_quality: 0.28,
                capability: 0.20,
                cost_saving: 0.20,
                speed: 0.15,
                reliability: 0.12,
                curated_order: 0.05,
            },
            RouterTier::Complex | RouterTier::Reasoning => ProfileWeights {
                task_quality: 0.35,
                capability: 0.30,
                cost_saving: 0.05,
                speed: 0.10,
                reliability: 0.15,
                curated_order: 0.05,
            },
        },
        RouterProfile::Eco => ProfileWeights {
            task_quality: 0.15,
            capability: 0.10,
            cost_saving: 0.40,
            speed: 0.20,
            reliability: 0.10,
            curated_order: 0.05,
        },
        RouterProfile::Premium => ProfileWeights {
            task_quality: 0.38,
            capability: 0.35,
            cost_saving: 0.02,
            speed: 0.05,
            reliability: 0.15,
            curated_order: 0.05,
        },
        RouterProfile::Agentic => ProfileWeights {
            task_quality: 0.30,
            capability: 0.25,
            cost_saving: 0.05,
            speed: 0.10,
            reliability: 0.25,
            curated_order: 0.05,
        },
    }
}

/// Returns `true` iff every ranking factor on `c` is finite (neither `NaN` nor `±inf`).
pub fn has_finite_factors(c: &CandidateModel) -> bool {
    c.task_quality.is_finite()
        && c.capability.is_finite()
        && c.estimated_cost.is_finite()
        && c.speed.is_finite()
        && c.reliability.is_finite()
        && c.curated_order.is_finite()
}

/// Rank eligible candidates using the 6-factor bounded formula and return
/// an ordered fallback chain with explainable reasoning.
///
/// Candidates with any non-finite (`NaN` / `±inf`) factor are rejected before ranking.
/// Ties on finite scores break deterministically by `(agent, model_id)`.
pub fn rank_candidates(
    eligible: &[CandidateModel],
    stage1: &Stage1Result,
    profile: RouterProfile,
) -> Vec<RankedCandidate> {
    let w = weights_for(profile, stage1.tier);
    let mut ranked: Vec<RankedCandidate> = eligible
        .iter()
        .filter(|c| has_finite_factors(c))
        .filter_map(|c| {
            let cost_saving = (1.0 - c.estimated_cost.clamp(0.0, 1.0)).clamp(0.0, 1.0);
            let score = (c.task_quality.clamp(0.0, 1.0) * w.task_quality
                + c.capability.clamp(0.0, 1.0) * w.capability
                + cost_saving * w.cost_saving
                + c.speed.clamp(0.0, 1.0) * w.speed
                + c.reliability.clamp(0.0, 1.0) * w.reliability
                + c.curated_order.clamp(0.0, 1.0) * w.curated_order)
                .clamp(0.0, 1.0);

            if !score.is_finite() {
                return None;
            }

            let reasoning = format!(
                "tier={} shape={} profile={} agent={} model={} effort={} score={:.3} (q={:.2}, cap={:.2}, cost={:.2}, spd={:.2}, rel={:.2})",
                stage1.tier.as_str(),
                stage1.shape.as_str(),
                profile.as_str(),
                c.agent.as_str(),
                c.model_id,
                stage1.effort.as_str(),
                score,
                c.task_quality,
                c.capability,
                c.estimated_cost,
                c.speed,
                c.reliability,
            );

            Some(RankedCandidate {
                agent: c.agent,
                model_id: c.model_id.clone(),
                effort: stage1.effort,
                score,
                reasoning,
            })
        })
        .collect();

    ranked.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.agent.cmp(&b.agent))
            .then_with(|| a.model_id.cmp(&b.model_id))
    });
    ranked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router::signals::{SignalInput, score_stage1};

    fn make_candidate(
        agent: AgentFamily,
        model_id: &str,
        quality: f64,
        cost: f64,
    ) -> CandidateModel {
        CandidateModel {
            agent,
            model_id: model_id.to_string(),
            supported_efforts: vec!["low".into(), "medium".into(), "high".into()],
            max_allowed_effort: None,
            config_allowed: true,
            supports_tools: Some(true),
            supports_vision: Some(false),
            supports_structured_output: Some(true),
            context_window: Some(128_000),
            max_output_tokens: Some(16_384),
            shared_context_window: true,
            available: Some(true),
            marked_dead: Some(false),
            task_quality: quality,
            capability: quality,
            estimated_cost: cost,
            speed: 0.7,
            reliability: 0.9,
            curated_order: 0.8,
        }
    }

    #[test]
    fn eco_prefers_cheaper_model_premium_prefers_higher_quality() {
        let stage1 = score_stage1(&SignalInput {
            prompt: "Summarize this short note.",
            ..Default::default()
        });
        let cheap = make_candidate(AgentFamily::Codex, "gpt-6-luna", 0.65, 0.10);
        let pricey = make_candidate(AgentFamily::Claude, "opus", 0.95, 0.95);
        let pool = vec![cheap, pricey];

        let eco = rank_candidates(&pool, &stage1, RouterProfile::Eco);
        assert_eq!(eco[0].model_id, "gpt-6-luna");

        let prem = rank_candidates(&pool, &stage1, RouterProfile::Premium);
        assert_eq!(prem[0].model_id, "opus");
    }

    #[test]
    fn rejects_nonfinite_factors_and_preserves_deterministic_tie_break() {
        let stage1 = score_stage1(&SignalInput {
            prompt: "Summarize this short note.",
            ..Default::default()
        });
        let nan_candidate = make_candidate(AgentFamily::Codex, "nan-model", f64::NAN, 0.2);
        let inf_candidate = make_candidate(AgentFamily::Claude, "inf-model", f64::INFINITY, 0.2);
        let tie_b = make_candidate(AgentFamily::Codex, "model-b", 0.8, 0.3);
        let tie_a = make_candidate(AgentFamily::Codex, "model-a", 0.8, 0.3);
        let tie_claude = make_candidate(AgentFamily::Claude, "model-z", 0.8, 0.3);

        let ranked = rank_candidates(
            &[nan_candidate, inf_candidate, tie_b, tie_a, tie_claude],
            &stage1,
            RouterProfile::Auto,
        );
        assert_eq!(ranked.len(), 3);
        assert!(ranked.iter().all(|r| r.score.is_finite()));
        // AgentFamily::Claude < AgentFamily::Codex, then model-a < model-b
        assert_eq!(ranked[0].agent, AgentFamily::Claude);
        assert_eq!(ranked[0].model_id, "model-z");
        assert_eq!(ranked[1].agent, AgentFamily::Codex);
        assert_eq!(ranked[1].model_id, "model-a");
        assert_eq!(ranked[2].agent, AgentFamily::Codex);
        assert_eq!(ranked[2].model_id, "model-b");
    }
}
