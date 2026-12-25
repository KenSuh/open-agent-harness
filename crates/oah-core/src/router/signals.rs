//! Stage 1: 15-dimension weighted local signal scorer and task shape classifier.
//!
//! Inspired by `BlockRunAI/router-core` (MIT, Copyright (c) 2026 BlockRun). Zero
//! external API calls, zero model downloads, bounded Unicode-safe scanning, and
//! deterministic `<1ms` local execution.

use serde::{Deserialize, Serialize};

/// Maximum number of Unicode scalar values scanned for keyword/signal heuristics.
///
/// Full untruncated prompt byte length is tracked separately so `estimated_tokens`
/// and `TaskShape::LongContext` remain accurate even for 1 MiB prompts while keeping
/// scanning strictly `<1ms`.
pub const PROMPT_SCAN_CHAR_LIMIT: usize = 8_192;

/// Input token threshold above which context window verification is required regardless of
/// display task shape (e.g., `Vision` + large prompt still requires a verified context window).
pub const LONG_CONTEXT_TOKEN_THRESHOLD: usize = 16_000;

/// Complexity tier produced by Stage 1 scoring.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RouterTier {
    Simple,
    Medium,
    Complex,
    Reasoning,
}

impl RouterTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Simple => "SIMPLE",
            Self::Medium => "MEDIUM",
            Self::Complex => "COMPLEX",
            Self::Reasoning => "REASONING",
        }
    }
}

/// Reasoning effort level recommended by the router.
/// Strictly capped at `High` (`effort <= high`) per OAH v1.9.1 policy.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum RouterEffort {
    Low,
    #[default]
    Medium,
    High,
}

impl RouterEffort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    /// Parse ONLY an exact literal effort level (`low`, `medium`, `high`).
    ///
    /// Never clamps `"xhigh"` or `"max"` into `High`; use this when checking
    /// advertised capabilities or exact literal configuration values.
    pub fn parse_literal(raw: &str) -> Option<Self> {
        match raw.trim() {
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            _ => None,
        }
    }

    /// Cap a *requested* effort string to `low | medium | high`.
    ///
    /// Must ONLY be applied to requested effort, never to advertised provider capabilities.
    pub fn cap_requested(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" | "xhigh" | "max" => Some(Self::High),
            _ => None,
        }
    }
}

/// Classified task shape from the prompt and request metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskShape {
    Chat,
    Extraction,
    CodeEdit,
    CodeAgent,
    ToolAgent,
    Debug,
    Reasoning,
    LongContext,
    Vision,
}

impl TaskShape {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Extraction => "extraction",
            Self::CodeEdit => "code_edit",
            Self::CodeAgent => "code_agent",
            Self::ToolAgent => "tool_agent",
            Self::Debug => "debug",
            Self::Reasoning => "reasoning",
            Self::LongContext => "long_context",
            Self::Vision => "vision",
        }
    }
}

/// 15-dimension signal vector in `[0.0, 1.0]` per dimension.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalDimensions {
    pub token_count: f64,
    pub code_presence: f64,
    pub reasoning_markers: f64,
    pub technical_terms: f64,
    pub creative_markers: f64,
    pub simple_indicators: f64,
    pub multi_step_patterns: f64,
    pub question_complexity: f64,
    pub imperative_verbs: f64,
    pub constraint_count: f64,
    pub output_format: f64,
    pub reference_complexity: f64,
    pub negation_complexity: f64,
    pub domain_specificity: f64,
    pub agentic_task: f64,
}

/// Output of Stage 1 classification.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stage1Result {
    /// Final tier after applying any explicit policy floor.
    pub tier: RouterTier,
    /// Prompt-only tier classified before applying any kind policy floor.
    pub raw_tier: RouterTier,
    /// Explicit policy floor derived from `kind_hint`, if any.
    pub floor_tier: Option<RouterTier>,
    /// Recommended effort (strictly capped at `High`).
    pub effort: RouterEffort,
    pub shape: TaskShape,
    pub weighted_score: f64,
    /// Estimated token count derived from full untruncated byte length.
    pub estimated_tokens: usize,
    /// Whether the scanned text window was bounded at `PROMPT_SCAN_CHAR_LIMIT`.
    pub sample_truncated: bool,
    pub signals: SignalDimensions,
}

