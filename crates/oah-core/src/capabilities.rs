pub mod assess;
mod configured;
pub mod format;
mod parent;
pub mod plan;
pub mod relay;
pub mod select;

pub use parent::{ParentInventory, ParentInventoryError, parse_parent, read_parent};

use crate::config::{ConfigError, SourceConfig, SourceTable, SourceValue, Value};
use crate::intent::python_repr;
use crate::lease_document::{LeaseExpiryError, lease_expired, utc_date};
use crate::paths::Env;
use crate::review::{json as canonical, record::utc_text};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, SystemTime};

const CLASSES: &[&str] = &[
    "library-docs",
    "web-search",
    "web-browse",
    "code-host",
    "issue-tracker",
    "database",
    "design-files",
    "cloud-console",
    "payment-docs",
    "messaging",
    "file-storage",
    "browser-automation",
    "diagramming",
];

#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    #[default]
    Claude,
    Codex,
}

impl Engine {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }
}

#[derive(Debug, Default)]
pub struct Settings {
    pub classes: BTreeMap<String, String>,
    pub requires: BTreeMap<String, Vec<String>>,
    pub docs: BTreeMap<String, String>,
}

impl Settings {
    pub fn load(root: &Path) -> Result<Self, ConfigError> {
        let mut defaults = SourceTable::new();
        for key in ["classes", "requires", "docs"] {
            defaults.insert(key, SourceTable::new().into());
        }
        let config = SourceConfig::load(root)?;
        let section = config.section("capabilities", &defaults)?;
        let table = |name| match section.get(name) {
            Some(SourceValue::Table(table)) => table,
            _ => unreachable!("capabilities settings have table defaults"),
        };
        let mut result = Self::default();
        for (server, value) in table("classes").iter() {
            let class = source_leaf(value)
                .and_then(Value::as_str)
                .filter(|class| CLASSES.contains(class))
                .ok_or_else(|| {
                    ConfigError::invalid(format!(
                        "capabilities.classes.{server} must be one of {}",
                        CLASSES.join(", ")
                    ))
                })?;
            result.classes.insert(server.to_owned(), class.to_owned());
        }
        for (id, value) in table("requires").iter() {
            let invalid =
                |reason| ConfigError::invalid(format!("capabilities.requires.{id}: {reason}"));
            let items = source_leaf(value)
                .and_then(Value::as_array)
                .ok_or_else(|| invalid("a list of capability ids".to_owned()))?;
            check_id(id).map_err(invalid)?;
            let ids = items
                .iter()
                .map(|item| match item {
                    Value::String(name) => check_id(name).map(str::to_owned),
                    _ => Err(invalid_id(&source_value_repr(item))),
                })
                .collect::<Result<Vec<_>, _>>()
                .map_err(invalid)?;
            result.requires.insert(id.to_owned(), ids);
        }
        for (id, value) in table("docs").iter() {
            check_id(id).map_err(|reason| {
                ConfigError::invalid(format!("capabilities.docs.{id}: {reason}"))
            })?;
            let doc = source_leaf(value).and_then(Value::as_str).filter(|value| {
                value.split_once(':').is_some_and(|(source, path)| {
                    !source.is_empty() && !path.is_empty() && !path.starts_with('/')
                        && !path.split('/').any(|part| part == "..")
                })
            }).ok_or_else(|| ConfigError::invalid(format!(
                "capabilities.docs.{id} is SOURCE:PATH: a source from oah sources list and a file of its verified snapshot, such as context7:README.md"
            )))?;
            result.docs.insert(id.to_owned(), doc.to_owned());
        }
        Ok(result)
    }
}

fn source_leaf(value: &SourceValue) -> Option<&Value> {
    match value {
        SourceValue::Value(leaf) => Some(leaf.value()),
        _ => None,
    }
}

fn source_value_repr(value: &Value) -> String {
    match value {
        Value::String(text) => python_repr(text),
        Value::Boolean(true) => "True".into(),
        Value::Boolean(false) => "False".into(),
        Value::Integer(value) => value.to_string(),
        Value::WideInteger(value) => value.get().to_string(),
        Value::Float(value) if !value.is_finite() => value.to_string().to_ascii_lowercase(),
        Value::Float(value) => canonical::python_float(*value),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(source_value_repr)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Table(items) => format!(
            "{{{}}}",
            items
                .iter()
                .map(|(key, value)| format!("{}: {}", python_repr(key), source_value_repr(value)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Datetime(_) => value.type_word().to_owned(),
    }
}

fn valid_name(name: &str, allow_at: bool) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || b"._-".contains(&byte) || (allow_at && byte == b'@')
        })
}

