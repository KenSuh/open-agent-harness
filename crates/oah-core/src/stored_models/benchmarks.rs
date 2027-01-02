use super::{
    Engine,
    catalog::{Entry, ReadError, read_bounded},
    families,
};
use crate::net::model_benchmarks as endpoints;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, sync::LazyLock};

pub(super) const EPOCH_URL: &str = "https://epoch.ai/benchmarks/use-this-data";
pub(super) const AA_URL: &str = "https://artificialanalysis.ai/";
pub(super) const AA_CREDIT: &str = "Artificial Analysis, https://artificialanalysis.ai/";
const EPOCH_TASKS: &[&str] = &super::epoch::TASKS;
pub(super) const AA_TASKS: [&str; 2] = ["Coding Index", "Intelligence Index"];

pub(super) type Tasks = BTreeMap<String, f64>;

#[derive(Clone, Deserialize)]
pub(super) struct Benchmark {
    pub source: String,
    pub date: String,
    pub credit: String,
    pub scores: BTreeMap<String, Tasks>,
    #[serde(default = "min_tasks")]
    pub min_tasks: usize,
    pub fetched_at: Option<String>,
}

impl Benchmark {
    pub(super) fn provenance(&self) -> (&str, &str, Option<&str>, &str) {
        (
            &self.source,
            &self.date,
            self.fetched_at.as_deref(),
            &self.credit,
        )
    }
}

fn min_tasks() -> usize {
    3
}

pub(super) static PACKAGED: LazyLock<Benchmark> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../templates/engines/benchmarks.json"))
        .expect("packaged release benchmark data")
});

#[derive(Clone, Default)]
pub(super) struct StoredBenchmarks {
    pub aa: Option<Benchmark>,
    pub epoch: Option<Benchmark>,
    pub notices: Vec<String>,
}

impl StoredBenchmarks {
    pub fn read(dir: &Path) -> Self {
        let mut notices = Vec::new();
        let mut read = |source: Source| {
            let path = dir.join(source.filename());
            match source.read(&path) {
                Ok(data) => data,
                Err(problem) => {
                    notices.push(format!(
                        "OAH_SCORES_FILE_INVALID: {} {problem}, so it counts as absent and oah scores without it. Delete the file, or run `oah models --refresh` to fetch it again",
                        path.display()
                    ));
                    None
                }
            }
        };
        Self {
            aa: read(Source::Aa),
            epoch: read(Source::Epoch),
            notices,
        }
    }

    pub(super) fn select<'a>(
        &'a self,
        engine: Engine,
        entry: &'a Entry,
    ) -> (&'a Benchmark, Vec<&'a str>) {
        let mut missing = Vec::new();
        if let Some(aa) = &self.aa {
            missing = families::missing(engine, entry, aa);
            if missing.is_empty() {
                return (aa, missing);
            }
        }
        (self.epoch.as_ref().unwrap_or(&PACKAGED), missing)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    Aa,
    Epoch,
}

