use crate::config::{ConfigError, SourceConfig, SourceTable, SourceValue, Value};
use crate::fsx::{FsxError, write_private_atomic};
use crate::intent::python_space;
use crate::lease_document::{aware_timestamp, ordered_wtf8_members};
use crate::review::json::{pretty_bytes, spaced};
use regex::{Captures, Regex};
use serde_json::value::RawValue;
use serde_json::{Value as Json, json};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const DEFAULT_INTERVAL_HOURS: f64 = 24.0;
const DEFAULT_TIMEOUT_SECONDS: f64 = 600.0;
const MAX_TIMEOUT_SECONDS: f64 = 86_400.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub after_finish: bool,
    pub interval_hours: f64,
    pub timeout_seconds: f64,
    pub explicit: bool,
}

pub fn read_settings(root: &Path) -> Result<Settings, ConfigError> {
    let config = SourceConfig::load(root)?;
    read_settings_config(&config)
}

pub(crate) fn read_settings_config(config: &SourceConfig) -> Result<Settings, ConfigError> {
    let mut defaults = SourceTable::new();
    for (key, value) in [
        ("after_finish", Value::Boolean(false)),
        ("interval_hours", Value::Float(DEFAULT_INTERVAL_HOURS)),
        ("timeout_seconds", Value::Float(DEFAULT_TIMEOUT_SECONDS)),
    ] {
        defaults.insert(key, value.into());
    }
    let section = config.section("updates", &defaults)?;
    let interval_hours = numeric_setting(&section, "interval_hours", None, config.where_())?;
    let timeout_seconds = numeric_setting(
        &section,
        "timeout_seconds",
        Some(MAX_TIMEOUT_SECONDS),
        config.where_(),
    )?;
    let explicit = config
        .file()
        .values()
        .get("updates")
        .and_then(Value::as_table)
        .and_then(|table| table.get("after_finish"))
        .is_some();
    let after_finish = section
        .get("after_finish")
        .and_then(|value| match value {
            SourceValue::Value(value) => value.value().as_bool(),
            _ => None,
        })
        .unwrap_or(false);
    Ok(Settings {
        after_finish,
        interval_hours,
        timeout_seconds,
        explicit,
    })
}

fn numeric_setting(
    section: &SourceTable,
    key: &str,
    ceiling: Option<f64>,
    where_: &str,
) -> Result<f64, ConfigError> {
    let value = match section.get(key) {
        Some(SourceValue::Value(value)) => match value.value() {
            Value::Float(value) => *value,
            Value::Integer(value) => *value as f64,
            _ => {
                return Err(ConfigError::invalid(format!(
                    "updates.{key} must be a number"
                )));
            }
        },
        _ => {
            return Err(ConfigError::invalid(format!(
                "updates.{key} must be a number"
            )));
        }
    };
    if !value.is_finite() || value <= 0.0 || ceiling.is_some_and(|limit| value > limit) {
        let (unit, bound) = if let Some(limit) = ceiling {
            ("seconds", format!(" and at most {limit:.0}"))
        } else {
            ("hours", String::new())
        };
        let default = if key == "interval_hours" {
            DEFAULT_INTERVAL_HOURS
        } else {
            DEFAULT_TIMEOUT_SECONDS
        };
        return Err(ConfigError::invalid(format!(
            "{where_}: updates.{key} must be a number of {unit} above 0{bound}, not {}; change it, or remove it to use {}",
            python_float(value),
            default as u64
        )));
    }
    Ok(value)
}

fn python_float(value: f64) -> String {
    if value.is_nan() {
        "nan".into()
    } else if value.is_infinite() {
        if value.is_sign_negative() {
            "-inf".into()
        } else {
            "inf".into()
        }
    } else {
        crate::review::json::python_float(value).to_lowercase()
    }
}

pub fn due(record: Option<&serde_json::Value>, settings: &Settings, now: &str) -> bool {
    due_since(
        record
            .and_then(|record| record.get("last_started"))
            .and_then(Json::as_str),
        settings,
        now,
    )
}

