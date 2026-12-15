use super::bounded_state;
use crate::config::{SourceTable, SourceValue};
use crate::dto::rfc3339_utc;
use crate::fsx::{LockOptions, write_private_atomic};
use crate::lease_document::{StateLock, utc_date};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

const FILE: &str = "rerank-circuit.json";
const LOCK: &str = "rerank-circuit.lock";

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    failures: u64,
    last_failure: Option<String>,
    open_until: Option<String>,
    day: Option<String>,
    requests: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct Breaker<'a> {
    state: &'a Path,
    failures: u64,
    window: Duration,
    daily_limit: u64,
}

impl<'a> Breaker<'a> {
    pub(crate) fn new(state: &'a Path, settings: &SourceTable) -> Result<Self, String> {
        let integer = |key, min, max: Option<u64>, default| {
            let value = match settings.get(key) {
                Some(SourceValue::Value(value)) => value
                    .value()
                    .as_integer()
                    .and_then(|value| u64::try_from(value).ok()),
                _ => None,
            };
            value.filter(|&value| value >= min && max.is_none_or(|max| value <= max)).ok_or_else(|| {
                let span = max.map_or_else(|| format!("of at least {min}"), |max| format!("from {min} to {max}"));
                format!("OAH_CONFIG_INVALID: .oah/config.toml: rerank.{key} must be a whole number {span}; change it, or remove it to use the default {default}")
            })
        };
        Ok(Self {
            state,
            failures: integer("circuit_failures", 1, None, 5)?,
            window: Duration::from_secs(integer(
                "circuit_open_seconds",
                1,
                Some(365 * 24 * 3600),
                600,
            )?),
            daily_limit: integer("max_requests_per_day", 0, None, 0)?,
        })
    }

    pub(crate) fn refusal(&self) -> Option<&'static str> {
        self.blocked(&self.read(), SystemTime::now())
    }

    fn blocked(&self, record: &Record, now: SystemTime) -> Option<&'static str> {
        let latest = rfc3339_utc(now + self.window + Duration::from_secs(1));
        let now = rfc3339_utc(now);
        if record
            .open_until
            .as_ref()
            .is_some_and(|until| &now < until && until <= &latest)
        {
            return Some("circuit-open");
        }
        (self.daily_limit > 0
            && record.day.as_deref() == now.get(..10)
            && record.requests >= self.daily_limit)
            .then_some("daily-limit")
    }

    fn lock(&self) -> Result<StateLock, &'static str> {
        fs::create_dir_all(self.state).map_err(|_| "circuit-busy")?;
        let options = LockOptions {
            wait: Duration::from_secs(1),
            ..LockOptions::default()
        };
        StateLock::acquire_named(self.state, OsStr::new(LOCK), options).map_err(|_| "circuit-busy")
    }

    fn read(&self) -> Record {
        bounded_state(&self.state.join(FILE), 4096)
            .and_then(|bytes| serde_json::from_slice::<Record>(&bytes).ok())
            .filter(|record| {
                record.last_failure.as_deref().is_none_or(counted)
                    && record.open_until.as_deref().is_none_or(|time| {
                        time.len() == 20 && time.ends_with('Z') && utc_date(time).is_some()
                    })
                    && record.day.as_deref().is_none_or(|day| {
                        day.len() == 10
                            && utc_date(&format!("{day}T00:00:00Z")).as_deref() == Some(day)
                    })
            })
            .unwrap_or_default()
    }

    fn write(&self, lock: &StateLock, record: &Record) -> Result<(), &'static str> {
        lock.verify_named(self.state, OsStr::new(LOCK))
            .map_err(|_| "circuit-busy")?;
        let data = serde_json::to_string(record).expect("public circuit record");
        write_private_atomic(&self.state.join(FILE), format!("{data}\n").as_bytes())
            .map_err(|_| "circuit-busy")
    }

    pub(crate) fn reserve(&self) -> Result<(), &'static str> {
        let lock = self.lock()?;
        let now = SystemTime::now();
        let mut record = self.read();
        if let Some(reason) = self.blocked(&record, now) {
            return Err(reason);
        }
        if self.daily_limit > 0 {
            let today = &rfc3339_utc(now)[..10];
            if record.day.as_deref() != Some(today) {
                record.requests = 0;
                record.day = Some(today.into());
            }
            record.requests += 1;
            self.write(&lock, &record)?;
        }
        Ok(())
    }

    pub(crate) fn record(&self, outcome: Result<(), &str>) {
        if outcome.is_err_and(|failure| !counted(failure)) {
            return;
        }
        let Ok(lock) = self.lock() else { return };
        let mut record = self.read();
        match outcome {
            Ok(())
                if record.failures == 0
                    && record.open_until.is_none()
                    && record.last_failure.is_none() =>
            {
                return;
            }
            Ok(()) => {
                record.failures = 0;
                record.last_failure = None;
                record.open_until = None;
            }
            Err(failure) => {
                record.failures = record.failures.saturating_add(1);
                record.last_failure = Some(failure.into());
                if record.failures >= self.failures {
                    let now = SystemTime::now();
                    let elapsed = now
                        .duration_since(SystemTime::UNIX_EPOCH)
                        .unwrap_or_default();
                    let round_up = Duration::from_secs(u64::from(elapsed.subsec_nanos() > 0));
                    record.open_until = Some(rfc3339_utc(now + self.window + round_up));
                }
            }
        }
        let _ = self.write(&lock, &record);
    }
}

fn counted(failure: &str) -> bool {
    matches!(
        failure,
        "timeout" | "network" | "rate-limited" | "overloaded"
    )
}
