use oah_core::Coded;
use std::{ascii, fmt};

const KIND_SCORES: &[(&str, u8)] = &[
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
const INTENSITY_SCORES: &[(&str, u8)] = &[("low", 0), ("medium", 1), ("high", 2), ("max", 3)];
const REASONING_SCORES: &[(&str, u8)] = &[
    ("low", 0),
    ("medium", 1),
    ("high", 2),
    ("xhigh", 3),
    ("max", 4),
];
const RISK_SCORES: &[(&str, u8)] = &[("low", 0), ("normal", 0), ("high", 2), ("critical", 4)];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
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

#[derive(Clone, Copy, Debug)]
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
            argument_label(&self.value),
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

fn argument_label(value: &str) -> String {
    // shortcut: ASCII repr parity, match Python's Unicode profile before public recommend uses this error.
    if !value.is_ascii() {
        return format!("{value:?}");
    }
    let quote = if value.contains('\'') && !value.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut label = String::from(quote);
    for byte in value.bytes() {
        let character = char::from(byte);
        match character {
            '\'' | '"' => {
                if character == quote {
                    label.push('\\');
                }
                label.push(character);
            }
            _ => label.extend(ascii::escape_default(byte).map(char::from)),
        }
    }
    label.push(quote);
    label
}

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
