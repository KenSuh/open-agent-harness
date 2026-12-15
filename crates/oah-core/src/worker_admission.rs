use crate::{
    worker_effort::{Runnable, runnable},
    worker_scoring::{Profile, no_scores, required_score, score_bounds},
    worker_tier::Tier,
};
use oah_core::Coded;
use std::{cmp::Ordering, fmt};

const BELOW_FLOOR: &str = "OAH_MODEL_BELOW_FLOOR";

#[derive(Clone, Copy)]
pub enum ModelMetadata<'a> {
    Absent,
    Listed(&'a [&'a str]),
    Hidden(&'a [&'a str]),
}

pub struct ModelScore<'a> {
    pub model: &'a str,
    pub family: &'a str,
    pub score: f64,
}

#[derive(Clone, Copy, Default)]
pub struct ScoreEvidence<'a> {
    pub active: &'a [ModelScore<'a>],
    pub retired: &'a [ModelScore<'a>],
    /// Preserve the fixed scale even when the catalog or allowlist leaves no active scores.
    pub scale: Option<(f64, f64)>,
    pub selected_superseded: bool,
    pub source: &'a str,
    pub date: &'a str,
    pub credit: &'a str,
    pub failure: &'a str,
}

#[derive(Clone, Copy)]
pub struct AdmissionInput<'a> {
    pub engine: &'a str,
    pub model: &'a str,
    pub model_source: &'a str,
    pub launch_effort: &'a str,
    pub stage: Option<&'a str>,
    pub tier: Tier,
    pub floor_tier: Tier,
    pub floor_effort: &'a str,
    pub effort_cap: Option<&'a str>,
    /// Whether the caller has a nonempty, checked catalog without a refresh failure.
    pub catalog_fresh: bool,
    pub model_metadata: ModelMetadata<'a>,
    pub profile: Profile,
    pub scores: ScoreEvidence<'a>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Admission<'a> {
    pub family: Option<&'a str>,
    pub floor_tier: Tier,
    pub floor_checked: bool,
    pub profile: &'static str,
    pub score_source: Option<&'a str>,
    pub score_date: Option<&'a str>,
    pub score_credit: Option<&'a str>,
    pub warnings: Vec<String>,
}

#[derive(Debug)]
pub struct AdmissionError {
    code: &'static str,
    message: String,
}

impl Coded for AdmissionError {
    fn code(&self) -> &'static str {
        self.code
    }

    fn message(&self) -> String {
        self.message.clone()
    }
}

impl fmt::Display for AdmissionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for AdmissionError {}

pub(crate) fn shown(model: &str) -> &str {
    if let [first, rest @ ..] = model.as_bytes()
        && first.is_ascii_alphanumeric()
        && rest.len() <= 127
        && rest
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(byte))
    {
        model
    } else {
        "this model"
    }
}

fn review_floor_checked(
    input: &AdmissionInput<'_>,
    score: Option<f64>,
    comparable: bool,
    warnings: &mut Vec<String>,
) -> Result<bool, AdmissionError> {
    let floor = input.floor_tier.as_str();
    let model = shown(input.model);
    let next_step = format!(
        "Nothing was launched or spent. Use a tier of {floor} or higher, or change the pin, pool, \
         quality_order or allowed_models in .oah/config.toml; `oah models` shows each model's score"
    );
    if input.tier < input.floor_tier {
        return Err(AdmissionError {
            code: BELOW_FLOOR,
            message: format!(
                "tier {} is below the {floor} floor of this review. {next_step}",
                input.tier.as_str()
            ),
        });
    }
    // The lowest tier has no score threshold, even for a retired score below the scale.
    if let Some(value) = score
        && input.floor_tier != Tier::Low
    {
        let bounds = score_bounds(
            input.scores.scale,
            input.scores.active.iter().map(|m| m.score),
        )
        .ok_or_else(|| {
            let error = no_scores(input.engine, input.scores.failure);
            AdmissionError {
                code: error.code(),
                message: error.message(),
            }
        })?;
        let required = required_score(bounds, input.floor_tier as u8);
        if !matches!(
            value.partial_cmp(&required),
            Some(Ordering::Equal | Ordering::Greater)
        ) {
            return Err(AdmissionError {
                code: BELOW_FLOOR,
                message: format!(
                    "{model} scores {value:.1}, below the {required:.1} the {floor} floor of this \
                     review needs. {next_step}"
                ),
            });
        }
    }
    if score.is_none() || !comparable {
        warnings.push(format!(
            "OAH_MODEL_FLOOR_UNCHECKED: {model} has no score or an effort oah cannot rank, so the \
             {floor} floor of this review was not checked; the receipt says so. Run `oah models` to \
             see the scored models, or name one in .oah/config.toml"
        ));
        return Ok(false);
    }
    Ok(true)
}

