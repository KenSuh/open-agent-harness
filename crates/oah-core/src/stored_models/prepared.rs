use super::{
    Engine, ModelChoices, Profile, ReportedScore, ReportedScores, TIERS, Tier, TierPreview,
    benchmarks::Benchmark,
    catalog::Entry,
    plain_name,
    scores::{ScorePreparation, prepare},
    settings::EngineSettings,
    shown,
};
use crate::worker_effort::{Runnable, runnable};
use crate::worker_model::{CatalogModel, ExplicitModelInput, ModelInput, map_tier};
use crate::worker_scoring::ScoreSet;
use std::collections::BTreeMap;

pub(super) struct Prepared<'a> {
    engine: Engine,
    pub(super) entry: &'a Entry,
    data: &'a Benchmark,
    config: &'a EngineSettings,
    profile: Profile,
    pub(super) scores: ScorePreparation<'a>,
}

impl<'a> Prepared<'a> {
    pub(super) fn new(
        engine: Engine,
        entry: &'a Entry,
        data: &'a Benchmark,
        config: &'a EngineSettings,
        profile: Profile,
    ) -> Self {
        Self {
            engine,
            entry,
            data,
            config,
            profile,
            scores: prepare((engine, entry), data, &config.allowed),
        }
    }

    pub(super) fn select(
        &self,
        tier: Tier,
        floor: Tier,
        effort: Option<&mut dyn FnMut(&str) -> bool>,
    ) -> Result<(String, &'static str), String> {
        let catalog: Vec<_> = self
            .entry
            .models
            .iter()
            .map(|model| CatalogModel {
                name: &model.name,
                listed: model.listed,
            })
            .collect();
        let pools: BTreeMap<_, Vec<_>> = self
            .config
            .pools
            .iter()
            .filter_map(|(tier, names)| {
                Some((
                    tier.as_str(),
                    names.as_ref()?.iter().map(String::as_str).collect(),
                ))
            })
            .collect();
        let pools = pools
            .iter()
            .map(|(&tier, names)| (tier, names.as_slice()))
            .collect();
        let names = |names: &'a [String]| names.iter().map(String::as_str).collect::<Vec<_>>();
        let order = names(&self.config.order);
        let allowed = names(&self.config.allowed);
        let scores = ScoreSet {
            engine: self.engine.as_str(),
            source: &self.data.source,
            models: &self.scores.models,
            failure: &self.scores.failure,
            scale: self.scores.scale,
        };
        let selection = map_tier(
            ModelInput {
                explicit: ExplicitModelInput {
                    engine: self.engine.as_str(),
                    tier,
                    pin: &self.config.tiers[tier as usize].pin,
                    catalog: Some(&catalog),
                    tier_pools: &pools,
                    quality_order: &order,
                    allowed: &allowed,
                },
                scores: Some(&scores),
                floor,
                profile: self.profile,
            },
            effort,
        )
        .map_err(|error| error.to_string())?;
        let (model, source) = selection.model_and_source();
        Ok((model.to_owned(), source))
    }

    fn effort(&self, tier: Tier, floor: Tier, model: &str) -> Result<String, &'static str> {
        let levels: Vec<_> = self
            .entry
            .models
            .iter()
            .find(|item| item.name == model)
            .into_iter()
            .flat_map(|item| item.efforts.iter().map(String::as_str))
            .collect();
        let requested = &self.config.tiers[tier as usize].effort;
        let floor = &self.config.tiers[floor as usize].effort;
        match runnable(&levels, requested, floor, self.cap(model)) {
            Runnable::Launch { launch, .. } => Ok(launch.to_owned()),
            Runnable::Unsupported => Err("unsupported"),
            Runnable::CapBelowFloor => Err("cap-below-floor"),
        }
    }

    fn cap(&self, model: &str) -> Option<&str> {
        self.config.caps.get(model).and_then(Option::as_deref)
    }

    pub(super) fn preview(&self, tier: Tier, floor: Tier) -> TierPreview {
        let mut usable = |model: &str| self.effort(tier, floor, model).is_ok();
        let (model, source) = match self.select(tier, floor, Some(&mut usable)) {
            Ok(choice) => choice,
            Err(error) => return TierPreview::Refused { error },
        };
        let shown = shown(&model);
        match self.effort(tier, floor, &model) {
            Ok(effort) => TierPreview::Selected {
                model: shown.to_owned(),
                source,
                effort,
            },
            Err(reason) => {
                let engine = self.engine;
                let code = if source == "pin" || self.cap(&model).is_some() {
                    "OAH_CONFIG_INVALID"
                } else {
                    "OAH_MODEL_UNRESOLVED"
                };
                let requested = &self.config.tiers[tier as usize].effort;
                TierPreview::Refused {
                    error: format!(
                        "{code}: {shown} cannot run effort {requested} at the {} floor effort ({reason}); change [engines.{engine}.tiers] effort or [engines.{engine}.effort_caps] in .oah/config.toml",
                        floor.as_str()
                    ),
                }
            }
        }
    }

    pub(super) fn choices(&self, notices: Vec<String>) -> ModelChoices {
        let mut left_out: BTreeMap<_, _> = self
            .scores
            .left_out
            .iter()
            .filter(|(name, _)| plain_name(name))
            .map(|(&name, &reason)| (name.to_owned(), reason.to_owned()))
            .collect();
        for row in &self.scores.models {
            let reasons: Vec<_> = TIERS
                .into_iter()
                .filter_map(|tier| {
                    self.effort(tier, tier, row.model)
                        .err()
                        .map(|reason| format!("{}: {reason}", tier.as_str()))
                })
                .collect();
            if !reasons.is_empty() {
                left_out.insert(
                    row.model.to_owned(),
                    format!("not-runnable ({})", reasons.join(", ")),
                );
            }
        }
        let scores = (!self.scores.models.is_empty()).then(|| ReportedScores {
            source: self.data.source.clone(),
            date: self.data.date.clone(),
            credit: self.data.credit.clone(),
            fetched_at: self.data.fetched_at.clone(),
            models: self
                .scores
                .models
                .iter()
                .map(|row| ReportedScore {
                    model: row.model.to_owned(),
                    family: self.scores.families[row.model].to_owned(),
                    score: format!("{:.1}", row.score)
                        .parse()
                        .expect("finite benchmark score"),
                    cost: row.cost,
                })
                .collect(),
        });
        let profile = match self.profile {
            Profile::Performance => "performance",
            Profile::Balanced => "balanced",
            Profile::Efficient => "efficient",
        };
        ModelChoices {
            engine: self.engine,
            profile,
            scores,
            left_out,
            notices,
            tiers: TIERS
                .into_iter()
                .map(|tier| (tier.as_str(), self.preview(tier, tier)))
                .collect(),
        }
    }
}
