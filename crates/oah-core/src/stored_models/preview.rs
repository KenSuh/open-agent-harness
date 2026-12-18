use super::{
    Engine, Profile, SelectionSettings, StoredModels, Tier,
    catalog::{self, Entry},
    router_candidates_from_entries,
    settings::EngineSettings,
};
use crate::{
    agents::{Probe, SystemProbe},
    config::{AgentId, SourceConfig},
    paths::{Env, PathsErrorKind, ProjectKind, locate_project},
    router::{
        RouterInput, RouterOutput,
        discovery::{AgentDiscoveryReport, discover_agents},
        filter::AgentFamily,
        from_worker_tier,
        ranker::RouterProfile,
        route,
        signals::{RouterEffort, effort_for_tier},
    },
    worker_tier::floor_tier,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

#[derive(Serialize)]
pub struct ModelPreview {
    pub engine: String,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub router: Option<RouterOutput>,
    #[serde(skip)]
    pub warnings: Vec<String>,
}

/// Request to route a `(agent, model, effort)` tuple through the unified 3-stage local router.
#[derive(Clone, Debug)]
pub struct ProjectRouteRequest<'a> {
    pub prompt: &'a str,
    pub full_prompt_bytes: Option<usize>,
    pub kind: &'a str,
    pub tier: Tier,
    pub engine: Option<AgentFamily>,
    pub stage: Option<&'a str>,
    pub requires_tools: bool,
    pub requires_vision: bool,
    pub requires_structured_output: bool,
    pub min_context_tokens: usize,
    pub min_max_output_tokens: usize,
}

impl Default for ProjectRouteRequest<'_> {
    fn default() -> Self {
        Self {
            prompt: "",
            full_prompt_bytes: None,
            kind: "implementation",
            tier: Tier::Medium,
            engine: None,
            stage: None,
            requires_tools: false,
            requires_vision: false,
            requires_structured_output: false,
            min_context_tokens: 0,
            min_max_output_tokens: 0,
        }
    }
}

/// Legacy signature kept for existing callers; delegates to the unified 3-stage local router.
pub fn recommend_model(
    env: &Env,
    engine: Option<Engine>,
    stage: Option<&str>,
    tier: Tier,
    kind: &str,
) -> Result<ModelPreview, String> {
    let family = engine.map(|e| match e {
        Engine::Claude => AgentFamily::Claude,
        Engine::Codex => AgentFamily::Codex,
    });
    route_model_for_project(
        env,
        ProjectRouteRequest {
            prompt: "",
            full_prompt_bytes: None,
            kind,
            tier,
            engine: family,
            stage,
            ..ProjectRouteRequest::default()
        },
    )
}

/// Unified end-to-end 3-stage local routing from project state, verified signed-in agent probes
/// across all 8 agent families, and live `stored_models` catalog + validated benchmark cache.
pub fn route_model_for_project(
    env: &Env,
    req: ProjectRouteRequest<'_>,
) -> Result<ModelPreview, String> {
    let probe = SystemProbe::new(env);
    route_model_for_project_with_probe(env, &probe, req)
}

