//! Stage 2: Fail-closed hard filter for candidate models and signed-in agents.
//!
//! Removes any candidate that fails request requirements (tools, vision, context window,
//! max output, combined shared context budget, structured output, unavailable/marked-dead)
//! OR is not backed by a verified signed-in OAH agent with an exact literal supported effort
//! permitted by configured restrictions.

use super::signals::RouterEffort;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Supported OAH agent families for routing across all 8 built-in coding agents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentFamily {
    Claude,
    Codex,
    Antigravity,
    Cursor,
    Copilot,
    OpenCode,
    Gemini,
    Grok,
}

impl AgentFamily {
    pub const ALL: [Self; 8] = [
        Self::Claude,
        Self::Codex,
        Self::Antigravity,
        Self::Cursor,
        Self::Copilot,
        Self::OpenCode,
        Self::Gemini,
        Self::Grok,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
            Self::Cursor => "cursor",
            Self::Copilot => "copilot",
            Self::OpenCode => "opencode",
            Self::Gemini => "gemini",
            Self::Grok => "grok",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "antigravity" | "agy" => Some(Self::Antigravity),
            "cursor" => Some(Self::Cursor),
            "copilot" => Some(Self::Copilot),
            "opencode" => Some(Self::OpenCode),
            "gemini" => Some(Self::Gemini),
            "grok" => Some(Self::Grok),
            _ => None,
        }
    }

    pub fn from_agent_id(id: crate::config::AgentId) -> Self {
        match id {
            crate::config::AgentId::Claude => Self::Claude,
            crate::config::AgentId::Codex => Self::Codex,
            crate::config::AgentId::Antigravity => Self::Antigravity,
            crate::config::AgentId::Cursor => Self::Cursor,
            crate::config::AgentId::Copilot => Self::Copilot,
            crate::config::AgentId::Opencode => Self::OpenCode,
            crate::config::AgentId::Gemini => Self::Gemini,
            crate::config::AgentId::Grok => Self::Grok,
        }
    }

    pub fn to_agent_id(self) -> Option<crate::config::AgentId> {
        match self {
            Self::Claude => Some(crate::config::AgentId::Claude),
            Self::Codex => Some(crate::config::AgentId::Codex),
            Self::Antigravity => Some(crate::config::AgentId::Antigravity),
            Self::Cursor => Some(crate::config::AgentId::Cursor),
            Self::Copilot => Some(crate::config::AgentId::Copilot),
            Self::OpenCode => Some(crate::config::AgentId::Opencode),
            Self::Gemini => Some(crate::config::AgentId::Gemini),
            Self::Grok => Some(crate::config::AgentId::Grok),
        }
    }
}

/// Capabilities and runtime metadata for a candidate `(agent, model)` pair.
///
/// Capability fields are `Option<...>` so metadata-free models fail closed rather
/// than silently claiming support.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CandidateModel {
    pub agent: AgentFamily,
    /// Exact provider model ID as catalogued by the agent.
    pub model_id: String,
    /// Exact literal effort labels advertised by the provider schema (never clamped/invented).
    pub supported_efforts: Vec<String>,
    /// Optional configured maximum effort cap (e.g., from `[engines.<e>.effort_caps]`).
    pub max_allowed_effort: Option<RouterEffort>,
    /// Whether project config restrictions (such as `allowed_models`) allow this candidate.
    pub config_allowed: bool,
    /// Verified tool-calling capability (`None` = unknown -> fail-closed when required).
    pub supports_tools: Option<bool>,
    /// Verified vision capability (`None` = unknown -> fail-closed when required).
    pub supports_vision: Option<bool>,
    /// Verified structured-output capability (`None` = unknown -> fail-closed when required).
    pub supports_structured_output: Option<bool>,
    /// Verified total context window in tokens (`None` = unknown -> fail-closed when required).
    pub context_window: Option<usize>,
    /// Verified max output tokens (`None` = unknown -> fail-closed when required).
    pub max_output_tokens: Option<usize>,
    /// Whether input + output tokens share `context_window` (true for standard LLM windows).
    pub shared_context_window: bool,
    /// Verified availability metadata (`None` = unknown -> fail-closed).
    pub available: Option<bool>,
    /// Verified liveness metadata (`None` = unknown -> fail-closed).
    pub marked_dead: Option<bool>,
    /// Normalized quality/capability/cost/speed/reliability/curated metrics in `[0.0, 1.0]`.
    pub task_quality: f64,
    pub capability: f64,
    pub estimated_cost: f64,
    pub speed: f64,
    pub reliability: f64,
    pub curated_order: f64,
}

