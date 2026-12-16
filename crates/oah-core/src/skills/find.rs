use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::json;

use super::inventory::{InstalledSkill, installed};
use super::roots::{DefaultRootOptions, KitCache, default_roots, kit_roots};
use crate::config::{ConfigError, SourceConfig, SourceTable, SourceValue, Value};
use crate::design_coverage::catalog::{
    DiscoveryNeed, DiscoveryQuery, LocalQuery, SEEDS, discovery_coverage, discovery_needs,
    explain_seed, public_tech, validate_discovery_filter,
};
use crate::intent::python_repr;
use crate::lease_document::{SkillDesignSnapshot, read_skill_design_snapshot};
use crate::paths::Env;
use crate::review::json::{canonical, sha256_hex};

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Seed,
    Installed,
}

impl Provider {
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "seed" => Some(Self::Seed),
            "installed" => Some(Self::Installed),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Seed => "seed",
            Self::Installed => "installed",
        }
    }
}

pub struct Settings {
    pub provider: Option<Provider>,
    budget: u8,
    pins: Vec<String>,
    codex_plugin_cache: bool,
    config: SourceConfig,
}

impl Settings {
    pub fn load(root: &Path) -> Result<Self, ConfigError> {
        let config = SourceConfig::load(root)?;
        let settings = super::selection::settings_for(&config)?;
        let pins = leaf(&settings, "pins")
            .as_array()
            .expect("validated pins array")
            .iter()
            .map(|pin| pin.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| ConfigError::invalid("skills.pins must be an array of item names, such as [\"ponytail\"]; oah skills list shows the names"))?;
        let positive_interval = match leaf(&settings, "update_interval_days") {
            Value::Integer(days) => *days > 0,
            Value::WideInteger(days) => days.get().sign() == num_bigint::Sign::Plus,
            _ => unreachable!("validated integer"),
        };
        if !positive_interval {
            return Err(ConfigError::invalid(
                "skills.update_interval_days must be above 0; set auto_update = false to turn the check off",
            ));
        }
        let Some(SourceValue::Table(discovery)) = settings.get("discovery") else {
            unreachable!("validated discovery table")
        };
        let provider = leaf(discovery, "provider")
            .as_str()
            .expect("validated string");
        if !matches!(provider, "seed" | "installed" | "skills-sh" | "none") {
            return Err(ConfigError::invalid(
                "[skills.discovery] provider is one of seed, installed, skills-sh, none",
            ));
        }
        let budget = leaf(discovery, "max_queries")
            .as_integer()
            .filter(|budget| (0..=16).contains(budget))
            .ok_or_else(|| {
                ConfigError::invalid(
                    "[skills.discovery] max_queries is a whole number from 0 to 16",
                )
            })?;
        if leaf(discovery, "cache_hours")
            .as_float()
            .expect("validated number")
            < 0.0
        {
            return Err(ConfigError::invalid(
                "[skills.discovery] cache_hours is a number of hours, 0 or more",
            ));
        }
        Ok(Self {
            provider: Provider::named(provider),
            budget: budget as u8,
            pins,
            codex_plugin_cache: leaf(&settings, "codex_plugin_cache")
                .as_bool()
                .expect("validated bool"),
            config,
        })
    }
}

fn leaf<'a>(table: &'a SourceTable, name: &str) -> &'a Value {
    match table.get(name) {
        Some(SourceValue::Value(leaf)) => leaf.value(),
        _ => unreachable!("validated {name} setting"),
    }
}

pub struct Request<'a> {
    pub provider: Provider,
    pub design: Option<&'a str>,
    pub stage: Option<&'a str>,
    pub check: Option<&'a str>,
    pub tech: &'a [String],
    pub json: bool,
}

pub enum FindError {
    Usage(String),
    Design(crate::design_records::DesignReadError),
    Coverage(crate::design_coverage::CoverageError),
    PolicyChanged(String),
}

impl std::fmt::Display for FindError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Usage(message) => write!(f, "OAH_SKILLS_USAGE: {message}"),
            Self::Design(error) => error.fmt(f),
            Self::Coverage(error) => error.fmt(f),
            Self::PolicyChanged(message) => write!(
                f,
                "OAH_SKILL_NOT_DELIVERABLE(changed): {message}; prepare again"
            ),
        }
    }
}

