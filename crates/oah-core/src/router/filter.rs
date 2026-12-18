//! Stage 2: Fail-closed hard filter for candidate models and signed-in agents.
//!
//! Removes any candidate that fails request requirements (tools, vision, context window,
//! max output, structured output, unavailable/marked-dead) OR is not backed by a
//! signed-in OAH agent with a matching supported model ID and effort schema.

use super::signals::RouterEffort;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Supported OAH agent families for routing.
/// Includes `Grok` for Lane 2 integration.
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
}

/// Capabilities and runtime metadata for a candidate `(agent, model)` pair.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CandidateModel {
    pub agent: AgentFamily,
    pub model_id: String,
    pub supported_efforts: Vec<RouterEffort>,
    pub supports_tools: bool,
    pub supports_vision: bool,
    pub supports_structured_output: bool,
    pub context_window: usize,
    pub max_output_tokens: usize,
    pub available: bool,
    pub marked_dead: bool,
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
    pub min_context_tokens: usize,
    pub min_max_output_tokens: usize,
    pub required_effort: RouterEffort,
    /// Optional explicit agent filter (e.g. `--engine codex`).
    pub only_agent: Option<AgentFamily>,
}

impl Default for RouterEffort {
    fn default() -> Self {
        Self::Medium
    }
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

/// Filter candidates fail-closed against request requirements, signed-in agents,
/// and agent-supported model IDs + effort schemas.
pub fn filter_candidates(
    candidates: &[CandidateModel],
    signed_in_agents: &BTreeSet<AgentFamily>,
    req: &RequestRequirements,
) -> FilterResult {
    let mut eligible = Vec::new();
    let mut rejected = Vec::new();

    for c in candidates {
        if let Some(only) = req.only_agent {
            if c.agent != only {
                rejected.push(RejectedCandidate {
                    agent: c.agent,
                    model_id: c.model_id.clone(),
                    reason: "agent_excluded_by_request",
                });
                continue;
            }
        }
        if !signed_in_agents.contains(&c.agent) {
            rejected.push(RejectedCandidate {
                agent: c.agent,
                model_id: c.model_id.clone(),
                reason: "agent_not_signed_in",
            });
            continue;
        }
        if !c.available || c.marked_dead {
            rejected.push(RejectedCandidate {
                agent: c.agent,
                model_id: c.model_id.clone(),
                reason: "model_unavailable_or_dead",
            });
            continue;
        }
        if c.model_id.trim().is_empty() {
            rejected.push(RejectedCandidate {
                agent: c.agent,
                model_id: c.model_id.clone(),
                reason: "empty_model_id",
            });
            continue;
        }
        if !c.supported_efforts.contains(&req.required_effort) {
            rejected.push(RejectedCandidate {
                agent: c.agent,
                model_id: c.model_id.clone(),
                reason: "effort_unsupported_by_agent_schema",
            });
            continue;
        }
        if req.requires_tools && !c.supports_tools {
            rejected.push(RejectedCandidate {
                agent: c.agent,
                model_id: c.model_id.clone(),
                reason: "tools_unsupported",
            });
            continue;
        }
        if req.requires_vision && !c.supports_vision {
            rejected.push(RejectedCandidate {
                agent: c.agent,
                model_id: c.model_id.clone(),
                reason: "vision_unsupported",
            });
            continue;
        }
        if req.requires_structured_output && !c.supports_structured_output {
            rejected.push(RejectedCandidate {
                agent: c.agent,
                model_id: c.model_id.clone(),
                reason: "structured_output_unsupported",
            });
            continue;
        }
        if c.context_window < req.min_context_tokens {
            rejected.push(RejectedCandidate {
                agent: c.agent,
                model_id: c.model_id.clone(),
                reason: "context_window_too_small",
            });
            continue;
        }
        if c.max_output_tokens < req.min_max_output_tokens {
            rejected.push(RejectedCandidate {
                agent: c.agent,
                model_id: c.model_id.clone(),
                reason: "max_output_too_small",
            });
            continue;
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
            supported_efforts: vec![RouterEffort::Low, RouterEffort::Medium, RouterEffort::High],
            supports_tools: true,
            supports_vision: false,
            supports_structured_output: true,
            context_window: 128_000,
            max_output_tokens: 16_384,
            available: true,
            marked_dead: false,
            task_quality: 0.8,
            capability: 0.8,
            estimated_cost: 0.5,
            speed: 0.7,
            reliability: 0.9,
            curated_order: 0.8,
        }
    }

    #[test]
    fn fail_closed_when_no_signed_in_agents() {
        let candidates = vec![sample_candidate(AgentFamily::Codex, "gpt-5.4")];
        let signed_in = BTreeSet::new();
        let res = filter_candidates(&candidates, &signed_in, &RequestRequirements::default());
        assert!(res.eligible.is_empty());
        assert_eq!(res.rejected.len(), 1);
        assert_eq!(res.rejected[0].reason, "agent_not_signed_in");
    }

    #[test]
    fn rejects_unsupported_effort_and_vision() {
        let mut c = sample_candidate(AgentFamily::Claude, "claude-haiku-4-5");
        c.supported_efforts = vec![RouterEffort::Low];
        let mut signed_in = BTreeSet::new();
        signed_in.insert(AgentFamily::Claude);
        let req = RequestRequirements {
            required_effort: RouterEffort::High,
            requires_vision: true,
            ..Default::default()
        };
        let res = filter_candidates(&[c], &signed_in, &req);
        assert!(res.eligible.is_empty());
        assert_eq!(res.rejected[0].reason, "effort_unsupported_by_agent_schema");
    }
}
