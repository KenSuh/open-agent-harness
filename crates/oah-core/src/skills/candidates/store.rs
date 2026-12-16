use crate::fsx::{RegularOpenError, open_regular};
use crate::intent::{io_description, python_repr};
use crate::lease_document::{
    aware_timestamp, benchmark_time, isoformat_range_error, source_decode_reason, utc_date,
};
use crate::review::json::{canonical, sha256_hex};
use serde_json::Value;
use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const LIMIT: u64 = 1 << 20;
const INCOMPLETE_QUERY: &str =
    "the search outcome has incomplete query, purpose, hit or timestamp fields";

pub(super) struct Error(String);

impl Error {
    pub(super) fn invalid(path: &Path, detail: impl fmt::Display) -> Self {
        Self(format!(
            "OAH_SKILLS_IO: the recorded {} {detail}; nothing was sent and the earlier record is kept; prepare again",
            filename(path)
        ))
    }

    fn read(
        path: &Path,
        error: &io::Error,
        filename_in_error: bool,
    ) -> Result<Option<Value>, Self> {
        use io::ErrorKind::*;
        let problem = match error.kind() {
            NotFound => return Ok(None),
            NotADirectory | IsADirectory | InvalidData => "is not a regular file",
            PermissionDenied => "cannot be read with the current permissions",
            _ => {
                return Err(Self(format!(
                    "OAH_STATE_IO: the recorded {} cannot be read ({}); check permissions and free disk space, then retry",
                    filename(path),
                    io_description(error, filename_in_error.then_some(path))
                )));
            }
        };
        Err(Self::invalid(path, problem))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn filename(path: &Path) -> std::borrow::Cow<'_, str> {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
}

pub(super) fn digest(value: &Value) -> String {
    format!("sha256:{}", sha256_hex(canonical(value).as_bytes()))
}

pub(super) struct Store(PathBuf);

impl Store {
    pub(super) fn new(state: &Path) -> Self {
        Self(state.join("skills"))
    }

    pub(super) fn choices(&self) -> Result<Vec<(PathBuf, Value)>, Error> {
        verified(json_files(&self.0.join("choices")))
    }

    pub(super) fn reviews(&self) -> Result<Vec<(PathBuf, Value)>, Error> {
        let buckets = entries(&self.0.join("reviews"));
        verified(
            buckets
                .filter(|path| filename(path).chars().count() == 2)
                .flat_map(|path| json_files(&path)),
        )
    }

    pub(super) fn query(&self, id: &str) -> Result<Option<Value>, Error> {
        let Some(hex) = id
            .strip_prefix("sha256:")
            .filter(|hex| hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
        else {
            return Ok(None);
        };
        let path = self
            .0
            .join("queries")
            .join(&hex[..2])
            .join(format!("{hex}.json"));
        let Some(record) = read(&path)? else {
            return Ok(None);
        };
        check_query(&record, id)
            .map_err(|reason| Error::invalid(&path, format!("has invalid content ({reason})")))?;
        Ok(Some(record))
    }
}

fn entries(path: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    fs::read_dir(path)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
}

fn json_files(path: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    entries(path).filter(|path| filename(path).ends_with(".json"))
}

fn verified(paths: impl Iterator<Item = PathBuf>) -> Result<Vec<(PathBuf, Value)>, Error> {
    let mut paths: Vec<_> = paths.collect();
    paths.sort();
    let mut records = Vec::with_capacity(paths.len());
    for path in paths {
        if let Some(mut record) = read(&path)? {
            let stem = path
                .file_stem()
                .expect("JSON entry has a stem")
                .to_string_lossy();
            let id = format!("sha256:{stem}");
            let saved = record.as_object_mut().expect("read object").remove("id");
            if saved.as_ref().and_then(Value::as_str) != Some(&id) || digest(&record) != id {
                return Err(Error::invalid(
                    &path,
                    "has invalid content (does not match its own digest (changed after it was stored))",
                ));
            }
            record["id"] = saved.expect("verified id");
            records.push((path, record));
        }
    }
    Ok(records)
}

fn read(path: &Path) -> Result<Option<Value>, Error> {
    let (file, metadata) = match open_regular(path) {
        Ok(opened) => opened,
        Err(RegularOpenError::Inspect(error) | RegularOpenError::Open(error)) => {
            return Error::read(path, &error, true);
        }
    };
    let too_large = || Error::invalid(path, "exceeds its bounded record size");
    if metadata.len() > LIMIT {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    if let Err(error) = file.take(LIMIT + 1).read_to_end(&mut bytes) {
        return Error::read(path, &error, false);
    }
    if bytes.len() as u64 > LIMIT {
        return Err(too_large());
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| Error::invalid(path, "is not UTF-8"))?;
    let invalid_json = |reason: &str| {
        let reason: String = reason.chars().take(80).collect();
        Error::invalid(path, format!("is not valid JSON ({reason})"))
    };
    if let Some(reason) = source_decode_reason(text) {
        return Err(invalid_json(&reason));
    }
    let too_deep = || Error::invalid(path, "nests deeper than 32 levels");
    let data: Value = serde_json::from_str(text).map_err(|error| {
        if error.to_string().starts_with("recursion limit exceeded") {
            too_deep()
        } else {
            invalid_json(&error.to_string())
        }
    })?;
    let mut pending = vec![(&data, 1)];
    while let Some((item, depth)) = pending.pop() {
        if depth > 32 {
            return Err(too_deep());
        }
        match item {
            Value::Object(map) => pending.extend(map.values().map(|child| (child, depth + 1))),
            Value::Array(list) => pending.extend(list.iter().map(|child| (child, depth + 1))),
            _ => {}
        }
    }
    if !data.is_object() {
        return Err(Error::invalid(path, "is not a bounded JSON object"));
    }
    Ok(Some(data))
}

fn check_query(record: &Value, id: &str) -> Result<(), String> {
    if record["query_id"] != id {
        return Err("is not the search outcome it is named after".into());
    }
    if record["version"].as_i64() != Some(1)
        || ["provider", "query", "parser", "outcome", "detail"]
            .into_iter()
            .any(|key| !record[key].is_string())
        || record
            .get("purpose")
            .is_some_and(|purpose| !purpose.is_object())
        || record["count"].as_u64().is_none()
        || !record["hits"].as_array().is_some_and(|hits| {
            hits.iter()
                .all(|hit| hit["name"].is_string() && hit["source"].is_string())
        })
    {
        return Err(INCOMPLETE_QUERY.into());
    }
    let stamp = record["checked_at"].as_str().ok_or(INCOMPLETE_QUERY)?;
    if aware_timestamp(stamp).is_none() {
        return Err(if benchmark_time(stamp).is_some() {
            "the search timestamp needs a UTC offset".into()
        } else {
            isoformat_range_error(stamp)
                .unwrap_or_else(|| format!("Invalid isoformat string: {}", python_repr(stamp)))
        });
    }
    if utc_date(stamp).is_none() {
        return Err("date value out of range".into());
    }
    Ok(())
}
