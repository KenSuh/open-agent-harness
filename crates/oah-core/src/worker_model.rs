use crate::{
    worker_scoring::{Choice, Profile, ScoreSet, ScoringError, choose},
    worker_tier::Tier,
};
use oah_core::Coded;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

const OLD_CLAUDE_ORDER: [&str; 3] = ["opus", "sonnet", "haiku"];

pub(crate) fn old_order(engine: &str, order: &[&str]) -> bool {
    engine == "claude" && order == OLD_CLAUDE_ORDER
}

pub struct CatalogModel<'a> {
    pub name: &'a str,
    pub listed: bool,
}

pub struct ExplicitModelInput<'a> {
    pub engine: &'a str,
    pub tier: Tier,
    pub pin: &'a str,
    pub catalog: Option<&'a [CatalogModel<'a>]>,
    pub tier_pools: &'a BTreeMap<&'a str, &'a [&'a str]>,
    pub quality_order: &'a [&'a str],
    pub allowed: &'a [&'a str],
}

pub struct ModelInput<'a, 'scores> {
    pub explicit: ExplicitModelInput<'a>,
    /// Candidates already prepared by the caller, in benchmark units.
    pub scores: Option<&'scores ScoreSet<'a>>,
    pub floor: Tier,
    pub profile: Profile,
}

#[derive(Debug, PartialEq)]
pub enum ModelSelection<'a> {
    /// The resolution stage still has to validate the pin's requested effort, floor and cap.
    ProvisionalPin(&'a str),
    Pool(&'a str),
    QualityOrder(&'a str),
    Scored(Choice<'a>),
}

impl<'a> ModelSelection<'a> {
    pub fn model_and_source(&self) -> (&'a str, &'static str) {
        match self {
            Self::ProvisionalPin(model) => (model, "pin"),
            Self::Pool(model) => (model, "pool"),
            Self::QualityOrder(model) => (model, "quality_order"),
            Self::Scored(choice) => (choice.model, "scored"),
        }
    }
}

#[derive(Debug)]
pub enum SelectionError<'a> {
    CatalogUnavailable {
        engine: &'a str,
        tier: Tier,
    },
    PoolUnavailable {
        engine: &'a str,
        tier: Tier,
        listed: BTreeSet<&'a str>,
    },
    PoolNotRunnable {
        engine: &'a str,
        tier: Tier,
    },
    QualityOrderNotRunnable {
        engine: &'a str,
    },
    Scoring(ScoringError),
}

impl SelectionError<'_> {
    pub fn is_floor_unmet(&self) -> bool {
        matches!(
            self,
            Self::PoolNotRunnable { .. }
                | Self::QualityOrderNotRunnable { .. }
                | Self::Scoring(ScoringError::FloorUnmet(_))
        )
    }
}

impl Coded for SelectionError<'_> {
    fn code(&self) -> &'static str {
        match self {
            Self::CatalogUnavailable { .. } => "OAH_MODEL_CATALOG_UNAVAILABLE",
            Self::Scoring(error) => error.code(),
            _ => "OAH_MODEL_UNRESOLVED",
        }
    }

    fn message(&self) -> String {
        match self {
            Self::CatalogUnavailable { engine, tier } => format!(
                "oah has no list of {engine} models, so nothing can be chosen for tier {tier}. Run the \
                 {engine} CLI once so it refreshes its model list, then `oah models --refresh`, or set {} \
                 in .oah/config.toml",
                pin_line(engine, *tier),
                tier = tier.as_str()
            ),
            Self::PoolUnavailable {
                engine,
                tier,
                listed,
            } => format!(
                "[engines.{engine}.tier_pools] {tier} names no model the {engine} CLI lists and \
                 allowed_models permits (it lists: {}). Fix that pool in .oah/config.toml, or set {}",
                listed.iter().copied().collect::<Vec<_>>().join(", "),
                pin_line(engine, *tier),
                tier = tier.as_str()
            ),
            Self::PoolNotRunnable { engine, tier } => format!(
                "no model in [engines.{engine}.tier_pools] {} is runnable; change its tier effort \
                 or effort_caps in .oah/config.toml",
                tier.as_str()
            ),
            Self::QualityOrderNotRunnable { engine } => format!(
                "no model in [engines.{engine}] quality_order is runnable; change its tier effort \
                 or effort_caps in .oah/config.toml"
            ),
            Self::Scoring(error) => error.message(),
        }
    }
}

