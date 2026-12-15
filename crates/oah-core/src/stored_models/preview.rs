use super::{
    Engine, SelectionSettings, StoredModels, Tier, catalog::Entry, settings::EngineSettings,
};
use crate::{
    config::{AgentId, SourceConfig},
    paths::{Env, PathsErrorKind, ProjectKind, locate_project},
    worker_tier::floor_tier,
};
use serde::Serialize;
use std::{collections::BTreeSet, path::PathBuf};

#[derive(Serialize)]
pub struct ModelPreview {
    pub engine: Engine,
    pub stage: Option<String>,
    pub tier: Tier,
    pub model: String,
    pub effort: String,
    pub source: &'static str,
    pub family: Option<String>,
    pub floor_tier: Tier,
    pub floor_checked: bool,
    pub profile: &'static str,
    pub score_source: Option<String>,
    pub score_date: Option<String>,
    pub score_credit: Option<String>,
    #[serde(skip)]
    pub warnings: Vec<String>,
}

pub fn recommend_model(
    env: &Env,
    engine: Option<Engine>,
    stage: Option<&str>,
    tier: Tier,
    kind: &str,
) -> Result<ModelPreview, String> {
    let not_repo = || {
        format!(
            "OAH_NOT_A_REPO: {} is not inside a git repository",
            env.cwd().display()
        )
    };
    let project = locate_project(env, env.cwd()).map_err(|error| match error.kind() {
        PathsErrorKind::GitMissing => "OAH_GIT_MISSING: git was not found on PATH".to_owned(),
        PathsErrorKind::GitProbeFailed | PathsErrorKind::HomeUnavailable => not_repo(),
        _ => error.to_string(),
    })?;
    let ProjectKind::Git { common_dir } = project.kind else {
        return Err(not_repo());
    };
    let config = SourceConfig::load(&project.root).map_err(|error| error.to_string())?;
    let settings = SelectionSettings::from_config(&config).map_err(|error| error.to_string())?;
    settings
        .validate_preview()
        .map_err(|error| error.to_string())?;
    let stages = settings.stages();
    let owner = stage.map(|stage| stages.owner(stage)).transpose()?;
    let engine = match (engine, owner) {
        (Some(engine), _) => engine,
        (None, Some(AgentId::Claude)) => Engine::Claude,
        (None, Some(AgentId::Codex)) => Engine::Codex,
        (None, Some(owner)) => {
            return Err(format!(
                "OAH_STAGE_ENGINE_UNSUPPORTED: stage {} selects '{owner}'. The source CLI has no runtime adapter for {owner}.",
                stage.expect("owner is resolved from a stage")
            ));
        }
        (None, None) => {
            return Err(
                "OAH_RECOMMEND_USAGE: give --engine or --stage to preview a model".to_owned(),
            );
        }
    };
    let mut floor = floor_tier(kind);
    let mut tier = tier;
    if stage == Some("review") {
        floor = floor.max(Tier::Medium);
        tier = tier.max(floor);
    }
    let state = env
        .var("OAH_STATE_DIR")
        .filter(|value| !value.is_empty())
        .map_or_else(|| common_dir.join("oah"), PathBuf::from);
    let catalog = StoredModels::read(&state);
    let current = catalog.current(
        engine,
        &settings.engines[engine as usize],
        env,
        settings.ttl_hours,
        false,
    )?;
    let mut preview = catalog
        .prepare_entry(engine, &current.entry, &settings)
        .admit_preview(stage, tier, floor, current.fresh)?;
    preview.warnings = stages
        .warnings
        .iter()
        .cloned()
        .chain(current.warnings)
        .chain(
            catalog
                .benchmarks
                .get()
                .into_iter()
                .flat_map(|scores| scores.notices.iter().cloned()),
        )
        .chain(preview.warnings)
        .collect();
    Ok(preview)
}

pub(super) fn config_warnings(
    engine: Engine,
    config: &EngineSettings,
    entry: &Entry,
    fresh: bool,
) -> Result<Vec<String>, String> {
    let listed: BTreeSet<_> = entry
        .models
        .iter()
        .filter(|model| model.listed)
        .map(|model| model.name.as_str())
        .collect();
    let mut warnings = Vec::new();
    let mut unknown: Vec<_> = config
        .caps
        .iter()
        .map(|(name, _)| name.as_str())
        .filter(|name| !listed.contains(name))
        .collect();
    unknown.sort_unstable();
    if !unknown.is_empty() && fresh && unknown.len() == config.caps.len() {
        return Err(format!(
            "OAH_CONFIG_INVALID: [engines.{engine}.effort_caps] names {}, but the {engine} CLI lists none of them; run `oah models` to see the listed models, then fix or remove those entries in .oah/config.toml",
            unknown.join(", ")
        ));
    }
    if !unknown.is_empty() {
        warnings.push(format!(
            "OAH_MODEL_CAP_UNKNOWN: [engines.{engine}.effort_caps] names {}, which the {engine} CLI does not list now; those caps apply only if it lists them again. Run `oah models --refresh` to check, or remove them from .oah/config.toml",
            unknown.join(", ")
        ));
    }
    let missing = |names: &[String]| {
        names
            .iter()
            .map(String::as_str)
            .filter(|name| !listed.contains(name))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let allowed = missing(&config.allowed);
    if !allowed.is_empty() {
        warnings.push(format!(
            "OAH_MODEL_ALLOWED_UNKNOWN: [engines.{engine}] allowed_models names {allowed}, which the {engine} CLI does not list now, so the judge cannot pick them. Run `oah models --refresh` to check, or remove them from .oah/config.toml"
        ));
    }
    for (tier, pool) in &config.pools {
        if let Some(names) = pool {
            let unlisted = missing(names);
            if !unlisted.is_empty() {
                warnings.push(format!(
                    "OAH_MODEL_POOL_UNKNOWN: [engines.{engine}.tier_pools] {tier} names {unlisted}, which the {engine} CLI does not list now, so the judge cannot pick them for tier_pools.{tier}. Run `oah models --refresh` to check, or remove them from .oah/config.toml"
                ));
            }
        }
    }
    Ok(warnings)
}
