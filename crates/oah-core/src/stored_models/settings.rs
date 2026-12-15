use super::{Engine, Profile, TIERS, Tier};
use crate::config::{
    AgentId, BUILTIN_SECTIONS, SourceConfig, SourceTable, SourceValue, Table, Value, is_section_id,
};
use crate::worker_effort::rank;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

pub struct SelectionSettings {
    pub(super) engines: [EngineSettings; 2],
    pub(super) profile: Option<Profile>,
    pub(super) fetch_scores: bool,
    valid_ttl: bool,
    valid_stages: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum SettingsError {
    Config,
    Engine,
}

impl SettingsError {
    pub fn source_name(self) -> &'static str {
        match self {
            Self::Config => "ConfigError",
            Self::Engine => "EngineError",
        }
    }
}

impl std::fmt::Display for SettingsError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.source_name())
    }
}

impl std::error::Error for SettingsError {}

pub(super) struct EngineSettings {
    pub allowed: Vec<String>,
    pub order: Vec<String>,
    pub pools: BTreeMap<String, Option<Vec<String>>>,
    pub caps: BTreeMap<String, Option<String>>,
    pub tiers: [TierSettings; 4],
    valid_lists: bool,
}

pub(super) struct TierSettings {
    pub pin: String,
    pub effort: String,
    positive_timeout: bool,
}

impl SelectionSettings {
    pub fn from_config(config: &SourceConfig) -> Result<Self, SettingsError> {
        let engines = config
            .section("engines", &DEFAULTS.0)
            .map_err(|_| SettingsError::Config)?;
        let models = config
            .section("models", &DEFAULTS.1)
            .map_err(|_| SettingsError::Config)?;
        let profile = match string(&models, "profile").as_str() {
            "performance" => Some(Profile::Performance),
            "balanced" => Some(Profile::Balanced),
            "efficient" => Some(Profile::Efficient),
            _ => None,
        };
        Ok(Self {
            engines: Engine::ALL
                .map(|engine| EngineSettings::from_table(table(&engines, engine.as_str()))),
            profile,
            fetch_scores: leaf(&models, "fetch_scores").and_then(Value::as_bool) == Some(true),
            valid_ttl: positive(&models, "ttl_hours"),
            valid_stages: valid_stages(config).is_some(),
        })
    }

    pub(super) fn validate_preview(&self) -> Result<(), SettingsError> {
        if !self.valid_stages {
            return Err(SettingsError::Config);
        }
        if self.profile.is_none()
            || !self.valid_ttl
            || self.engines.iter().any(|engine| {
                !engine.valid_lists
                    || engine.allowed.iter().any(String::is_empty)
                    || engine.tiers.iter().any(|tier| !tier.positive_timeout)
                    || engine
                        .caps
                        .values()
                        .any(|cap| rank(cap.as_deref()).is_none())
                    || engine.pools.iter().any(|(tier, names)| {
                        !TIERS.iter().any(|known| known.as_str() == tier)
                            || names
                                .as_ref()
                                .is_none_or(|names| names.iter().any(String::is_empty))
                    })
            })
        {
            return Err(SettingsError::Engine);
        }
        Ok(())
    }
}

fn valid_stages(config: &SourceConfig) -> Option<()> {
    let raw = config.file().values();
    let stages = config.section("stages", &SourceTable::new()).ok()?;
    let sections = config.section("sections", &SourceTable::new()).ok()?;
    let list = match sections.get("order") {
        Some(value) => names(as_leaf(value))?,
        None => BUILTIN_SECTIONS.iter().map(|id| (*id).to_owned()).collect(),
    };
    let mut order = BTreeSet::new();
    if !list
        .iter()
        .all(|id| is_section_id(id) && order.insert(id.as_str()))
    {
        return None;
    }
    let modern = ["plan", "build", "fix"]
        .iter()
        .any(|key| stages.contains_key(key));
    let legacy_only = !modern && !raw.contains_key("sections") && !raw.contains_key("agents");
    for (key, owner) in stages.iter() {
        let legacy = matches!(key, "initial" | "correction");
        if legacy_only && !legacy && key != "review" {
            return None;
        }
        if (legacy && !modern) || order.contains(key) {
            as_leaf(owner)
                .and_then(Value::as_str)
                .and_then(AgentId::parse)
                .filter(|owner| owner.can_own_section())?;
        }
    }
    Some(())
}

impl EngineSettings {
    fn from_table(config: &SourceTable) -> Self {
        let allowed = names(leaf(config, "allowed_models"));
        let order = names(leaf(config, "quality_order"));
        Self {
            valid_lists: allowed.is_some() && order.is_some(),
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
                TierSettings {
                    pin: string(row, "model"),
                    effort: string(row, "effort"),
                    positive_timeout: positive(row, "timeout_min"),
                }
            }),
        }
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
            let effort = match (engine, tier) {
                (Engine::Codex, Tier::Max) => "highest",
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
