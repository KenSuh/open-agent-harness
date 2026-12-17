use crate::worker_tier::Tier;
use oah_core::Coded;
use std::fmt;

const TOP_STEP: u8 = Tier::Max as u8;
const MARGIN: f64 = 0.02;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Performance,
    Balanced,
    Efficient,
}

pub struct Scored<'a> {
    pub model: &'a str,
    pub score: f64,
    // A known price can be positive infinity after aggregation.
    pub cost: Option<f64>,
}

/// Pass finite model scores and scale endpoints in their original units, 0–100 for the
/// released `score_set`. If supplied, the scale must be ordered from lowest to highest.
/// Costs are absent or nonnegative, including positive infinity.
pub struct ScoreSet<'a> {
    pub engine: &'a str,
    pub source: &'a str,
    /// Models in the order in which the usability predicate checks them.
    pub models: &'a [Scored<'a>],
    pub failure: &'a str,
    pub scale: Option<(f64, f64)>,
}

#[derive(Debug, PartialEq)]
pub struct Choice<'a> {
    pub model: &'a str,
    pub step: u8,
    pub floor_step: u8,
    pub required: f64,
    pub source: &'a str,
    pub lowest_step: u8,
}

#[derive(Debug)]
pub enum ScoringError {
    NoScores(String),
    FloorUnmet(String),
}

impl Coded for ScoringError {
    fn code(&self) -> &'static str {
        match self {
            Self::NoScores(_) => "OAH_MODEL_NO_SCORES",
            Self::FloorUnmet(_) => "OAH_MODEL_UNRESOLVED",
        }
    }

    fn message(&self) -> String {
        match self {
            Self::NoScores(message) | Self::FloorUnmet(message) => message.clone(),
        }
    }
}

impl fmt::Display for ScoringError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for ScoringError {}

pub(crate) fn no_scores(engine: &str, failure: &str) -> ScoringError {
    let message = if failure.is_empty() {
        format!(
            "no scores are available for {engine}; pin a model with [engines.{engine}.tiers] \
             <tier> = {{ model = \"<model>\" }} in .oah/config.toml"
        )
    } else {
        failure.to_owned()
    };
    ScoringError::NoScores(message)
}

pub(crate) fn score_bounds(
    scale: Option<(f64, f64)>,
    mut active_scores: impl Iterator<Item = f64>,
) -> Option<(f64, f64)> {
    scale.or_else(|| {
        let first = active_scores.next()?;
        // Python keeps the first endpoint on a tie, including equal signed zeros.
        Some(active_scores.fold((first, first), |(low, high), score| {
            (
                if score < low { score } else { low },
                if score > high { score } else { high },
            )
        }))
    })
}

pub(crate) fn required_score((lowest, highest): (f64, f64), step: u8) -> f64 {
    if step >= TOP_STEP {
        highest
    } else {
        lowest + f64::from(step) / f64::from(TOP_STEP) * (highest - lowest)
    }
}

fn price(model: &Scored<'_>) -> (bool, f64) {
    (model.cost.is_none(), model.cost.unwrap_or(0.0))
}

fn value(model: &Scored<'_>) -> f64 {
    match model.cost {
        None => -1.0,
        Some(cost) if cost > 0.0 => model.score / cost,
        Some(_) => f64::INFINITY,
    }
}

fn min_by_key<T, K: PartialOrd>(
    items: impl Iterator<Item = T>,
    key: impl Fn(&T) -> K,
) -> Option<T> {
    items
        .map(|item| (key(&item), item))
        .min_by(|(a, _), (b, _)| {
            a.partial_cmp(b)
                .expect("keys from valid scores and costs cannot contain NaN")
        })
        .map(|(_, item)| item)
}

/// Selects a model using the requested tier, floor, and profile.
///
/// The returned [`Choice::required`] and any score in a floor diagnostic use the input units.
///
/// # Errors
/// Returns [`ScoringError::NoScores`] for an empty set or [`ScoringError::FloorUnmet`]
/// when no usable model reaches the floor.
pub fn choose<'a>(
    scores: &ScoreSet<'a>,
    tier: Tier,
    floor: Tier,
    profile: Profile,
    usable: Option<&mut dyn FnMut(&str) -> bool>,
) -> Result<Choice<'a>, ScoringError> {
    let floor_step = floor as u8;
    let offset = u8::from(profile == Profile::Performance);
    let step = (tier as u8 + offset).min(TOP_STEP).max(floor_step);
    pick_at_step(scores, step, floor, profile, usable)
}

pub(crate) fn pick_at_step<'a>(
    scores: &ScoreSet<'a>,
    step: u8,
    floor: Tier,
    profile: Profile,
    usable: Option<&mut dyn FnMut(&str) -> bool>,
) -> Result<Choice<'a>, ScoringError> {
    let engine = scores.engine;
    if scores.models.is_empty() {
        return Err(no_scores(engine, scores.failure));
    }
    let bounds = score_bounds(scores.scale, scores.models.iter().map(|model| model.score))
        .expect("at least one active score supplies bounds");
    let floor_step = floor as u8;
    let floor_name = floor.as_str();
    let floor_score = required_score(bounds, floor_step);
    let lowest_step = if profile == Profile::Efficient {
        step.saturating_sub(1).max(floor_step)
    } else {
        step
    };
    let slack = if profile == Profile::Performance {
        0.0
    } else {
        MARGIN * (bounds.1 - bounds.0)
    };

    let mut meets_floor: Vec<_> = scores
        .models
        .iter()
        .filter(|model| floor_step == 0 || model.score >= floor_score)
        .collect();
    if meets_floor.is_empty() {
        return Err(ScoringError::FloorUnmet(format!(
            "no model the {engine} CLI lists and allowed_models permits reaches the {floor_name} \
             floor, which needs a score of {floor_score:.1}, so nothing was launched or spent. \
             Widen [engines.{engine}] allowed_models in .oah/config.toml, or update the CLI if \
             it lists no stronger model; `oah models` shows each model's score"
        )));
    }
    if let Some(usable) = usable {
        meets_floor.retain(|model| usable(model.model));
    }
    if meets_floor.is_empty() {
        return Err(ScoringError::FloorUnmet(format!(
            "no model reaching the {floor_name} floor is runnable; nothing was launched or spent. \
             Change [engines.{engine}.tiers] effort or [engines.{engine}.effort_caps] in \
             .oah/config.toml, or widen allowed_models; `oah models` shows why each model was left out"
        )));
    }

    let required = required_score(bounds, lowest_step);
    let fits = meets_floor
        .iter()
        .copied()
        .filter(|model| lowest_step == 0 || model.score >= required - slack);
    let best = if profile == Profile::Efficient {
        min_by_key(fits, |model| {
            (-value(model), model.score, price(model), model.model)
        })
    } else {
        min_by_key(fits, |model| (price(model), model.score, model.model))
    }
    .or_else(|| {
        min_by_key(meets_floor.into_iter(), |model| {
            (-model.score, price(model), model.model)
        })
    })
    .expect("there is a runnable model meeting the floor");

    Ok(Choice {
        model: best.model,
        step,
        floor_step,
        required,
        source: scores.source,
        lowest_step,
    })
}
