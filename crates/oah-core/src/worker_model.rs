use oah_core::Coded;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

const OLD_CLAUDE_ORDER: [&str; 3] = ["opus", "sonnet", "haiku"];

pub struct CatalogModel<'a> {
    pub name: &'a str,
    pub listed: bool,
}

pub struct ExplicitModelInput<'a> {
    pub engine: &'a str,
    pub tier: &'a str,
    pub pin: &'a str,
    pub catalog: Option<&'a [CatalogModel<'a>]>,
    pub tier_pools: &'a BTreeMap<&'a str, &'a [&'a str]>,
    pub quality_order: &'a [&'a str],
    pub allowed: &'a [&'a str],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelSelection<'a> {
    /// The resolution stage still has to validate the pin's requested effort, floor and cap.
    ProvisionalPin(&'a str),
    Pool(&'a str),
    QualityOrder(&'a str),
    NeedsScoring,
}

impl<'a> ModelSelection<'a> {
    pub fn model_and_source(self) -> Option<(&'a str, &'static str)> {
        match self {
            Self::ProvisionalPin(model) => Some((model, "pin")),
            Self::Pool(model) => Some((model, "pool")),
            Self::QualityOrder(model) => Some((model, "quality_order")),
            Self::NeedsScoring => None,
        }
    }
}

#[derive(Debug)]
pub enum SelectionError<'a> {
    CatalogUnavailable {
        engine: &'a str,
        tier: &'a str,
    },
    PoolUnavailable {
        engine: &'a str,
        tier: &'a str,
        listed: BTreeSet<&'a str>,
    },
    PoolNotRunnable {
        engine: &'a str,
        tier: &'a str,
    },
    QualityOrderNotRunnable {
        engine: &'a str,
    },
}

impl SelectionError<'_> {
    pub fn is_floor_unmet(&self) -> bool {
        matches!(
            self,
            Self::PoolNotRunnable { .. } | Self::QualityOrderNotRunnable { .. }
        )
    }
}

impl Coded for SelectionError<'_> {
    fn code(&self) -> &'static str {
        match self {
            Self::CatalogUnavailable { .. } => "OAH_MODEL_CATALOG_UNAVAILABLE",
            _ => "OAH_MODEL_UNRESOLVED",
        }
    }

    fn message(&self) -> String {
        match self {
            Self::CatalogUnavailable { engine, tier } => format!(
                "oah has no list of {engine} models, so nothing can be chosen for tier {tier}. Run the \
                 {engine} CLI once so it refreshes its model list, then `oah models --refresh`, or set {} \
                 in .oah/config.toml",
                pin_line(engine, tier)
            ),
            Self::PoolUnavailable {
                engine,
                tier,
                listed,
            } => format!(
                "[engines.{engine}.tier_pools] {tier} names no model the {engine} CLI lists and \
                 allowed_models permits (it lists: {}). Fix that pool in .oah/config.toml, or set {}",
                listed.iter().copied().collect::<Vec<_>>().join(", "),
                pin_line(engine, tier)
            ),
            Self::PoolNotRunnable { engine, tier } => format!(
                "no model in [engines.{engine}.tier_pools] {tier} is runnable; change its tier effort \
                 or effort_caps in .oah/config.toml"
            ),
            Self::QualityOrderNotRunnable { engine } => format!(
                "no model in [engines.{engine}] quality_order is runnable; change its tier effort \
                 or effort_caps in .oah/config.toml"
            ),
        }
    }
}

impl fmt::Display for SelectionError<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for SelectionError<'_> {}

fn pin_line(engine: &str, tier: &str) -> String {
    format!("[engines.{engine}.tiers] {tier} = {{ model = \"<model>\" }}")
}

pub fn map_tier<'a>(
    input: ExplicitModelInput<'a>,
    effort_rules: Option<&dyn Fn(&str) -> bool>,
) -> Result<ModelSelection<'a>, SelectionError<'a>> {
    let ExplicitModelInput {
        engine,
        tier,
        pin,
        catalog,
        tier_pools,
        quality_order,
        allowed,
    } = input;
    if !pin.is_empty() {
        return Ok(ModelSelection::ProvisionalPin(pin));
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
    let runnable = |&name: &&str| effort_rules.is_none_or(|check| check(name));

    if let Some(pool) = tier_pools.get(tier).filter(|pool| !pool.is_empty()) {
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
            .ok_or(SelectionError::PoolNotRunnable { engine, tier });
    }

    if engine == "claude" && quality_order == OLD_CLAUDE_ORDER {
        return Ok(ModelSelection::NeedsScoring);
    }
    let mut order = quality_order.iter().copied().filter(usable).peekable();
    if order.peek().is_none() {
        return Ok(ModelSelection::NeedsScoring);
    }
    let runnable_order: Vec<_> = order.filter(runnable).collect();
    let model = match (tier, runnable_order.as_slice()) {
        ("low", [.., last]) => *last,
        ("medium", [_, second, ..]) => *second,
        (_, [first, ..]) => *first,
        _ => return Err(SelectionError::QualityOrderNotRunnable { engine }),
    };
    Ok(ModelSelection::QualityOrder(model))
}
