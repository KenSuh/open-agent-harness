use super::{Project, read_record, valid_timestamp};
use crate::config::{SourceConfig, Value};
use crate::dto::rfc3339_utc;
use serde::Deserialize;
use std::fmt::Write as _;
use std::time::{Duration, SystemTime};

const FILE: &str = "rerank-circuit.json";
const CONFIG_INVALID: &str = "OAH_CONFIG_INVALID";

pub(super) fn write_text(output: &mut String, project: &Project) {
    match description(project, SystemTime::now()) {
        Ok(Some(text)) => writeln!(
            output,
            "\nJev breaker (read from its file; no request): {text}"
        )
        .unwrap(),
        Ok(None) => {}
        Err(error) => {
            let hint = if error.starts_with("OAH_CONFIG") {
                "; fix [rerank] in .oah/config.toml"
            } else {
                ""
            };
            writeln!(output, "\nJev breaker: not read ({error}){hint}").unwrap();
        }
    }
}

struct Limits {
    enabled: bool,
    failures: u64,
    open_seconds: u64,
    per_day: u64,
}

fn limits(config: &SourceConfig) -> Result<Limits, &'static str> {
    let table = config
        .file()
        .values()
        .get("rerank")
        .map(|value| value.as_table().ok_or(CONFIG_INVALID))
        .transpose()?;
    let value = |key| table.and_then(|table| table.get(key));
    let integer = |key, fallback, min, max| match value(key) {
        None => Ok(fallback),
        Some(value) => value
            .as_integer()
            .and_then(|n| u64::try_from(n).ok())
            .filter(|n| (min..=max).contains(n))
            .ok_or(CONFIG_INVALID),
    };
    let enabled = match value("enabled") {
        Some(Value::Boolean(value)) => *value,
        None => false,
        _ => return Err(CONFIG_INVALID),
    };
    Ok(Limits {
        enabled,
        failures: integer("circuit_failures", 5, 1, u64::MAX)?,
        open_seconds: integer("circuit_open_seconds", 600, 1, 365 * 24 * 3600)?,
        per_day: integer("max_requests_per_day", 0, 0, u64::MAX)?,
    })
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    failures: u64,
    last_failure: Option<String>,
    open_until: Option<String>,
    day: Option<String>,
    requests: u64,
}

impl Record {
    fn valid(&self) -> bool {
        self.last_failure.as_deref().is_none_or(|kind| {
            matches!(kind, "timeout" | "network" | "rate-limited" | "overloaded")
        }) && self.open_until.as_deref().is_none_or(|stamp| {
            stamp.len() == 20 && stamp.is_ascii() && stamp.ends_with('Z') && valid_timestamp(stamp)
        }) && self.day.as_deref().is_none_or(|day| {
            day.len() == 10 && day.is_ascii() && valid_timestamp(&format!("{day}T00:00:00Z"))
        })
    }
}

fn description(project: &Project, now: SystemTime) -> Result<Option<String>, &'static str> {
    let limits = limits(project.config.as_ref().map_err(|error| error.code())?)?;
    let path = project.state.as_ref().map_err(|error| *error)?.join(FILE);
    let (record, sound) = match read_record(&path, 4096) {
        Ok(None) if !limits.enabled => return Ok(None),
        Ok(None) => (Record::default(), true),
        Ok(Some(bytes)) => serde_json::from_slice::<Record>(&bytes)
            .ok()
            .filter(Record::valid)
            .map_or((Record::default(), false), |record| (record, true)),
        Err(_) => (Record::default(), false),
    };
    let latest = rfc3339_utc(now + Duration::from_secs(limits.open_seconds + 1));
    let now = rfc3339_utc(now);
    if let Some(until) = record
        .open_until
        .as_deref()
        .filter(|until| now.as_str() < *until && *until <= latest.as_str())
    {
        let last = record
            .last_failure
            .map_or_else(String::new, |last| format!(" (the last: {last})"));
        return Ok(Some(format!(
            "open until {until}, after {} timeout, network, 429 or 529 failures in a row{last}; until then Jev is not asked",
            record.failures
        )));
    }
    let requests = if record.day.as_deref() == now.get(..10) {
        record.requests
    } else {
        0
    };
    if limits.per_day > 0 && requests >= limits.per_day {
        return Ok(Some(format!(
            "daily limit reached ({requests} of {} requests this UTC day); Jev is asked again from the next UTC day",
            limits.per_day
        )));
    }
    let mut text = "closed".to_owned();
    if record.failures >= limits.failures {
        text.push_str(
            " (its open window is over; the next Jev request decides whether it opens again)",
        );
    } else if record.failures > 0 {
        write!(
            text,
            " ({} of {} failures in a row so far)",
            record.failures, limits.failures
        )
        .unwrap();
    }
    if limits.per_day > 0 {
        write!(
            text,
            "; {requests} of {} requests this UTC day",
            limits.per_day
        )
        .unwrap();
    }
    if !sound {
        text.push_str("; its file could not be read, so it counts as closed and is replaced at the next update");
    }
    Ok(Some(text))
}