pub(super) fn due_since(started: Option<&str>, settings: &Settings, now: &str) -> bool {
    let Some(now) = aware_timestamp(now) else {
        return true;
    };
    let Some(last) = started.and_then(aware_timestamp) else {
        return true;
    };
    if last > now {
        return true;
    }
    let interval_micros = (settings.interval_hours * 3_600_000_000.0).round_ties_even() as i64;
    now - last >= interval_micros
}
use std::{fs, io};

const STATES: [&str; 7] = [
    "version",
    "last_started",
    "last_finished",
    "trigger",
    "outcome",
    "components",
    "models_refresh",
];
const RUNS: [&str; 7] = [
    "version",
    "started",
    "finished",
    "trigger",
    "outcome",
    "components",
    "models_refresh",
];
const FIELDS: [&str; 6] = [
    "status",
    "before",
    "after",
    "settled_version",
    "checked_at",
    "next_step",
];
const TRIGGERS: [&str; 2] = ["after-finish", "manual"];
const OUTCOMES: [&str; 2] = ["complete", "needs-attention"];
pub(super) const ENGINES: [&str; 2] = ["claude", "codex"];
const RUNS_KEPT: usize = 200;
pub(super) const STATUSES: [&str; 6] = [
    "updated",
    "current",
    "unverified",
    "needs-confirmation",
    "unsupported",
    "failed",
];
pub(super) const COMPONENTS: [(&str, &str); 4] = [
    ("claude", "Claude Code"),
    ("codex", "Codex"),
    ("claude-marketplaces", "Claude Code marketplaces"),
    ("claude-plugins", "Claude Code plugins"),
];

#[derive(Debug)]
pub struct Component {
    pub name: String,
    pub status: &'static str,
    pub before: Option<String>,
    pub after: Option<String>,
    pub settled_version: Option<String>,
    pub checked_at: String,
    pub next_step: String,
}

impl Component {
    pub(crate) fn settled(&self) -> bool {
        matches!(self.status, "updated" | "current")
    }
}

#[derive(Debug)]
pub struct Pass {
    pub started: String,
    pub trigger: &'static str,
    pub components: Vec<Component>,
    pub models_refresh: Vec<&'static str>,
}

#[derive(Debug)]
pub struct Finished {
    pub at: String,
    pub outcome: &'static str,
}

#[derive(Debug)]
pub struct State {
    pub pass: Pass,
    pub finished: Option<Finished>,
}

#[derive(Debug)]
pub struct Run {
    pub pass: Pass,
    pub finished: Finished,
}

#[derive(Debug, Default)]
pub struct RunHistory {
    pub runs: Vec<Run>,
    pub skipped: usize,
}

#[derive(Debug)]
pub struct StateUnavailable {
    path: PathBuf,
    reason: String,
    history: bool,
}

impl fmt::Display for StateUnavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let effect = if self.history {
            "the log does not affect update decisions"
        } else {
            "oah trusts none of it and checks every tool again"
        };
        write!(
            f,
            "OAH_UPDATE_STATE_UNAVAILABLE: {} {}; {effect}; delete it and run oah update to write a fresh record",
            self.path.display(),
            self.reason
        )
    }
}

impl std::error::Error for StateUnavailable {}

pub(super) fn history_problem(dir: &Path, reason: String) -> StateUnavailable {
    StateUnavailable {
        path: dir.join("runs.jsonl"),
        reason,
        history: true,
    }
}

/// Read the decision record from the updates directory. History never supplies state.
pub fn read_state(dir: &Path) -> Result<Option<State>, StateUnavailable> {
    let path = dir.join("state.json");
    let result = read_optional(&path).and_then(|raw| raw.as_deref().map(decode_state).transpose());
    result.map_err(|reason| StateUnavailable {
        path,
        reason,
        history: false,
    })
}