/// Hard requirements from the incoming request.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestRequirements {
    pub requires_tools: bool,
    pub requires_vision: bool,
    pub requires_structured_output: bool,
    /// Explicit minimum context window requirement (or LongContext threshold).
    /// When `> 0`, candidates with unknown `context_window` (`None`) are refused fail-closed.
    pub min_context_tokens: usize,
    /// Estimated prompt input tokens; enforced whenever `context_window` is known, and
    /// combined with `min_max_output_tokens` for shared windows.
    pub estimated_input_tokens: usize,
    pub min_max_output_tokens: usize,
    pub required_effort: RouterEffort,
    /// Optional explicit agent filter (e.g. `--engine codex`).
    pub only_agent: Option<AgentFamily>,
    /// Verified OpenCode provider IDs confirmed signed in (fail-closed for OpenCode candidates).
    pub verified_opencode_providers: BTreeSet<String>,
}

/// Reason a candidate was rejected by Stage 2.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RejectedCandidate {
    pub agent: AgentFamily,
    pub model_id: String,
    pub reason: &'static str,
}

/// Output of Stage 2 filtering.
#[derive(Clone, Debug, Default)]
pub struct FilterResult {
    pub eligible: Vec<CandidateModel>,
    pub rejected: Vec<RejectedCandidate>,
}

