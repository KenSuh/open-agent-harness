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

/// Pool of router candidates built from live catalog entries and validated benchmark scores,
/// along with benchmark provenance metadata.
#[derive(Clone, Debug, Default)]
pub struct RouterCandidatePool {
    pub candidates: Vec<crate::router::filter::CandidateModel>,
    pub score_source: Option<String>,
    pub score_date: Option<String>,
    pub score_credit: Option<String>,
    pub score_meta_by_agent: BTreeMap<crate::router::filter::AgentFamily, (String, String, String)>,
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
    use crate::router::{filter::AgentFamily, filter::CandidateModel, signals::RouterEffort};

    let stored = fetch_scores.then(|| StoredBenchmarks::read(models_dir));
    let notices = stored
        .as_ref()
        .map_or_else(Vec::new, |benchmarks| benchmarks.notices.clone());

    let mut out = Vec::new();
    let mut score_source: Option<String> = None;
    let mut score_date: Option<String> = None;
    let mut score_credit: Option<String> = None;
    let mut score_meta_by_agent: BTreeMap<AgentFamily, (String, String, String)> = BTreeMap::new();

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

        if !active_benchmark.source.is_empty() {
            score_meta_by_agent.insert(
                agent,
                (
                    active_benchmark.source.clone(),
                    active_benchmark.date.clone(),
                    active_benchmark.credit.clone(),
                ),
            );
            if score_source.is_none() {
                score_source = Some(active_benchmark.source.clone());
                score_date = Some(active_benchmark.date.clone());
                score_credit = Some(active_benchmark.credit.clone());
            }
        }

        let engine_settings =
            settings.and_then(|s| legacy_engine.map(|e| &s.engines[e as usize]));

        // L1R-C5: Reuse `scores::prepare` common-task normalization for Claude/Codex so
        // models evaluated on different task subsets never invert benchmark rankings.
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

        let total = entry.models.len().max(1) as f64;
        for (idx, model) in entry.models.iter().enumerate() {
            if !model.listed {
                continue;
            }

            // L1R-C6: Never clamp or invent advertised effort levels!
            let supported_efforts = model.efforts.clone();

            let mut config_allowed = engine_settings
                .is_none_or(|cfg| cfg.allowed.is_empty() || cfg.allowed.contains(&model.name));

            let max_allowed_effort = engine_settings.and_then(|cfg| {
                cfg.caps
                    .iter()
                    .find(|(name, _)| name == &model.name)
                    .and_then(|(_, cap)| cap.as_deref())
                    .and_then(|raw_cap| match RouterEffort::cap_requested(raw_cap) {
                        Some(capped) => Some(capped),
                        None => {
                            // Unknown configured effort cap fails closed.
                            config_allowed = false;
                            None
                        }
                    })
            });

            // L1R-C5: Resolve live benchmark scores via validated cache, common-task normalization,
            // and source precedence.
            let tasks = lookup_benchmark_tasks(
                agent,
                legacy_engine,
                &model.name,
                active_benchmark,
                stored.as_ref(),
            );
            let normalized_score = prepared_scores
                .as_ref()
                .and_then(|map| map.get(&model.name).copied());
            let (task_quality, capability) =
                derive_quality_and_capability(model, tasks, normalized_score);

            // Real pricing from catalog or packaged `families.json`; never name-based guessing.
            let total_price = model
                .input_cost_per_mtok
                .zip(model.output_cost_per_mtok)
                .map(|(i, o)| (i + o).max(0.0))
                .or_else(|| legacy_engine.and_then(|e| families::price_for(e, &model.name)));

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

            // L1R-C7: Source real capability metadata only; metadata-free models stay `None`.
            let available = model.listed && model.available.unwrap_or(true);
            let marked_dead = model.marked_dead.unwrap_or(false);

            out.push(CandidateModel {
                agent,
                model_id: model.name.clone(),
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
            });
        }
    }

    RouterCandidatePool {
        candidates: out,
        score_source,
        score_date,
        score_credit,
        score_meta_by_agent,
        notices,
    }
}

fn lookup_benchmark_tasks<'a>(
    _agent: crate::router::filter::AgentFamily,
    legacy_engine: Option<Engine>,
    model_name: &'a str,
    active: &'a benchmarks::Benchmark,
    stored: Option<&'a StoredBenchmarks>,
) -> Option<&'a benchmarks::Tasks> {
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
        return Some(tasks);
    }
    if legacy_engine.is_none()
        && let Some(benchmarks) = stored
    {
        if let Some(aa) = &benchmarks.aa
            && let Some(tasks) = lookup_in(aa)
        {
            return Some(tasks);
        }
        if let Some(epoch) = &benchmarks.epoch
            && let Some(tasks) = lookup_in(epoch)
        {
            return Some(tasks);
        }
    }
    lookup_in(&PACKAGED)
}

fn derive_quality_and_capability(
    model: &catalog::Model,
    tasks: Option<&benchmarks::Tasks>,
    normalized_score: Option<f64>,
) -> (f64, f64) {
    if let (Some(q), Some(cap)) = (model.task_quality, model.capability) {
        return (q, cap);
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
        );
    }
    let Some(tasks) = tasks.filter(|t| !t.is_empty()) else {
        // Conservative unscored prior so unscored IDs never silently outrank benchmarked models.
        return (
            model.task_quality.unwrap_or(0.25),
            model.capability.unwrap_or(0.20),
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
        );
    }

    let values: Vec<f64> = tasks.values().copied().filter(|v| v.is_finite()).collect();
    if values.is_empty() {
        return (
            model.task_quality.unwrap_or(0.25),
            model.capability.unwrap_or(0.20),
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
                            "efforts": ["low", "medium", "high"],
                            "supports_tools": true,
                            "context_window": 200000,
                            "max_output_tokens": 32768
                        },
                        {
                            "name": "gpt-6.1-sol",
                            "listed": true,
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

        // L1R-C6: empty efforts must remain empty (never invent low/medium/high)
        let agy = candidates
            .iter()
            .find(|c| c.agent == AgentFamily::Antigravity)
            .expect("antigravity must be enumerated");
        assert!(agy.supported_efforts.is_empty());

        let mut signed_in = BTreeSet::new();
        signed_in.insert(AgentFamily::Grok);
        signed_in.insert(AgentFamily::Antigravity);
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
}