/// Read valid history records in file order and count invalid nonblank lines.
pub fn read_runs(dir: &Path) -> Result<RunHistory, StateUnavailable> {
    let raw =
        read_optional(&dir.join("runs.jsonl")).map_err(|reason| history_problem(dir, reason))?;
    let mut history = RunHistory::default();
    for line in raw
        .as_deref()
        .unwrap_or_default()
        .split(|&byte| byte == b'\n')
    {
        if line
            .iter()
            .all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | 0x0b | 0x0c))
        {
            continue;
        }
        match decode_run(line) {
            Ok(run) => history.runs.push(run),
            Err(_) => history.skipped += 1,
        }
    }
    Ok(history)
}

#[derive(Debug)]
pub(super) enum WriteError {
    Invalid(String),
    Storage(FsxError),
}

pub(super) fn write_state(
    dir: &Path,
    pass: &Pass,
    finished: Option<&Finished>,
) -> Result<(), WriteError> {
    let mut record = pass_json(pass, "last_started");
    record["last_finished"] = json!(finished.map(|item| &item.at));
    record["outcome"] = json!(finished.map(|item| item.outcome));
    let text = pretty_bytes(&record, 2);
    decode_state(text.as_bytes()).map_err(|reason| invalid_write("state", reason))?;
    write_private_atomic(&dir.join("state.json"), text.as_bytes()).map_err(WriteError::Storage)
}

pub(super) fn append_run(dir: &Path, pass: &Pass, finished: &Finished) -> Result<(), WriteError> {
    let newest = spaced(&run_json(pass, finished));
    decode_run(newest.as_bytes()).map_err(|reason| invalid_write("run", reason))?;
    let history = read_runs(dir).unwrap_or_default();
    let skip = history.runs.len().saturating_sub(RUNS_KEPT - 1);
    let mut contents = String::new();
    for run in history.runs.iter().skip(skip) {
        contents.push_str(&spaced(&run_json(&run.pass, &run.finished)));
        contents.push('\n');
    }
    contents.push_str(&newest);
    contents.push('\n');
    write_private_atomic(&dir.join("runs.jsonl"), contents.as_bytes()).map_err(WriteError::Storage)
}

fn invalid_write(kind: &str, reason: String) -> WriteError {
    WriteError::Invalid(format!("refusing to write a {kind} record that {reason}"))
}

fn run_json(pass: &Pass, finished: &Finished) -> Json {
    let mut record = pass_json(pass, "started");
    record["finished"] = json!(finished.at);
    record["outcome"] = json!(finished.outcome);
    record
}

fn pass_json(pass: &Pass, start_key: &str) -> Json {
    let components: serde_json::Map<_, _> = pass.components.iter().map(|entry| {
        (entry.name.clone(), json!({
            "status": entry.status, "before": entry.before, "after": entry.after,
            "settled_version": entry.settled_version, "checked_at": entry.checked_at, "next_step": entry.next_step,
        }))
    }).collect();
    json!({
        "version": 1, start_key: pass.started, "trigger": pass.trigger,
        "components": components, "models_refresh": pass.models_refresh,
    })
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, String> {
    use io::ErrorKind::*;
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == NotFound => {
            if fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_symlink()) {
                Err("cannot be read (broken link)".into())
            } else {
                Ok(None)
            }
        }
        Err(error) => {
            let class = match error.kind() {
                PermissionDenied => "PermissionError",
                IsADirectory => "IsADirectoryError",
                NotADirectory => "NotADirectoryError",
                Interrupted => "InterruptedError",
                WouldBlock => "BlockingIOError",
                _ => "OSError",
            };
            Err(format!("cannot be read ({class})"))
        }
    }
}

