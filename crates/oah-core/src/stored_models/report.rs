use super::{
    Engine, Profile, ReportedScores, SelectionSettings, StoredModels, TIERS, Tier,
    benchmarks::{Benchmark, PACKAGED, StoredBenchmarks},
    candidates::Candidates,
    catalog::{Entry, Model},
    current::{CurrentCatalog, shown_optional, timestamp},
    plain_name,
    prepared::Prepared,
    preview::config_warnings,
    state, unpooled,
};
use crate::{
    config::SourceConfig,
    net::Transport,
    paths::{Env, PathsErrorKind, ProjectKind, locate_project},
    worker_admission::shown,
    worker_scoring::pick_at_step,
};
use serde::{Serialize, Serializer, ser::SerializeMap};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fmt::Write, path::PathBuf, time::SystemTime};

#[derive(Serialize)]
pub struct CatalogReport {
    engines: Ordered<EngineReport>,
}

pub(super) struct Ordered<T>(pub Vec<(String, T)>);

impl<T: Serialize> Serialize for Ordered<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (name, value) in &self.0 {
            map.serialize_entry(name, value)?;
        }
        map.end()
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum EngineReport {
    Ready(Box<EngineCatalog>),
    Refused { error: String },
}

#[derive(Serialize)]
struct EngineCatalog {
    cli_version: Option<String>,
    checked_at: Option<String>,
    source: String,
    refreshed: Option<String>,
    warnings: Vec<String>,
    models: Vec<Model>,
    allowed_models: Vec<String>,
    effort_caps: Ordered<Option<String>>,
    tier_pools: Ordered<Option<Vec<String>>>,
    tiers: Ordered<TierReport>,
    unpooled: Vec<String>,
    profile: &'static str,
    scores: Option<ReportedScores>,
    left_out: BTreeMap<String, String>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum TierReport {
    Selected {
        model: String,
        model_source: &'static str,
        requested_effort: String,
        effort: String,
        floor: Floor,
        #[serde(flatten)]
        choices: Box<Candidates>,
    },
    Refused {
        error: String,
    },
}

#[derive(Serialize)]
struct Floor {
    tier: Tier,
    model: String,
    effort: String,
}

pub fn model_catalog(
    env: &Env,
    refresh: bool,
    transport: &dyn Transport,
) -> Result<CatalogReport, String> {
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
    let state = env
        .var("OAH_STATE_DIR")
        .filter(|value| !value.is_empty())
        .map_or_else(|| common_dir.join("oah"), PathBuf::from);
    let stored = StoredModels::read(&state);
    let mut engines = Vec::new();
    let mut session = None;
    let mut tried_scores = false;
    for engine in Engine::ALL {
        let config = &settings.engines[engine as usize];
        let report = match stored.current(engine, config, env, settings.ttl_hours, refresh) {
            Ok(mut current) => {
                let mut changes = Vec::new();
                let rebuilt = current.refreshed.is_some();
                if rebuilt {
                    state::save_catalog(&stored.dir, engine, &current.entry)?;
                }
                let (data, before) = if settings.fetch_scores {
                    let (original, active) = session.get_or_insert_with(|| {
                        let data = StoredBenchmarks::read(&stored.dir);
                        current.warnings.extend(data.notices.iter().cloned());
                        (data.clone(), data)
                    });
                    if rebuilt && !tried_scores {
                        tried_scores = true;
                        current.warnings.extend(active.refresh(
                            &stored.dir,
                            env,
                            settings.ttl_hours,
                            transport,
                        ));
                    }
                    let (data, missing) = active.select(engine, &current.entry);
                    if rebuilt && !missing.is_empty() {
                        let names = missing
                            .into_iter()
                            .filter(|name| plain_name(name))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let names = if names.is_empty() {
                            "a listed model"
                        } else {
                            &names
                        };
                        current.warnings.push(format!("OAH_SCORES_AA_UNUSED: Artificial Analysis has no score for {names}, which the {engine} CLI lists, so Epoch AI scores choose the {engine} model. It clears once Artificial Analysis scores that model; `oah models` shows the scores in use"));
                    }
                    let before = current
                        .previous
                        .as_ref()
                        .map(|entry| original.select(engine, entry).0);
                    (data, before)
                } else {
                    (&*PACKAGED, current.previous.as_ref().map(|_| &*PACKAGED))
                };
                let profile = settings.profile.unwrap_or(Profile::Balanced);
                let view = Prepared::new(engine, &current.entry, data, config, profile);
                let unpooled: Vec<_> = unpooled(&current.entry, config)
                    .into_iter()
                    .map(str::to_owned)
                    .collect();
                let unpooled_notices = unpooled.iter().map(|name| format!(
                    "OAH_MODEL_NEW_UNPOOLED: the {engine} CLI lists {name}, which is in no [engines.{engine}.tier_pools] entry, so the judge will not pick it. To qualify it, add the name to [engines.{engine}.tier_pools] in .oah/config.toml; oah will not add it for you"
                ));
                let mut warnings = current.warnings.clone();
                if rebuilt {
                    warnings.extend(unpooled_notices.clone());
                    warnings.extend(score_notices(&view));
                    if let Some((previous, data)) = current.previous.as_ref().zip(before) {
                        changes = score_changes(&view, previous, data, &mut warnings);
                    }
                }
                let tiers: Vec<_> = TIERS
                    .into_iter()
                    .map(|tier| {
                        (
                            tier.as_str().to_owned(),
                            tier_report(&view, &current, tier, &mut warnings),
                        )
                    })
                    .collect();
                let resolutions: Vec<_> = TIERS
                    .into_iter()
                    .zip(&tiers)
                    .filter_map(|(tier, (_, report))| match report {
                        TierReport::Selected {
                            model,
                            effort,
                            model_source,
                            ..
                        } => Some((tier, model.as_str(), effort.as_str(), *model_source)),
                        TierReport::Refused { .. } => None,
                    })
                    .collect();
                state::record(&stored.dir, engine, &current, &resolutions, changes)?;
                extend_unique(&mut warnings, unpooled_notices);
                if crate::worker_model::old_order(
                    engine.as_str(),
                    &config.order.iter().map(String::as_str).collect::<Vec<_>>(),
                ) {
                    warnings.push(format!("OAH_MODEL_ORDER_IGNORED: [engines.{engine}] quality_order is the old default, so it was ignored and scores choose. Remove the line, or list other models in .oah/config.toml to rank them yourself"));
                }
                let (profile, scores, left_out) = view.score_report();
                if scores.is_none() {
                    warnings.push(format!("OAH_MODEL_NO_SCORES: {}", view.scores.failure));
                }
                EngineReport::Ready(Box::new(EngineCatalog {
                    cli_version: current.entry.cli_version,
                    checked_at: current.entry.checked_at,
                    source: current.entry.source,
                    refreshed: current.refreshed,
                    warnings,
                    models: current.entry.models,
                    allowed_models: config.allowed.clone(),
                    effort_caps: Ordered(config.caps.clone()),
                    tier_pools: Ordered(config.pools.clone()),
                    tiers: Ordered(tiers),
                    unpooled,
                    profile,
                    scores,
                    left_out,
                }))
            }
            Err(error) if error.starts_with("OAH_STATE_") => return Err(error),
            Err(error) => EngineReport::Refused { error },
        };
        engines.push((engine.as_str().to_owned(), report));
    }
    Ok(CatalogReport {
        engines: Ordered(engines),
    })
}

fn tier_report(
    view: &Prepared<'_>,
    current: &CurrentCatalog,
    tier: Tier,
    warnings: &mut Vec<String>,
) -> TierReport {
    let resolved = (|| {
        let notices = config_warnings(view.engine, view.config, view.entry, current.fresh)?;
        let (model, model_source, effort) = view.resolve(tier, tier, false, shown)?;
        let choices = view.candidates(tier, &model)?;
        extend_unique(
            warnings,
            notices
                .into_iter()
                .chain(view.cap_warning(tier, tier, &model, &effort, |name| name)),
        );
        Ok(TierReport::Selected {
            requested_effort: view.config.tiers[tier as usize].effort.clone(),
            floor: Floor {
                tier,
                model: model.clone(),
                effort: effort.clone(),
            },
            model,
            model_source,
            effort,
            choices: Box::new(choices),
        })
    })();
    resolved.unwrap_or_else(|error| TierReport::Refused { error })
}

fn extend_unique(warnings: &mut Vec<String>, notices: impl IntoIterator<Item = String>) {
    for notice in notices {
        if !warnings.contains(&notice) {
            warnings.push(notice);
        }
    }
}

fn score_notices<'a>(view: &'a Prepared<'a>) -> impl Iterator<Item = String> + 'a {
    let engine = view.engine;
    view.scores.left_out.iter().filter_map(move |(&name, &reason)| {
        if !plain_name(name) { return None; }
        match reason {
            "unknown-family" => Some(format!("OAH_MODEL_UNKNOWN_FAMILY: the {engine} CLI lists {name}, which is no family oah knows, so it is never chosen automatically. To use it, name it in [engines.{engine}] quality_order or a tier in .oah/config.toml, or update oah")),
            "unscored" => {
                let kept = view.scores.stays.get(name).map_or_else(String::new, |stays| format!(", so {stays} stays"));
                Some(format!("OAH_MODEL_UNSCORED: the {engine} CLI lists {name}, which has no usable score yet{kept}. It joins when a score arrives; to use it now, name it in .oah/config.toml"))
            }
            _ => None,
        }
    })
}

fn score_changes(
    view: &Prepared<'_>,
    previous: &Entry,
    data: &Benchmark,
    warnings: &mut Vec<String>,
) -> Vec<Value> {
    let engine = view.engine;
    if view.listed_order().iter().any(|name| {
        view.config.allowed.is_empty() || view.config.allowed.iter().any(|allowed| allowed == name)
    }) || !TIERS
        .into_iter()
        .any(|tier| view.config.tiers[tier as usize].pin.is_empty() && view.pool(tier).is_empty())
    {
        return Vec::new();
    }
    let old_view = Prepared::new(engine, previous, data, view.config, view.profile);
    let before = old_view.score_set();
    let after = view.score_set();
    let stamp = timestamp(SystemTime::now());
    (0..=Tier::Max as u8).filter_map(|step| {
        let old = pick_at_step(&before, step, Tier::Low, view.profile, None).ok()?.model;
        let new = pick_at_step(&after, step, Tier::Low, view.profile, None).ok()?.model;
        if old == new { return None; }
        let why = if !view.entry.model(old).is_some_and(|model| model.listed) {
            format!("{old} is no longer listed")
        } else if view.scores.left_out.get(old) == Some(&"superseded") || !before.models.iter().any(|row| row.model == new) {
            "newer generation".to_owned()
        } else if data.provenance() != view.data.provenance() {
            "the scores changed".to_owned()
        } else {
            "the eligible models changed".to_owned()
        };
        warnings.push(format!("OAH_MODEL_CHANGED: {engine} step {step} now uses {new} (was {old}): {why}; run `oah models` to see the scores, or set a pin in [engines.{engine}.tiers] to keep a model"));
        Some(json!({"ts": stamp, "engine": engine, "field": "model", "step": step, "old": old, "new": new, "why": why}))
    }).collect()
}

impl CatalogReport {
    pub fn warnings(&self) -> impl Iterator<Item = &str> {
        self.engines
            .0
            .iter()
            .flat_map(|(_, report)| match report {
                EngineReport::Ready(report) => report.warnings.as_slice(),
                EngineReport::Refused { .. } => &[],
            })
            .map(String::as_str)
    }