/// Request metadata hints for Stage 1 classification.
#[derive(Clone, Debug, Default)]
pub struct SignalInput<'a> {
    pub prompt: &'a str,
    pub system_prompt: Option<&'a str>,
    /// Optional untruncated prompt byte length if caller already bounded `prompt`.
    /// When `None`, `prompt.len()` is used.
    pub full_prompt_bytes: Option<usize>,
    pub has_tools: bool,
    pub has_vision: bool,
    pub structured_output: bool,
    pub kind_hint: Option<&'a str>,
}

const WEIGHTS: [f64; 15] = [
    0.10,  // token_count
    0.12,  // code_presence
    0.15,  // reasoning_markers
    0.08,  // technical_terms
    0.04,  // creative_markers
    -0.14, // simple_indicators (reduces complexity)
    0.10,  // multi_step_patterns
    0.06,  // question_complexity
    0.06,  // imperative_verbs
    0.07,  // constraint_count
    0.05,  // output_format
    0.06,  // reference_complexity
    0.05,  // negation_complexity
    0.08,  // domain_specificity
    0.12,  // agentic_task
];

/// Return a Unicode-safe prefix of at most `max_chars` scalar values plus whether truncation occurred.
pub fn bound_scan_window(text: &str, max_chars: usize) -> (&str, bool) {
    if text.len() <= max_chars {
        return (text, false);
    }
    match text.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => (&text[..byte_idx], true),
        None => (text, false),
    }
}

/// Explicit policy floor for a task `kind` aligned with `crate::worker_tier::floor_tier`.
///
/// This is a *floor* (`raw_tier.max(floor)`), never an unconditional override.
pub fn policy_floor(kind_hint: Option<&str>) -> Option<RouterTier> {
    let kind = kind_hint?.trim().to_ascii_lowercase();
    match kind.as_str() {
        "broad-audit" | "migration" | "security" | "high-risk-review" | "design" => {
            Some(RouterTier::Complex)
        }
        "research" | "review" | "implementation" | "refactor" | "adversarial-review" | "packet" => {
            Some(RouterTier::Medium)
        }
        "quick" | "docs" => Some(RouterTier::Simple),
        _ => None,
    }
}

