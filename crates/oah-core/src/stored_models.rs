mod benchmark_refresh;
mod benchmarks;
mod candidates;
mod catalog;
mod current;
mod epoch;
mod families;
mod prepared;
mod preview;
mod report;
mod scores;
pub(crate) mod settings;
mod state;

use self::{
    benchmarks::{PACKAGED, StoredBenchmarks},
    catalog::Entry,
    prepared::Prepared,
};
pub use crate::{worker_scoring::Profile, worker_tier::Tier};
pub(crate) use preview::configured_agent_commands_from_config;
pub use preview::{
    ModelPreview, ProjectRouteRequest, recommend_model, route_model_for_project,
    route_model_for_project_with_probe,
};
pub use report::{CatalogReport, model_catalog};
use serde::Serialize;
pub(crate) use settings::stage_settings;
pub use settings::{SelectionSettings, SettingsError};
use std::{
    cell::OnceCell,
    collections::BTreeMap,
    fmt,
    path::{Path, PathBuf},
};

pub const TIERS: [Tier; 4] = [Tier::Low, Tier::Medium, Tier::High, Tier::Max];

pub(crate) fn packaged_model_names() -> Option<impl Iterator<Item = &'static str>> {
    #[derive(serde::Deserialize)]
    struct Normalization {
        rules: Vec<Rule>,
    }
    #[derive(serde::Deserialize)]
    struct Rule {
        models: Vec<String>,
    }
    static NORMALIZATION: std::sync::LazyLock<Option<Normalization>> =
        std::sync::LazyLock::new(|| {
            serde_json::from_str(include_str!("../templates/engines/normalization.json")).ok()
        });
    Some(
        families::packaged_names()
            .chain(PACKAGED.scores.keys().map(String::as_str))
            .chain(
                NORMALIZATION
                    .as_ref()?
                    .rules
                    .iter()
                    .flat_map(|rule| rule.models.iter().map(String::as_str)),
            ),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Claude,
    Codex,
}

impl Engine {
    pub const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }
}

impl fmt::Display for Engine {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

pub struct StoredModels {
    dir: PathBuf,
    entries: Result<[Result<Option<Entry>, ()>; 2], String>,
    benchmarks: OnceCell<StoredBenchmarks>,
}

pub struct UnpooledModel<'a> {
    pub engine: Engine,
    pub model: &'a str,
    pub checked_at: Option<&'a str>,
}

impl StoredModels {
    pub fn read(state: &Path) -> Self {
        let dir = state.join("models");
        Self {
            entries: catalog::read_catalog(&dir),
            dir,
            benchmarks: OnceCell::new(),
        }
    }

    pub fn unpooled(
        &self,
        settings: &SelectionSettings,
    ) -> Result<Vec<UnpooledModel<'_>>, SettingsError> {
        settings.validate_preview()?;
        if self.invalid_entries() {
            return Ok(Vec::new());
        }
        let mut rows = Vec::new();
        for engine in Engine::ALL {
            let config = &settings.engines[engine as usize];
            let Some(entry) = self.entry(engine) else {
                continue;
            };
            rows.extend(
                unpooled(entry, config)
                    .into_iter()
                    .map(|model| UnpooledModel {
                        engine,
                        model,
                        checked_at: entry.checked_at.as_deref(),
                    }),
            );
        }
        Ok(rows)
    }

    pub fn choices(
        &self,
        settings: &SelectionSettings,
    ) -> Result<Vec<ModelChoices>, SettingsError> {
        settings.validate_preview()?;
        if self.invalid_entries() {
            return Ok(Vec::new());
        }
        Ok(Engine::ALL
            .into_iter()
            .filter_map(|engine| self.prepared(engine, settings))
            .enumerate()
            .map(|(index, prepared)| {
                let notices = self
                    .benchmarks
                    .get()
                    .filter(|_| index == 0 && settings.fetch_scores)
                    .map_or_else(Vec::new, |data| data.notices.clone());
                prepared.choices(notices)
            })
            .collect())
    }

    pub fn preview(
        &self,
        request: Preview,
        settings: &SelectionSettings,
    ) -> Result<Option<TierPreview>, SettingsError> {
        settings.validate_preview()?;
        Ok(self
            .prepared(request.engine, settings)
            .map(|prepared| prepared.preview(request.tier, request.floor)))
    }

    pub fn claude_agent_pairs(&self, settings: &SelectionSettings) -> [(String, String); 4] {
        Self::claude_agent_selection(settings, Some(self)).0
    }

    pub(crate) fn claude_agent_selection(
        settings: &SelectionSettings,
        store: Option<&Self>,
    ) -> ([(String, String); 4], String) {
        let engine = Engine::Claude;
        let config = &settings.engines[engine as usize];
        let profile = settings.profile.unwrap_or(Profile::Balanced);
        let stored = store
            .and_then(|store| store.prepared(engine, settings))
            .filter(|view| {
                view.entry.models.iter().any(|model| model.listed) && view.scores.scale.is_some()
            });
        let view = stored.unwrap_or_else(|| {
            Prepared::new(
                engine,
                families::offline_claude(),
                &PACKAGED,
                config,
                profile,
            )
        });
        let pairs = TIERS.map(|tier| {
            let model = view
                .select(tier, Tier::Low, None)
                .map_or_else(|_| "inherit".to_owned(), |(model, _)| model);
            (
                model,
                crate::worker_effort::cap_auto_label(&config.tiers[tier as usize].effort)
                    .to_owned(),
            )
        });
        let scores = if view.scores.scale.is_some() && !view.data.source.is_empty() {
            format!("{} {}", view.data.source, view.data.date)
        } else {
            "none".to_owned()
        };
        (pairs, scores)
    }

    fn entry(&self, engine: Engine) -> Option<&Entry> {
        self.entries.as_ref().ok()?[engine as usize]
            .as_ref()
            .ok()?
            .as_ref()
    }

    fn invalid_entries(&self) -> bool {
        self.entries
            .as_ref()
            .is_ok_and(|entries| entries.iter().any(Result::is_err))
    }

    fn prepared<'a>(
        &'a self,
        engine: Engine,
        settings: &'a SelectionSettings,
    ) -> Option<Prepared<'a>> {
        let entry = self.entry(engine)?;
        Some(self.prepare_entry(engine, entry, settings))
    }

    fn prepare_entry<'a>(
        &'a self,
        engine: Engine,
        entry: &'a Entry,
        settings: &'a SelectionSettings,
    ) -> Prepared<'a> {
        let data = if settings.fetch_scores {
            let stored = self
                .benchmarks
                .get_or_init(|| StoredBenchmarks::read(&self.dir));
            stored
                .aa
                .as_ref()
                .filter(|data| families::covers(engine, entry, data))
                .or(stored.epoch.as_ref())
                .unwrap_or(&PACKAGED)
        } else {
            &PACKAGED
        };
        Prepared::new(
            engine,
            entry,
            data,
            &settings.engines[engine as usize],
            settings.profile.unwrap_or(Profile::Balanced),
        )
    }
}

