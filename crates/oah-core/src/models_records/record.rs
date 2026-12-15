use crate::config::TIERS;
use crate::fsx::{Fingerprint, RegularOpenError, open_regular};
use crate::lease_document::{ordered_wtf8_members, source_string};
use crate::paths::canonical_folder;
use regex::Regex;
use serde_json::value::RawValue;
use std::borrow::Cow;
use std::fs::{self, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub(super) const STAGES: &[&str] = &["initial", "review", "correction"];
pub(super) const ENGINES: &[&str] = &["claude", "codex"];
pub(super) const TIER_SOURCES: &[&str] = &["flag", "packet", "rules", "jev"];
pub(super) const JUDGE_RULES: &[&str] = &[
    "outside-candidates",
    "not-allowed",
    "unsupported-effort",
    "unranked-model",
    "not-in-tier-pool",
    "below-floor",
    "above-cap",
    "outside-score-bound",
];
pub(super) const BELOW: &str = "below-threshold";
pub(super) const INCONSISTENT: &str = "inconsistent";
pub(super) const WRONG_TYPE: &str = "wrong-type";
pub(super) const UNKNOWN: &str = "unknown-value";
pub(super) const HASHED: &str = "hashed";

static TASK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[A-Za-z0-9][A-Za-z0-9._-]{0,63}\z").unwrap());
static RUN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\Ar[0-9]{8}T[0-9]{6}Z-[0-9a-f]{8}\z").unwrap());
static UNUSED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"\Aunused\((?:[a-z][a-z -]{0,40}|error:[a-z0-9-]{1,40}|error: [A-Za-z_][A-Za-z0-9_]{0,60})\)\z"
).unwrap()
});
static SOURCE_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#""(?:[^"\\]|\\.)*"|NaN|-?Infinity|-?[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?"#)
        .unwrap()
});

pub(super) struct Runs {
    pub folders: Vec<PathBuf>,
    pub skipped: super::report::CountsByName,
}

impl Runs {
    pub fn list(cwd: &Path, state: &Path) -> Result<Self, String> {
        let state = cwd.join(state);
        let mut found = Self {
            folders: Vec::new(),
            skipped: Default::default(),
        };
        let root = match fs::metadata(&state) {
            Ok(metadata) if metadata.is_dir() => {
                canonical_folder(&state).map_err(|e| e.to_string())?
            }
            Ok(_) => {
                #[cfg(windows)]
                return Ok(found);
                #[cfg(not(windows))]
                return Err(list_error(&io::ErrorKind::NotADirectory.into()));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(found),
            Err(error) => return Err(list_error(&error)),
        };
        let runs = root.join("runs");
        let metadata = match fs::symlink_metadata(&runs) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(found),
            Err(error) => return Err(list_error(&error)),
        };
        if linked(&metadata) {
            return Err(format!(
                "OAH_RUN_PATH_UNSAFE: {} is linked or outside {}; remove the linked path and retry with run storage inside the state folder",
                runs.display(),
                root.display()
            ));
        }
        if !metadata.is_dir() {
            return Ok(found);
        }
        for task in entries(&runs)? {
            if !task.is_dir() || !TASK.is_match(&name(&task)) {
                found.skipped.add("unrecognized");
                continue;
            }
            if linked(&fs::symlink_metadata(&task).map_err(|e| list_error(&e))?) {
                found.skipped.add("linked-task-folder");
                continue;
            }
            for entry in entries(&task)? {
                let base = name(&entry);
                if RUN.is_match(&base) {
                    found.folders.push(entry);
                } else if base != "intent-binding.json" {
                    found
                        .skipped
                        .add(if base.starts_with('.') && base.ends_with(".tmp") {
                            "being-created"
                        } else {
                            "unrecognized"
                        });
                }
            }
        }
        Ok(found)
    }
}

fn entries(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut paths = fs::read_dir(dir)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<io::Result<Vec<_>>>()
        })
        .map_err(|error| list_error(&error))?;
    paths.sort_unstable();
    Ok(paths)
}

fn list_error(error: &io::Error) -> String {
    let name = match error.kind() {
        io::ErrorKind::PermissionDenied => "PermissionError",
        io::ErrorKind::NotFound => "FileNotFoundError",
        io::ErrorKind::NotADirectory => "NotADirectoryError",
        _ => "OSError",
    };
    format!("the run records cannot be listed ({name}); check that the state folder can be read")
}

