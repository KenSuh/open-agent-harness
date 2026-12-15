use super::shape::{RECEIPT_OUTCOMES, count, is_digest, one_of, receipt_name, sha, text};
use super::{Entry, Kind, jsonl, read_file};
use chrono::DateTime;
use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

const LOG: &str = "rounds.jsonl";
static RUN_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\Ar[0-9]{8}T[0-9]{6}Z-[0-9a-f]{8}\z").unwrap());

pub(super) fn read(folder: &Path, task: &str) -> Result<Vec<Value>, String> {
    let Some(bytes) = read_file(folder, LOG).map_err(|error| invalid(&error))? else {
        return Ok(Vec::new());
    };
    let lines = jsonl(&bytes).map_err(|error| invalid(&error))?;
    if lines.is_empty() {
        return Err(invalid("existing log is empty"));
    }
    if let Some(row) = lines.iter().position(|line| !valid(line, task)) {
        return Err(invalid(&format!("invalid round event on line {}", row + 1)));
    }
    Ok(lines)
}

fn invalid(detail: &str) -> String {
    format!("OAH_REVIEW_STATE_INVALID: {LOG}: {detail}")
}

pub(super) fn check_receipts(log: &[Value], entries: &[Entry], problems: &mut Vec<String>) {
    let receipts: HashMap<_, _> = entries
        .iter()
        .filter(|entry| entry.kind == Kind::Receipt)
        .map(|entry| (entry.name.as_str(), &entry.record))
        .collect();
    for (index, line) in log
        .iter()
        .enumerate()
        .filter(|(_, line)| line["counted"] == true)
    {
        let name = line["receipt"]
            .as_str()
            .expect("counted event has a validated receipt name");
        let Some(&receipt) = receipts.get(name) else {
            problems.push(invalid(&format!(
                "line {} names missing or invalid receipt {name}",
                index + 1
            )));
            continue;
        };
        for field in ["base", "head", "round", "series_round", "outcome"] {
            if line
                .get(field)
                .is_some_and(|value| *value != receipt[field])
            {
                problems.push(invalid(&format!(
                    "line {} disagrees with {name} on {field}",
                    index + 1
                )));
            }
        }
    }
}

fn valid(line: &Value, task: &str) -> bool {
    let fields: &[&str] = match line["event"].as_str() {
        Some("start") => &[
            "base",
            "head",
            "round",
            "series_round",
            "attempt",
            "run_id",
            "max_rounds",
            "decision",
            "decision_for",
            "extra_round",
            "extra_attempt",
        ],
        Some("finish") => &[
            "base",
            "head",
            "round",
            "series_round",
            "attempt",
            "run_id",
            "max_rounds",
            "counted",
            "code",
            "message",
            "receipt",
            "outcome",
            "extra_round",
            "extra_attempt",
            "decision_for",
            "snapshot_disposition",
            "snapshot_reason",
        ],
        Some("dispatch" | "reservation") => &["stage", "run_id", "max_rounds"],
        Some("limit") => &["max_rounds"],
        _ => return false,
    };
    let members = line.as_object().unwrap();
    if members.keys().any(|key| {
        !matches!(key.as_str(), "event" | "at" | "task") && !fields.contains(&key.as_str())
    }) || line.get("task").is_some_and(|value| value != task)
        || line.get("at").is_some_and(|value| !timestamp(value))
        || line
            .get("max_rounds")
            .is_some_and(|value| !value.is_null() && !count(value))
        || line
            .get("run_id")
            .is_some_and(|value| !value.as_str().is_some_and(|id| RUN_ID.is_match(id)))
    {
        return false;
    }
    match line["event"].as_str().unwrap() {
        "limit" => line["task"] == task && count(&line["max_rounds"]),
        "dispatch" | "reservation" => {
            line["task"] == task
                && line["run_id"].is_string()
                && members.contains_key("max_rounds")
                && one_of(&line["stage"], &["initial", "review", "correction"])
        }
        event => round_event(line, event),
    }
}

fn round_event(line: &Value, event: &str) -> bool {
    if !sha(&line["base"])
        || !count(&line["round"])
        || !count(&line["series_round"])
        || line.get("head").is_some_and(|value| !sha(value))
        || line.get("attempt").is_some_and(|value| !count(value))
        || ["extra_round", "extra_attempt", "counted"]
            .iter()
            .any(|&key| line.get(key).is_some_and(|value| !value.is_boolean()))
        || line
            .get("decision_for")
            .is_some_and(|value| !value.is_null() && !value.as_str().is_some_and(is_digest))
    {
        return false;
    }
    if event == "start" {
        return count(&line["attempt"]) && (line["decision"].is_null() || text(&line["decision"]));
    }
    let Some(counted) = line["counted"].as_bool() else {
        return false;
    };
    if !text(&line["code"])
        || line.get("message").is_some_and(|value| !value.is_string())
        || line
            .get("receipt")
            .is_some_and(|value| !receipt_name(value))
        || (counted && line.get("receipt").is_none())
        || line
            .get("outcome")
            .is_some_and(|value| !one_of(value, RECEIPT_OUTCOMES))
    {
        return false;
    }
    if line.get("snapshot_disposition").is_none() && line.get("snapshot_reason").is_none() {
        return true;
    }
    !counted
        && one_of(
            &line["snapshot_disposition"],
            &[
                "retained",
                "disposed",
                "legacy-disposed",
                "disposed-noncounting",
            ],
        )
        && line.get("snapshot_reason").is_some_and(|value| {
            value.is_null()
                || value
                    .as_str()
                    .is_some_and(|reason| reason.chars().count() <= 600)
        })
}

fn timestamp(value: &Value) -> bool {
    value.as_str().is_some_and(|at| {
        DateTime::parse_from_rfc3339(at).is_ok_and(|stamp| {
            use chrono::{Datelike, Timelike};
            stamp.year() > 0 && stamp.nanosecond() < 1_000_000_000
        })
    })
}