/// Score the prompt across 15 dimensions and classify tier, effort (`<= high`), and task shape.
pub fn score_stage1(input: &SignalInput<'_>) -> Stage1Result {
    let full_prompt_bytes = input.full_prompt_bytes.unwrap_or(input.prompt.len());
    let combined_len = full_prompt_bytes.saturating_add(input.system_prompt.map_or(0, str::len));
    let estimated_tokens = (combined_len / 4).max(1);
    let (sample, mut sample_truncated) = bound_scan_window(input.prompt, PROMPT_SCAN_CHAR_LIMIT);
    if full_prompt_bytes > sample.len() {
        sample_truncated = true;
    }
    let lower = sample.to_ascii_lowercase();

    let signals = SignalDimensions {
        token_count: (estimated_tokens as f64 / 4000.0).clamp(0.0, 1.0),
        code_presence: keyword_density(
            &lower,
            &[
                "fn ",
                "impl ",
                "struct ",
                "enum ",
                "pub ",
                "async ",
                "await",
                "const ",
                "let ",
                "function ",
                "class ",
                "import ",
                "export ",
                "```",
                "cargo ",
                "npm ",
                "pytest",
                "git ",
                "diff ",
                "patch ",
                "compile",
                "syntax",
                "type ",
                "interface ",
            ],
        ),
        reasoning_markers: keyword_density(
            &lower,
            &[
                "prove",
                "proof",
                "derive",
                "theorem",
                "invariant",
                "formal",
                "tradeoff",
                "trade-off",
                "architecture",
                "root cause",
                "why does",
                "analyze",
                "evaluate",
                "compare",
                "deduce",
                "reasoning",
                "step by step",
                "first principles",
            ],
        ),
        technical_terms: keyword_density(
            &lower,
            &[
                "mutex",
                "lock",
                "deadlock",
                "race condition",
                "memory",
                "latency",
                "throughput",
                "protocol",
                "schema",
                "migration",
                "sql",
                "rpc",
                "grpc",
                "http",
                "tls",
                "auth",
                "token",
                "encryption",
                "hash",
                "cache",
                "index",
                "compiler",
                "ast",
            ],
        ),
        creative_markers: keyword_density(
            &lower,
            &[
                "story",
                "poem",
                "brainstorm",
                "metaphor",
                "narrative",
                "tone",
                "voice",
                "slogan",
                "creative",
                "rewrite",
                "polish",
            ],
        ),
        simple_indicators: simple_score(&lower, estimated_tokens),
        multi_step_patterns: keyword_density(
            &lower,
            &[
                "first",
                "then",
                "next",
                "after that",
                "finally",
                "step 1",
                "step 2",
                "1.",
                "2.",
                "3.",
                "pipeline",
                "workflow",
                "end-to-end",
                "end to end",
            ],
        ),
        question_complexity: question_score(&lower),
        imperative_verbs: keyword_density(
            &lower,
            &[
                "implement",
                "refactor",
                "build",
                "create",
                "design",
                "fix",
                "debug",
                "migrate",
                "audit",
                "verify",
                "test",
                "optimize",
                "wire",
                "integrate",
            ],
        ),
        constraint_count: keyword_density(
            &lower,
            &[
                "must",
                "never",
                "always",
                "only",
                "strictly",
                "without",
                "at most",
                "at least",
                "cannot",
                "do not",
                "don't",
                "required",
                "forbidden",
            ],
        ),
        output_format: if input.structured_output {
            1.0
        } else {
            keyword_density(
                &lower,
                &["json", "toml", "yaml", "csv", "markdown", "table", "schema"],
            )
        },
        reference_complexity: keyword_density(
            &lower,
            &[
                "crates/",
                "src/",
                ".rs",
                ".ts",
                ".py",
                "http://",
                "https://",
                "line ",
                "module",
                "crate",
                "package",
                "file",
                "directory",
            ],
        ),
        negation_complexity: keyword_density(
            &lower,
            &[
                "not ",
                "no ",
                "never",
                "neither",
                "nor",
                "except",
                "unless",
                "without",
                "avoid",
                "exclude",
                "fail-closed",
            ],
        ),
        domain_specificity: keyword_density(
            &lower,
            &[
                "oah",
                "orca",
                "jev",
                "router",
                "stored_models",
                "benchmark",
                "agent",
                "claude",
                "codex",
                "antigravity",
                "opencode",
                "grok",
                "cursor",
                "copilot",
            ],
        ),
        agentic_task: if input.has_tools {
            (0.6 + keyword_density(
                &lower,
                &[
                    "run ", "execute", "edit ", "write ", "commit", "tool", "shell", "terminal",
                ],
            ) * 0.4)
                .clamp(0.0, 1.0)
        } else {
            keyword_density(
                &lower,
                &[
                    "agent",
                    "autonomous",
                    "multi-step",
                    "worktree",
                    "run ",
                    "execute",
                    "edit ",
                    "commit",
                    "test suite",
                ],
            )
        },
    };

    let dims = [
        signals.token_count,
        signals.code_presence,
        signals.reasoning_markers,
        signals.technical_terms,
        signals.creative_markers,
        signals.simple_indicators,
        signals.multi_step_patterns,
        signals.question_complexity,
        signals.imperative_verbs,
        signals.constraint_count,
        signals.output_format,
        signals.reference_complexity,
        signals.negation_complexity,
        signals.domain_specificity,
        signals.agentic_task,
    ];

    let raw_sum: f64 = dims.iter().zip(WEIGHTS.iter()).map(|(d, w)| d * w).sum();
    // Normalize into [0.0, 1.0]
    let weighted_score = ((raw_sum + 0.14) / 1.14).clamp(0.0, 1.0);

    let shape = classify_shape(&lower, input, estimated_tokens, &signals);
    let raw_tier = classify_prompt_tier(weighted_score, shape, estimated_tokens, &signals);
    let floor_tier = policy_floor(input.kind_hint);
    let tier = floor_tier.map_or(raw_tier, |floor| raw_tier.max(floor));
    let effort = effort_for_tier(tier);

    Stage1Result {
        tier,
        raw_tier,
        floor_tier,
        effort,
        shape,
        weighted_score,
        estimated_tokens,
        sample_truncated,
        signals,
    }
}

/// Map a [`RouterTier`] to its policy-capped [`RouterEffort`] (`<= High`).
pub fn effort_for_tier(tier: RouterTier) -> RouterEffort {
    match tier {
        RouterTier::Simple => RouterEffort::Low,
        RouterTier::Medium => RouterEffort::Medium,
        RouterTier::Complex | RouterTier::Reasoning => RouterEffort::High,
    }
}

