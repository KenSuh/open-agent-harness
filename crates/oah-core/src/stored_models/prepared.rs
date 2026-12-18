use super::{
    Engine, ModelChoices, Profile, ReportedScore, ReportedScores, TIERS, Tier, TierPreview,
    benchmarks::Benchmark,
    catalog::Entry,
    plain_name,
    scores::{ScorePreparation, prepare},
    settings::EngineSettings,
    shown,
};
use crate::worker_admission::{
    AdmissionInput, ModelMetadata, ModelScore, ScoreEvidence, check_admission,
};
use crate::worker_effort::{
    AUTO_EFFORT_CAP, Runnable, cap_auto_effort, effective_auto_cap, runnable,
};
use crate::worker_model::{CatalogModel, ExplicitModelInput, ModelInput, map_tier};
use crate::worker_scoring::ScoreSet;
use crate::{Coded, worker_admission};
use std::collections::BTreeMap;

pub(super) struct AdmittedSelection {
    pub(super) family: Option<String>,
    pub(super) floor_checked: bool,
    pub(super) profile: &'static str,
    pub(super) score_source: Option<String>,
    pub(super) score_date: Option<String>,
    pub(super) score_credit: Option<String>,
    pub(super) warnings: Vec<String>,
}

pub(super) struct Prepared<'a> {
    pub(super) engine: Engine,
    pub(super) entry: &'a Entry,
    pub(super) data: &'a Benchmark,
    pub(super) config: &'a EngineSettings,
    pub(super) profile: Profile,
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
        self.select_model(tier, floor, effort, false)
    }

    fn select_model(
        &self,
        tier: Tier,
        floor: Tier,
        effort: Option<&mut dyn FnMut(&str) -> bool>,
        review: bool,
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
        let scores = self.score_set();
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
        .map_err(|error| {
            if review && error.is_floor_unmet() {
                format!(
                    "OAH_MODEL_BELOW_FLOOR: tier {} effort {}: {}",
                    tier.as_str(),
                    self.config.tiers[tier as usize].effort,
                    error.message()
                )
            } else {
                error.to_string()
            }
        })?;
        let (model, source) = selection.model_and_source();
        Ok((model.to_owned(), source))
    }

    pub(super) fn score_set(&self) -> ScoreSet<'_> {
        ScoreSet {
            engine: self.engine.as_str(),
            source: &self.data.source,
            models: &self.scores.models,
            failure: &self.scores.failure,
            scale: self.scores.scale,
        }
    }

    pub(super) fn effort(
        &self,
        tier: Tier,
        floor: Tier,
        model: &str,
    ) -> Result<String, &'static str> {
        let levels: Vec<_> = self
            .entry
            .model(model)
            .into_iter()
            .flat_map(|item| item.efforts.iter().map(String::as_str))
            .collect();
        let requested = cap_auto_effort(&self.config.tiers[tier as usize].effort);
        let floor = cap_auto_effort(&self.config.tiers[floor as usize].effort);
        match runnable(&levels, requested, floor, Some(self.effective_cap(model))) {
            Runnable::Launch { launch, .. } => Ok(launch.to_owned()),
            Runnable::Unsupported => Err("unsupported"),
            Runnable::CapBelowFloor => Err("cap-below-floor"),
        }
    }

    pub(super) fn cap(&self, model: &str) -> Option<&str> {
        self.config
            .caps
            .iter()
            .find(|(name, _)| name == model)?
            .1
            .as_deref()
    }

    pub(super) fn effective_cap(&self, model: &str) -> &str {
        effective_auto_cap(self.cap(model))
    }

    pub(super) fn preview(&self, tier: Tier, floor: Tier) -> TierPreview {
        match self.resolve(tier, floor, false, shown) {
            Ok((model, source, effort)) => TierPreview::Selected {
                model: shown(&model).to_owned(),
                source,
                effort,
            },
            Err(error) => TierPreview::Refused { error },
        }
    }

    pub(super) fn resolve(
        &self,
        tier: Tier,
        floor: Tier,
        review: bool,
        model_label: fn(&str) -> &str,
    ) -> Result<(String, &'static str, String), String> {
        let mut usable = |model: &str| self.effort(tier, floor, model).is_ok();
        let (model, source) = self.select_model(tier, floor, Some(&mut usable), review)?;
        let effort = self.effort(tier, floor, &model).map_err(|reason| {
            let engine = self.engine;
            let code = if source == "pin" || self.cap(&model).is_some() {
                "OAH_CONFIG_INVALID"
            } else if review {
                "OAH_MODEL_BELOW_FLOOR"
            } else {
                "OAH_MODEL_UNRESOLVED"
            };
            let model = model_label(&model);
            let requested = &self.config.tiers[tier as usize].effort;
            format!("{code}: {model} cannot run effort {requested} at the {} floor effort ({reason}); change [engines.{engine}.tiers] effort or [engines.{engine}.effort_caps] in .oah/config.toml", floor.as_str())
        })?;
        Ok((model, source, effort))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn admit_selected(
        &self,
        model: &str,
        source: &'static str,
        effort: &str,
        stage: Option<&str>,
        tier: Tier,
        floor: Tier,
        fresh: bool,
    ) -> Result<AdmittedSelection, String> {
        let floor_effort = cap_auto_effort(&self.config.tiers[floor as usize].effort);
        let metadata = self.entry.model(model);
        let levels: Vec<_> = metadata
            .into_iter()
            .flat_map(|row| row.efforts.iter().map(String::as_str))
            .collect();
        let active: Vec<_> = self
            .scores
            .models
            .iter()
            .map(|item| ModelScore {
                model: item.model,
                family: self.scores.families[item.model],
                score: item.score,
            })
            .collect();
        let scores = ScoreEvidence {
            active: &active,
            retired: &self.scores.retired,
            scale: self.scores.scale,
            selected_superseded: self.scores.left_out.get(model) == Some(&"superseded"),
            source: &self.data.source,
            date: &self.data.date,
            credit: &self.data.credit,
            failure: &self.scores.failure,
        };
        let admitted = check_admission(AdmissionInput {
            engine: self.engine.as_str(),
            model,
            model_source: source,
            launch_effort: effort,
            stage,
            tier,
            floor_tier: floor,
            floor_effort,
            effort_cap: Some(self.effective_cap(model)),
            catalog_fresh: fresh,
            model_metadata: match metadata {
                None => ModelMetadata::Absent,
                Some(row) if row.listed => ModelMetadata::Listed(&levels),
                Some(_) => ModelMetadata::Hidden(&levels),
            },
            profile: self.profile,
            scores: if self.scores.scale.is_some() {
                scores
            } else {
                ScoreEvidence {
                    source: "",
                    date: "",
                    credit: "",
                    ..scores
                }
            },
        })
        .map_err(|error| error.to_string())?;
        Ok(AdmittedSelection {
            family: admitted.family.map(str::to_owned),
            floor_checked: admitted.floor_checked,
            profile: admitted.profile,
            score_source: admitted.score_source.map(str::to_owned),
            score_date: admitted.score_date.map(str::to_owned),
            score_credit: admitted.score_credit.map(str::to_owned),
            warnings: admitted.warnings,
        })
    }

    pub(super) fn admit_preview(
        &self,
        stage: Option<&str>,
        tier: Tier,
        floor: Tier,
        fresh: bool,
    ) -> Result<super::ModelPreview, String> {
        let warnings =
            super::preview::config_warnings(self.engine, self.config, self.entry, fresh)?;
        let (model, source, effort) = self.resolve(
            tier,
            floor,
            stage == Some("review"),
            worker_admission::shown,
        )?;
        let admitted = self.admit_selected(&model, source, &effort, stage, tier, floor, fresh)?;
        let mut warnings = warnings;
        warnings.extend(self.cap_warning(tier, floor, &model, &effort, worker_admission::shown));
        warnings.extend(admitted.warnings);
        Ok(super::ModelPreview {
            engine: self.engine.as_str().to_owned(),
            stage: stage.map(str::to_owned),
            tier,
            model: worker_admission::shown(&model).to_owned(),
            source,
            floor_tier: floor,
            floor_checked: admitted.floor_checked,
            family: admitted.family,
            profile: admitted.profile,
            score_source: admitted.score_source,
            score_date: admitted.score_date,
            score_credit: admitted.score_credit,
            effort,
            router: None,
            warnings,
        })
    }

    pub(super) fn cap_warning(
        &self,
        tier: Tier,
        floor: Tier,
        model: &str,
        effort: &str,
        label: fn(&str) -> &str,
    ) -> Option<String> {
        self.cap(model)?;
        let levels: Vec<_> = self
            .entry
            .model(model)
            .into_iter()
            .flat_map(|row| row.efforts.iter().map(String::as_str))
            .collect();
        if let Runnable::Launch { launch, .. } = runnable(
            &levels,
            cap_auto_effort(&self.config.tiers[tier as usize].effort),
            cap_auto_effort(&self.config.tiers[floor as usize].effort),
            Some(AUTO_EFFORT_CAP),
        ) && launch != effort
        {
            let engine = self.engine;
            let model = label(model);
            return Some(format!(
                "OAH_EFFORT_CAPPED: {model} effort {launch} is capped to {effort}; raise or remove its [engines.{engine}.effort_caps] entry in .oah/config.toml to permit a higher effort"
            ));
        }
        None
    }

    pub(super) fn score_report(
        &self,
    ) -> (
        &'static str,
        Option<ReportedScores>,
        BTreeMap<String, String>,
    ) {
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
        (profile, scores, left_out)
    }

    pub(super) fn choices(&self, notices: Vec<String>) -> ModelChoices {
        let (profile, scores, left_out) = self.score_report();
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
