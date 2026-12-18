use super::Engine;
use crate::{
    fsx::{RegularOpenError, open_regular},
    intent::io_description,
    lease_document::core_decode_reason,
    router::filter::AgentFamily,
};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::{self, Read as _},
    path::Path,
};

pub(super) const JSON_LIMIT: u64 = 2 * 1024 * 1024;

#[derive(Clone, Default, Serialize)]
pub(super) struct Entry {
    pub cli_version: Option<String>,
    pub checked_at: Option<String>,
    pub source: String,
    pub models: Vec<Model>,
}

#[derive(Clone, Default, Serialize)]
pub(super) struct Model {
    pub name: String,
    pub efforts: Vec<String>,
    pub default: bool,
    pub listed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_tools: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_vision: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_structured_output: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared_context_window: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marked_dead: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_cost_per_mtok: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_cost_per_mtok: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reliability: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_quality: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capability: Option<f64>,
}

impl Model {
    pub(super) fn basic(name: String, efforts: Vec<String>, default: bool, listed: bool) -> Self {
        Self {
            name,
            efforts,
            default,
            listed,
            ..Self::default()
        }
    }

    pub(super) fn live_listed(name: String, efforts: Vec<String>, default: bool) -> Self {
        Self {
            name,
            efforts,
            default,
            listed: true,
            available: Some(true),
            marked_dead: Some(false),
            ..Self::default()
        }
    }
}

impl Entry {
    pub fn model(&self, name: &str) -> Option<&Model> {
        self.models.iter().find(|model| model.name == name)
    }
}

pub(super) fn read_catalog(dir: &Path) -> Result<[Result<Option<Entry>, ()>; 2], String> {
    let data = read_json(&dir.join("catalog.json"))?;
    Ok(Engine::ALL.map(|engine| decode_entry(&data[engine.as_str()])))
}

/// Read catalog entries for all 8 [`AgentFamily`] variants from `catalog.json`.
///
/// Propagates `OAH_STATE_CORRUPT` and `OAH_STATE_IO` on unreadable or malformed catalog files.
pub(super) fn read_all_agent_catalogs(dir: &Path) -> Result<BTreeMap<AgentFamily, Entry>, String> {
    let path = dir.join("catalog.json");
    let data = read_json(&path)?;
    let mut entries = BTreeMap::new();
    for family in AgentFamily::ALL {
        let raw = if family == AgentFamily::Antigravity && data["antigravity"].is_null() {
            &data["agy"]
        } else {
            &data[family.as_str()]
        };
        match decode_entry(raw) {
            Ok(Some(entry)) => {
                entries.insert(family, entry);
            }
            Ok(None) => {}
            Err(()) => {
                return Err(format!(
                    "OAH_STATE_CORRUPT: {} contains invalid {} model entries. oah never resets it; repair or remove the file by hand.",
                    path.display(),
                    family.as_str()
                ));
            }
        }
    }
    Ok(entries)
}

pub(super) fn read_json(path: &Path) -> Result<Value, String> {
    let corrupt = |detail: &dyn std::fmt::Display| {
        format!(
            "OAH_STATE_CORRUPT: {} is not valid UTF-8 JSON ({detail}). oah never resets it; repair or remove the file by hand.",
            path.display()
        )
    };
    let bytes = match read_bounded(path, JSON_LIMIT) {
        Ok(None) => return Ok(Value::Null),
        Ok(Some(bytes)) => bytes,
        Err(ReadError::TooLarge) => return Err(corrupt(&"over the 2 MB limit")),
        Err(ReadError::Io(error)) => {
            #[cfg(unix)]
            let error = if error.kind() == io::ErrorKind::InvalidData
                && std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
            {
                io::Error::from_raw_os_error(rustix::io::Errno::ISDIR.raw_os_error())
            } else {
                error
            };
            let detail = io_description(&error, Some(path));
            return Err(format!(
                "OAH_STATE_IO: cannot access {}: {detail}. Check permissions and free disk space, then retry.",
                path.display()
            ));
        }
    };
    let text = std::str::from_utf8(&bytes).map_err(|error| corrupt(&error))?;
    serde_json::from_str(text).map_err(|error| {
        core_decode_reason(text).map_or_else(|| corrupt(&error), |reason| corrupt(&reason))
    })
}

fn decode_entry(value: &Value) -> Result<Option<Entry>, ()> {
    let Some(rows) = value["models"].as_array() else {
        return Ok(None);
    };
    let mut models = Vec::new();
    for row in rows {
        let Some(name) = row["provider_model_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| row["name"].as_str().filter(|s| !s.is_empty()))
            .or_else(|| row["id"].as_str().filter(|s| !s.is_empty()))
        else {
            continue;
        };
        let Some(listed) = row["listed"].as_bool() else {
            return Ok(None);
        };
        let efforts = match row.get("efforts") {
            None => Vec::new(),
            Some(Value::Array(items)) => {
                let mut parsed = Vec::with_capacity(items.len());
                for item in items {
                    let Some(label) = item.as_str().filter(|s| !s.is_empty()) else {
                        return Err(());
                    };
                    parsed.push(label.to_owned());
                }
                parsed
            }
            Some(_) => return Err(()),
        };
        let opt_bool = |key: &str| -> Result<Option<bool>, ()> {
            match row.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::Bool(flag)) => Ok(Some(*flag)),
                Some(_) => Err(()),
            }
        };
        let usize_field = |key: &str| {
            row.get(key)
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
        };
        let f64_field = |key: &str| row.get(key).and_then(Value::as_f64);
        models.push(Model {
            name: name.to_owned(),
            default: row["default"].as_bool() == Some(true),
            listed,
            efforts,
            supports_tools: opt_bool("supports_tools")?,
            supports_vision: opt_bool("supports_vision")?,
            supports_structured_output: opt_bool("supports_structured_output")?,
            context_window: usize_field("context_window")
                .or_else(|| usize_field("max_context_tokens")),
            max_output_tokens: usize_field("max_output_tokens"),
            shared_context_window: opt_bool("shared_context_window")?,
            available: opt_bool("available")?,
            marked_dead: opt_bool("marked_dead")?,
            input_cost_per_mtok: f64_field("input_cost_per_mtok"),
            output_cost_per_mtok: f64_field("output_cost_per_mtok"),
            speed: f64_field("speed"),
            reliability: f64_field("reliability"),
            task_quality: f64_field("task_quality"),
            capability: f64_field("capability"),
        });
    }
    Ok(Some(Entry {
        cli_version: value["cli_version"].as_str().map(str::to_owned),
        checked_at: value["checked_at"].as_str().map(str::to_owned),
        source: value["source"].as_str().unwrap_or("").to_owned(),
        models,
    }))
}

pub(crate) enum ReadError {
    Io(io::Error),
    TooLarge,
}

pub(crate) fn read_bounded(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, ReadError> {
    let file = match open_regular(path) {
        Ok((file, _)) => file,
        Err(RegularOpenError::Inspect(error)) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(RegularOpenError::Inspect(error) | RegularOpenError::Open(error)) => {
            return Err(ReadError::Io(error));
        }
    };
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(ReadError::Io)?;
    if bytes.len() as u64 > limit {
        return Err(ReadError::TooLarge);
    }
    Ok(Some(bytes))
}
