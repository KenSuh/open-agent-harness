mod check;
mod diff;
mod materials;
mod metadata;
mod model;
mod observer;
mod output;
pub mod portable;
mod proposals;
mod registry;
pub mod release;
mod snapshot;
mod state;

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use serde::Serialize;
use serde_json::Value;

use crate::config::{SourceConfig, SourceTable, SourceValue, Value as Setting};
use crate::intent::python_repr;
use crate::paths::{Env, PathsErrorKind, git_worktree_paths};

pub use check::{
    CheckClock, CheckOneOptions, CheckOptions, CheckResult, NativeCheck, NativeCheckReport,
    Observation, ObservationError, ObservationKind, ScanReport, ScheduledCheckOptions,
    SourceObserver, SystemCheckClock,
};
pub use diff::escape as escape_diff_text;
pub use materials::material_facts;
pub use metadata::GitHubReleaseMetadata;
pub use model::{RegistrationInput, SourceSpec};
use model::{timestamp, version_one};
pub use observer::{
    FetchedTree, GitObservation, GitRefs, MetadataObservation, NativeGitObservation,
    NativeSourceObserver, TransportError,
};
pub use output::write_new as write_materials_output;
pub use proposals::{
    AssessmentJudgement, AssessmentProvider, AssessmentProviderError, AssessmentRequest, Finding,
    Proposal, ProposalReport,
};
pub use registry::{Registration, register};
use state::{State, StateError};

#[derive(Debug)]
pub struct ReadError {
    message: String,
    refused: bool,
}

impl ReadError {
    fn environment(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            refused: false,
        }
    }

    fn refuse(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            refused: true,
        }
    }

    pub fn is_refusal(&self) -> bool {
        self.refused
    }
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ReadError {}

impl From<StateError> for ReadError {
    fn from(error: StateError) -> Self {
        Self::environment(error.to_string())
    }
}

#[derive(Serialize)]
pub struct SourceStatus {
    pub source: SourceSpec,
    pub freshness: &'static str,
    pub problem: Option<String>,
    pub head: Option<Value>,
}

#[derive(Serialize)]
pub struct SourceList {
    pub sources: Vec<SourceStatus>,
    pub unreadable: Vec<String>,
}

#[derive(Serialize)]
pub struct SourceDetails {
    #[serde(flatten)]
    pub status: SourceStatus,
    pub observations: Vec<Value>,
}

pub struct SourceReader {
    state: State,
    root: PathBuf,
    schedule: ScheduleSettings,
    fresh_for: TimeDelta,
    license_allow: Vec<String>,
    source_timeout: Duration,
}

struct ScheduleSettings {
    enabled: bool,
    interval: TimeDelta,
    hours: f64,
}

struct SourceSettings {
    schedule: ScheduleSettings,
    fresh_for: TimeDelta,
    license_allow: Vec<String>,
    source_timeout: Duration,
}

type Registry = BTreeMap<String, Option<SourceSpec>>;

impl SourceReader {
    pub fn schedule_context(&self) -> (&Path, &Path, bool, f64) {
        (
            &self.root,
            self.state.state_dir(),
            self.schedule.enabled,
            self.schedule.hours,
        )
    }

    pub fn open(env: &Env) -> Result<Self, ReadError> {
        let not_a_repo = || {
            ReadError::environment(format!(
                "OAH_NOT_A_REPO: {} is not inside a git repository",
                env.cwd().display(),
            ))
        };
        let (root, common_dir) = git_worktree_paths(env)
            .map_err(|error| {
                if error.kind() == PathsErrorKind::GitMissing {
                    ReadError::environment("OAH_GIT_MISSING: git was not found on PATH")
                } else {
                    not_a_repo()
                }
            })?
            .ok_or_else(not_a_repo)?;
        let state = env
            .var("OAH_STATE_DIR")
            .filter(|value| !value.is_empty())
            .map_or_else(|| common_dir.join("oah"), PathBuf::from);
        let config =
            SourceConfig::load(&root).map_err(|error| ReadError::environment(error.to_string()))?;
        let settings = source_settings_from(&config)?;
        Ok(Self {
            state: State::new(env.cwd().into(), state),
            root,
            schedule: settings.schedule,
            fresh_for: settings.fresh_for,
            license_allow: settings.license_allow,
            source_timeout: settings.source_timeout,
        })
    }

    fn registry(&self) -> Result<Registry, ReadError> {
        let Some(value) = self.state.json("registry.json", 1 << 20)? else {
            return Ok(BTreeMap::new());
        };
        let entries = registry::entries(&value)?;
        Ok(entries
            .iter()
            .map(|(key, value)| (key.clone(), SourceSpec::parse(key, value)))
            .collect())
    }