pub fn render(
    request: Request<'_>,
    settings: &Settings,
    env: &Env,
    root: &Path,
    state: &Path,
) -> Result<String, FindError> {
    let snapshot = if let Some(reference) = request.design.filter(|reference| !reference.is_empty())
    {
        if !request.tech.is_empty() {
            return Err(FindError::Usage("--tech describes a need without a design; with --design the design's own technology decisions are used".into()));
        }
        let (project, design) = reference.split_once('/').ok_or_else(|| {
            FindError::Usage("--design is PROJECT/DESIGN, such as acme/booking".into())
        })?;
        Some(
            read_skill_design_snapshot(env, root, state, project, design)
                .map_err(FindError::Design)?
                .map_err(FindError::Coverage)?,
        )
    } else {
        None
    };
    let bare;
    let coverage = if let Some(snapshot) = &snapshot {
        &snapshot.coverage
    } else {
        bare = discovery_coverage(request.tech).map_err(FindError::Usage)?;
        &bare
    };
    validate_discovery_filter(request.stage, request.check).map_err(FindError::Usage)?;
    let needs: Vec<_> = discovery_needs(coverage)
        .filter(|need| request.stage.is_none_or(|stage| need.stage == stage))
        .filter(|need| request.check.is_none_or(|check| need.check == check))
        .map(Need::from)
        .collect();

    let file = settings.config.file();
    let current = crate::fsx::read_optional(file.path())
        .map_err(|error| FindError::PolicyChanged(error.to_string()))?;
    if current.as_deref() != file.source_bytes() {
        return Err(FindError::PolicyChanged("the local policy changed".into()));
    }

    let mut seeds = Vec::new();
    let mut installed = Vec::new();
    match request.provider {
        Provider::Seed => {
            let mut seen = BTreeSet::new();
            for need in &needs {
                for seed in SEEDS
                    .iter()
                    .filter(|seed| seed.stages.contains(&need.design_stage))
                {
                    if seen.insert(seed.id) {
                        let (holds, why) = explain_seed(seed, coverage);
                        seeds.push(SeedRow {
                            provider: Provider::Seed,
                            seed: seed.id,
                            skill: seed.skill,
                            mode: seed.mode,
                            condition: seed.condition,
                            holds,
                            why,
                            repo: seed.repository.0,
                            research_pin: seed.repository.1,
                            path: seed.path,
                        });
                    }
                }
            }
        }
        Provider::Installed => installed = installed_matches(&needs, settings, env, root, state),
    }

    if request.json {
        return Ok(format!(
            "{}\n",
            serde_json::to_string_pretty(&Report {
                version: 1,
                operation: Operation {
                    kind: if snapshot.is_some() {
                        "design-inspect"
                    } else {
                        "public-explore"
                    },
                    task: (),
                    lease: (),
                    design: snapshot.as_ref(),
                },
                provider: request.provider,
                budget: settings.budget,
                requests: 0,
                needs,
                seeds,
                installed,
                outcome: "ok",
            })
            .expect("local discovery report is JSON")
        ));
    }

    let mut out = format!(
        "OAH_SKILL_FIND provider={} requests=0/{}\n",
        request.provider.name(),
        settings.budget
    );
    for need in needs {
        let check = format!("{}.{}", need.design_stage, need.check);
        for item in need.local {
            let labels = item
                .labels
                .iter()
                .map(|(label, value)| format!("{label}={value}"))
                .collect::<Vec<_>>()
                .join(", ");
            let template = python_repr(&item.template);
            let _ = writeln!(
                out,
                "  {check:28} {:14} {template} needs a public value ({labels})",
                "local-only"
            );
        }
    }
    for item in seeds {
        let holds = match item.holds {
            Some(true) => "applies",
            Some(false) => "does not apply",
            None => "undecided",
        };
        let _ = writeln!(
            out,
            "  seed {:4} {:34} {:18} {holds}: {}",
            item.seed, item.skill, item.mode, item.why
        );
    }
    for item in installed {
        let _ = writeln!(out, "  installed {:30} {}", item.skill, item.label);
    }
    Ok(out)
}