/// Filter candidates fail-closed against request requirements, verified signed-in agents,
/// exact literal provider effort schemas, configured restrictions, and live capability metadata.
pub fn filter_candidates(
    candidates: &[CandidateModel],
    signed_in_agents: &BTreeSet<AgentFamily>,
    req: &RequestRequirements,
) -> FilterResult {
    let mut eligible = Vec::new();
    let mut rejected = Vec::new();

    for c in candidates {
        let mut reject = |reason: &'static str| {
            rejected.push(RejectedCandidate {
                agent: c.agent,
                model_id: c.model_id.clone(),
                reason,
            });
        };

        if let Some(only) = req.only_agent
            && c.agent != only
        {
            reject("agent_excluded_by_request");
            continue;
        }
        if !signed_in_agents.contains(&c.agent) {
            reject("agent_not_signed_in");
            continue;
        }
        if c.agent == AgentFamily::OpenCode {
            match c.model_id.split_once('/') {
                Some((provider, model))
                    if !provider.trim().is_empty()
                        && !model.trim().is_empty()
                        && req
                            .verified_opencode_providers
                            .contains(&provider.trim().to_ascii_lowercase()) => {}
                Some(_) => {
                    reject("opencode_provider_not_signed_in");
                    continue;
                }
                None => {
                    reject("opencode_provider_unqualified");
                    continue;
                }
            }
        }
        match c.available {
            Some(true) => {}
            Some(false) => {
                reject("model_unavailable");
                continue;
            }
            None => {
                reject("model_availability_unknown");
                continue;
            }
        }
        match c.marked_dead {
            Some(false) => {}
            Some(true) => {
                reject("model_marked_dead");
                continue;
            }
            None => {
                reject("model_liveness_unknown");
                continue;
            }
        }
        if !c.config_allowed {
            reject("model_excluded_by_config");
            continue;
        }
        if c.model_id.trim().is_empty() {
            reject("empty_model_id");
            continue;
        }
        if c.supported_efforts.is_empty() {
            reject("effort_metadata_missing");
            continue;
        }
        if let Some(cap) = c.max_allowed_effort
            && req.required_effort > cap
        {
            reject("effort_exceeds_configured_cap");
            continue;
        }
        if !c
            .supported_efforts
            .iter()
            .any(|effort| effort == req.required_effort.as_str())
        {
            reject("effort_unsupported_by_agent_schema");
            continue;
        }
        if req.requires_tools {
            match c.supports_tools {
                Some(true) => {}
                Some(false) => {
                    reject("tools_unsupported");
                    continue;
                }
                None => {
                    reject("tools_capability_unknown");
                    continue;
                }
            }
        }
        if req.requires_vision {
            match c.supports_vision {
                Some(true) => {}
                Some(false) => {
                    reject("vision_unsupported");
                    continue;
                }
                None => {
                    reject("vision_capability_unknown");
                    continue;
                }
            }
        }
        if req.requires_structured_output {
            match c.supports_structured_output {
                Some(true) => {}
                Some(false) => {
                    reject("structured_output_unsupported");
                    continue;
                }
                None => {
                    reject("structured_output_capability_unknown");
                    continue;
                }
            }
        }
        let required_input = req.min_context_tokens.max(req.estimated_input_tokens);
        let requires_known_context = req.min_context_tokens > 0
            || req.estimated_input_tokens >= super::signals::LONG_CONTEXT_TOKEN_THRESHOLD;
        if requires_known_context {
            match c.context_window {
                None => {
                    reject("context_window_unknown");
                    continue;
                }
                Some(window) if window < required_input => {
                    reject("context_window_too_small");
                    continue;
                }
                Some(_) => {}
            }
        } else if let Some(window) = c.context_window
            && window < req.estimated_input_tokens
        {
            reject("context_window_too_small");
            continue;
        }
        if req.min_max_output_tokens > 0 {
            match c.max_output_tokens {
                None => {
                    reject("max_output_unknown");
                    continue;
                }
                Some(max_out) if max_out < req.min_max_output_tokens => {
                    reject("max_output_too_small");
                    continue;
                }
                Some(_) => {}
            }
        }
        if c.shared_context_window && (requires_known_context || req.min_max_output_tokens > 0) {
            match c.context_window {
                None => {
                    reject("context_window_unknown");
                    continue;
                }
                Some(window) => {
                    let combined = required_input.checked_add(req.min_max_output_tokens);
                    if combined.is_none_or(|total| total > window) {
                        reject("combined_context_window_exceeded");
                        continue;
                    }
                }
            }
        }
        eligible.push(c.clone());
    }

    FilterResult { eligible, rejected }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_candidate(agent: AgentFamily, model_id: &str) -> CandidateModel {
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
            task_quality: 0.8,
            capability: 0.85,
            estimated_cost: 0.5,
            speed: 0.7,
            reliability: 0.9,
            curated_order: 0.8,
        }
    }

    #[test]
    fn fail_closed_when_no_signed_in_agents() {
        let candidates = vec![sample_candidate(AgentFamily::Codex, "gpt-6.1-sol")];
        let signed_in = BTreeSet::new();
        let res = filter_candidates(&candidates, &signed_in, &RequestRequirements::default());
        assert!(res.eligible.is_empty());
        assert_eq!(res.rejected.len(), 1);
        assert_eq!(res.rejected[0].reason, "agent_not_signed_in");
    }

    #[test]
    fn rejects_xhigh_only_for_high_and_empty_efforts_fail_closed() {
        let mut signed_in = BTreeSet::new();
        signed_in.insert(AgentFamily::Codex);

        let mut xhigh_and_low = sample_candidate(AgentFamily::Codex, "gpt-xhigh-only");
        xhigh_and_low.supported_efforts = vec!["xhigh".into(), "low".into()];

        let mut no_levels = sample_candidate(AgentFamily::Codex, "gpt-no-levels");
        no_levels.supported_efforts = Vec::new();

        let req_high = RequestRequirements {
            required_effort: RouterEffort::High,
            ..Default::default()
        };
        let res = filter_candidates(&[xhigh_and_low, no_levels], &signed_in, &req_high);
        assert!(res.eligible.is_empty());
        assert_eq!(res.rejected[0].reason, "effort_unsupported_by_agent_schema");
        assert_eq!(res.rejected[1].reason, "effort_metadata_missing");
    }

    #[test]
    fn rejects_unknown_capabilities_and_overflow_safe_combined_window() {
        let mut signed_in = BTreeSet::new();
        signed_in.insert(AgentFamily::Gemini);

        // Metadata-free candidate must fail closed on vision + context minimum
        let mut metadata_free = sample_candidate(AgentFamily::Gemini, "gemini-mystery");
        metadata_free.supports_vision = None;
        metadata_free.supports_tools = None;
        metadata_free.context_window = None;
        metadata_free.max_output_tokens = None;

        let res = filter_candidates(
            &[metadata_free],
            &signed_in,
            &RequestRequirements {
                requires_vision: true,
                min_context_tokens: 150_000,
                required_effort: RouterEffort::Medium,
                ..Default::default()
            },
        );
        assert!(res.eligible.is_empty());
        assert_eq!(res.rejected[0].reason, "vision_capability_unknown");

        // Shared 100-token window must reject 90 input + 20 output even when max_output >= 20
        let mut small = sample_candidate(AgentFamily::Gemini, "gemini-small");
        small.context_window = Some(100);
        small.max_output_tokens = Some(50);
        small.shared_context_window = true;

        let res = filter_candidates(
            std::slice::from_ref(&small),
            &signed_in,
            &RequestRequirements {
                min_context_tokens: 90,
                min_max_output_tokens: 20,
                required_effort: RouterEffort::Medium,
                ..Default::default()
            },
        );
        assert!(res.eligible.is_empty());
        assert_eq!(res.rejected[0].reason, "combined_context_window_exceeded");

        // Overflow protection: usize::MAX input + 1 output must never wrap around
        small.context_window = Some(usize::MAX);
        let res = filter_candidates(
            &[small],
            &signed_in,
            &RequestRequirements {
                min_context_tokens: usize::MAX,
                min_max_output_tokens: 1,
                required_effort: RouterEffort::Medium,
                ..Default::default()
            },
        );
        assert!(res.eligible.is_empty());
        assert_eq!(res.rejected[0].reason, "combined_context_window_exceeded");
    }
}