fn check_id(id: &str) -> Result<&str, String> {
    match id.split_once(':') {
        Some(("mcp", value))
            if value.split_once('/').is_some_and(|(server, tool)| {
                valid_name(server, true) && (tool == "*" || valid_name(tool, true))
            }) =>
        {
            Ok(id)
        }
        Some(("skill" | "plugin", name)) if valid_name(name, true) => Ok(id),
        Some(("oah", name)) if valid_name(name, true) => match name {
            "skills-read" | "design-task" | "gates-check" => Ok(id),
            _ => Err("oah commands are skills-read, design-task, gates-check".into()),
        },
        _ => Err(invalid_id(&python_repr(id))),
    }
}

fn invalid_id(value: &str) -> String {
    format!(
        "{value} is not a capability id such as mcp:server/tool, plugin:name, skill:name or oah:skills-read"
    )
}

#[derive(Debug, Serialize)]
pub struct Inventory {
    version: u8,
    target: Target,
    observed_at: String,
    expires_at: String,
    pub entries: Vec<Entry>,
    pub completeness: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    digest: String,
}

#[derive(Debug, Serialize)]
struct Target {
    engine: Engine,
    route: &'static str,
}

impl Inventory {
    pub fn stable_digest(&self) -> String {
        stable_digest(&self.target, &self.entries, self.completeness)
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Entry {
    version: Json,
    pub id: String,
    pub kind: String,
    target_digest: Json,
    source: Source,
    schema: Schema,
    registered: String,
    pub installed: String,
    pub enabled: String,
    connection: String,
    pub approval: String,
    callability: String,
    permission: Permission,
    pub class: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    entry_digest: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct Source {
    adapter: String,
    host_session_digest: Option<Json>,
    evidence_digest: Json,
    observed_at: String,
    expires_at: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct Schema {
    kind: String,
    sha256: Option<Json>,
    metadata_digest: Option<Json>,
    provenance: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct Permission {
    effects: Vec<String>,
    scope_digest: Option<Json>,
    policy_digest: Option<Json>,
    known: bool,
}

/// Check the runtime evidence of an already validated inventory entry.
pub fn qualified(entry: &Entry, now: DateTime<Utc>) -> Result<bool, LeaseExpiryError> {
    if entry.schema.sha256.is_none()
        || entry.schema.provenance == "unknown"
        || entry.enabled != "yes"
        || !matches!(entry.connection.as_str(), "connected" | "not-applicable")
        || entry.approval != "allowed"
        || entry.callability != "callable"
        || !entry.permission.known
    {
        return Ok(false);
    }
    let expires = normalize_z_separator(&entry.source.expires_at);
    utc_date(&expires).ok_or(LeaseExpiryError::ExpiryTimestamp)?;
    let now = now.to_rfc3339_opts(SecondsFormat::Micros, false);
    lease_expired(expires.as_bytes(), now.as_bytes()).map(|expired| !expired)
}

fn normalize_z_separator(text: &str) -> Cow<'_, str> {
    if let Some((date, time)) = text
        .split_once('Z')
        .filter(|(date, time)| date.len() <= 10 && !time.is_empty())
    {
        Cow::Owned(format!("{date}T{time}"))
    } else {
        Cow::Borrowed(text)
    }
}

pub fn child(
    engine: Engine,
    root: &Path,
    env: &Env,
    home: &Path,
    now: SystemTime,
    settings: &Settings,
) -> Inventory {
    let observed_at = utc_text(now);
    let expires_at = utc_text(now + Duration::from_secs(300));
    let (entries, complete) =
        configured::read(engine, root, env, home, &observed_at, &expires_at, settings);
    let mut inventory = Inventory {
        version: 1,
        target: Target {
            engine,
            route: "process",
        },
        observed_at,
        expires_at,
        entries,
        completeness: if complete { "complete" } else { "partial" },
        digest: String::new(),
    };
    inventory.digest = digest(&inventory);
    inventory
}

fn digest(value: impl Serialize) -> String {
    let value = serde_json::to_value(value).expect("capability records serialize to JSON");
    format!(
        "sha256:{}",
        canonical::sha256_hex(canonical::canonical(&value).as_bytes())
    )
}

fn stable_digest(target: impl Serialize, entries: &[Entry], completeness: &str) -> String {
    let mut entries: Vec<_> = entries.iter().collect();
    entries.sort_by(|left, right| left.id.cmp(&right.id));
    let entries: Vec<_> = entries
        .into_iter()
        .map(|entry| {
            let Json::Object(mut fields) = json!(entry) else {
                unreachable!("Entry serializes as an object")
            };
            fields.remove("source");
            fields.remove("entry_digest");
            fields.insert("adapter".into(), json!(entry.source.adapter));
            fields
        })
        .collect();
    digest(json!({"target": target, "entries": entries, "completeness": completeness}))
}
