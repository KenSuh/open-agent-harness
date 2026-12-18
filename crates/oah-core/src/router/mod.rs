//! Pure Rust embedded model & effort router.
//!
//! Inspired by `BlockRunAI/router-core` (MIT, Copyright (c) 2026 BlockRun).
//! Replaces `jev-tier` model/effort auto-judgment with deterministic `<1ms` local
//! signal scoring, verified 8-agent sign-in discovery, fail-closed capability/effort
//! filtering, and 6-factor bounded finite ranking.

pub mod discovery;
pub mod filter;
pub mod ranker;
pub mod signals;

use filter::{AgentFamily, CandidateModel, RejectedCandidate, RequestRequirements, filter_candidates};
use ranker::{RankedCandidate, RouterProfile, has_finite_factors, rank_candidates};
use serde::Serialize;
use signals::{
    RouterEffort, RouterTier, SignalInput, Stage1Result, effort_for_tier, score_stage1,
};
use std::collections::BTreeSet;

/// Full input to the Pure Rust router.
#[derive(Clone, Debug, Default)]
pub struct RouterInput<'a> {
    pub prompt: &'a str,
    pub system_prompt: Option<&'a str>,
    /// Optional untruncated prompt byte length if caller already bounded `prompt`.
    pub full_prompt_bytes: Option<usize>,
    pub kind_hint: Option<&'a str>,
    pub profile: RouterProfile,
    pub requires_tools: bool,
    pub requires_vision: bool,
    pub requires_structured_output: bool,
    pub min_context_tokens: usize,
    pub min_max_output_tokens: usize,
    pub only_agent: Option<AgentFamily>,
    /// Optional policy floor tier (e.g., from stage/rule floors) applied on top of Stage 1.
    pub min_tier_floor: Option<RouterTier>,
    /// Optional explicit requested effort override (still strictly `<= High`).
    pub required_effort_override: Option<RouterEffort>,
    /// Verified OpenCode provider IDs confirmed signed in (fail-closed for OpenCode candidates).
    pub verified_opencode_providers: BTreeSet<String>,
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
/// 1. Stage 1: 15-dimension bounded local signal scorer + task shape classifier (`effort <= high`).
/// 2. Stage 2: Fail-closed hard filter against request requirements, verified signed-in agents,
///    exact literal effort schemas, configured restrictions, and live capability metadata.
/// 3. Stage 3: 6-factor bounded finite ranking with profile support and deterministic fallback chain.
pub fn route(
    input: &RouterInput<'_>,
    candidates: &[CandidateModel],
    signed_in_agents: &BTreeSet<AgentFamily>,
) -> Result<RouterOutput, RouterRefusal> {
    let mut stage1 = score_stage1(&SignalInput {
        prompt: input.prompt,
        system_prompt: input.system_prompt,
        full_prompt_bytes: input.full_prompt_bytes,
        has_tools: input.requires_tools,
        has_vision: input.requires_vision,
        structured_output: input.requires_structured_output,
        kind_hint: input.kind_hint,
    });

    if let Some(floor) = input.min_tier_floor {
        let effective_floor = stage1
            .floor_tier
            .map_or(floor, |existing| existing.max(floor));
        stage1.floor_tier = Some(effective_floor);
        stage1.tier = stage1.tier.max(effective_floor);
        stage1.effort = effort_for_tier(stage1.tier);
    }
    if let Some(override_effort) = input.required_effort_override {
        stage1.effort = override_effort;
    }

    let min_context_tokens = if stage1.estimated_tokens >= signals::LONG_CONTEXT_TOKEN_THRESHOLD {
        input.min_context_tokens.max(stage1.estimated_tokens)
    } else {
        input.min_context_tokens
    };
    let req = RequestRequirements {
        requires_tools: input.requires_tools,
        requires_vision: input.requires_vision,
        requires_structured_output: input.requires_structured_output,
        min_context_tokens,
        estimated_input_tokens: stage1.estimated_tokens,
        min_max_output_tokens: input.min_max_output_tokens,
        required_effort: stage1.effort,
        only_agent: input.only_agent,
        verified_opencode_providers: input.verified_opencode_providers.clone(),
    };

    let mut filtered = filter_candidates(candidates, signed_in_agents, &req);
    let mut finite_eligible = Vec::with_capacity(filtered.eligible.len());
    for c in filtered.eligible {
        if has_finite_factors(&c) {
            finite_eligible.push(c);
        } else {
            filtered.rejected.push(RejectedCandidate {
                agent: c.agent,
                model_id: c.model_id,
                reason: "nonfinite_ranking_factor",
            });
        }
    }

    let ranked = rank_candidates(&finite_eligible, &stage1, input.profile);
    if ranked.is_empty() {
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

/// Map `RouterTier` to legacy `crate::worker_tier::Tier` (capped at `High`).
pub fn to_worker_tier(tier: RouterTier) -> crate::worker_tier::Tier {
    match tier {
        RouterTier::Simple => crate::worker_tier::Tier::Low,
        RouterTier::Medium => crate::worker_tier::Tier::Medium,
        RouterTier::Complex | RouterTier::Reasoning => crate::worker_tier::Tier::High,
    }
}

/// Map legacy `crate::worker_tier::Tier` to `RouterTier` (capping `Max` at `Complex` / `High` effort).
pub fn from_worker_tier(tier: crate::worker_tier::Tier) -> RouterTier {
    match tier {
        crate::worker_tier::Tier::Low => RouterTier::Simple,
        crate::worker_tier::Tier::Medium => RouterTier::Medium,
        crate::worker_tier::Tier::High | crate::worker_tier::Tier::Max => RouterTier::Complex,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_pool() -> Vec<CandidateModel> {
        vec![
            CandidateModel {
                agent: AgentFamily::Codex,
                model_id: "gpt-6.1-sol".to_string(),
                supported_efforts: vec!["low".into(), "medium".into(), "high".into()],
                max_allowed_effort: None,
                config_allowed: true,
                supports_tools: Some(true),
                supports_vision: Some(true),
                supports_structured_output: Some(true),
                context_window: Some(200_000),
                max_output_tokens: Some(32_768),
                shared_context_window: true,
                available: Some(true),
                marked_dead: Some(false),
                task_quality: 0.90,
                capability: 0.92,
                estimated_cost: 0.55,
                speed: 0.72,
                reliability: 0.92,
                curated_order: 0.90,
            },
            CandidateModel {
                agent: AgentFamily::Claude,
                model_id: "sonnet".to_string(),
                supported_efforts: vec!["low".into(), "medium".into(), "high".into()],
                max_allowed_effort: None,
                config_allowed: true,
                supports_tools: Some(true),
                supports_vision: Some(true),
                supports_structured_output: Some(true),
                context_window: Some(200_000),
                max_output_tokens: Some(16_384),
                shared_context_window: true,
                available: Some(true),
                marked_dead: Some(false),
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

    #[test]
    fn route_fails_closed_when_all_candidates_have_nonfinite_factors() {
        let mut signed_in = BTreeSet::new();
        signed_in.insert(AgentFamily::Codex);
        let mut bad = test_pool().remove(0);
        bad.task_quality = f64::NAN;

        let err = route(
            &RouterInput {
                prompt: "Hello",
                ..Default::default()
            },
            &[bad],
            &signed_in,
        )
        .unwrap_err();
        assert_eq!(err.code, "OAH_ROUTER_NO_ELIGIBLE_CANDIDATE");
        assert_eq!(err.rejected_count, 1);
    }

    #[test]
    fn one_mib_vision_request_rejects_unknown_context_window_and_absent_availability() {
        let mut signed_in = BTreeSet::new();
        signed_in.insert(AgentFamily::Codex);

        let one_mib = "😀".repeat(262_144);
        assert_eq!(one_mib.len(), 1024 * 1024);

        let mut unknown_window = test_pool().remove(0);
        unknown_window.supports_vision = Some(true);
        unknown_window.context_window = None;

        // 1 MiB Vision request MUST reject unknown context window just like text-only LongContext!
        let err = route(
            &RouterInput {
                prompt: &one_mib,
                requires_vision: true,
                ..Default::default()
            },
            std::slice::from_ref(&unknown_window),
            &signed_in,
        )
        .unwrap_err();
        assert_eq!(err.code, "OAH_ROUTER_NO_ELIGIBLE_CANDIDATE");

        // Same 1 MiB Vision request succeeds with a verified >= 262,144-token vision model.
        let mut big_vision = unknown_window.clone();
        big_vision.context_window = Some(1_000_000);
        let ok = route(
            &RouterInput {
                prompt: &one_mib,
                requires_vision: true,
                ..Default::default()
            },
            &[unknown_window, big_vision],
            &signed_in,
        )
        .expect("verified 1M vision model should satisfy 1 MiB vision request");
        assert_eq!(ok.stage1.shape, signals::TaskShape::Vision);
        assert_eq!(ok.stage1.estimated_tokens, 262_144);
        assert_eq!(ok.stage1.tier, signals::RouterTier::Complex);
        assert!(
            ok.rejected
                .iter()
                .any(|r| r.reason == "context_window_unknown")
        );

        // Absent availability or marked_dead metadata must fail closed.
        let mut absent_avail = test_pool().remove(0);
        absent_avail.available = None;
        let mut absent_liveness = test_pool().remove(0);
        absent_liveness.marked_dead = None;
        let err = route(
            &RouterInput {
                prompt: "Hello",
                ..Default::default()
            },
            &[absent_avail, absent_liveness],
            &signed_in,
        )
        .unwrap_err();
        assert_eq!(err.code, "OAH_ROUTER_NO_ELIGIBLE_CANDIDATE");
        assert_eq!(err.rejected_count, 2);
    }
}