fn linked(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    metadata.is_symlink()
}

pub(super) fn name(path: &Path) -> Cow<'_, str> {
    path.file_name().unwrap_or_default().to_string_lossy()
}

pub(super) fn read_run<T>(
    path: &Path,
    inspect: impl FnOnce(&Object<'_>, &'static str, &'static str) -> T,
) -> Result<T, String> {
    let text = read_record(path)?;
    let record = Object::read(&text).ok_or("invalid-json")?;
    let (stage, engine) = identity(&record)?;
    Ok(inspect(&record, stage, engine))
}

fn read_record(path: &Path) -> Result<String, &'static str> {
    let task = path.parent().expect("run belongs to a task");
    let runs = task.parent().expect("task belongs to runs");
    for ancestor in [runs, task] {
        if linked(&fs::symlink_metadata(ancestor).map_err(|_| "read-error")?) {
            return Err("linked");
        }
    }
    let info = fs::symlink_metadata(path).map_err(|_| "read-error")?;
    if linked(&info) {
        return Err("linked");
    }
    if !info.is_dir() {
        return Err("not-a-folder");
    }
    let result = path.join("result.json");
    if fs::symlink_metadata(&result).is_ok_and(|metadata| linked(&metadata)) {
        return Err("linked");
    }
    let (mut file, _) = open_regular(&result).map_err(|error| match error {
        RegularOpenError::Inspect(e) | RegularOpenError::Open(e)
            if e.kind() == io::ErrorKind::NotFound =>
        {
            "missing"
        }
        _ => "read-error",
    })?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|_| "read-error")?;
    let text = String::from_utf8(bytes).map_err(|_| "invalid-json")?;
    let mut normalized = String::new();
    let mut copied = 0;
    for token in SOURCE_TOKEN.find_iter(&text) {
        let value = token.as_str();
        match value {
            "NaN" | "Infinity" | "-Infinity" => {
                normalized.push_str(&text[copied..token.start()]);
                normalized.push_str(" 1e999 ");
                copied = token.end();
            }
            _ if value.starts_with('"') => {
                source_string(value).ok_or("invalid-json")?;
            }
            _ if !value.contains(['.', 'e', 'E']) && value.trim_start_matches('-').len() > 4300 => {
                return Err("invalid-json");
            }
            _ => {}
        }
    }
    let text = if copied == 0 {
        text
    } else {
        normalized.push_str(&text[copied..]);
        normalized
    };
    let raw = serde_json::from_str::<&RawValue>(&text).map_err(|_| "invalid-json")?;
    if !raw.get().starts_with('{') {
        return Err("not-object");
    }
    Ok(text)
}

#[derive(Clone, Copy)]
pub(super) struct Value<'a>(pub &'a str);

impl<'a> Value<'a> {
    pub fn null(self) -> bool {
        self.0 == "null"
    }
    pub fn string(self) -> Option<Cow<'a, [u8]>> {
        source_string(self.0)
    }
    pub fn object(self) -> Option<Object<'a>> {
        Object::read(self.0)
    }
    pub fn array(self) -> Option<Vec<Self>> {
        serde_json::from_str::<Vec<&RawValue>>(self.0)
            .ok()
            .map(|values| values.into_iter().map(|value| Self(value.get())).collect())
    }
    pub fn integer(self) -> bool {
        self.0
            .starts_with(|ch: char| ch.is_ascii_digit() || ch == '-')
            && !self.0.contains(['.', 'e', 'E'])
    }
    pub fn number(self) -> Option<f64> {
        if self.0 == "-0" {
            return Some(0.0);
        }
        self.0.parse::<f64>().ok().filter(|value| value.is_finite())
    }
}

pub(super) struct Object<'a>(pub Vec<(Cow<'a, [u8]>, Value<'a>)>);

