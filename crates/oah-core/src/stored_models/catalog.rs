use super::Engine;
use crate::{
    fsx::{RegularOpenError, open_regular},
    intent::io_description,
    lease_document::core_decode_reason,
};
use serde::Serialize;
use serde_json::Value;
use std::{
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

#[derive(Clone, Serialize)]
pub(super) struct Model {
    pub name: String,
    pub efforts: Vec<String>,
    pub default: bool,
    pub listed: bool,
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
        let Some(name) = row["name"].as_str() else {
            continue;
        };
        let Some(listed) = row["listed"].as_bool() else {
            return Ok(None);
        };
        let efforts = match row.get("efforts") {
            None => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            Some(Value::Object(items)) => items.keys().cloned().collect(),
            Some(Value::String(text)) => text.chars().map(|unit| unit.to_string()).collect(),
            Some(_) => return Err(()),
        };
        models.push(Model {
            name: name.to_owned(),
            default: row["default"].as_bool() == Some(true),
            listed,
            efforts,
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