fn installed_matches(
    needs: &[Need<'_>],
    settings: &Settings,
    env: &Env,
    root: &Path,
    state: &Path,
) -> Vec<InstalledRow> {
    let words: BTreeSet<_> = needs
        .iter()
        .flat_map(|need| {
            need.queries
                .iter()
                .flat_map(|query| query.text.split_whitespace())
                .chain(
                    need.tech
                        .values()
                        .copied()
                        .filter(|value| public_tech(value)),
                )
        })
        .filter(|word| {
            word.len() > 2
                && !matches!(
                    *word,
                    "design" | "patterns" | "skill" | "skills" | "best" | "practices"
                )
        })
        .collect();
    if words.is_empty() {
        return Vec::new();
    }
    let home_var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let Some(home) = env
        .non_empty(home_var)
        .map(PathBuf::from)
        .or_else(std::env::home_dir)
    else {
        return Vec::new();
    };
    let pins = settings.pins.iter().map(String::as_str).collect::<Vec<_>>();
    let kit = kit_roots(state, &pins, None);
    let roots = default_roots(
        root,
        &home,
        env,
        DefaultRootOptions {
            kit_cache: Some(KitCache::Roots(&kit)),
            codex_plugin_cache: settings.codex_plugin_cache,
            engine: None,
        },
    );
    installed(&roots)
        .skills
        .into_iter()
        .filter_map(|skill| {
            let text = format!("{} {}", skill.name, skill.description).to_lowercase();
            words
                .iter()
                .any(|word| text.contains(word))
                .then(|| InstalledRow::from(skill))
        })
        .collect()
}

#[derive(Serialize)]
struct Operation<'a> {
    kind: &'static str,
    task: (),
    lease: (),
    design: Option<&'a SkillDesignSnapshot>,
}

#[derive(Serialize)]
struct Report<'a> {
    version: u8,
    operation: Operation<'a>,
    provider: Provider,
    budget: u8,
    requests: u8,
    needs: Vec<Need<'a>>,
    seeds: Vec<SeedRow>,
    installed: Vec<InstalledRow>,
    outcome: &'static str,
}

#[derive(Serialize)]
struct Need<'a> {
    id: String,
    design_stage: &'static str,
    check: &'static str,
    tech: BTreeMap<&'static str, &'a str>,
    queries: Vec<DiscoveryQuery<'a>>,
    local: Vec<LocalQuery<'a>>,
    searches: [(); 0],
    deferred: [(); 0],
    search_path: (),
    outcome: &'static str,
}

impl<'a> From<DiscoveryNeed<'a>> for Need<'a> {
    fn from(need: DiscoveryNeed<'a>) -> Self {
        let identity = json!({
            "version": 1, "design_stage": need.stage, "check": need.check, "tech": need.tech,
        });
        Self {
            id: format!("sha256:{}", sha256_hex(canonical(&identity).as_bytes())),
            design_stage: need.stage,
            check: need.check,
            tech: need.tech,
            queries: need.queries,
            outcome: if need.local.is_empty() {
                "not-searched"
            } else {
                "local-only"
            },
            local: need.local,
            searches: [],
            deferred: [],
            search_path: (),
        }
    }
}

#[derive(Serialize)]
struct SeedRow {
    provider: Provider,
    seed: &'static str,
    skill: &'static str,
    mode: &'static str,
    condition: &'static str,
    holds: Option<bool>,
    why: String,
    repo: &'static str,
    research_pin: &'static str,
    path: &'static str,
}

#[derive(Serialize)]
struct InstalledRow {
    provider: Provider,
    skill: String,
    origin: String,
    label: String,
    digest16: String,
}

impl From<InstalledSkill> for InstalledRow {
    fn from(skill: InstalledSkill) -> Self {
        Self {
            provider: Provider::Installed,
            skill: skill.name,
            origin: skill.origin,
            label: skill.label,
            digest16: skill.digest,
        }
    }
}