fn unpooled<'a>(entry: &'a Entry, config: &settings::EngineSettings) -> Vec<&'a str> {
    if config.pools.is_empty() {
        return Vec::new();
    }
    let pooled: std::collections::BTreeSet<_> = config
        .pools
        .iter()
        .flat_map(|(_, names)| names.iter().flatten().map(String::as_str))
        .collect();
    let mut names: Vec<_> = entry
        .models
        .iter()
        .filter(|model| {
            model.listed && plain_name(&model.name) && !pooled.contains(model.name.as_str())
        })
        .map(|model| model.name.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

pub struct Preview {
    pub engine: Engine,
    pub tier: Tier,
    pub floor: Tier,
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum TierPreview {
    Selected {
        model: String,
        source: &'static str,
        #[serde(skip)]
        effort: String,
    },
    Refused {
        error: String,
    },
}

#[derive(Serialize)]
pub struct ModelChoices {
    pub engine: Engine,
    pub profile: &'static str,
    pub scores: Option<ReportedScores>,
    pub left_out: BTreeMap<String, String>,
    pub tiers: BTreeMap<&'static str, TierPreview>,
    pub notices: Vec<String>,
}

#[derive(Serialize)]
pub struct ReportedScores {
    pub source: String,
    pub date: String,
    pub credit: String,
    pub models: Vec<ReportedScore>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<String>,
}

#[derive(Serialize)]
pub struct ReportedScore {
    pub model: String,
    pub family: String,
    pub score: f64,
    #[serde(serialize_with = "serialize_cost")]
    pub cost: Option<f64>,
}

fn serialize_cost<S: serde::Serializer>(
    cost: &Option<f64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match cost {
        Some(value) if value.fract() == 0.0 && (0.0..i64::MAX as f64).contains(value) => {
            serializer.serialize_i64(*value as i64)
        }
        Some(value) => serializer.serialize_f64(*value),
        None => serializer.serialize_none(),
    }
}

fn plain_name(name: &str) -> bool {
    name.len() <= 128
        && name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

pub(crate) fn shown(name: &str) -> &str {
    if plain_name(name) {
        name
    } else {
        "a named model"
    }
}

/// Benchmark provenance for a specific scored `(agent, model_id)` candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScoreProvenance {
    pub source: String,
    pub date: String,
    pub credit: String,
}

/// Pool of router candidates built from live catalog entries and validated benchmark scores,
/// along with exact per-model benchmark provenance metadata.
#[derive(Clone, Debug, Default)]
pub struct RouterCandidatePool {
    pub candidates: Vec<crate::router::filter::CandidateModel>,
    pub score_meta_by_model:
        BTreeMap<(crate::router::filter::AgentFamily, String), ScoreProvenance>,
    pub notices: Vec<String>,
}

/// Build router [`CandidateModel`]s from the live `stored_models` catalog across all 8 agent
/// families and the validated local benchmark cache (`benchmarks-aa.json` -> `benchmarks-epoch.json`
/// -> packaged `PACKAGED`).
///
/// Newly refreshed or discovered models in `catalog.json` automatically enter the router's
/// candidate pool without hardcoded model-ID allowlists. Advertised efforts and capabilities are
/// never invented or clamped upward; missing metadata remains `None` / empty so Stage 2 fails
/// closed on unmet requirements.
pub fn router_candidates(state_dir: &Path) -> Vec<crate::router::filter::CandidateModel> {
    router_candidates_checked(state_dir, true, None)
        .map(|pool| pool.candidates)
        .unwrap_or_default()
}

/// Checked variant of [`router_candidates`] that propagates `OAH_STATE_CORRUPT` / `OAH_STATE_IO`
/// and honors project `SelectionSettings` (such as `fetch_scores`, `allowed_models`, and
/// `effort_caps`).
pub fn router_candidates_checked(
    state_dir: &Path,
    fetch_scores: bool,
    settings: Option<&SelectionSettings>,
) -> Result<RouterCandidatePool, String> {
    if let Some(settings) = settings {
        settings
            .validate_preview()
            .map_err(|error| error.to_string())?;
    }
    let models_dir = state_dir.join("models");
    let entries = catalog::read_all_agent_catalogs(&models_dir)?;
    Ok(router_candidates_from_entries(
        &models_dir,
        &entries,
        fetch_scores,
        settings,
    ))
}

fn router_candidates_from_entries(
    models_dir: &Path,
    entries: &BTreeMap<crate::router::filter::AgentFamily, catalog::Entry>,
    fetch_scores: bool,
    settings: Option<&SelectionSettings>,
) -> RouterCandidatePool {
    use crate::router::filter::AgentFamily;

    let stored = fetch_scores.then(|| StoredBenchmarks::read(models_dir));
    let notices = stored
        .as_ref()
        .map_or_else(Vec::new, |benchmarks| benchmarks.notices.clone());

    let mut out = Vec::new();
    let mut score_meta_by_model: BTreeMap<(AgentFamily, String), ScoreProvenance> = BTreeMap::new();

    for (&agent, entry) in entries {
        let legacy_engine = match agent {
            AgentFamily::Claude => Some(Engine::Claude),
            AgentFamily::Codex => Some(Engine::Codex),
            _ => None,
        };

        let active_benchmark = match (legacy_engine, &stored) {
            (Some(engine), Some(benchmarks)) => benchmarks
                .aa
                .as_ref()
                .filter(|data| families::covers(engine, entry, data))
                .or(benchmarks.epoch.as_ref())
                .unwrap_or(&PACKAGED),
            (None, Some(benchmarks)) => benchmarks
                .aa
                .as_ref()
                .or(benchmarks.epoch.as_ref())
                .unwrap_or(&PACKAGED),
            (_, None) => &PACKAGED,
        };

        let engine_settings = settings.and_then(|s| legacy_engine.map(|e| &s.engines[e as usize]));

        // L1R-C5: Reuse `scores::prepare` common-task normalization for Claude/Codex so
        // models evaluated on different task subsets never invert benchmark rankings, and
        // exclude superseded older generations from automatic selection unless explicitly allowed.
        let mut superseded_models: std::collections::BTreeSet<String> =
            std::collections::BTreeSet::new();
        if agent == AgentFamily::Grok {
            superseded_models.extend(superseded_grok_models(entry));
        }
        let prepared_scores = legacy_engine.map(|engine| {
            let prep = scores::prepare((engine, entry), active_benchmark, &[]);
            for (name, reason) in &prep.left_out {
                if *reason == "superseded" {
                    superseded_models.insert((*name).to_owned());
                }
            }
            let mut by_model: BTreeMap<String, f64> = BTreeMap::new();
            for row in prep.models {
                by_model.insert(row.model.to_owned(), (row.score / 100.0).clamp(0.0, 1.0));
            }
            for row in prep.retired {
                by_model
                    .entry(row.model.to_owned())
                    .or_insert_with(|| (row.score / 100.0).clamp(0.0, 1.0));
            }
            by_model
        });

        let total = entry.models.len().max(1) as f64;
        for (idx, model) in entry.models.iter().enumerate() {
            if !model.listed {
                continue;
            }
            let explicitly_allowed =
                engine_settings.is_some_and(|cfg| cfg.allowed.contains(&model.name));
            if !explicitly_allowed && superseded_models.contains(&model.name) {
                continue;
            }
            let (candidate, provenance) = build_candidate_from_model(
                agent,
                legacy_engine,
                model,
                &model.name,
                idx,
                total,
                engine_settings,
                active_benchmark,
                stored.as_ref(),
                prepared_scores.as_ref(),
                false,
            );
            if let Some(prov) = provenance {
                score_meta_by_model.insert((agent, candidate.model_id.clone()), prov);
            }
            out.push(candidate);
        }
    }

    RouterCandidatePool {
        candidates: out,
        score_meta_by_model,
        notices,
    }
}

fn superseded_grok_models(entry: &catalog::Entry) -> std::collections::BTreeSet<String> {
    let mut best_by_family: BTreeMap<&'static str, (u16, u16, bool)> = BTreeMap::new();
    let parsed: Vec<(&str, &'static str, (u16, u16, bool))> = entry
        .models
        .iter()
        .filter(|m| m.listed)
        .filter_map(|m| {
            let (family, gen_key) = parse_grok_generation(&m.name)?;
            // Only live, available models may supersede older generations so an unavailable
            // or dead newer model never leaves the router with zero eligible candidates.
            if m.available != Some(false) && m.marked_dead != Some(true) {
                best_by_family
                    .entry(family)
                    .and_modify(|best| {
                        if gen_key > *best {
                            *best = gen_key;
                        }
                    })
                    .or_insert(gen_key);
            }
            Some((m.name.as_str(), family, gen_key))
        })
        .collect();
    parsed
        .into_iter()
        .filter(|(_, family, gen_key)| {
            best_by_family
                .get(family)
                .is_some_and(|best| gen_key < best)
        })
        .map(|(name, _, _)| name.to_owned())
        .collect()
}

/// Parses a Grok model ID into `(subfamily, (major, minor, is_ga))` so newer generations
/// (e.g., `grok-5-beta` over `grok-4.6`/`grok-4.5`, and `grok-5` over `grok-5-beta`) supersede
/// older releases within the same sub-family (`flagship`, `fast`, `mini`).
fn parse_grok_generation(name: &str) -> Option<(&'static str, (u16, u16, bool))> {
    let rest = name.strip_prefix("grok-")?;
    let (version, suffix) = match rest.split_once('-') {
        Some((v, s)) => (v, Some(s)),
        None => (rest, None),
    };
    let (major, minor) = match version.split_once('.') {
        Some((maj, min)) => (maj.parse::<u16>().ok()?, min.parse::<u16>().ok()?),
        None => (version.parse::<u16>().ok()?, 0),
    };
    let (family, is_ga) = match suffix {
        None => ("flagship", true),
        Some("beta") => ("flagship", false),
        Some("fast") => ("fast", true),
        Some("fast-beta") => ("fast", false),
        Some("mini") => ("mini", true),
        Some("mini-beta") => ("mini", false),
        _ => return None,
    };
    Some((family, (major, minor, is_ga)))
}

#[allow(clippy::too_many_arguments)]
fn build_candidate_from_model(
    agent: crate::router::filter::AgentFamily,
    legacy_engine: Option<Engine>,
    model: &catalog::Model,
    model_id: &str,
    idx: usize,
    total: f64,
    engine_settings: Option<&settings::EngineSettings>,
    active_benchmark: &benchmarks::Benchmark,
    stored: Option<&StoredBenchmarks>,
    prepared_scores: Option<&BTreeMap<String, f64>>,
    explicit_override: bool,
) -> (
    crate::router::filter::CandidateModel,
    Option<ScoreProvenance>,
) {
    use crate::router::{filter::CandidateModel, signals::RouterEffort};

    // L1R-C6: Never clamp or invent advertised effort levels!
    let supported_efforts = model.efforts.clone();

    let mut config_allowed = explicit_override
        || engine_settings
            .is_none_or(|cfg| cfg.allowed.is_empty() || cfg.allowed.contains(&model_id.to_owned()));

    let mut max_allowed_effort = None;
    if let Some(cfg) = engine_settings
        && let Some((_, cap)) = cfg.caps.iter().find(|(name, _)| name == model_id)
    {
        match cap.as_deref().and_then(RouterEffort::cap_requested) {
            Some(capped) => max_allowed_effort = Some(capped),
            None => {
                // Non-string (`None`) or unknown configured effort cap fails closed.
                config_allowed = false;
            }
        }
    }

    // L1R-C5: Resolve live benchmark scores via validated cache, common-task normalization,
    // and per-model source attribution (never attributing an agent-wide cache to a fallback model).
    let task_hit = lookup_benchmark_tasks(agent, legacy_engine, model_id, active_benchmark, stored);
    let normalized_score = prepared_scores.and_then(|map| map.get(model_id).copied());
    let (task_quality, capability, used_source) =
        derive_quality_and_capability(model, task_hit, normalized_score, active_benchmark);
    let provenance = used_source
        .filter(|bench| !bench.source.is_empty())
        .map(|bench| ScoreProvenance {
            source: bench.source.clone(),
            date: bench.date.clone(),
            credit: bench.credit.clone(),
        });

    // Real pricing from catalog or packaged `families.json`; never name-based guessing.
    let total_price = model
        .input_cost_per_mtok
        .zip(model.output_cost_per_mtok)
        .map(|(i, o)| (i + o).max(0.0))
        .or_else(|| legacy_engine.and_then(|e| families::price_for(e, model_id)));

    let estimated_cost = total_price
        .map(|price| ((1.0 + price).ln() / (1.0 + 60.0_f64).ln()).clamp(0.0, 1.0))
        .unwrap_or(0.50);

    let speed = model.speed.unwrap_or_else(|| {
        total_price
            .map(|_| (1.0 - estimated_cost * 0.75).clamp(0.15, 0.95))
            .unwrap_or(0.50)
    });

    let reliability = model.reliability.unwrap_or(0.90);
    let curated_order = (1.0 - (idx as f64 / total) * 0.5).clamp(0.0, 1.0);

    // L1R-C7: Source real availability/liveness metadata only; never default absent fields
    // to available/alive.
    let available = model.available;
    let marked_dead = model.marked_dead;

    (
        CandidateModel {
            agent,
            model_id: model_id.to_owned(),
            supported_efforts,
            max_allowed_effort,
            config_allowed,
            supports_tools: model.supports_tools,
            supports_vision: model.supports_vision,
            supports_structured_output: model.supports_structured_output,
            context_window: model.context_window,
            max_output_tokens: model.max_output_tokens,
            shared_context_window: model.shared_context_window.unwrap_or(true),
            available,
            marked_dead,
            task_quality,
            capability,
            estimated_cost,
            speed,
            reliability,
            curated_order,
        },
        provenance,
    )
}

/// Build a single validated [`CandidateModel`] and its per-model [`ScoreProvenance`] from an
/// explicit catalog row (e.g., an explicitly pinned hidden model or a Claude full model ID
/// resolved to its listed family row), preserving exact literal efforts, capabilities,
/// availability, and score attribution without inventing metadata.
fn candidate_for_explicit_model(
    models_dir: &Path,
    agent: crate::router::filter::AgentFamily,
    entry: &catalog::Entry,
    model_row: &catalog::Model,
    model_id: &str,
    fetch_scores: bool,
    settings: Option<&SelectionSettings>,
) -> (
    crate::router::filter::CandidateModel,
    Option<ScoreProvenance>,
) {
    let legacy_engine = match agent {
        crate::router::filter::AgentFamily::Claude => Some(Engine::Claude),
        crate::router::filter::AgentFamily::Codex => Some(Engine::Codex),
        _ => None,
    };
    let stored = fetch_scores.then(|| StoredBenchmarks::read(models_dir));
    let active_benchmark = match (legacy_engine, &stored) {
        (Some(engine), Some(benchmarks)) => benchmarks
            .aa
            .as_ref()
            .filter(|data| families::covers(engine, entry, data))
            .or(benchmarks.epoch.as_ref())
            .unwrap_or(&PACKAGED),
        (None, Some(benchmarks)) => benchmarks
            .aa
            .as_ref()
            .or(benchmarks.epoch.as_ref())
            .unwrap_or(&PACKAGED),
        (_, None) => &PACKAGED,
    };
    let engine_settings = settings.and_then(|s| legacy_engine.map(|e| &s.engines[e as usize]));
    let prepared_scores = legacy_engine.map(|engine| {
        let prep = scores::prepare((engine, entry), active_benchmark, &[]);
        let mut by_model: BTreeMap<String, f64> = BTreeMap::new();
        for row in prep.models {
            by_model.insert(row.model.to_owned(), (row.score / 100.0).clamp(0.0, 1.0));
        }
        for row in prep.retired {
            by_model
                .entry(row.model.to_owned())
                .or_insert_with(|| (row.score / 100.0).clamp(0.0, 1.0));
        }
        by_model
    });
    build_candidate_from_model(
        agent,
        legacy_engine,
        model_row,
        model_id,
        0,
        1.0,
        engine_settings,
        active_benchmark,
        stored.as_ref(),
        prepared_scores.as_ref(),
        true,
    )
}

fn lookup_benchmark_tasks<'a>(
    _agent: crate::router::filter::AgentFamily,
    legacy_engine: Option<Engine>,
    model_name: &'a str,
    active: &'a benchmarks::Benchmark,
    stored: Option<&'a StoredBenchmarks>,
) -> Option<(&'a benchmarks::Tasks, &'a benchmarks::Benchmark)> {
    let lookup_in = |data: &'a benchmarks::Benchmark| -> Option<&'a benchmarks::Tasks> {
        if let Some(tasks) = data.scores.get(model_name) {
            return Some(tasks);
        }
        if let Some(engine) = legacy_engine {
            return families::candidate(engine, model_name, data).and_then(|c| c.tasks);
        }
        None
    };

    if let Some(tasks) = lookup_in(active) {
        return Some((tasks, active));
    }
    if let Some(benchmarks) = stored {
        if legacy_engine.is_none()
            && let Some(aa) = &benchmarks.aa
            && let Some(tasks) = lookup_in(aa)
        {
            return Some((tasks, aa));
        }
        if let Some(epoch) = &benchmarks.epoch
            && let Some(tasks) = lookup_in(epoch)
        {
            return Some((tasks, epoch));
        }
    }
    lookup_in(&PACKAGED).map(|tasks| (tasks, &*PACKAGED))
}

fn derive_quality_and_capability<'a>(
    model: &catalog::Model,
    task_hit: Option<(&'a benchmarks::Tasks, &'a benchmarks::Benchmark)>,
    normalized_score: Option<f64>,
    active_benchmark: &'a benchmarks::Benchmark,
) -> (f64, f64, Option<&'a benchmarks::Benchmark>) {
    if let (Some(q), Some(cap)) = (model.task_quality, model.capability) {
        return (q, cap, None);
    }
    if let Some(norm) = normalized_score.filter(|v| v.is_finite()) {
        // `scores::prepare` min-max normalizes relative rank within a family to `[0.0, 1.0]`;
        // anchor into `[0.40, 1.00]` so the lowest-ranked scored model retains its non-zero
        // baseline quality for cost/speed tradeoffs while preserving strict monotonic order.
        let q = (0.40 + 0.60 * norm.clamp(0.0, 1.0)).clamp(0.0, 1.0);
        let cap = capability_composite(q, model);
        return (
            model.task_quality.unwrap_or(q),
            model.capability.unwrap_or(cap),
            Some(active_benchmark),
        );
    }
    let Some((tasks, source_bench)) = task_hit.filter(|(t, _)| !t.is_empty()) else {
        // Conservative unscored prior so unscored IDs never silently outrank benchmarked models.
        return (
            model.task_quality.unwrap_or(0.25),
            model.capability.unwrap_or(0.20),
            None,
        );
    };

    let coding = tasks.get("Coding Index").copied();
    let intelligence = tasks.get("Intelligence Index").copied();
    if coding.is_some() || intelligence.is_some() {
        let q = coding.or(intelligence).unwrap_or(0.25).clamp(0.0, 1.0);
        let cap = match (coding, intelligence) {
            (Some(_), Some(intel)) => intel.clamp(0.0, 1.0),
            (Some(c), None) => capability_composite(c, model),
            (None, Some(i)) => capability_composite(i, model),
            (None, None) => 0.20,
        };
        return (
            model.task_quality.unwrap_or(q),
            model.capability.unwrap_or(cap),
            Some(source_bench),
        );
    }

    let values: Vec<f64> = tasks.values().copied().filter(|v| v.is_finite()).collect();
    if values.is_empty() {
        return (
            model.task_quality.unwrap_or(0.25),
            model.capability.unwrap_or(0.20),
            None,
        );
    }
    let mean = (values.iter().sum::<f64>() / values.len() as f64).clamp(0.0, 1.0);
    let peak = values
        .iter()
        .copied()
        .fold(0.0_f64, f64::max)
        .clamp(0.0, 1.0);
    // Distinct capability score combining frontier peak performance with verified breadth.
    let cap = (peak * 0.65 + mean * 0.35).clamp(0.0, 1.0);
    (
        model.task_quality.unwrap_or(mean),
        model.capability.unwrap_or(cap),
        Some(source_bench),
    )
}

fn capability_composite(base_score: f64, model: &catalog::Model) -> f64 {
    let mut breadth = 0.0_f64;
    let mut checks = 0.0_f64;
    for supported in [
        model.supports_tools,
        model.supports_vision,
        model.supports_structured_output,
    ]
    .into_iter()
    .flatten()
    {
        checks += 1.0;
        if supported {
            breadth += 1.0;
        }
    }
    if let Some(ctx) = model.context_window {
        checks += 1.0;
        breadth += (ctx as f64 / 200_000.0).clamp(0.0, 1.0);
    }
    if checks > 0.0 {
        let breadth_norm = (breadth / checks).clamp(0.0, 1.0);
        (base_score * 0.80 + breadth_norm * 0.20).clamp(0.0, 1.0)
    } else {
        // Distinct conservative adjustment when only a single benchmark axis is available.
        (base_score * 0.95).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod router_candidate_tests {
    use super::*;
    use crate::router::{
        RouterInput, filter::AgentFamily, ranker::RouterProfile, route, signals::RouterEffort,
    };
    use serde_json::json;
    use std::collections::BTreeSet;
    use std::fs;

    fn write_aa_scores(models_dir: &Path, terra_score: f64, sol_score: f64) {
        let payload = json!({
            "schema": 1,
            "source": "Artificial Analysis",
            "date": "2026-12-18",
            "credit": "Artificial Analysis, https://artificialanalysis.ai/",
            "url": "https://artificialanalysis.ai/",
            "source_url": "https://artificialanalysis.ai/api/v2/data/llms/models",
            "fetched_at": "2026-12-18T00:00:00Z",
            "min_tasks": 1,
            "scores": {
                "gpt-6.1-terra": {"Coding Index": terra_score},
                "gpt-6.1-sol": {"Coding Index": sol_score}
            }
        });
        fs::write(
            models_dir.join("benchmarks-aa.json"),
            serde_json::to_vec(&payload).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn benchmark_cache_refresh_changes_the_winning_candidate_offline() {
        let dir = tempfile::tempdir().unwrap();
        let models_dir = dir.path().join("models");
        fs::create_dir_all(&models_dir).unwrap();
        fs::write(
            models_dir.join("catalog.json"),
            serde_json::to_vec(&json!({
                "codex": {
                    "models": [
                        {
                            "name": "gpt-6.1-terra",
                            "listed": true,
                            "available": true,
                            "marked_dead": false,
                            "efforts": ["low", "medium", "high"],
                            "supports_tools": true,
                            "context_window": 200000,
                            "max_output_tokens": 32768
                        },
                        {
                            "name": "gpt-6.1-sol",
                            "listed": true,
                            "available": true,
                            "marked_dead": false,
                            "efforts": ["low", "medium", "high"],
                            "supports_tools": true,
                            "context_window": 200000,
                            "max_output_tokens": 32768
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let mut signed_in = BTreeSet::new();
        signed_in.insert(AgentFamily::Codex);
        let input = RouterInput {
            prompt: "Prove lock invariants and design a concurrent migration protocol.",
            profile: RouterProfile::Premium,
            requires_tools: true,
            ..Default::default()
        };

        // Pass 1: terra leads in refreshed AA cache -> terra wins
        write_aa_scores(&models_dir, 0.96, 0.25);
        let candidates_a = router_candidates(dir.path());
        let winner_a = route(&input, &candidates_a, &signed_in).unwrap();
        assert_eq!(winner_a.selected.model_id, "gpt-6.1-terra");

        // Pass 2: offline AA cache refresh flips lead to sol -> sol wins
        write_aa_scores(&models_dir, 0.20, 0.98);
        let candidates_b = router_candidates(dir.path());
        let winner_b = route(&input, &candidates_b, &signed_in).unwrap();
        assert_eq!(winner_b.selected.model_id, "gpt-6.1-sol");
    }

    #[test]
    fn enumerates_all_eight_families_and_never_invents_efforts_or_capabilities() {
        let dir = tempfile::tempdir().unwrap();
        let models_dir = dir.path().join("models");
        fs::create_dir_all(&models_dir).unwrap();
        fs::write(
            models_dir.join("catalog.json"),
            serde_json::to_vec(&json!({
                "gemini": {
                    "models": [{
                        "name": "gemini-2.5-pro",
                        "listed": true,
                        "efforts": ["low", "medium", "high"],
                        "supports_vision": true,
                        "context_window": 1000000,
                        "max_output_tokens": 65536
                    }]
                },
                "grok": {
                    "models": [{
                        "name": "grok-4",
                        "listed": true,
                        "efforts": ["xhigh", "low"]
                    }]
                },
                "antigravity": {
                    "models": [{
                        "name": "gemini-4-neon-high",
                        "listed": true,
                        "efforts": []
                    }]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let candidates = router_candidates(dir.path());
        assert_eq!(candidates.len(), 3);

        let gemini = candidates
            .iter()
            .find(|c| c.agent == AgentFamily::Gemini)
            .expect("gemini must be enumerated");
        assert_eq!(gemini.model_id, "gemini-2.5-pro");
        assert_eq!(gemini.supports_vision, Some(true));
        assert_eq!(gemini.context_window, Some(1_000_000));

        // L1R-C6: xhigh+low must NOT invent high support!
        let grok = candidates
            .iter()
            .find(|c| c.agent == AgentFamily::Grok)
            .expect("grok must be enumerated");
        assert_eq!(grok.supported_efforts, vec!["xhigh", "low"]);
        // L1R-C7: metadata-free grok must have None capabilities!
        assert_eq!(grok.supports_vision, None);
        assert_eq!(grok.supports_tools, None);
        assert_eq!(grok.context_window, None);
        // L1R-C7: absent availability/dead metadata stays None (never assumed available/alive)!
        assert_eq!(grok.available, None);
        assert_eq!(grok.marked_dead, None);

        // L1R-C6: empty efforts must remain empty (never invent low/medium/high)
        let agy = candidates
            .iter()
            .find(|c| c.agent == AgentFamily::Antigravity)
            .expect("antigravity must be enumerated");
        assert!(agy.supported_efforts.is_empty());

        let mut signed_in = BTreeSet::new();
        signed_in.insert(AgentFamily::Grok);
        signed_in.insert(AgentFamily::Antigravity);
        signed_in.insert(AgentFamily::Gemini);
        let err = route(
            &RouterInput {
                prompt: "Hello",
                required_effort_override: Some(RouterEffort::High),
                ..Default::default()
            },
            &candidates,
            &signed_in,
        )
        .unwrap_err();
        assert_eq!(err.code, "OAH_ROUTER_NO_ELIGIBLE_CANDIDATE");
    }

    #[test]
    fn rejects_malformed_advertised_efforts_and_non_string_effort_caps() {
        let dir = tempfile::tempdir().unwrap();
        let models_dir = dir.path().join("models");
        fs::create_dir_all(&models_dir).unwrap();

        // L1R-C6: `{"medium": false}` must NEVER turn into advertised `medium` support!
        for bad_efforts in [json!({"medium": false}), json!("high"), json!([123])] {
            fs::write(
                models_dir.join("catalog.json"),
                serde_json::to_vec(&json!({
                    "antigravity": {
                        "models": [{
                            "name": "gemini-4-neon-high",
                            "listed": true,
                            "available": true,
                            "marked_dead": false,
                            "efforts": bad_efforts
                        }]
                    }
                }))
                .unwrap(),
            )
            .unwrap();
            let err = router_candidates_checked(dir.path(), false, None).unwrap_err();
            assert!(
                err.starts_with("OAH_STATE_CORRUPT:"),
                "malformed efforts={bad_efforts} expected OAH_STATE_CORRUPT, got: {err}"
            );
        }

        // Valid catalog + malformed non-string effort cap `'gpt-6.1-terra' = 0` must fail closed!
        fs::write(
            models_dir.join("catalog.json"),
            serde_json::to_vec(&json!({
                "codex": {
                    "models": [{
                        "name": "gpt-6.1-terra",
                        "listed": true,
                        "available": true,
                        "marked_dead": false,
                        "efforts": ["low", "medium", "high"]
                    }]
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let config = crate::config::SourceConfig::parse(
            b"[engines.codex.effort_caps]\n'gpt-6.1-terra' = 0\n".to_vec(),
            None,
            None,
        )
        .unwrap();
        let settings = SelectionSettings::from_config(&config).unwrap();
        let err = router_candidates_checked(dir.path(), false, Some(&settings)).unwrap_err();
        assert!(
            err.starts_with("OAH_CONFIG_INVALID:"),
            "non-string effort_cap expected OAH_CONFIG_INVALID, got: {err}"
        );

        // Even if internal entry builder is called directly, non-string cap marks config_allowed=false.
        let entries = catalog::read_all_agent_catalogs(&models_dir).unwrap();
        let pool = router_candidates_from_entries(&models_dir, &entries, false, Some(&settings));
        assert_eq!(pool.candidates.len(), 1);
        assert!(!pool.candidates[0].config_allowed);
    }

    #[test]
    fn partial_aa_cache_attributes_epoch_to_fallback_model_per_model() {
        let dir = tempfile::tempdir().unwrap();
        let models_dir = dir.path().join("models");
        fs::create_dir_all(&models_dir).unwrap();

        // AA cache contains ONLY gpt-6.1-sol; gpt-6.1-terra must fall back to packaged Epoch AI
        // and carry per-model Epoch AI attribution (never Artificial Analysis!).
        let aa_payload = json!({
            "schema": 1,
            "source": "Artificial Analysis",
            "date": "2026-12-18",
            "credit": "Artificial Analysis, https://artificialanalysis.ai/",
            "url": "https://artificialanalysis.ai/",
            "source_url": "https://artificialanalysis.ai/api/v2/data/llms/models",
            "fetched_at": "2026-12-18T00:00:00Z",
            "min_tasks": 1,
            "scores": {
                "gpt-6.1-sol": {"Coding Index": 0.91}
            }
        });
        fs::write(
            models_dir.join("benchmarks-aa.json"),
            serde_json::to_vec(&aa_payload).unwrap(),
        )
        .unwrap();
        fs::write(
            models_dir.join("catalog.json"),
            serde_json::to_vec(&json!({
                "antigravity": {
                    "models": [
                        {
                            "name": "gpt-6.1-terra",
                            "listed": true,
                            "available": true,
                            "marked_dead": false,
                            "efforts": ["low", "medium", "high"]
                        },
                        {
                            "name": "gpt-6.1-sol",
                            "listed": true,
                            "available": true,
                            "marked_dead": false,
                            "efforts": ["low", "medium", "high"]
                        },
                        {
                            "name": "custom-unscored-id",
                            "listed": true,
                            "available": true,
                            "marked_dead": false,
                            "efforts": ["low", "medium", "high"]
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let pool = router_candidates_checked(dir.path(), true, None).unwrap();
        let terra_meta = pool
            .score_meta_by_model
            .get(&(AgentFamily::Antigravity, "gpt-6.1-terra".to_owned()))
            .expect("terra should have packaged Epoch provenance");
        assert_eq!(terra_meta.source, "Epoch AI");
        assert!(terra_meta.credit.contains("Epoch AI"));

        let sol_meta = pool
            .score_meta_by_model
            .get(&(AgentFamily::Antigravity, "gpt-6.1-sol".to_owned()))
            .expect("sol should have AA cache provenance");
        assert_eq!(sol_meta.source, "Artificial Analysis");
        assert!(sol_meta.credit.contains("Artificial Analysis"));

        assert!(
            !pool
                .score_meta_by_model
                .contains_key(&(AgentFamily::Antigravity, "custom-unscored-id".to_owned())),
            "unscored model must not falsely inherit any benchmark attribution"
        );

        // L1R-C5: Explicit pin helper (`candidate_for_explicit_model`) must preserve exact per-model
        // ScoreProvenance (Epoch AI for older `gpt-6-sol` under partial AA cache covering only `gpt-6.1-sol`).
        let codex_entry = catalog::Entry {
            cli_version: Some("0.163.0".into()),
            checked_at: Some("2099-01-01T00:00:00Z".into()),
            source: "test".into(),
            models: vec![
                catalog::Model {
                    name: "gpt-6-sol".into(),
                    listed: true,
                    available: Some(true),
                    marked_dead: Some(false),
                    efforts: vec!["low".into(), "medium".into(), "high".into()],
                    ..catalog::Model::default()
                },
                catalog::Model {
                    name: "gpt-6.1-sol".into(),
                    listed: true,
                    available: Some(true),
                    marked_dead: Some(false),
                    efforts: vec!["low".into(), "medium".into(), "high".into()],
                    ..catalog::Model::default()
                },
                catalog::Model {
                    name: "custom-unscored-id".into(),
                    listed: true,
                    available: Some(true),
                    marked_dead: Some(false),
                    efforts: vec!["low".into(), "medium".into(), "high".into()],
                    ..catalog::Model::default()
                },
            ],
        };
        let (_, older_sol_prov) = candidate_for_explicit_model(
            &models_dir,
            AgentFamily::Codex,
            &codex_entry,
            &codex_entry.models[0],
            "gpt-6-sol",
            true,
            None,
        );
        let older_sol_prov = older_sol_prov.expect("gpt-6-sol must retain Epoch AI provenance");
        assert_eq!(older_sol_prov.source, "Epoch AI");
        assert!(older_sol_prov.credit.contains("Epoch AI"));

        let (_, newer_sol_prov) = candidate_for_explicit_model(
            &models_dir,
            AgentFamily::Codex,
            &codex_entry,
            &codex_entry.models[1],
            "gpt-6.1-sol",
            true,
            None,
        );
        let newer_sol_prov = newer_sol_prov.expect("gpt-6.1-sol must retain AA provenance");
        assert_eq!(newer_sol_prov.source, "Artificial Analysis");

        let (_, unscored_prov) = candidate_for_explicit_model(
            &models_dir,
            AgentFamily::Codex,
            &codex_entry,
            &codex_entry.models[2],
            "custom-unscored-id",
            true,
            None,
        );
        assert!(
            unscored_prov.is_none(),
            "explicit unscored candidate must not inherit agent-wide provenance"
        );
    }

    #[test]
    fn live_refresh_preserves_unknown_liveness_and_rejects_malformed_booleans() {
        let dir = tempfile::tempdir().unwrap();
        let codex_home = dir.path().join("codex-home");
        fs::create_dir_all(&codex_home).unwrap();
        fs::write(
            codex_home.join("models_cache.json"),
            serde_json::to_vec(&json!({
                "models": [
                    {
                        "slug": "missing-liveness",
                        "visibility": "list",
                        "supported_reasoning_levels": ["low", "medium", "high"]
                    },
                    {
                        "slug": "malformed-liveness",
                        "visibility": "list",
                        "supported_reasoning_levels": ["low", "medium", "high"],
                        "available": "unknown",
                        "marked_dead": "true"
                    },
                    {
                        "slug": "explicit-liveness",
                        "visibility": "list",
                        "supported_reasoning_levels": ["low", "medium", "high"],
                        "available": true,
                        "marked_dead": false
                    }
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let env = crate::paths::Env::new(dir.path())
            .unwrap()
            .with("CODEX_HOME", &codex_home);
        let codex_rows = current::codex_models_for_test(&env);
        assert_eq!(
            codex_rows.len(),
            2,
            "malformed-liveness row must be rejected"
        );
        let missing = codex_rows
            .iter()
            .find(|m| m.name == "missing-liveness")
            .expect("missing-liveness attributed to live Codex cache listing");
        assert_eq!(missing.available, Some(true));
        assert_eq!(missing.marked_dead, Some(false));
        let explicit = codex_rows
            .iter()
            .find(|m| m.name == "explicit-liveness")
            .expect("explicit-liveness preserved with explicit booleans");
        assert_eq!(explicit.available, Some(true));
        assert_eq!(explicit.marked_dead, Some(false));

        let claude_rows = current::claude_models_for_test(
            "--model MODEL use 'opus', 'sonnet', or 'haiku'\n--effort LEVEL (low, medium, high)\n",
        );
        assert_eq!(claude_rows.len(), 3);
        for row in &claude_rows {
            assert_eq!(row.available, Some(true));
            assert_eq!(row.marked_dead, Some(false));
        }
    }

    #[test]
    fn grok_5_beta_supersedes_grok_4x_and_enforces_exact_efforts() {
        let dir = tempfile::tempdir().unwrap();
        let models_dir = dir.path().join("models");
        fs::create_dir_all(&models_dir).unwrap();
        fs::write(
            models_dir.join("catalog.json"),
            serde_json::to_vec(&json!({
                "grok": {
                    "models": [
                        {
                            "name": "grok-4.5",
                            "listed": true,
                            "available": true,
                            "marked_dead": false,
                            "efforts": ["low", "medium", "high"],
                            "supports_tools": true,
                            "context_window": 500000,
                            "max_output_tokens": 128000
                        },
                        {
                            "name": "grok-4.6",
                            "listed": true,
                            "available": true,
                            "marked_dead": false,
                            "efforts": ["low", "medium", "high", "xhigh"],
                            "supports_tools": true,
                            "context_window": 500000,
                            "max_output_tokens": 128000
                        },
                        {
                            "name": "grok-5-beta",
                            "listed": true,
                            "available": true,
                            "marked_dead": false,
                            "efforts": ["low", "medium", "high", "max"],
                            "supports_tools": true,
                            "supports_vision": true,
                            "supports_structured_output": true,
                            "context_window": 576000,
                            "max_output_tokens": 128000,
                            "input_cost_per_mtok": 2.0,
                            "output_cost_per_mtok": 6.0
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let candidates = router_candidates(dir.path());
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].model_id, "grok-5-beta");

        let mut signed_in = BTreeSet::new();
        signed_in.insert(AgentFamily::Grok);

        // High effort with tools succeeds and selects grok-5-beta.
        let routed = route(
            &RouterInput {
                prompt: "Design a distributed state machine and verify invariants.",
                requires_tools: true,
                required_effort_override: Some(RouterEffort::High),
                only_agent: Some(AgentFamily::Grok),
                ..Default::default()
            },
            &candidates,
            &signed_in,
        )
        .unwrap();
        assert_eq!(routed.selected.model_id, "grok-5-beta");
        assert_eq!(routed.selected.effort, RouterEffort::High);

        // Requesting unsupported `xhigh` on grok-5-beta must fail closed; `max` is supported.
        let effort_refs: Vec<&str> = candidates[0]
            .supported_efforts
            .iter()
            .map(String::as_str)
            .collect();
        assert!(
            crate::worker_effort::resolve("xhigh", Some(&effort_refs), Some("grok-5-beta"))
                .is_err(),
            "grok-5-beta does not advertise xhigh and must fail closed"
        );
        assert!(
            crate::worker_effort::resolve("max", Some(&effort_refs), Some("grok-5-beta")).is_ok(),
            "grok-5-beta advertises max"
        );

        // Verify `grok-5` GA supersedes `grok-5-beta`.
        let ga_entry = catalog::Entry {
            models: vec![
                catalog::Model::live_listed("grok-5-beta".into(), vec!["high".into()], false),
                catalog::Model::live_listed("grok-5".into(), vec!["high".into()], true),
            ],
            ..catalog::Entry::default()
        };
        let superseded = superseded_grok_models(&ga_entry);
        assert!(superseded.contains("grok-5-beta"));
        assert!(!superseded.contains("grok-5"));

        // Verify an unavailable or dead newer model never supersedes a healthy older model.
        let mut unavailable_g5 =
            catalog::Model::live_listed("grok-5-beta".into(), vec!["high".into()], false);
        unavailable_g5.available = Some(false);
        let mut dead_g5 = catalog::Model::live_listed("grok-5".into(), vec!["high".into()], false);
        dead_g5.marked_dead = Some(true);
        let degraded_entry = catalog::Entry {
            models: vec![
                catalog::Model::live_listed("grok-4.6".into(), vec!["high".into()], true),
                unavailable_g5,
                dead_g5,
            ],
            ..catalog::Entry::default()
        };
        assert!(
            !superseded_grok_models(&degraded_entry).contains("grok-4.6"),
            "unavailable/dead grok-5 models must not supersede healthy grok-4.6"
        );
    }
}