/// Pass the effective floor and validated scores and scale in their original benchmark units.
pub fn check_admission(input: AdmissionInput<'_>) -> Result<Admission<'_>, AdmissionError> {
    let engine = input.engine;
    let pin = input.model_source == "pin";
    let review = input.stage == Some("review");
    let model = shown(input.model);
    let levels = match input.model_metadata {
        ModelMetadata::Absent if engine == "codex" && pin && input.catalog_fresh => {
            return Err(AdmissionError {
                code: "OAH_MODEL_NOT_LISTED",
                message: format!(
                    "the codex CLI no longer lists {model}, the model pinned for this tier, so \
                     nothing was launched or spent. Run `oah models` to see the listed models, \
                     then change the pin in .oah/config.toml"
                ),
            });
        }
        ModelMetadata::Absent => &[],
        ModelMetadata::Listed(levels) | ModelMetadata::Hidden(levels) => levels,
    };
    let comparable = match runnable(
        levels,
        input.launch_effort,
        input.floor_effort,
        input.effort_cap,
    ) {
        Runnable::Launch { launch, comparable } if launch == input.launch_effort => Ok(comparable),
        Runnable::Launch { .. } => Err("above-cap"),
        Runnable::Unsupported => Err("unsupported"),
        Runnable::CapBelowFloor => Err("cap-below-floor"),
    }
    .map_err(|reason| AdmissionError {
        code: if pin {
            "OAH_CONFIG_INVALID"
        } else if review {
            BELOW_FLOOR
        } else {
            "OAH_MODEL_UNRESOLVED"
        },
        message: format!(
            "{model} effort {} cannot meet the {} floor effort or effort_caps ({reason}); change \
             [engines.{engine}.tiers] effort or [engines.{engine}.effort_caps] in .oah/config.toml",
            input.launch_effort,
            input.floor_tier.as_str()
        ),
    })?;

    let scores = input.scores;
    let found = scores
        .active
        .iter()
        .chain(scores.retired)
        .find(|m| m.model == input.model);
    let mut warnings = Vec::new();
    if scores.selected_superseded {
        let newer = found
            .and_then(|old| scores.active.iter().find(|item| item.family == old.family))
            .map(|item| format!(" {} is the newer generation.", shown(item.model)))
            .unwrap_or_default();
        warnings.push(format!(
            "OAH_MODEL_SUPERSEDED: {model} was named in .oah/config.toml, so it runs, but it is \
             superseded.{newer} Run `oah models`, and change that line when you choose to"
        ));
    }
    let floor_checked =
        review && review_floor_checked(&input, found.map(|m| m.score), comparable, &mut warnings)?;
    let [source, date, credit] =
        [scores.source, scores.date, scores.credit].map(|text| (!text.is_empty()).then_some(text));
    Ok(Admission {
        family: found.map(|m| m.family),
        floor_tier: input.floor_tier,
        floor_checked,
        profile: match input.profile {
            Profile::Performance => "performance",
            Profile::Balanced => "balanced",
            Profile::Efficient => "efficient",
        },
        score_source: source,
        score_date: date,
        score_credit: credit,
        warnings,
    })
}