    pub fn list(&self) -> Result<SourceList, ReadError> {
        let mut list = SourceList {
            sources: Vec::new(),
            unreadable: Vec::new(),
        };
        for (id, spec) in self.registry()? {
            if let Some(spec) = spec {
                list.sources.push(self.status(spec)?);
            } else {
                list.unreadable.push(id);
            }
        }
        Ok(list)
    }

    pub fn show(&self, id: &str) -> Result<SourceDetails, ReadError> {
        let id_repr = python_repr(id);
        let spec = match self.registry()?.remove(id) {
            Some(Some(spec)) => spec,
            Some(None) => {
                return Err(ReadError::environment(format!(
                    "OAH_SOURCES_STATE_CORRUPT: the registry entry {id_repr} cannot be read"
                )));
            }
            None => {
                return Err(ReadError::refuse(format!(
                    "OAH_SOURCES_NOT_FOUND: no registered source {id_repr}; oah sources list shows them"
                )));
            }
        };
        let status = self.status(spec)?;
        let observations = self.observations(&status.source, 20)?;
        Ok(SourceDetails {
            status,
            observations,
        })
    }

    fn observations(&self, spec: &SourceSpec, limit: usize) -> Result<Vec<Value>, StateError> {
        let mut observations = Vec::new();
        let mut digest = self
            .head(spec)?
            .and_then(|head| head["observation"].as_str().map(str::to_owned));
        while let Some(address) = digest.filter(|_| observations.len() < limit) {
            let mut record = self.observation(&address)?;
            digest = record["previous"].as_str().map(str::to_owned);
            record["digest"] = Value::String(address);
            observations.push(record);
        }
        Ok(observations)
    }

    fn head(&self, spec: &SourceSpec) -> Result<Option<Value>, StateError> {
        let rel = format!("heads/{}.json", spec.id);
        let Some(mut head) = self.state.json(&rel, 256 * 1024)? else {
            return Ok(None);
        };
        model::validate_head(&head, &spec.id).map_err(|detail| {
            let separator = if detail == "has a malformed pointer" {
                " "
            } else {
                ": "
            };
            StateError::bad(&rel, format!("sources/{rel}{separator}{detail}"))
        })?;
        if head["registration"] != spec.registration {
            return Ok(None);
        }
        if head["spec_digest"] != spec.spec_digest {
            return Err(StateError::bad(
                &rel,
                "names another spec digest than its registration",
            ));
        }
        head["version"] = Value::from(1);
        Ok(Some(head))
    }

    fn status(&self, source: SourceSpec) -> Result<SourceStatus, ReadError> {
        let now = Utc::now();
        let (head, problem) = self.status_head(&source)?;
        let freshness = head
            .as_ref()
            .map_or("unknown", |head| freshness(head, now, self.fresh_for));
        Ok(SourceStatus {
            source,
            freshness,
            problem,
            head,
        })
    }

    fn status_head(
        &self,
        source: &SourceSpec,
    ) -> Result<(Option<Value>, Option<String>), ReadError> {
        match self.head_and_verified(source) {
            Ok((head, _)) => Ok((head, None)),
            Err(StateError::Corrupt(problem)) => Ok((None, Some(problem))),
            Err(error) => Err(error.into()),
        }
    }

    fn head_and_verified(
        &self,
        spec: &SourceSpec,
    ) -> Result<(Option<Value>, Option<Value>), StateError> {
        let head = self.head(spec)?;
        let Some(value) = &head else {
            return Ok((None, None));
        };
        let verified = match value["verified"]["snapshot"].as_str() {
            Some(digest) => self.snapshot(digest)?,
            None => None,
        };
        if let Some(digest) = value["discovered"]["snapshot"].as_str() {
            self.snapshot(digest)?;
        }
        Ok((head, verified))
    }

    fn snapshot(&self, digest: &str) -> Result<Option<Value>, StateError> {
        snapshot_at(&self.state, digest)
    }

    fn observation(&self, digest: &str) -> Result<Value, StateError> {
        let where_ = format!("observations/{}", &digest[7..]);
        let (_, record) = self
            .state
            .record("observations", digest)?
            .ok_or_else(|| StateError::bad(&where_, "is not stored in this clone"))?;
        model::validate_observation(&record)
            .map_err(|detail| StateError::bad(&where_, format!("{where_}: {detail}")))?;
        Ok(record)
    }
}

pub(crate) fn evidence_snapshot(
    cwd: &Path,
    state: &Path,
    digest: &str,
) -> Option<serde_json::Map<String, Value>> {
    let record = snapshot_at(&State::new(cwd.into(), state.into()), digest).ok()??;
    match record {
        Value::Object(record) => Some(record),
        _ => None,
    }
}