/// Decode and validate a version-1 decision record, including an in-progress pass.
pub fn decode_state(raw: &[u8]) -> Result<State, String> {
    let raw = compatible_json(raw)?;
    let fields = fields(&raw, &STATES).ok_or("is not a tool-update state record")?;
    if !version_one(fields[b"version".as_slice()]) {
        return Err("is not a version-1 record".into());
    }
    let started = timestamp(fields[b"last_started".as_slice()]);
    let trigger = choice(fields[b"trigger".as_slice()], &TRIGGERS);
    let (Some(started), Some(trigger)) = (started, trigger) else {
        return Err("holds no valid start time or trigger".into());
    };
    let (at, outcome) = (
        fields[b"last_finished".as_slice()],
        fields[b"outcome".as_slice()],
    );
    let finished = match (at, outcome) {
        ("null", "null") => None,
        ("null", _) | (_, "null") => {
            return Err("holds a finish time and an outcome that disagree".into());
        }
        _ => {
            let (Some(at), Some(outcome)) = (timestamp(at), choice(outcome, &OUTCOMES)) else {
                return Err("holds no valid finish time or outcome".into());
            };
            Some(Finished { at, outcome })
        }
    };
    let pass = pass(&fields, started, trigger, finished.as_ref())?;
    Ok(State { pass, finished })
}

/// Decode and validate one version-1 history record.
pub fn decode_run(raw: &[u8]) -> Result<Run, String> {
    let reason = "is not a tool-update run record";
    let raw = compatible_json(raw)?;
    let fields = fields(&raw, &RUNS).ok_or(reason)?;
    if !version_one(fields[b"version".as_slice()]) {
        return Err(reason.into());
    }
    let (Some(started), Some(at)) = (
        timestamp(fields[b"started".as_slice()]),
        timestamp(fields[b"finished".as_slice()]),
    ) else {
        return Err("holds no valid times".into());
    };
    let (Some(trigger), Some(outcome)) = (
        choice(fields[b"trigger".as_slice()], &TRIGGERS),
        choice(fields[b"outcome".as_slice()], &OUTCOMES),
    ) else {
        return Err("holds an unknown trigger or outcome".into());
    };
    let finished = Finished { at, outcome };
    let pass = pass(&fields, started, trigger, Some(&finished))?;
    Ok(Run { pass, finished })
}

type Fields<'a> = HashMap<Cow<'a, [u8]>, &'a str>;

fn compatible_json(raw: &[u8]) -> Result<Cow<'_, str>, &'static str> {
    const INVALID: &str = "is not valid UTF-8 JSON";
    let raw = std::str::from_utf8(raw).map_err(|_| INVALID)?;
    if serde_json::from_str::<&RawValue>(raw).is_ok() {
        return Ok(raw.into());
    }
    if !raw.contains("NaN") && !raw.contains("Infinity") {
        return Err(INVALID);
    }
    static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)"(?:[^"\\]|\\.)*"|NaN|-?Infinity"#).expect("JSON token pattern")
    });
    let substituted = TOKENS.replace_all(raw, |matched: &Captures<'_>| {
        let token = &matched[0];
        if token.starts_with('"') {
            token.to_owned()
        } else {
            // A spaced zero preserves Python's field-level diagnosis without joining adjacent tokens.
            " 0 ".to_owned()
        }
    });
    serde_json::from_str::<&RawValue>(&substituted).map_err(|_| INVALID)?;
    Ok(substituted)
}

fn fields<'a>(raw: &'a str, keys: &[&str]) -> Option<Fields<'a>> {
    let fields: Fields<'_> = ordered_wtf8_members(raw)?.into_iter().collect();
    (fields.len() == keys.len() && keys.iter().all(|key| fields.contains_key(key.as_bytes())))
        .then_some(fields)
}

fn version_one(raw: &str) -> bool {
    raw == "true" || raw.parse::<f64>() == Ok(1.0)
}

