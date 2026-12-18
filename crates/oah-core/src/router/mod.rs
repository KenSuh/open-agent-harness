//! Pure Rust embedded model & effort router.
//!
//! Modeled on `BlockRunAI/router-core` (MIT). Replaces `jev-tier` model/effort
//! auto-judgment with deterministic `<1ms` local signal scoring, fail-closed
//! agent/capability filtering, and 6-factor bounded ranking.

pub mod filter;
pub mod ranker;
pub mod signals;

use filter::{AgentFamily, CandidateModel, RejectedCandidate, RequestRequirements, filter_candidates};
use ranker::{RankedCandidate, RouterProfile, rank_candidates};
use serde::Serialize;
use signals::{RouterTier, SignalInput, Stage1Result, score_stage1};
use std::collections::BTreeSet;

/// Full input to the Pure Rust router.
#[derive(Clone, Debug)]
pub struct RouterInput<'a> {
    pub prompt: &'a str,
    pub system_prompt: Option<&'a str>,
    pub kind_hint: Option<&'a str>,
    pub profile: RouterProfile,
    pub requires_tools: bool,
    pub requires_vision: bool,
    pub requires_structured_output: bool,
    pub min_context_tokens: usize,
    pub min_max_output_tokens: usize,
    pub only_agent: Option<AgentFamily>,
}

impl<'a> Default for RouterInput<'a> {
    fn default() -> Self {
        Self {
            prompt: "",
            system_prompt: None,
            kind_hint: None,
            profile: RouterProfile::Auto,
            requires_tools: false,
            requires_vision: false,
            requires_structured_output: false,
            min_context_tokens: 0,
            min_max_output_tokens: 0,
            only_agent: None,
        }
    }
}

/// Fail-closed error when no eligible `(agent, model, effort)` combination exists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RouterRefusal {
    pub code: &'static str,
    pub message: String,
    pub rejected_count: usize,
}

/// Full output of the 3-stage router.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RouterOutput {
    pub stage1: Stage1Result,
    pub selected: RankedCandidate,
    /// Ordered fallback chain (includes `selected` at index 0).
    pub candidates: Vec<RankedCandidate>,
    pub rejected: Vec<RejectedCandidate>,
    pub reasoning: String,
}

/// Run the 3-stage Pure Rust router:
/// 1. Stage 1: 15-dimension signal scorer + task shape classifier (`effort <= high`).
/// 2. Stage 2: Fail-closed hard filter against request requirements, signed-in agents,
///    and agent-supported model IDs + effort schema.
/// 3. Stage 3: 6-factor bounded ranking with profile support and fallback chain.
pub fn route(
    input: &RouterInput<'_>,
    candidates: &[CandidateModel],
    signed_in_agents: &BTreeSet<AgentFamily>,
) -> Result<RouterOutput, RouterRefusal> {
    let stage1 = score_stage1(&SignalInput {
        prompt: input.prompt,
        system_prompt: input.system_prompt,
        has_tools: input.requires_tools,
        has_vision: input.requires_vision,
        structured_output: input.requires_structured_output,
        kind_hint: input.kind_hint,
    });

    let req = RequestRequirements {
        requires_tools: input.requires_tools,
        requires_vision: input.requires_vision,
        requires_structured_output: input.requires_structured_output,
        min_context_tokens: input.min_context_tokens.max(stage1.estimated_tokens),
        min_max_output_tokens: input.min_max_output_tokens,
        required_effort: stage1.effort,
        only_agent: input.only_agent,
    };

    let filtered = filter_candidates(candidates, signed_in_agents, &req);
    if filtered.eligible.is_empty() {
        return Err(RouterRefusal {
            code: "OAH_ROUTER_NO_ELIGIBLE_CANDIDATE",
            message: format!(
                "no signed-in agent/model supports tier={} effort={} shape={} (rejected={})",
                stage1.tier.as_str(),
                stage1.effort.as_str(),
                stage1.shape.as_str(),
                filtered.rejected.len(),
            ),
            rejected_count: filtered.rejected.len(),
        });
    }

    let ranked = rank_candidates(&filtered.eligible, &stage1, input.profile);
    let selected = ranked[0].clone();
    let reasoning = selected.reasoning.clone();

    Ok(RouterOutput {
        stage1,
        selected,
        candidates: ranked,
        rejected: filtered.rejected,
        reasoning,
    })
}

/// Map `RouterTier` to legacy `crate::worker_tier::Tier` (capped at `High` unless caller overrides).
pub fn to_worker_tier(tier: RouterTier) -> crate::worker_tier::Tier {
    match tier {
        RouterTier::Simple => crate::worker_tier::Tier::Low,
        RouterTier::Medium => crate::worker_tier::Tier::Medium,
        RouterTier::Complex | RouterTier::Reasoning => crate::worker_tier::Tier::High,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router::signals::RouterEffort;

    fn test_pool() -> Vec<CandidateModel> {
        vec![
            CandidateModel {
                agent: AgentFamily::Codex,
                model_id: "gpt-5.4".to_string(),
                supported_efforts: vec![RouterEffort::Low, RouterEffort::Medium, RouterEffort::High],
                supports_tools: true,
                supports_vision: true,
                supports_structured_output: true,
                context_window: 200_000,
                max_output_tokens: 32_768,
                available: true,
                marked_dead: false,
                task_quality: 0.90,
                capability: 0.92,
                estimated_cost: 0.55,
                speed: 0.72,
                reliability: 0.92,
                curated_order: 0.90,
            },
            CandidateModel {
                agent: AgentFamily::Claude,
                model_id: "claude-sonnet-4-6".to_string(),
                supported_efforts: vec![RouterEffort::Low, RouterEffort::Medium, RouterEffort::High],
                supports_tools: true,
                supports_vision: true,
                supports_structured_output: true,
                context_window: 200_000,
                max_output_tokens: 16_384,
                available: true,
                marked_dead: false,
                task_quality: 0.88,
                capability: 0.86,
                estimated_cost: 0.45,
                speed: 0.80,
                reliability: 0.94,
                curated_order: 0.88,
            },
        ]
    }

    #[test]
    fn route_selects_and_returns_fallback_chain() {
        let mut signed_in = BTreeSet::new();
        signed_in.insert(AgentFamily::Codex);
        signed_in.insert(AgentFamily::Claude);

        let out = route(
            &RouterInput {
                prompt: "Implement a Rust parser for TOML config files with unit tests.",
                requires_tools: true,
                ..Default::default()
            },
            &test_pool(),
            &signed_in,
        )
        .expect("should route");

        assert_eq!(out.candidates.len(), 2);
        assert_eq!(out.selected, out.candidates[0]);
        assert!(out.reasoning.contains("effort="));
    }

    #[test]
    fn route_fails_closed_when_no_agent_signed_in() {
        let signed_in = BTreeSet::new();
        let err = route(
            &RouterInput {
                prompt: "Hello",
                ..Default::default()
            },
            &test_pool(),
            &signed_in,
        )
        .unwrap_err();
        assert_eq!(err.code, "OAH_ROUTER_NO_ELIGIBLE_CANDIDATE");
    }
}
