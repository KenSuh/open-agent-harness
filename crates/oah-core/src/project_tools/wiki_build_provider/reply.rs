//! The supported gbrain build replies. A sync with no commit proof (or with
//! several sources) and malformed counts cannot certify the private index.
//! Released Python can accept those replies. It can also accept JSON outside
//! the native bounded state decoder's UTF-8, depth and numeric profile.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::super::wiki_ollama_metadata::CheckedModel;
use super::super::wiki_state_decode::{DecodeError, decode_state_record};
use super::Reason;

const REPLY_LIMIT: usize = 8 * 1024 * 1024;

pub(super) fn json(bytes: &[u8]) -> Result<Value, Reason> {
    match decode_state_record(bytes, REPLY_LIMIT) {
        Ok(value) if !value.is_null() => return Ok(value),
        Err(DecodeError::MalformedJson) => {}
        Ok(_) | Err(_) => return Err(Reason::Json),
    }
    let stdout = std::str::from_utf8(bytes).map_err(|_| Reason::Json)?;
    for line in stdout
        .lines()
        .rev()
        .map(str::trim_start)
        .filter(|line| line.starts_with(['{', '[']))
    {
        match decode_state_record(line.as_bytes(), REPLY_LIMIT) {
            Ok(value) => return Ok(value),
            Err(DecodeError::MalformedJson) => continue,
            Err(_) => return Err(Reason::Json),
        }
    }
    Err(Reason::Json)
}

pub(super) fn version(bytes: &[u8]) -> Result<String, Reason> {
    let stdout = std::str::from_utf8(bytes).map_err(|_| Reason::Json)?;
    Ok(stdout
        .trim()
        .lines()
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(80)
        .collect())
}

pub(super) struct Manifest<'a> {
    pub(super) worktree: &'a str,
    pub(super) mirror_commit: &'a str,
    entries: Vec<Entry<'a>>,
}

#[derive(Deserialize)]
struct Entry<'a> {
    id: &'a str,
    path: &'a str,
}

pub(super) fn manifest(value: &Value) -> Result<Manifest<'_>, Reason> {
    #[derive(Deserialize)]
    struct Source<'a> {
        worktree: &'a str,
    }
    #[derive(Deserialize)]
    struct Record<'a> {
        #[serde(borrow)]
        source: Source<'a>,
        mirror_commit: &'a str,
        #[serde(borrow)]
        entries: Vec<Entry<'a>>,
    }
    let record = Record::deserialize(value).map_err(|_| Reason::Generation)?;
    Ok(Manifest {
        worktree: record.source.worktree,
        mirror_commit: record.mirror_commit,
        entries: record.entries,
    })
}

pub(super) fn database_path<'a>(
    data: &'a Value,
    model: &CheckedModel<'_>,
) -> Result<&'a str, Reason> {
    let dimensions = data.get("embedding_dimensions");
    let measured = u64::try_from(model.dimensions).map_err(|_| Reason::LocalConfig)?;
    let dimensions_match = dimensions.and_then(Value::as_u64) == Some(measured)
        || dimensions.and_then(Value::as_str) == Some(&model.dimensions.to_string());
    let model_name = format!("ollama:{}", model.model.name);
    let local_database = match data.get("database_url") {
        None | Some(Value::Null) => true,
        Some(Value::String(url)) => url.is_empty(),
        Some(_) => false,
    };
    if data.get("engine").and_then(Value::as_str) != Some("pglite")
        || !local_database
        || data.get("embedding_model").and_then(Value::as_str) != Some(&model_name)
        || !dimensions_match
        || holds_credential(data)
    {
        return Err(Reason::LocalConfig);
    }
    data.get("database_path")
        .and_then(Value::as_str)
        .ok_or(Reason::LocalConfig)
}

fn holds_credential(data: &Value) -> bool {
    match data {
        Value::Object(data) => data.iter().any(|(key, value)| {
            let key = key.to_lowercase();
            (["apikey", "api_key", "token", "secret", "password"]
                .iter()
                .any(|word| key.contains(word))
                && populated(value))
                || holds_credential(value)
        }),
        Value::Array(data) => data.iter().any(holds_credential),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => false,
    }
}

fn populated(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|value| value != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

pub(super) fn check_sync(data: &Value, commit: &str) -> Result<(), Reason> {
    let source = match data.get("sources") {
        Some(Value::Array(sources)) if !sources.is_empty() => match sources.as_slice() {
            [source] => source,
            _ => return Err(Reason::SyncCommit),
        },
        _ => data,
    };
    let through = source.pointer("/watermark/indexed_through/commit");
    let indexed = match through {
        None | Some(Value::Null) => source.get("target_commit"),
        Some(Value::String(commit)) if commit.is_empty() => source.get("target_commit"),
        Some(_) => through,
    };
    if indexed.and_then(Value::as_str) != Some(commit) {
        return Err(Reason::SyncCommit);
    }
    Ok(())
}

pub(super) fn embedding_round(data: &Value) -> Result<u64, Reason> {
    let failures = match data.get("failures") {
        None => 0,
        Some(value) => value.as_u64().ok_or(Reason::Counts)?,
    };
    if failures != 0 {
        return Err(Reason::EmbedFailures(failures));
    }
    count(data, "embedded")
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(in crate::project_tools) struct Verified<'a> {
    pub(in crate::project_tools) pages: u64,
    pub(in crate::project_tools) chunks: u64,
    pub(in crate::project_tools) embedded: u64,
    pub(in crate::project_tools) unindexed: Option<Unindexed<'a>>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(in crate::project_tools) struct Unindexed<'a> {
    pub(in crate::project_tools) count: usize,
    pub(in crate::project_tools) paths: Vec<&'a str>,
}

pub(super) fn verified<'a>(data: &Value) -> Result<Verified<'a>, Reason> {
    let pages = count(data, "page_count")?;
    let chunks = count(data, "chunk_count")?;
    let embedded = count(data, "embedded_count")?;
    if chunks == 0 {
        return Err(Reason::EmptyIndex);
    }
    if embedded != chunks {
        return Err(Reason::PartialIndex { chunks, embedded });
    }
    Ok(Verified {
        pages,
        chunks,
        embedded,
        unindexed: None,
    })
}

fn count(data: &Value, key: &str) -> Result<u64, Reason> {
    data.get(key).and_then(Value::as_u64).ok_or(Reason::Counts)
}

#[cfg(test)]
mod tests;

impl<'a> Manifest<'a> {
    pub(super) fn list_limit(&self) -> String {
        (self.entries.len() + 100).to_string()
    }

    pub(super) fn unindexed(&self, data: &Value) -> Option<Unindexed<'a>> {
        let indexed: HashSet<_> = data
            .as_array()?
            .iter()
            .filter_map(|row| row.get("slug")?.as_str()?.rsplit('/').next())
            .collect();
        let mut report = Unindexed {
            count: 0,
            paths: Vec::new(),
        };
        for entry in self
            .entries
            .iter()
            .filter(|entry| !indexed.contains(entry.id))
        {
            report.count += 1;
            if report.paths.len() < 50 {
                report.paths.push(entry.path);
            }
        }
        Some(report)
    }
}