fn snapshot_at(state: &State, digest: &str) -> Result<Option<Value>, StateError> {
    if let Some((rel, record)) = state.record("snapshots", digest)? {
        snapshot::validate(&record).map_err(|detail| StateError::bad(&rel, detail))?;
        return Ok(Some(record));
    }
    Ok(None)
}

fn freshness(head: &Value, now: DateTime<Utc>, fresh_for: TimeDelta) -> &'static str {
    if head["attempted_at"].is_null() {
        return "unknown";
    }
    match head["outcome"].as_str() {
        Some("failed") => "unavailable",
        Some("blocked" | "unverified") => "unverified",
        _ => match timestamp(&head["confirmed_at"]).filter(|_| !head["verified"].is_null()) {
            Some(confirmed) if (TimeDelta::zero()..=fresh_for).contains(&(now - confirmed)) => {
                "fresh"
            }
            Some(_) => "stale",
            None => "unknown",
        },
    }
}

pub fn source_license_allow(config: &SourceConfig) -> Result<Vec<String>, ReadError> {
    source_settings_from(config).map(|settings| settings.license_allow)
}

fn source_settings_from(config: &SourceConfig) -> Result<SourceSettings, ReadError> {
    let mut defaults = SourceTable::new();
    for (key, value) in [
        ("auto_check", Setting::Boolean(true)),
        ("check_interval_hours", Setting::Float(24.0)),
        ("fresh_hours", Setting::Float(24.0)),
        (
            "license_allow",
            Setting::Array(vec![Setting::String("MIT".into())]),
        ),
        ("max_document_bytes", Setting::Integer(1 << 20)),
        ("timeout_seconds", Setting::Float(30.0)),
    ] {
        defaults.insert(key, SourceValue::from(value));
    }
    let settings = config
        .section("sources", &defaults)
        .map_err(|error| ReadError::environment(error.to_string()))?;
    let value = |key| match settings.get(key) {
        Some(SourceValue::Value(leaf)) => leaf.value(),
        _ => unreachable!("source settings have scalar or array defaults"),
    };
    let bad = |key, what: &str| {
        ReadError::environment(format!(
            "OAH_CONFIG_INVALID: .oah/config.toml: sources.{key} must be {what}; change it, or remove it to use the default"
        ))
    };
    let enabled = value("auto_check")
        .as_bool()
        .ok_or_else(|| bad("auto_check", "true or false"))?;
    let number = |key, high| {
        value(key)
            .as_float()
            .or_else(|| value(key).as_integer().map(|int| int as f64))
            .filter(|number| (1.0..=f64::from(high)).contains(number))
            .ok_or_else(|| bad(key, &format!("a number from 1 to {high}")))
    };
    let hours = |n: f64| TimeDelta::microseconds((n * 3_600_000_000.0).round_ties_even() as i64);
    let interval_hours = number("check_interval_hours", 720)?;
    let interval = hours(interval_hours);
    let fresh_for = hours(number("fresh_hours", 720)?);
    let source_timeout = Duration::from_secs_f64(number("timeout_seconds", 600)?);
    if !value("max_document_bytes")
        .as_integer()
        .is_some_and(|n| (1024..=8 << 20).contains(&n))
    {
        return Err(bad(
            "max_document_bytes",
            "a whole number from 1024 to 8388608",
        ));
    }
    let mut license_allow = value("license_allow")
        .as_array()
        .and_then(|allow| {
            allow
                .iter()
                .map(|item| {
                    item.as_str()
                        .filter(|text| crate::review::license::SUPPORTED.contains(text))
                        .map(str::to_owned)
                })
                .collect::<Option<Vec<_>>>()
        })
        .ok_or_else(|| {
            bad(
                "license_allow",
                "a list drawn from MIT, Apache-2.0, BSD-2-Clause, BSD-3-Clause, ISC",
            )
        })?;
    license_allow.sort_unstable();
    license_allow.dedup();
    Ok(SourceSettings {
        schedule: ScheduleSettings {
            enabled,
            interval,
            hours: interval_hours,
        },
        fresh_for,
        license_allow,
        source_timeout,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn freshness_includes_the_exact_confirmation_and_expiry_boundaries() {
        let stamp = json!("2020-01-02T03:04:05.123456+00:00");
        let head = json!({"attempted_at": stamp, "confirmed_at": stamp, "verified": {}, "outcome": "unchanged"});
        let confirmed = timestamp(&stamp).unwrap();
        let threshold = TimeDelta::hours(1);
        let tick = TimeDelta::microseconds(1);
        assert_eq!(freshness(&head, confirmed - tick, threshold), "stale");
        assert_eq!(freshness(&head, confirmed, threshold), "fresh");
        assert_eq!(freshness(&head, confirmed + threshold, threshold), "fresh");
        assert_eq!(
            freshness(&head, confirmed + threshold + tick, threshold),
            "stale"
        );
    }
}
