use super::Engine;
use crate::fsx::{RegularOpenError, open_regular};
use serde_json::Value;
use std::{
    io::{self, Read as _},
    path::Path,
};

#[derive(Default)]
pub(super) struct Entry {
    pub checked_at: Option<String>,
    pub models: Vec<Model>,
}

pub(super) struct Model {
    pub name: String,
    pub listed: bool,
    pub efforts: Vec<String>,
}

pub(super) fn read(dir: &Path) -> [Result<Option<Entry>, ()>; 2] {
    const LIMIT: u64 = 2 * 1024 * 1024;
    let Ok(Some(bytes)) = read_bounded(&dir.join("catalog.json"), LIMIT) else {
        return [Ok(None), Ok(None)];
    };
    let Ok(data) = serde_json::from_slice::<Value>(&bytes) else {
        return [Ok(None), Ok(None)];
    };
    Engine::ALL.map(|engine| decode_entry(&data[engine.as_str()]))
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
            listed,
            efforts,
        });
    }
    Ok(Some(Entry {
        checked_at: value["checked_at"].as_str().map(str::to_owned),
        models,
    }))
}

pub(crate) enum ReadError {
    Io,
    TooLarge,
}

pub(crate) fn read_bounded(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, ReadError> {
    let file = match open_regular(path) {
        Ok((file, _)) => file,
        Err(RegularOpenError::Inspect(error)) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(RegularOpenError::Inspect(_) | RegularOpenError::Open(_)) => return Err(ReadError::Io),
    };
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ReadError::Io)?;
    if bytes.len() as u64 > limit {
        return Err(ReadError::TooLarge);
    }
    Ok(Some(bytes))
}