impl fmt::Display for SelectionError<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for SelectionError<'_> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Scoring(error) => Some(error),
            _ => None,
        }
    }
}

fn pin_line(engine: &str, tier: Tier) -> String {
    format!(
        "[engines.{engine}.tiers] {} = {{ model = \"<model>\" }}",
        tier.as_str()
    )
}

pub fn select_explicit<'a>(
    input: &ExplicitModelInput<'a>,
    mut effort_rules: Option<&mut dyn FnMut(&str) -> bool>,
) -> Result<Option<ModelSelection<'a>>, SelectionError<'a>> {
    let &ExplicitModelInput {
        engine,
        tier,
        pin,
        catalog,
        tier_pools,
        quality_order,
        allowed,
    } = input;
    if !pin.is_empty() {
        return Ok(Some(ModelSelection::ProvisionalPin(pin)));
    }

    let listed: BTreeSet<_> = catalog
        .unwrap_or_default()
        .iter()
        .filter(|model| model.listed)
        .map(|model| model.name)
        .collect();
    if listed.is_empty() {
        return Err(SelectionError::CatalogUnavailable { engine, tier });
    }
    let usable =
        |&name: &&str| listed.contains(name) && (allowed.is_empty() || allowed.contains(&name));
    let runnable = |&name: &&str| effort_rules.as_mut().is_none_or(|check| check(name));

    if let Some(pool) = tier_pools
        .get(tier.as_str())
        .filter(|pool| !pool.is_empty())
    {
        let mut named = pool.iter().copied().filter(usable).peekable();
        if named.peek().is_none() {
            return Err(SelectionError::PoolUnavailable {
                engine,
                tier,
                listed,
            });
        }
        let runnable_names: Vec<_> = named.filter(runnable).collect();
        return runnable_names
            .first()
            .copied()
            .map(ModelSelection::Pool)
            .ok_or(SelectionError::PoolNotRunnable { engine, tier })
            .map(Some);
    }

    if old_order(engine, quality_order) {
        return Ok(None);
    }
    let mut order = quality_order.iter().copied().filter(usable).peekable();
    if order.peek().is_none() {
        return Ok(None);
    }
    let runnable_order: Vec<_> = order.filter(runnable).collect();
    let model = match (tier, runnable_order.as_slice()) {
        (Tier::Low, [.., last]) => *last,
        (Tier::Medium, [_, second, ..]) => *second,
        (_, [first, ..]) => *first,
        _ => return Err(SelectionError::QualityOrderNotRunnable { engine }),
    };
    Ok(Some(ModelSelection::QualityOrder(model)))
}

pub fn map_tier<'a>(
    input: ModelInput<'a, '_>,
    mut effort_rules: Option<&mut dyn FnMut(&str) -> bool>,
) -> Result<ModelSelection<'a>, SelectionError<'a>> {
    let explicit_effort = effort_rules
        .as_mut()
        .map(|check| check as &mut dyn FnMut(&str) -> bool);
    if let Some(selection) = select_explicit(&input.explicit, explicit_effort)? {
        return Ok(selection);
    }

    let ExplicitModelInput { engine, tier, .. } = input.explicit;
    let scores = input.scores.ok_or_else(|| {
        SelectionError::Scoring(ScoringError::NoScores(format!(
            "no benchmark scores are available for {engine}; run `oah doctor`, or set {} in .oah/config.toml",
            pin_line(engine, tier)
        )))
    })?;
    choose(scores, tier, input.floor, input.profile, effort_rules)
        .map(ModelSelection::Scored)
        .map_err(SelectionError::Scoring)
}