    pub fn json(&self) -> String {
        let json = serde_json::to_string_pretty(self).expect("serializable catalog report");
        format!("{}\n", crate::models_records::ascii_json(&json))
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        for (engine, report) in &self.engines.0 {
            let report = match report {
                EngineReport::Ready(report) => report,
                EngineReport::Refused { error } => {
                    writeln!(out, "{engine}: {error}").unwrap();
                    continue;
                }
            };
            let names = report
                .models
                .iter()
                .map(|model| model.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let names = if report.models.is_empty() {
                "none reported"
            } else {
                &names
            };
            writeln!(
                out,
                "{engine}: CLI {} · checked {} · models: {names}",
                shown_optional(&report.cli_version),
                shown_optional(&report.checked_at)
            )
            .unwrap();
            let caps = report
                .effort_caps
                .0
                .iter()
                .filter_map(|(name, cap)| Some(format!("{name}={}", cap.as_ref()?)))
                .collect::<Vec<_>>()
                .join(", ");
            let pools = report
                .tier_pools
                .0
                .iter()
                .filter_map(|(tier, names)| {
                    let names = names.as_ref().filter(|names| !names.is_empty())?;
                    Some(format!("{tier}: {}", names.join(", ")))
                })
                .collect::<Vec<_>>()
                .join("; ");
            writeln!(
                out,
                "  judge: allowed {} · caps {} · pools {}",
                nonempty(&report.allowed_models.join(", "), "any"),
                nonempty(&caps, "none"),
                nonempty(&pools, "none")
            )
            .unwrap();
            let profile = report.profile;
            if let Some(scores) = &report.scores {
                let rows = scores
                    .models
                    .iter()
                    .map(|row| format!("{} {:.1}", row.model, row.score))
                    .collect::<Vec<_>>()
                    .join(", ");
                let source = &scores.source;
                let date = &scores.date;
                let description = match &scores.fetched_at {
                    None => format!("the {source} snapshot shipped with oah ({date})"),
                    Some(stamp) if source == "Artificial Analysis" => {
                        format!("{source} with your key, fetched {stamp}")
                    }
                    Some(stamp) => format!("{source}, fetched {stamp}"),
                };
                writeln!(out, "  profile {profile} · scores {source} {date}: {rows}\n  scores from: {description}\n  credit: {}", scores.credit).unwrap();
            } else {
                writeln!(out, "  profile {profile} · no usable scores").unwrap();
            }
            if !report.left_out.is_empty() {
                writeln!(out, "  left out: {}", reasons(report.left_out.iter())).unwrap();
            }
            for (tier, row) in &report.tiers.0 {
                match row {
                    TierReport::Refused { error } => writeln!(out, "  {tier:6} {error}").unwrap(),
                    TierReport::Selected {
                        model,
                        model_source,
                        requested_effort,
                        effort,
                        choices,
                        ..
                    } => {
                        write!(out, "  {tier:6} {model} ({model_source}) effort {effort}").unwrap();
                        if requested_effort != effort {
                            write!(out, " from {requested_effort}").unwrap();
                        }
                        let mut grouped = Vec::<(&str, Vec<&str>)>::new();
                        for (model, effort) in &choices.candidates {
                            if let Some((name, levels)) = grouped.last_mut()
                                && *name == model
                            {
                                levels.push(effort);
                            } else {
                                grouped.push((model, vec![effort]));
                            }
                        }
                        let candidates = grouped
                            .into_iter()
                            .map(|(name, levels)| format!("{name} ({})", levels.join(", ")))
                            .collect::<Vec<_>>()
                            .join(" · ");
                        writeln!(
                            out,
                            "\n         candidates at floor {tier}: {}",
                            nonempty(&candidates, "none")
                        )
                        .unwrap();
                        if !choices.excluded.0.is_empty() {
                            writeln!(
                                out,
                                "         not candidates at floor {tier}: {}",
                                reasons(choices.excluded.0.iter().map(|(a, b)| (a, b)))
                            )
                            .unwrap();
                        }
                        if let Some(note) = &choices.note {
                            writeln!(out, "         {note}").unwrap();
                        }
                    }
                }
            }
        }
        out
    }
}

fn reasons<'a>(rows: impl Iterator<Item = (&'a String, &'a String)>) -> String {
    rows.map(|(name, reason)| format!("{name} ({reason})"))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn nonempty<'a>(text: &'a str, fallback: &'a str) -> &'a str {
    if text.is_empty() { fallback } else { text }
}