fn keyword_density(text: &str, keywords: &[&str]) -> f64 {
    if text.is_empty() || keywords.is_empty() {
        return 0.0;
    }
    let hits = keywords.iter().filter(|kw| text.contains(**kw)).count();
    (hits as f64 / 4.0).clamp(0.0, 1.0)
}

fn simple_score(lower: &str, estimated_tokens: usize) -> f64 {
    let mut score: f64 = 0.0;
    if estimated_tokens < 40 {
        score += 0.45;
    } else if estimated_tokens < 100 {
        score += 0.2;
    }
    let simple_phrases = [
        "what is",
        "who is",
        "when did",
        "define ",
        "translate ",
        "summarize ",
        "hello",
        "hi ",
        "thanks",
        "yes or no",
        "quick question",
        "fix typo",
        "typo",
        "rename ",
        "format ",
        "readme",
        "comment",
        "changelog",
        "오타",
        "간단",
        "요약",
        "번역",
        "문서",
        "설명",
        "주석",
        "이름 변경",
    ];
    if simple_phrases.iter().any(|p| lower.contains(p)) {
        score += 0.45;
    }
    score.clamp(0.0, 1.0)
}

fn question_score(lower: &str) -> f64 {
    let q_marks = lower.matches('?').count();
    let multi_q = (q_marks as f64 / 3.0).clamp(0.0, 0.6);
    let deep_q = if lower.contains("how ") || lower.contains("why ") {
        0.4
    } else {
        0.0
    };
    (multi_q + deep_q).clamp(0.0, 1.0)
}

fn classify_shape(
    lower: &str,
    input: &SignalInput<'_>,
    estimated_tokens: usize,
    signals: &SignalDimensions,
) -> TaskShape {
    if input.has_vision {
        return TaskShape::Vision;
    }
    if estimated_tokens >= LONG_CONTEXT_TOKEN_THRESHOLD {
        return TaskShape::LongContext;
    }
    if input.structured_output && signals.code_presence < 0.3 {
        return TaskShape::Extraction;
    }
    if lower.contains("debug")
        || lower.contains("stack trace")
        || lower.contains("panic")
        || lower.contains("error:")
        || lower.contains("failing test")
    {
        return TaskShape::Debug;
    }
    if input.has_tools && signals.code_presence >= 0.25 {
        return TaskShape::CodeAgent;
    }
    if signals.reasoning_markers >= 0.5 && signals.code_presence < 0.3 {
        return TaskShape::Reasoning;
    }
    if input.has_tools {
        return TaskShape::ToolAgent;
    }
    if signals.code_presence >= 0.25 || signals.imperative_verbs >= 0.5 {
        return TaskShape::CodeEdit;
    }
    TaskShape::Chat
}

