use super::{Engine, Profile, TIERS, Tier};
use crate::config::{
    AgentId, BUILTIN_SECTIONS, ConfigError, SourceConfig, SourceTable, SourceValue, Table, Value,
    is_section_id,
};
use crate::intent::python_repr;
use crate::worker_effort::{AUTO_EFFORT_CAP, cap_auto_label, rank};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

pub struct SelectionSettings {
    pub(super) engines: [EngineSettings; 2],
    pub(super) profile: Option<Profile>,
    pub(super) fetch_scores: bool,
    pub(super) ttl_hours: f64,
    stages: Result<StageSettings, String>,
    validation: Option<String>,
}

#[derive(Debug)]
pub enum SettingsError {
    Config(String),
    Engine(String),
}

impl SettingsError {
    pub fn source_name(&self) -> &'static str {
        match self {
            Self::Config(_) => "ConfigError",
            Self::Engine(_) => "EngineError",
        }
    }
}

impl std::fmt::Display for SettingsError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Config(message) | Self::Engine(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for SettingsError {}

pub(super) struct EngineSettings {
    pub command: Option<Vec<String>>,
    pub allowed: Vec<String>,
    pub order: Vec<String>,
    pub pools: Vec<(String, Option<Vec<String>>)>,
    pub caps: Vec<(String, Option<String>)>,
    pub tiers: [TierSettings; 4],
    valid_order: bool,
    valid_allowed: bool,
}

pub(super) struct TierSettings {
    pub pin: String,
    pub effort: String,
    valid_effort: bool,
    positive_timeout: bool,
}

impl SelectionSettings {
    pub(crate) fn native_review_profile(&self, tier: Tier) -> Option<(&str, &str, Vec<String>)> {
        self.validate_preview().ok()?;
        let stages = self.stages();
        if stages.owner("review").ok()? != AgentId::Codex {
            return None;
        }
        let values = &self.engines[Engine::Codex as usize].tiers[tier as usize];
        let mut warnings = stages.warnings.clone();
        if stages.owner("initial").ok() == Some(AgentId::Codex) {
            warnings.push("OAH_REVIEW_NOT_INDEPENDENT: codex both writes and reviews code, so same-engine review is not independent; configure a different engine for [stages] review if you have one".into());
        }
        Some((
            if values.pin.is_empty() {
                "host-selected"
            } else {
                &values.pin
            },
            cap_auto_label(&values.effort),
            warnings,
        ))
    }

    pub fn from_config(config: &SourceConfig) -> Result<Self, SettingsError> {
        Self::from_source(config).map_err(|error| SettingsError::Config(error.to_string()))
    }

    pub(crate) fn from_source(config: &SourceConfig) -> Result<Self, ConfigError> {
        let stages = stage_settings(config);
        let engines = config.section("engines", &DEFAULTS.0)?;
        let models = config.section("models", &DEFAULTS.1)?;
        let profile_name = string(&models, "profile");
        let profile = match profile_name.as_str() {
            "performance" => Some(Profile::Performance),
            "balanced" => Some(Profile::Balanced),
            "efficient" => Some(Profile::Efficient),
            _ => None,
        };
        let engines =
            Engine::ALL.map(|engine| EngineSettings::from_table(table(&engines, engine.as_str())));
        let ttl_hours = leaf(&models, "ttl_hours")
            .and_then(Value::as_float)
            .unwrap_or(f64::NAN);
        let validation = Engine::ALL
            .into_iter()
            .find_map(|engine| engines[engine as usize].invalid(engine))
            .or_else(|| {
                (!positive(&models, "ttl_hours"))
                    .then(|| "models.ttl_hours must be a positive number of hours".to_owned())
            })
            .or_else(|| {
                profile.is_none().then(|| {
                    format!(
                        "models.profile = {}; use one of: performance, balanced, efficient",
                        python_repr(&profile_name)
                    )
                })
            })
            .or_else(|| {
                (!matches!(leaf(&models, "fetch_scores"), Some(Value::Boolean(_))))
                    .then(|| "models.fetch_scores must be true or false".to_owned())
            });
        Ok(Self {
            engines,
            profile,
            fetch_scores: leaf(&models, "fetch_scores").and_then(Value::as_bool) == Some(true),
            ttl_hours,
            stages,
            validation,
        })
    }

    pub(crate) fn validate_preview(&self) -> Result<(), SettingsError> {
        if let Err(error) = &self.stages {
            return Err(SettingsError::Config(error.clone()));
        }
        if let Some(message) = &self.validation {
            return Err(SettingsError::Engine(format!(
                "OAH_CONFIG_INVALID: .oah/config.toml: {message}"
            )));
        }
        Ok(())
    }

    pub(super) fn stages(&self) -> &StageSettings {
        self.stages.as_ref().expect("validated stages")
    }

    pub(crate) fn router_profile(&self) -> crate::router::ranker::RouterProfile {
        match self.profile.unwrap_or(Profile::Balanced) {
            Profile::Balanced => crate::router::ranker::RouterProfile::Auto,
            Profile::Efficient => crate::router::ranker::RouterProfile::Eco,
            Profile::Performance => crate::router::ranker::RouterProfile::Premium,
        }
    }

    pub(crate) fn fetch_scores_enabled(&self) -> bool {
        self.fetch_scores
    }
}

const SOURCE_STAGES: [(&str, &str, AgentId); 3] = [
    ("initial", "build", AgentId::Claude),
    ("review", "review", AgentId::Codex),
    ("correction", "fix", AgentId::Codex),
];

pub(crate) struct StageSettings {
    order: Vec<String>,
    assignments: BTreeMap<String, AgentId>,
    pub warnings: Vec<String>,
}

impl StageSettings {
    pub(crate) fn owners(&self) -> impl Iterator<Item = (&'static str, AgentId)> + '_ {
        self.order.iter().filter_map(|id| {
            let &(stage, section, default) = SOURCE_STAGES.iter().find(|entry| entry.1 == id)?;
            Some((
                stage,
                self.assignments.get(section).copied().unwrap_or(default),
            ))
        })
    }

    pub fn owner(&self, stage: &str) -> Result<AgentId, String> {
        let Some(&(_, section, _)) = SOURCE_STAGES.iter().find(|entry| entry.0 == stage) else {
            return Err(format!(
                "OAH_STAGE_UNKNOWN: stage {} is not known; use one of: initial, review, correction",
                python_repr(stage)
            ));
        };
        self.owners()
            .find_map(|(name, owner)| (name == stage).then_some(owner))
            .ok_or_else(|| format!(
                "OAH_STAGE_UNKNOWN: stage '{stage}' is inactive; add '{section}' to sections.order"
            ))
    }
}

pub(crate) fn stage_settings(config: &SourceConfig) -> Result<StageSettings, String> {
    let raw = config.file().values();
    let invalid = |problem: &str| format!("OAH_CONFIG_INVALID: {}: {problem}", config.where_());
    let stages = config
        .section("stages", &SourceTable::new())
        .map_err(|error| error.to_string())?;
    let sections = config
        .section("sections", &SourceTable::new())
        .map_err(|error| error.to_string())?;
    let list = sections
        .get("order")
        .map_or_else(
            || Some(BUILTIN_SECTIONS.map(str::to_owned).to_vec()),
            |value| names(as_leaf(value)),
        )
        .ok_or_else(|| invalid("sections.order must list unique section IDs"))?;
    let order: BTreeSet<_> = list.iter().map(String::as_str).collect();
    if order.len() != list.len() || !list.iter().all(|id| is_section_id(id)) {
        return Err(invalid("sections.order must list unique section IDs"));
    }
    let modern = ["plan", "build", "fix"]
        .iter()
        .any(|key| stages.contains_key(key));
    let legacy_only = !modern && !raw.contains_key("sections") && !raw.contains_key("agents");
    let stages = if legacy_only {
        let mut defaults = SourceTable::new();
        for (stage, _, owner) in SOURCE_STAGES {
            defaults.insert(stage, string_value(owner.as_str()).into());
        }
        config
            .section("stages", &defaults)
            .map_err(|error| error.to_string())?
    } else {
        stages
    };
    let mut warnings = Vec::new();
    let mut ignored = Vec::new();
    let mut assignments = BTreeMap::new();
    for (key, owner) in stages.iter() {
        let legacy = match key {
            "initial" => Some("build"),
            "correction" => Some("fix"),
            _ => None,
        };
        let name = format!("stages.{key}");
        let section = if let Some(section) = legacy.filter(|_| !modern) {
            section
        } else if order.contains(key) {
            key
        } else {
            if legacy.is_some() {
                ignored.push(name);
            } else {
                warnings.push(format!("OAH_SECTION_UNLISTED: {} is ignored because its section is absent from sections.order. Add the section to sections.order or remove the assignment.", python_repr(&name)));
            }
            continue;
        };
        let value = as_leaf(owner)
            .and_then(Value::as_str)
            .ok_or_else(|| invalid(&format!("{name} must be a string")))?;
        let agent = AgentId::parse(value).filter(|owner| owner.can_own_section()).ok_or_else(|| invalid(&format!(
            "{name} = {}; use one of: claude, codex, gemini, copilot, opencode, antigravity", python_repr(value)
        )))?;
        assignments.insert(section.to_owned(), agent);
    }
    if !ignored.is_empty() {
        warnings.insert(0, format!("OAH_STAGES_LEGACY_IGNORED: {} ignored because [stages] contains Desktop stage keys (plan, build, or fix). Remove the ignored assignments.", ignored.join(", ")));
    }
    Ok(StageSettings {
        order: list,
        assignments,
        warnings,
    })
}

impl EngineSettings {
    fn from_table(config: &SourceTable) -> Self {
        let allowed = names(leaf(config, "allowed_models"));
        let order = names(leaf(config, "quality_order"));
        Self {
            command: names(leaf(config, "command")),
            valid_allowed: allowed
                .as_ref()
                .is_some_and(|items| !items.iter().any(String::is_empty)),
            valid_order: order.is_some(),
            allowed: allowed.unwrap_or_default(),
            order: order.unwrap_or_default(),
            pools: table(config, "tier_pools")
                .iter()
                .map(|(tier, value)| (tier.to_owned(), names(as_leaf(value))))
                .collect(),
            caps: table(config, "effort_caps")
                .iter()
                .map(|(model, value)| {
                    (
                        model.to_owned(),
                        as_leaf(value).and_then(Value::as_str).map(str::to_owned),
                    )
                })
                .collect(),
            tiers: TIERS.map(|tier| {
                let row = table(table(config, "tiers"), tier.as_str());
                let raw_effort = leaf(row, "effort")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let valid_effort = raw_effort.as_deref().is_some_and(|effort| {
                    rank(Some(effort)).is_some() || matches!(effort, "highest" | "ultra")
                });
                TierSettings {
                    pin: string(row, "model"),
                    effort: raw_effort.unwrap_or_default(),
                    valid_effort,
                    positive_timeout: positive(row, "timeout_min"),
                }
            }),
        }
    }

    fn invalid(&self, engine: Engine) -> Option<String> {
        if !self.valid_order {
            return Some(format!(
                "engines.{engine}.quality_order must list model names as strings"
            ));
        }
        if !self.valid_allowed {
            return Some(format!(
                "engines.{engine}.allowed_models must list model names as strings, or be empty to allow every model the CLI lists"
            ));
        }
        for (tier, names) in &self.pools {
            if !TIERS.iter().any(|known| known.as_str() == tier) {
                return Some(format!(
                    "engines.{engine}.tier_pools.{tier} is not a tier; use one of: low, medium, high, max"
                ));
            }
            if names
                .as_ref()
                .is_none_or(|names| names.iter().any(String::is_empty))
            {
                return Some(format!(
                    "engines.{engine}.tier_pools.{tier} must list model names as strings, such as {tier} = [\"<model>\"], or be empty"
                ));
            }
        }
        for (model, cap) in &self.caps {
            if rank(cap.as_deref()).is_none() {
                let cap = cap
                    .as_deref()
                    .map_or_else(|| "None".to_owned(), python_repr);
                return Some(format!(
                    "engines.{engine}.effort_caps.{model} = {cap} is not an effort level; use one of: none, minimal, low, medium, high, xhigh, max, or remove the entry"
                ));
            }
        }
        for (values, tier) in self.tiers.iter().zip(TIERS) {
            if !values.valid_effort {
                let shown = if values.effort.is_empty() {
                    "None".to_owned()
                } else {
                    python_repr(&values.effort)
                };
                return Some(format!(
                    "engines.{engine}.tiers.{}.effort = {shown} is not an effort level; use one of: none, minimal, low, medium, high, xhigh, max, or highest",
                    tier.as_str()
                ));
            }
            if !values.positive_timeout {
                return Some(format!(
                    "engines.{engine}.tiers.{}.timeout_min must be a positive number of minutes",
                    tier.as_str()
                ));
            }
        }
        None
    }
}

fn as_leaf(value: &SourceValue) -> Option<&Value> {
    match value {
        SourceValue::Value(leaf) => Some(leaf.value()),
        _ => None,
    }
}

fn leaf<'a>(table: &'a SourceTable, key: &str) -> Option<&'a Value> {
    table.get(key).and_then(as_leaf)
}

