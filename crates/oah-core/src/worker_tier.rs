use oah_core::{Coded, intent::python_repr};
use serde::{Deserialize, Serialize};
use std::fmt;

pub const KIND_SCORES: &[(&str, u8)] = &[
    ("quick", 1),
    ("docs", 1),
    ("research", 1),
    ("review", 2),
    ("implementation", 2),
    ("refactor", 2),
    ("broad-audit", 2),
    ("packet", 2),
    ("adversarial-review", 3),
    ("migration", 3),
    ("security", 3),
    ("high-risk-review", 3),
    ("design", 3),
];
pub const INTENSITY_SCORES: &[(&str, u8)] = &[("low", 0), ("medium", 1), ("high", 2), ("max", 3)];
pub const REASONING_SCORES: &[(&str, u8)] = &[
    ("low", 0),
    ("medium", 1),
    ("high", 2),
    ("xhigh", 3),
    ("max", 4),
];
pub const RISK_SCORES: &[(&str, u8)] = &[("low", 0), ("normal", 0), ("high", 2), ("critical", 4)];

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Low,
    Medium,
    High,
    Max,
}

impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Max => "max",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Axes<'a> {
    pub kind: &'a str,
    pub intensity: &'a str,
    pub reasoning: &'a str,
    pub risk: &'a str,
}

#[derive(Debug)]
pub struct Recommendation {
    pub score: u8,
    pub base: Tier,
    pub tier: Tier,
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct ScoredAxisValues {
    pub kind: String,
    pub intensity: String,
    pub reasoning: String,
    pub risk: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct ScoredAxes {
    pub axes: ScoredAxisValues,
    pub reasons: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug)]
pub struct UnknownStage(pub String);

impl Coded for UnknownStage {
    fn code(&self) -> &'static str {
        "OAH_STAGE_UNKNOWN"
    }
    fn message(&self) -> String {
        format!(
            "stage {} is not known; use one of: initial, review, correction",
            python_repr(&self.0)
        )
    }
}

impl fmt::Display for UnknownStage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.message())
    }
}
impl std::error::Error for UnknownStage {}

const DOC_SUFFIXES: &[&str] = &[".md", ".markdown", ".txt", ".rst", ".adoc"];
const RISK_TOKENS: &[&str] = &[
    "auth", "oauth", "authn", "authz", "billing", "payment", "payments", "security",
];

fn risk_reason(path: &str) -> Option<String> {
    let normalized = path.replace('\\', "/").to_lowercase();
    let parts: Vec<_> = normalized
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        return None;
    }
    let label = if parts.len() >= 2 && parts[0] == ".github" && parts[1] == "workflows" {
        Some("workflow")
    } else if parts[..parts.len().saturating_sub(1)].contains(&"migrations")
        || parts.last() == Some(&"migrations")
    {
        Some("migration")
    } else if parts.last().is_some_and(|part| part.ends_with(".sql")) {
        Some("SQL")
    } else {
        let mut first_hit = None;
        for part in &parts {
            let tokens: Vec<_> = part
                .split(|ch: char| !ch.is_ascii_alphanumeric())
                .filter(|token| !token.is_empty())
                .collect();
            let mut hits: Vec<_> = RISK_TOKENS
                .iter()
                .copied()
                .filter(|token| tokens.contains(token))
                .collect();
            hits.sort_unstable();
            if let Some(hit) = hits.first() {
                first_hit = Some(*hit);
                break;
            }
        }
        first_hit
    }?;
    Some(format!("risk path {path} ({label})"))
}

pub fn score_axes(
    stage: &str,
    kind: Option<&str>,
    scope: &[&str],
    overrides: &[(&str, &str)],
) -> Result<ScoredAxes, UnknownStage> {
    let kind = kind.filter(|value| !value.is_empty());
    let stage_kind = match stage {
        "initial" | "correction" => "implementation",
        "review" => "review",
        _ => return Err(UnknownStage(stage.to_owned())),
    };
    let actual_kind = kind.unwrap_or(stage_kind);
    let mut reasons = vec![kind.map_or_else(
        || format!("kind {stage_kind} from stage {stage}"),
        |value| format!("kind {value} given explicitly"),
    )];
    let mut warnings = Vec::new();
    let paths: Vec<_> = scope
        .iter()
        .copied()
        .filter(|path| !path.is_empty())
        .collect();
    let (intensity, mut reasoning) = if paths.is_empty() {
        warnings.push("OAH_SCOPE_EMPTY: this task has no Scope paths, so difficulty was scored without file kinds; add paths to the packet's ## Scope or the lease, or pass --tier".to_owned());
        reasons.push("intensity low: empty scope".to_owned());
        reasons.push("reasoning medium: empty scope".to_owned());
        ("low", "medium")
    } else if paths.contains(&"repo") {
        reasons.push("intensity high: scope is the whole repository".to_owned());
        reasons.push("reasoning medium: scope is the whole repository".to_owned());
        ("high", "medium")
    } else {
        let count = paths.len();
        let intensity = if count >= 13 {
            "high"
        } else if count >= 4 {
            "medium"
        } else {
            "low"
        };
        reasons.push(format!("intensity {intensity}: {count} scope path(s)"));
        let docs_only = paths.iter().all(|path| {
            let path = path.to_lowercase();
            DOC_SUFFIXES.iter().any(|suffix| path.ends_with(suffix))
        });
        let reasoning = if docs_only { "low" } else { "medium" };
        reasons.push(format!(
            "reasoning {reasoning}: {}",
            if docs_only {
                "documents only"
            } else {
                "code or other files"
            }
        ));
        (intensity, reasoning)
    };
    let mut risk = "normal";
    for path in &paths {
        if let Some(reason) = risk_reason(path) {
            risk = "high";
            if REASONING_SCORES
                .iter()
                .find(|&&(name, _)| name == reasoning)
                .map(|&(_, score)| score)
                .unwrap_or(0)
                < 2
            {
                reasoning = "high";
            }
            reasons.push(reason);
        }
    }
    let mut values = ScoredAxisValues {
        kind: actual_kind.to_owned(),
        intensity: intensity.to_owned(),
        reasoning: reasoning.to_owned(),
        risk: risk.to_owned(),
    };
    for &(axis, value) in overrides {
        match axis {
            "kind" => values.kind = value.to_owned(),
            "intensity" => values.intensity = value.to_owned(),
            "reasoning" => values.reasoning = value.to_owned(),
            "risk" => values.risk = value.to_owned(),
            _ => continue,
        }
        reasons.push(format!("{axis} {value}: given explicitly"));
    }
    Ok(ScoredAxes {
        axes: values,
        reasons,
        warnings,
    })
}