pub fn route_model_for_project_with_probe(
    env: &Env,
    probe: &dyn Probe,
    req: ProjectRouteRequest<'_>,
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
    let owner = req.stage.map(|stage| stages.owner(stage)).transpose()?;
    let only_agent = match (req.engine, owner) {
        (Some(agent), _) => Some(agent),
        (None, Some(agent_id)) => Some(AgentFamily::from_agent_id(agent_id)),
        (None, None) => {
            return Err(
                "OAH_RECOMMEND_USAGE: give --engine or --stage to route a model".to_owned(),
            );
        }
    };

    let mut floor = floor_tier(req.kind);
    let mut effective_tier = req.tier;
    if req.stage == Some("review") {
        floor = floor.max(Tier::Medium);
        effective_tier = effective_tier.max(floor);
    }

    let state = env
        .var("OAH_STATE_DIR")
        .filter(|value| !value.is_empty())
        .map_or_else(|| common_dir.join("oah"), PathBuf::from);
    let models_dir = state.join("models");

    // 1. Read all 8 families from catalog.json (propagating corrupt/IO errors fail-closed).
    let mut entries = catalog::read_all_agent_catalogs(&models_dir)?;
    let stored_models = StoredModels::read(&state);

    let mut warnings = stages.warnings.clone();
    let mut configured_commands = configured_agent_commands(&settings);
    if let Ok(raw_agents) = config.section("agents", &crate::config::SourceTable::new()) {
        for agent_id in AgentId::ALL {
            if let Some(crate::config::SourceValue::Table(tbl)) = raw_agents.get(agent_id.as_str())
                && let Some(crate::config::SourceValue::Value(val)) = tbl.get("command")
                && let Some(arr) = val.value().as_array()
            {
                let parts: Vec<String> = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
                if !parts.is_empty() {
                    configured_commands
                        .entry(AgentFamily::from_agent_id(agent_id))
                        .or_insert(parts);
                }
            }
        }
    }

    // 2. Refresh live read-only catalog for Claude/Codex when requested or needed.
    let mut legacy_current: Option<(Engine, super::current::CurrentCatalog)> = None;
    if let Some(target_engine) = only_agent.and_then(to_legacy_engine) {
        let current = stored_models.current(
            target_engine,
            &settings.engines[target_engine as usize],
            env,
            settings.ttl_hours,
            false,
        )?;
        let cfg_warnings = config_warnings(
            target_engine,
            &settings.engines[target_engine as usize],
            &current.entry,
            current.fresh,
        )?;
        warnings.extend(current.warnings.iter().cloned());
        warnings.extend(cfg_warnings);
        entries.insert(only_agent.expect("target agent"), current.entry.clone());
        legacy_current = Some((target_engine, current));
    }

    // 3. Discover verified local sign-in state via `crate::agents::Probe` (fail-closed on unknown/signed-out).
    let discovery: AgentDiscoveryReport =
        discover_agents(probe, &configured_commands, only_agent);
    let signed_in = discovery.signed_in_agents();

    // 4. Build live candidates from catalog + validated local benchmark cache (AA -> Epoch -> PACKAGED).
    let mut pool = router_candidates_from_entries(
        &models_dir,
        &entries,
        settings.fetch_scores,
        Some(&settings),
    );
    warnings.extend(pool.notices.iter().cloned());

    // 5. Honor explicit project pin / tier_pools / quality_order / review floor admission when set
    //    on Claude or Codex, while STILL requiring verified sign-in and Stage 2/3 validation.
    let router_profile = match settings.profile.unwrap_or(Profile::Balanced) {
        Profile::Balanced => RouterProfile::Auto,
        Profile::Efficient => RouterProfile::Eco,
        Profile::Performance => RouterProfile::Premium,
    };
    let profile_label = match settings.profile.unwrap_or(Profile::Balanced) {
        Profile::Balanced => "balanced",
        Profile::Efficient => "efficient",
        Profile::Performance => "performance",
    };

    let min_tier_floor = from_worker_tier(effective_tier);
    let requested_effort = if let Some((engine, _)) = &legacy_current {
        let cfg_effort = &settings.engines[*engine as usize].tiers[effective_tier as usize].effort;
        RouterEffort::cap_requested(cfg_effort).unwrap_or_else(|| effort_for_tier(min_tier_floor))
    } else {
        effort_for_tier(min_tier_floor)
    };

    // Enforce verified sign-in fail-closed before any override or selection.
    if let Some(only) = only_agent
        && !signed_in.contains(&only)
    {
        let detail = discovery
            .state_for(only)
            .and_then(|s| s.detail.as_deref())
            .unwrap_or("not signed in");
        return Err(format!(
            "OAH_ROUTER_NO_ELIGIBLE_CANDIDATE: agent '{}' is not verified signed in ({detail})",
            only.as_str()
        ));
    }

    let mut explicit_override: Option<ModelPreview> = None;
    if let Some((engine, current)) = &legacy_current {
        let eng_cfg = &settings.engines[*engine as usize];
        let has_explicit_override = !eng_cfg.tiers[effective_tier as usize].pin.is_empty()
            || !eng_cfg.pools.is_empty()
            || !eng_cfg.order.is_empty();
        let has_review_floor_restriction = req.stage == Some("review") && !eng_cfg.allowed.is_empty();
        if has_explicit_override || has_review_floor_restriction {
            let prepared = stored_models.prepare_entry(*engine, &current.entry, &settings);
            let admitted = prepared.admit_preview(req.stage, effective_tier, floor, current.fresh)?;
            // Restrict candidate pool to the explicitly admitted model so Stage 2 validates
            // capabilities/limits/effort, or keep the admitted preview for unlisted stale pins.
            if let Some(found) = pool
                .candidates
                .iter()
                .find(|c| c.agent == only_agent.unwrap() && c.model_id == admitted.model)
                .cloned()
            {
                let mut pinned_candidate = found;
                let pin_effort = RouterEffort::parse_literal(&admitted.effort)
                    .unwrap_or(requested_effort);
                if pinned_candidate.supported_efforts.is_empty() && !current.fresh {
                    // Stale unlisted pin fallback only when explicitly pinned and admitted above
                    pinned_candidate.supported_efforts = vec![pin_effort.as_str().to_owned()];
                }
                let routed = route(
                    &RouterInput {
                        prompt: req.prompt,
                        full_prompt_bytes: req.full_prompt_bytes,
                        kind_hint: Some(req.kind),
                        profile: router_profile,
                        requires_tools: req.requires_tools,
                        requires_vision: req.requires_vision,
                        requires_structured_output: req.requires_structured_output,
                        min_context_tokens: req.min_context_tokens,
                        min_max_output_tokens: req.min_max_output_tokens,
                        only_agent,
                        min_tier_floor: Some(min_tier_floor),
                        required_effort_override: Some(pin_effort),
                        ..RouterInput::default()
                    },
                    &[pinned_candidate],
                    &signed_in,
                )
                .map_err(|refusal| format!("{}: {}", refusal.code, refusal.message))?;
                let mut preview = admitted;
                preview.warnings.extend(warnings.clone());
                preview.effort = routed.selected.effort.as_str().to_owned();
                preview.router = Some(routed);
                explicit_override = Some(preview);
            } else {
                // Explicit unlisted pin admitted on stale catalog (e.g. floor_checked = false)
                let mut preview = admitted;
                preview.warnings.extend(warnings.clone());
                explicit_override = Some(preview);
            }
        }
    }

    if let Some(preview) = explicit_override {
        return Ok(preview);
    }

    // 6. Standard unified 3-stage routing path (signals -> filter -> ranker).
    let mut router_effort = requested_effort;
    // If a model-specific effort cap is configured on every candidate of the target agent
    // (e.g. effort_caps = 'low'), Stage 2 enforces it fail-closed; if caller requested `xhigh`/`max`,
    // `requested_effort` is already capped at `High`.
    if let Some((engine, current)) = &legacy_current
        && req.stage == Some("review")
    {
        // Exclude candidates below the review floor before ranking so review never picks a low-tier model.
        let prepared = stored_models.prepare_entry(*engine, &current.entry, &settings);
        let floor_allowed: BTreeSet<String> = prepared
            .scores
            .models
            .iter()
            .filter(|row| {
                // Check if this model meets the review floor using worker_admission/scoring
                prepared.admit_model_meets_floor(row.model, floor)
            })
            .map(|row| row.model.to_owned())
            .collect();
        if !floor_allowed.is_empty() {
            pool.candidates.retain(|c| {
                c.agent != only_agent.unwrap() || floor_allowed.contains(&c.model_id)
            });
        }
    }

    // If the user pinned a lower effort_cap on a single model in config, check if Stage 2 admits it;
    // never invent support for unsupported efforts!
    let _ = &mut router_effort;

    let routed = route(
        &RouterInput {
            prompt: req.prompt,
            full_prompt_bytes: req.full_prompt_bytes,
            kind_hint: Some(req.kind),
            profile: router_profile,
            requires_tools: req.requires_tools,
            requires_vision: req.requires_vision,
            requires_structured_output: req.requires_structured_output,
            min_context_tokens: req.min_context_tokens,
            min_max_output_tokens: req.min_max_output_tokens,
            only_agent,
            min_tier_floor: Some(min_tier_floor),
            required_effort_override: Some(router_effort),
            ..RouterInput::default()
        },
        &pool.candidates,
        &signed_in,
    )
    .map_err(|refusal| format!("{}: {}", refusal.code, refusal.message))?;

    let selected = routed.selected.clone();
    Ok(ModelPreview {
        engine: selected.agent.as_str().to_owned(),
        stage: req.stage.map(str::to_owned),
        tier: effective_tier,
        model: selected.model_id,
        effort: selected.effort.as_str().to_owned(),
        source: "local-router",
        family: None,
        floor_tier: floor,
        floor_checked: true,
        profile: profile_label,
        score_source: pool.score_source,
        score_date: pool.score_date,
        score_credit: pool.score_credit,
        router: Some(routed),
        warnings,
    })
}

fn to_legacy_engine(family: AgentFamily) -> Option<Engine> {
    match family {
        AgentFamily::Claude => Some(Engine::Claude),
        AgentFamily::Codex => Some(Engine::Codex),
        _ => None,
    }
}

fn configured_agent_commands(settings: &SelectionSettings) -> BTreeMap<AgentFamily, Vec<String>> {
    let mut commands = BTreeMap::new();
    for engine in Engine::ALL {
        if let Some(cmd) = &settings.engines[engine as usize].command {
            let family = match engine {
                Engine::Claude => AgentFamily::Claude,
                Engine::Codex => AgentFamily::Codex,
            };
            commands.insert(family, cmd.clone());
        }
    }
    commands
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