impl Source {
    pub(super) fn filename(self) -> &'static str {
        match self {
            Self::Aa => "benchmarks-aa.json",
            Self::Epoch => "benchmarks-epoch.json",
        }
    }

    pub(super) fn limit(self) -> u64 {
        match self {
            Self::Aa => 8 * 1024 * 1024,
            Self::Epoch => 32 * 1024 * 1024,
        }
    }

    fn read(self, path: &Path) -> Result<Option<Benchmark>, String> {
        let Some(raw) = read_bounded(path, self.limit()).map_err(|error| match error {
            ReadError::TooLarge => format!("has more than {} MB", self.limit() / (1024 * 1024)),
            ReadError::Io(_) => "cannot be read".to_owned(),
        })?
        else {
            return Ok(None);
        };
        let value: Value = serde_json::from_slice(&raw).map_err(|_| "is not valid JSON")?;
        self.validate(&value)?;
        serde_json::from_value(value)
            .map(Some)
            .map_err(|_| "is not valid JSON".to_owned())
    }

    pub(super) fn validate(self, value: &Value) -> Result<(), String> {
        let fixed = match self {
            Self::Aa => [
                ("schema", json!(1)),
                ("source", json!("Artificial Analysis")),
                ("url", json!(AA_URL)),
                ("credit", json!(AA_CREDIT)),
                ("min_tasks", json!(1)),
                ("source_url", json!(endpoints::AA_URL)),
            ],
            Self::Epoch => [
                ("schema", json!(1)),
                ("source", json!("Epoch AI")),
                ("license", json!("CC BY 4.0")),
                ("url", json!(EPOCH_URL)),
                ("source_url", json!(endpoints::EPOCH_URL)),
                ("credit", Value::Null),
            ],
        };
        let Some(fields) = value.as_object().filter(|fields| fields.len() == 9) else {
            return Err("does not have the fields oah writes".to_owned());
        };
        if !fixed
            .iter()
            .map(|(key, _)| *key)
            .chain(["date", "scores", "fetched_at"])
            .all(|key| fields.contains_key(key))
        {
            return Err("does not have the fields oah writes".to_owned());
        }
        for (key, expected) in fixed {
            if !expected.is_null() && value[key] != expected {
                return Err(format!("has a {key} that oah does not write"));
            }
        }
        let stamp = value["fetched_at"]
            .as_str()
            .filter(|stamp| {
                STAMP.is_match(stamp)
                    && crate::lease_document::lease_expired(stamp.as_bytes(), stamp.as_bytes())
                        .is_ok()
            })
            .ok_or("has no valid fetch time")?;
        let date = &stamp[..10];
        if value["date"] != date {
            return Err("has a date that is not its fetch date".to_owned());
        }
        if self == Self::Epoch && value["credit"] != epoch_credit(date) {
            return Err("has a credit that oah does not write".to_owned());
        }
        self.validate_scores(&value["scores"])
            .map_err(str::to_owned)
    }

    fn validate_scores(self, scores: &Value) -> Result<(), &'static str> {
        let (names, allowed) = match self {
            Self::Aa => (&*AA_ID, AA_TASKS.as_slice()),
            Self::Epoch => (&*EPOCH_ID, EPOCH_TASKS),
        };
        let scores = scores
            .as_object()
            .filter(|scores| !scores.is_empty())
            .ok_or("has no scores")?;
        let mut indexes = BTreeMap::new();
        let mut mixed = false;
        for (model, tasks) in scores {
            if model.len() > 64 || !names.is_match(model) {
                return Err("has a model name oah does not write");
            }
            let tasks = tasks
                .as_object()
                .filter(|tasks| !tasks.is_empty())
                .ok_or("has a model with no scores")?;
            for (task, value) in tasks {
                if !allowed.contains(&task.as_str()) {
                    return Err("has a task oah does not use");
                }
                if !value
                    .as_f64()
                    .is_some_and(|value| (0.0..=1.0).contains(&value))
                {
                    return Err("has a score that is not a number from 0 to 1");
                }
            }
            if self == Self::Aa {
                let mut keys = tasks.keys();
                let task = keys.next().expect("checked nonempty");
                if keys.next().is_some() {
                    return Err("has more than one index for a model");
                }
                let engine = model.split('-').next().expect("checked model syntax");
                mixed |= indexes
                    .insert(engine, task)
                    .is_some_and(|prior| prior != task);
            }
        }
        if mixed {
            return Err("mixes two indexes for one engine");
        }
        Ok(())
    }
}

static STAMP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z\z")
        .expect("fetch time regex")
});
static EPOCH_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A(?:gpt-[0-9.]+-[a-z]+|claude-[a-z]+-[0-9-]+|grok-[0-9]+(?:\.[0-9]+)?(?:-(?:beta|fast|mini))?)\z")
        .expect("Epoch model regex")
});
static AA_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A(?:gpt-[0-9]{1,3}(?:\.[0-9]{1,3})?-[a-z]{2,16}|claude-[a-z]{2,16}-[0-9]{1,3}(?:-[0-9]{1,3})?|grok-[0-9]{1,3}(?:\.[0-9]{1,3})?(?:-(?:beta|fast|mini))?)\z")
        .expect("Artificial Analysis model regex")
});

pub(super) fn epoch_credit(date: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = date[5..7].parse::<usize>().expect("validated date");
    let year = date[..4].trim_start_matches('0');
    let day = date[8..10].trim_start_matches('0');
    let month = MONTHS[month - 1];
    format!(
        "Epoch AI, 'Capabilities & benchmarking'. Published online at epoch.ai. Retrieved from '{EPOCH_URL}'. Accessed {day} {month} {year}."
    )
}