fn table<'a>(parent: &'a SourceTable, key: &str) -> &'a SourceTable {
    match parent.get(key) {
        Some(SourceValue::Table(table)) => table,
        _ => unreachable!("selection defaults define {key} as a table"),
    }
}

fn string(table: &SourceTable, key: &str) -> String {
    leaf(table, key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn names(value: Option<&Value>) -> Option<Vec<String>> {
    value?
        .as_array()?
        .iter()
        .map(|value| value.as_str().map(str::to_owned))
        .collect()
}

fn positive(table: &SourceTable, key: &str) -> bool {
    match leaf(table, key) {
        Some(Value::Float(value)) => *value > 0.0 || value.is_nan(),
        Some(Value::Integer(value)) => *value > 0,
        Some(Value::WideInteger(value)) => value.get().sign() == num_bigint::Sign::Plus,
        _ => false,
    }
}

static DEFAULTS: LazyLock<(SourceTable, SourceTable)> = LazyLock::new(|| {
    let mut engines = Table::new();
    for engine in Engine::ALL {
        let mut section = Table::new();
        section.insert("command", Value::Array(vec![string_value(engine.as_str())]));
        section.insert("allowed_models", Value::Array(Vec::new()));
        section.insert("quality_order", Value::Array(Vec::new()));
        section.insert("tier_pools", Value::Table(Table::new()));
        section.insert("effort_caps", Value::Table(Table::new()));
        if engine == Engine::Claude {
            section.insert("permission_mode", string_value("acceptEdits"));
            section.insert(
                "tools",
                Value::Array(
                    ["Read", "Grep", "Glob", "Edit", "Write", "Bash"]
                        .map(string_value)
                        .to_vec(),
                ),
            );
        }
        let mut tiers = Table::new();
        for (tier, timeout) in TIERS.into_iter().zip([15.0, 30.0, 60.0, 90.0]) {
            let mut values = Table::new();
            let effort = match tier {
                Tier::Max => AUTO_EFFORT_CAP,
                _ => tier.as_str(),
            };
            values.insert("model", string_value(""));
            values.insert("effort", string_value(effort));
            values.insert("timeout_min", Value::Float(timeout));
            tiers.insert(tier.as_str(), Value::Table(values));
        }
        section.insert("tiers", Value::Table(tiers));
        engines.insert(engine.as_str(), Value::Table(section));
    }
    let mut models = Table::new();
    models.insert("ttl_hours", Value::Float(24.0));
    models.insert("profile", string_value("balanced"));
    models.insert("fetch_scores", Value::Boolean(true));
    (engines.into(), models.into())
});

fn string_value(value: &str) -> Value {
    Value::String(value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_review_profile_caps_legacy_efforts_to_high() {
        for legacy in ["highest", "xhigh", "max", "ultra"] {
            let text = format!("[engines.codex.tiers.max]\neffort = \"{legacy}\"\n");
            let config = SourceConfig::parse(text.into_bytes(), None, None).expect("parse config");
            let settings = SelectionSettings::from_config(&config).expect("selection settings");
            let (_, effort, _) = settings
                .native_review_profile(Tier::Max)
                .expect("codex native review profile");
            assert_eq!(
                effort, "high",
                "legacy codex effort {legacy} must cap to high in native_review_profile"
            );
        }
    }
}