fn classify_prompt_tier(
    weighted_score: f64,
    shape: TaskShape,
    estimated_tokens: usize,
    signals: &SignalDimensions,
) -> RouterTier {
    if signals.reasoning_markers >= 0.65 || shape == TaskShape::Reasoning {
        return RouterTier::Reasoning;
    }
    if weighted_score >= 0.52
        || estimated_tokens >= LONG_CONTEXT_TOKEN_THRESHOLD
        || matches!(
            shape,
            TaskShape::CodeAgent | TaskShape::Debug | TaskShape::LongContext
        )
    {
        return RouterTier::Complex;
    }
    if weighted_score >= 0.28 || matches!(shape, TaskShape::CodeEdit | TaskShape::ToolAgent) {
        return RouterTier::Medium;
    }
    RouterTier::Simple
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn simple_prompt_routes_to_simple_low() {
        let res = score_stage1(&SignalInput {
            prompt: "What is the capital of France?",
            ..Default::default()
        });
        assert_eq!(res.raw_tier, RouterTier::Simple);
        assert_eq!(res.tier, RouterTier::Simple);
        assert_eq!(res.effort, RouterEffort::Low);
        assert_eq!(res.shape, TaskShape::Chat);
        assert!(!res.sample_truncated);
    }

    #[test]
    fn complex_code_agent_caps_effort_at_high() {
        let res = score_stage1(&SignalInput {
            prompt: "First analyze the deadlock in crates/oah-core/src/router/mod.rs, then implement a lock-free fix, run cargo test, and verify invariants.",
            has_tools: true,
            ..Default::default()
        });
        assert!(matches!(
            res.tier,
            RouterTier::Complex | RouterTier::Reasoning
        ));
        assert_eq!(res.effort, RouterEffort::High);
        assert_eq!(res.shape, TaskShape::CodeAgent);
    }

    #[test]
    fn effort_literal_vs_capped_requested() {
        assert_eq!(RouterEffort::parse_literal("low"), Some(RouterEffort::Low));
        assert_eq!(
            RouterEffort::parse_literal("medium"),
            Some(RouterEffort::Medium)
        );
        assert_eq!(
            RouterEffort::parse_literal("high"),
            Some(RouterEffort::High)
        );
        // Never invent high support from xhigh or max
        assert_eq!(RouterEffort::parse_literal("xhigh"), None);
        assert_eq!(RouterEffort::parse_literal("max"), None);
        // Only requested effort caps xhigh/max at high
        assert_eq!(
            RouterEffort::cap_requested("xhigh"),
            Some(RouterEffort::High)
        );
        assert_eq!(RouterEffort::cap_requested("max"), Some(RouterEffort::High));
        assert_eq!(RouterEffort::cap_requested("low"), Some(RouterEffort::Low));
    }

    #[test]
    fn kind_hint_is_a_policy_floor_not_an_unconditional_override() {
        let low = score_stage1(&SignalInput {
            prompt: "Fix typo in README.",
            kind_hint: Some("packet"),
            ..Default::default()
        });
        let high = score_stage1(&SignalInput {
            prompt: "First analyze the deadlock and race condition in crates/oah-core/src/router/mod.rs, prove lock invariants, evaluate architecture tradeoffs, and implement a fail-closed fix with cargo test.",
            kind_hint: Some("packet"),
            ..Default::default()
        });
        assert_eq!(low.raw_tier, RouterTier::Simple);
        assert_eq!(low.floor_tier, Some(RouterTier::Medium));
        assert_eq!(low.tier, RouterTier::Medium);
        assert_eq!(low.effort, RouterEffort::Medium);

        assert!(matches!(
            high.raw_tier,
            RouterTier::Complex | RouterTier::Reasoning
        ));
        assert!(matches!(
            high.tier,
            RouterTier::Complex | RouterTier::Reasoning
        ));
        assert_eq!(high.effort, RouterEffort::High);
        assert!(high.weighted_score > low.weighted_score);

        // Quick kind must NOT force a complex prompt down to Simple
        let complex_quick = score_stage1(&SignalInput {
            prompt: "Prove formal invariants and evaluate architecture tradeoffs for distributed lock-free migrations.",
            kind_hint: Some("quick"),
            ..Default::default()
        });
        assert_eq!(complex_quick.floor_tier, Some(RouterTier::Simple));
        assert_eq!(complex_quick.raw_tier, RouterTier::Reasoning);
        assert_eq!(complex_quick.tier, RouterTier::Reasoning);
    }

    #[test]
    fn one_mib_prompt_bounds_scan_window_and_preserves_long_context() {
        let one_mib = "😀".repeat(262_144); // 1 MiB UTF-8
        assert_eq!(one_mib.len(), 1024 * 1024);

        let start = Instant::now();
        let res = score_stage1(&SignalInput {
            prompt: &one_mib,
            ..Default::default()
        });
        let elapsed = start.elapsed();

        assert!(res.sample_truncated);
        assert_eq!(res.estimated_tokens, 262_144);
        assert_eq!(res.shape, TaskShape::LongContext);
        assert_eq!(res.tier, RouterTier::Complex);
        assert_eq!(res.effort, RouterEffort::High);
        // Bounded scan remains fast even in debug builds
        assert!(
            elapsed.as_millis() < 250,
            "bounded scan took unexpectedly long: {elapsed:?}"
        );
    }

    #[test]
    fn concise_en_and_ko_typo_or_docs_prompts_route_to_low_effort() {
        for prompt in [
            "Fix typo in README",
            "README 오타 간단히 수정해줘",
            "간단 요약해줘",
        ] {
            let res = score_stage1(&SignalInput {
                prompt,
                ..Default::default()
            });
            assert_eq!(res.tier, RouterTier::Simple, "prompt={prompt}");
            assert_eq!(res.effort, RouterEffort::Low, "prompt={prompt}");
        }
    }
}