impl<'a> Object<'a> {
    pub fn read(text: &'a str) -> Option<Self> {
        Some(Self(
            ordered_wtf8_members(text)?
                .into_iter()
                .map(|(key, token)| (key, Value(token)))
                .collect(),
        ))
    }
    pub fn get(&self, key: &str) -> Option<Value<'a>> {
        self.0
            .iter()
            .rev()
            .find(|(name, _)| name.as_ref() == key.as_bytes())
            .map(|(_, value)| *value)
    }
    pub fn value(&self, key: &str) -> Value<'a> {
        self.get(key).unwrap_or(Value("null"))
    }
}

fn identity(record: &Object<'_>) -> Result<(&'static str, &'static str), String> {
    fn read(
        record: &Object<'_>,
        key: &str,
        words: &'static [&str],
    ) -> Result<&'static str, String> {
        let value = record.value(key);
        if value.null() {
            return Err(format!("{key}:missing"));
        }
        closed(value, words).map_err(|reason| format!("{key}:{reason}"))
    }
    Ok((
        read(record, "stage", STAGES)?,
        read(record, "engine", ENGINES)?,
    ))
}

pub(super) fn hashed(value: &[u8]) -> bool {
    std::str::from_utf8(value)
        .ok()
        .and_then(|text| text.strip_prefix("sha256:"))
        .and_then(Fingerprint::from_hex)
        .is_some()
}

fn text(value: Value<'_>) -> Result<Cow<'_, [u8]>, &'static str> {
    value.string().ok_or(WRONG_TYPE).and_then(|value| {
        if hashed(&value) {
            Err(HASHED)
        } else {
            Ok(value)
        }
    })
}

pub(super) fn closed<'a>(value: Value<'_>, words: &'a [&'a str]) -> Result<&'a str, &'static str> {
    let value = text(value)?;
    words
        .iter()
        .copied()
        .find(|word| word.as_bytes() == value.as_ref())
        .ok_or(UNKNOWN)
}

