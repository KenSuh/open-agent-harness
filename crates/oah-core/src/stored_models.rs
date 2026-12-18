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
pub use preview::{ModelPreview, recommend_model};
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

/// Build router [`CandidateModel`]s from the live `stored_models` catalog and benchmark scores.
///
/// Newly refreshed or discovered models in `catalog.json` automatically enter the router's
/// candidate pool without hardcoded model-ID allowlists.
pub fn router_candidates(oah_home: &Path) -> Vec<crate::router::filter::CandidateModel> {
    use crate::router::{filter::AgentFamily, filter::CandidateModel, signals::RouterEffort};

    let models_dir = oah_home.join("models");
    let catalog_entries = catalog::read_catalog(&models_dir).ok();
    let mut out = Vec::new();

    if let Some(entries) = catalog_entries {
        for (engine, entry_res) in Engine::ALL.into_iter().zip(entries) {
            let Ok(Some(entry)) = entry_res else {
                continue;
            };
            let agent = match engine {
                Engine::Claude => AgentFamily::Claude,
                Engine::Codex => AgentFamily::Codex,
            };
            let total = entry.models.len().max(1) as f64;
            for (idx, model) in entry.models.iter().enumerate() {
                if !model.listed {
                    continue;
                }
                let mut efforts: Vec<RouterEffort> = model
                    .efforts
                    .iter()
                    .filter_map(|e| RouterEffort::parse_capped(e))
                    .collect();
                efforts.sort();
                efforts.dedup();
                if efforts.is_empty() {
                    efforts = vec![RouterEffort::Low, RouterEffort::Medium, RouterEffort::High];
                }

                let bench_score = PACKAGED
                    .scores
                    .get(&model.name)
                    .and_then(|tasks| {
                        let sum: f64 = tasks.values().copied().sum();
                        let count = tasks.len();
                        (count > 0).then_some((sum / count as f64 / 100.0).clamp(0.0, 1.0))
                    })
                    .unwrap_or(0.75);

                let lower = model.name.to_ascii_lowercase();
                let is_mini = lower.contains("mini") || lower.contains("haiku") || lower.contains("flash");
                let estimated_cost = if is_mini { 0.20 } else { 0.65 };
                let speed = if is_mini { 0.90 } else { 0.65 };
                let curated_order = (1.0 - (idx as f64 / total) * 0.5).clamp(0.0, 1.0);

                out.push(CandidateModel {
                    agent,
                    model_id: model.name.clone(),
                    supported_efforts: efforts,
                    supports_tools: true,
                    supports_vision: !lower.contains("mini"),
                    supports_structured_output: true,
                    context_window: 200_000,
                    max_output_tokens: 16_384,
                    available: true,
                    marked_dead: false,
                    task_quality: bench_score,
                    capability: bench_score,
                    estimated_cost,
                    speed,
                    reliability: 0.90,
                    curated_order,
                });
            }
        }
    }

    out
}