#[derive(Debug)]
pub struct InvalidAxis {
    pub flag: &'static str,
    pub value: String,
    choices: Vec<&'static str>,
}

impl Coded for InvalidAxis {
    fn code(&self) -> &'static str {
        "OAH_RECOMMEND_INVALID"
    }

    fn message(&self) -> String {
        format!(
            "{} {} is not a known value; use one of: {}",
            self.flag,
            python_repr(&self.value),
            self.choices.join(", ")
        )
    }
}

impl fmt::Display for InvalidAxis {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for InvalidAxis {}

fn axis_score(
    flag: &'static str,
    value: &str,
    table: &[(&'static str, u8)],
) -> Result<u8, InvalidAxis> {
    table
        .iter()
        .find_map(|&(name, score)| (name == value).then_some(score))
        .ok_or_else(|| InvalidAxis {
            flag,
            value: value.to_owned(),
            choices: table.iter().map(|&(name, _)| name).collect(),
        })
}

pub fn floor_tier(kind: &str) -> Tier {
    match kind {
        "broad-audit" | "migration" | "security" | "high-risk-review" | "design" => Tier::High,
        "research" | "review" | "implementation" | "refactor" | "adversarial-review" | "packet" => {
            Tier::Medium
        }
        _ => Tier::Low,
    }
}

fn base_tier(axes: Axes<'_>, score: u8) -> (Tier, Vec<String>) {
    let rules = [
        (
            Tier::Max,
            8,
            [
                (axes.risk == "critical", "risk", axes.risk),
                (axes.reasoning == "max", "reasoning", axes.reasoning),
            ],
        ),
        (
            Tier::High,
            6,
            [
                (axes.risk == "high", "risk", axes.risk),
                (axes.intensity == "max", "intensity", axes.intensity),
            ],
        ),
        (
            Tier::Medium,
            3,
            [
                (axes.intensity == "high", "intensity", axes.intensity),
                (
                    matches!(axes.reasoning, "high" | "xhigh"),
                    "reasoning",
                    axes.reasoning,
                ),
            ],
        ),
    ];
    for (base, threshold, triggers) in rules {
        let name = base.as_str();
        let mut reasons: Vec<_> = triggers
            .into_iter()
            .filter(|(applies, _, _)| *applies)
            .map(|(_, axis, value)| format!("base {name}: {axis} {value}"))
            .collect();
        if score >= threshold {
            reasons.push(format!("base {name}: score {score} >= {threshold}"));
        }
        if !reasons.is_empty() {
            return (base, reasons);
        }
    }
    (Tier::Low, vec!["base low".to_owned()])
}

pub fn recommend(axes: Axes<'_>) -> Result<Recommendation, InvalidAxis> {
    let score = axis_score("--kind", axes.kind, KIND_SCORES)?
        + axis_score("--intensity", axes.intensity, INTENSITY_SCORES)?
        + axis_score("--reasoning", axes.reasoning, REASONING_SCORES)?
        + axis_score("--risk", axes.risk, RISK_SCORES)?;

    let (base, mut reasons) = base_tier(axes, score);
    let intensity_lift = match axes.intensity {
        "medium" => Tier::Medium,
        "high" => Tier::High,
        "max" => Tier::Max,
        _ => Tier::Low,
    };
    let reasoning_lift = match axes.reasoning {
        "high" | "xhigh" => Tier::High,
        "max" => Tier::Max,
        _ => Tier::Low,
    };
    let mut tier = base;
    for (rule, axis, value, minimum) in [
        ("lift", "intensity", axes.intensity, intensity_lift),
        ("lift", "reasoning", axes.reasoning, reasoning_lift),
        ("floor", "kind", axes.kind, floor_tier(axes.kind)),
    ] {
        if minimum != Tier::Low {
            tier = tier.max(minimum);
            reasons.push(format!("{rule} {}: {axis} {value}", minimum.as_str()));
        }
    }
    Ok(Recommendation {
        score,
        base,
        tier,
        reasons,
    })
}