pub(super) fn status(value: Value<'_>, jev: bool) -> Result<String, &'static str> {
    let bytes = text(value)?;
    if jev && bytes.starts_with(b"below-threshold ") {
        return Ok(BELOW.into());
    }
    let shown = std::str::from_utf8(&bytes).map_err(|_| UNKNOWN)?;
    if shown == "used"
        || UNUSED.is_match(shown)
        || !jev
            && shown
                .strip_prefix("rejected(")
                .and_then(|rule| rule.strip_suffix(')'))
                .is_some_and(|rule| JUDGE_RULES.contains(&rule))
    {
        Ok(shown.into())
    } else {
        Err(UNKNOWN)
    }
}

pub(super) fn confidence(value: Value<'_>) -> Result<Option<f64>, &'static str> {
    if value.null() {
        return Ok(None);
    }
    value
        .number()
        .filter(|number| (0.0..=1.0).contains(number))
        .map(Some)
        .ok_or_else(|| type_reason(value))
}

pub(super) fn flag(value: Value<'_>) -> Result<bool, &'static str> {
    match value.0 {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(type_reason(value)),
    }
}

fn type_reason(value: Value<'_>) -> &'static str {
    if value.string().is_some_and(|value| hashed(&value)) {
        HASHED
    } else {
        WRONG_TYPE
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Presence {
    Absent,
    Complete,
    Partial,
}

pub(super) const FEATURES: [(&str, &[&str]); 4] = [
    (
        "jev_difficulty",
        &[
            "rule_tier",
            "jev_tier",
            "jev_confidence",
            "jev_status",
            "jev_truncated",
        ],
    ),
    ("model_judge", &["model_judge", "model_choice"]),
    ("model_judge_confidence", &["model_judge_confidence"]),
    ("tier_floor_raised", &["tier_floor_raised"]),
];

pub(super) fn features(record: &Object<'_>) -> [Presence; 4] {
    let mut found = FEATURES.map(|(_, keys)| {
        let count = keys.iter().filter(|key| record.get(key).is_some()).count();
        match count {
            0 => Presence::Absent,
            n if n == keys.len() => Presence::Complete,
            _ => Presence::Partial,
        }
    });
    if found[2] == Presence::Complete && found[1] != Presence::Complete {
        (found[1], found[2]) = (Presence::Partial, Presence::Partial);
    }
    found
}

pub(super) fn jev_vs_rule(record: &Object<'_>) -> Result<Option<String>, &'static str> {
    let raw_status = record.value("jev_status");
    let tier = record.value("jev_tier");
    if raw_status.null() {
        return if tier.null() {
            Ok(None)
        } else {
            Err(INCONSISTENT)
        };
    }
    let shown = status(raw_status, true)?;
    let answered = matches!(shown.as_str(), "used" | BELOW);
    match (tier.null(), answered) {
        (true, false) => Ok(Some("no-jev-tier".into())),
        (false, true) => {
            let rank = |value| {
                closed(value, &TIERS).map(|tier| TIERS.iter().position(|t| *t == tier).unwrap())
            };
            let jev = rank(tier)?;
            let rule = record.value("rule_tier");
            if rule.null() {
                return Err(INCONSISTENT);
            }
            let direction = match jev.cmp(&rank(rule)?) {
                std::cmp::Ordering::Less => "below",
                std::cmp::Ordering::Equal => "equal",
                std::cmp::Ordering::Greater => "above",
            };
            Ok(Some(format!("{shown}:{direction}")))
        }
        _ => Err(INCONSISTENT),
    }
}

pub(super) fn pair(value: Value<'_>) -> Result<[Cow<'_, [u8]>; 2], &'static str> {
    let pair = value.object().ok_or(WRONG_TYPE)?;
    Ok([
        pair.value("model").string().ok_or(WRONG_TYPE)?,
        pair.value("effort").string().ok_or(WRONG_TYPE)?,
    ])
}

pub(super) fn model_change(value: Value<'_>) -> Result<Option<&'static str>, &'static str> {
    if value.null() {
        return Ok(None);
    }
    let choice = value.object().ok_or_else(|| type_reason(value))?;
    let [model, effort] = pair(choice.value("requested"))?;
    let [rule_model, rule_effort] = pair(choice.value("deterministic"))?;
    if hashed(&model) != hashed(&rule_model) || hashed(&effort) != hashed(&rule_effort) {
        return Err(HASHED);
    }
    Ok(Some(match (model != rule_model, effort != rule_effort) {
        (true, true) => "both",
        (true, false) => "model",
        (false, true) => "effort",
        (false, false) => "same",
    }))
}

pub(super) enum ConfidenceBucket {
    NotAnswered,
    NoConfidence,
    Band { status: &'static str, band: usize },
}

pub(super) fn confidence_band(
    record: &Object<'_>,
    jev: bool,
) -> Result<ConfidenceBucket, &'static str> {
    let (status_key, confidence_key) = if jev {
        ("jev_status", "jev_confidence")
    } else {
        ("model_judge", "model_judge_confidence")
    };
    let raw_status = record.value(status_key);
    let shown = if raw_status.null() {
        String::new()
    } else {
        status(raw_status, jev)?
    };
    let kind = match shown.as_str() {
        "used" => "used",
        BELOW => BELOW,
        status if !jev && status.starts_with("rejected(") => "rejected",
        _ => {
            return if confidence(record.value(confidence_key))?.is_none() {
                Ok(ConfidenceBucket::NotAnswered)
            } else {
                Err(INCONSISTENT)
            };
        }
    };
    let number = confidence(record.value(confidence_key))?;
    if jev
        && (kind == "used" && number.is_none()
            || kind == BELOW
                && raw_status.string().as_deref()
                    != Some(
                        format!(
                            "{BELOW} {}",
                            number.map_or_else(|| "none".into(), three_significant)
                        )
                        .as_bytes(),
                    ))
    {
        return Err(INCONSISTENT);
    }
    Ok(number.map_or(ConfidenceBucket::NoConfidence, |value| {
        ConfidenceBucket::Band {
            status: kind,
            band: (1..10)
                .position(|k| value < f64::from(k) / 10.0)
                .unwrap_or(9),
        }
    }))
}

fn three_significant(value: f64) -> String {
    let scientific = format!("{value:.2e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap();
    let exponent: i32 = exponent.parse().unwrap();
    let trimmed = |s: String| s.trim_end_matches('0').trim_end_matches('.').to_owned();
    if exponent < -4 {
        format!("{}e-{:02}", trimmed(mantissa.into()), -exponent)
    } else {
        let rounded: f64 = scientific.parse().unwrap();
        trimmed(format!(
            "{rounded:.places$}",
            places = (2 - exponent) as usize
        ))
    }
}