fn choice(raw: &str, choices: &[&'static str]) -> Option<&'static str> {
    let value = serde_json::from_str::<String>(raw).ok()?;
    choices.iter().copied().find(|item| *item == value)
}

fn timestamp(raw: &str) -> Option<String> {
    let value = serde_json::from_str::<String>(raw).ok()?;
    aware_timestamp(&value).map(|_| value)
}

fn pass(
    fields: &Fields<'_>,
    started: String,
    trigger: &'static str,
    finished: Option<&Finished>,
) -> Result<Pass, String> {
    let members = ordered_wtf8_members(fields[b"components".as_slice()])
        .ok_or("holds components that are not a table")?;
    let mut slots = HashMap::new();
    let mut entries = Vec::new();
    // JSON duplicates use the last value and retain the first key position.
    for (name, value) in members {
        let index = *slots.entry(name.clone()).or_insert(entries.len());
        if index == entries.len() {
            entries.push((name, value));
        } else {
            entries[index].1 = value;
        }
    }
    let components = entries
        .into_iter()
        .map(|(name, value)| component(&name, value))
        .collect::<Result<Vec<_>, _>>()?;
    let refresh_error = "holds an invalid models_refresh list";
    let refresh: Vec<&RawValue> =
        serde_json::from_str(fields[b"models_refresh".as_slice()]).map_err(|_| refresh_error)?;
    let mut models_refresh = Vec::new();
    for value in refresh {
        let engine = choice(value.get(), &ENGINES)
            .filter(|engine| !models_refresh.contains(engine))
            .ok_or(refresh_error)?;
        models_refresh.push(engine);
    }
    if let Some(finished) = finished {
        if !COMPONENTS
            .iter()
            .all(|(name, _)| components.iter().any(|item| item.name == *name))
        {
            return Err("does not cover every tool-update component".into());
        }
        let complete = components
            .iter()
            .all(|item| matches!(item.status, "updated" | "current" | "unsupported"));
        if complete != (finished.outcome == "complete") {
            return Err("holds an outcome that contradicts its components".into());
        }
    }
    Ok(Pass {
        started,
        trigger,
        components,
        models_refresh,
    })
}

fn component(name: &[u8], value: &str) -> Result<Component, String> {
    let name = std::str::from_utf8(name)
        .ok()
        .filter(|name| component_key(name).is_some())
        .ok_or("names an unknown component")?;
    let fields = fields(value, &FIELDS)
        .ok_or_else(|| format!("holds a component {name} with the wrong fields"))?;
    let status = choice(fields[b"status".as_slice()], &STATUSES)
        .ok_or_else(|| format!("holds an unknown status for {name}"))?;
    let wrong_type = || format!("holds a value of the wrong type for {name}");
    let text = |key: &str| {
        serde_json::from_str::<Option<String>>(fields[key.as_bytes()])
            .ok()
            .filter(|value| {
                value
                    .as_ref()
                    .is_none_or(|text| text.chars().count() <= 600)
            })
            .ok_or_else(wrong_type)
    };
    let (before, after, settled_version) =
        (text("before")?, text("after")?, text("settled_version")?);
    let next_step = text("next_step")?.ok_or_else(wrong_type)?;
    let checked_at = timestamp(fields[b"checked_at".as_slice()])
        .ok_or_else(|| format!("holds no valid check time for {name}"))?;
    if matches!(status, "updated" | "current") {
        if settled_version.is_none() || settled_version != after {
            return Err(format!(
                "holds an {status} result for {name} without its settled version"
            ));
        }
        if [&before, &after].into_iter().any(|version| {
            version
                .as_ref()
                .is_none_or(|v| v.trim_matches(python_space).is_empty() || v.contains('\u{fffd}'))
        }) {
            return Err(format!(
                "holds an {status} result for {name} without readable before and after versions"
            ));
        }
        if (before != after) != (status == "updated") {
            return Err(format!(
                "holds an {status} result for {name} with contradictory versions"
            ));
        }
    } else if settled_version.is_some() {
        return Err(format!(
            "records a settled version for the {status} result of {name}"
        ));
    }
    Ok(Component {
        name: name.into(),
        status,
        before,
        after,
        settled_version,
        checked_at,
        next_step,
    })
}

pub(super) fn component_key(name: &str) -> Option<usize> {
    if let Some(index) = COMPONENTS.iter().position(|(key, _)| name == *key) {
        return Some(index);
    }
    let plugin = name.strip_prefix("claude-plugin:")?;
    (plugin.len() <= 200
        && plugin
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && plugin
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._@-".contains(&byte)))
    .then_some(COMPONENTS.len())
}
