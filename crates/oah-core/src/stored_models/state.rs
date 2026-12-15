use super::{
    Engine, Tier,
    catalog::{Entry, JSON_LIMIT, ReadError, read_bounded, read_json},
    current::{CurrentCatalog, timestamp},
};
use crate::{
    Coded,
    fsx::{LockOptions, write_private_atomic},
    intent::io_description,
    lease_document::StateLock,
};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::{ffi::OsStr, fs, io, path::Path, time::SystemTime};

const LOG_LIMIT: u64 = 64 * 1024 * 1024;

pub(super) fn io_error(path: &Path, error: &io::Error) -> String {
    let detail = io_description(error, Some(path));
    format!(
        "OAH_STATE_IO: cannot access {}: {detail}. Check permissions and free disk space, then retry.",
        path.display()
    )
}

pub(super) fn update<T>(
    dir: &Path,
    apply: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let state = dir.parent().expect("models directory under state");
    fs::create_dir_all(state).map_err(|error| io_error(state, &error))?;
    let name = OsStr::new(".lock");
    let lock = StateLock::acquire_named(state, name, LockOptions::default()).map_err(|error| {
        if error.code() == "OAH_STATE_LOCK_TIMEOUT" {
            format!(
                "OAH_STATE_LOCK_TIMEOUT: another oah command holds {}; waited 10s",
                state.join(name).display()
            )
        } else {
            format!("{}: {}", error.code(), error.message())
        }
    })?;
    fs::create_dir_all(dir).map_err(|error| io_error(dir, &error))?;
    let metadata = fs::symlink_metadata(dir).map_err(|error| io_error(dir, &error))?;
    #[cfg(windows)]
    let reparse = {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let reparse = metadata.is_symlink();
    if !metadata.is_dir() || reparse {
        return Err(io_error(
            dir,
            &io::Error::other("expected an ordinary models directory"),
        ));
    }
    lock.verify_named(state, name)
        .map_err(|error| io_error(state, &error))?;
    apply()
}

pub(super) fn write_json(path: &Path, value: &impl Serialize, limit: u64) -> Result<(), String> {
    let bytes = json_bytes(path, value, limit)?;
    write(path, &bytes)
}

fn json_bytes(path: &Path, value: &impl Serialize, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = serde_json::to_vec_pretty(value).expect("serializable models state");
    bytes.push(b'\n');
    check_size(path, &bytes, limit)?;
    Ok(bytes)
}

fn check_size(path: &Path, bytes: &[u8], limit: u64) -> Result<(), String> {
    if bytes.len() as u64 > limit {
        return Err(format!(
            "OAH_STATE_IO: {} exceeds the supported {} MB limit",
            path.display(),
            limit / (1024 * 1024)
        ));
    }
    Ok(())
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    write_private_atomic(path, bytes).map_err(|error| {
        if let Some(source) = error.io_error() {
            io_error(path, source)
        } else {
            format!("OAH_STATE_IO: cannot access {}: {}. Check permissions and free disk space, then retry.", path.display(), error.detail())
        }
    })
}

pub(super) fn save_catalog(dir: &Path, engine: Engine, entry: &Entry) -> Result<(), String> {
    update(dir, || {
        let path = dir.join("catalog.json");
        let mut stored = read_object(&path)?;
        stored.insert(engine.as_str().to_owned(), json!(entry));
        write_json(&path, &stored, JSON_LIMIT)
    })
}

fn read_object(path: &Path) -> Result<Map<String, Value>, String> {
    Ok(match read_json(path)? {
        Value::Object(fields) => fields,
        _ => Map::new(),
    })
}

pub(super) fn record(
    dir: &Path,
    engine: Engine,
    current: &CurrentCatalog,
    resolutions: &[(Tier, &str, &str, &str)],
    mut changes: Vec<Value>,
) -> Result<(), String> {
    if resolutions.is_empty() && changes.is_empty() {
        return Ok(());
    }
    update(dir, || {
        let path = dir.join("resolved.json");
        let stamp = timestamp(SystemTime::now());
        let mut resolved = if resolutions.is_empty() {
            Map::new()
        } else {
            read_object(&path)?
        };
        let mut dirty = false;
        for &(tier, model, effort, source) in resolutions {
            let tier = tier.as_str();
            let engine_rows = resolved
                .entry(engine.as_str().to_owned())
                .or_insert(Value::Null);
            if !engine_rows.is_object() {
                *engine_rows = json!({});
            }
            let old = &engine_rows[tier];
            let mut why = format!(
                "{source} mapping for tier {tier} with {engine} CLI {}",
                current.version.as_deref().unwrap_or("unknown")
            );
            if let Some(reason) = &current.refreshed {
                why.push_str(&format!("; catalog rebuilt ({reason})"));
            }
            let mut changed_value = false;
            for (field, new) in [("model", model), ("effort", effort)] {
                if old[field] != new {
                    changed_value = true;
                    changes.push(json!({"ts": stamp, "engine": engine, "tier": tier, "field": field, "old": old[field], "new": new, "why": why}));
                }
            }
            if changed_value || old["source"] != source {
                dirty = true;
                engine_rows[tier] =
                    json!({"model": model, "effort": effort, "source": source, "at": stamp});
            }
        }
        let resolution_bytes = dirty
            .then(|| json_bytes(&path, &resolved, JSON_LIMIT))
            .transpose()?;
        if !changes.is_empty() {
            let log = dir.join("changes.jsonl");
            let mut bytes = read_bounded(&log, LOG_LIMIT)
                .map_err(|error| match error {
                    ReadError::Io(error) => io_error(&log, &error),
                    ReadError::TooLarge => format!(
                        "OAH_STATE_IO: {} exceeds the supported 64 MB limit",
                        log.display()
                    ),
                })?
                .unwrap_or_default();
            validate_log(&log, &bytes)?;
            for change in changes {
                serde_json::to_writer(&mut bytes, &change).expect("serializable model change");
                bytes.push(b'\n');
            }
            check_size(&log, &bytes, LOG_LIMIT)?;
            write(&log, &bytes)?;
        }
        if let Some(bytes) = resolution_bytes {
            write(&path, &bytes)?;
        }
        Ok(())
    })
}

fn validate_log(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let corrupt = |reason: &str| {
        format!(
            "OAH_STATE_CORRUPT: {} is not valid UTF-8 JSONL ({reason}). Repair the event log by hand; oah preserves its bytes.",
            path.display()
        )
    };
    if bytes.is_empty() {
        return Ok(());
    }
    let lines = bytes
        .strip_suffix(b"\n")
        .ok_or_else(|| corrupt("incomplete final event line (missing newline)"))?;
    for line in lines.split(|&byte| byte == b'\n') {
        let text = std::str::from_utf8(line).map_err(|error| corrupt(&error.to_string()))?;
        let value = serde_json::from_str::<Value>(text).map_err(|error| {
            let reason = crate::lease_document::core_decode_reason(text)
                .unwrap_or_else(|| error.to_string());
            corrupt(&reason)
        })?;
        if !value.is_object() {
            return Err(corrupt("an event line is not a JSON object"));
        }
    }
    Ok(())
}
