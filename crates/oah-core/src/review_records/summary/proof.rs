use std::collections::HashSet;
use std::fmt::Write as _;

use serde_json::{Value, json};

use super::{
    Entry, Git, Lease, REPAIR, Records, array, base_config, binding_current, binding_line, short,
    word,
};
use crate::config::{SourceConfig, Value as ConfigValue};
use crate::review_records::{Kind, digest, shape};

const DECISION: &str = "\"<what you decided>\"";

pub(super) fn blocking(finding: &Value) -> bool {
    matches!(finding["severity"].as_str(), Some("P0" | "P1"))
}

pub(super) fn reason(
    git: &Git<'_>,
    records: &Records,
    lease: &Lease,
    head: &str,
    latest: Option<&Entry>,
) -> String {
    let task = records.task();
    let problems = records.problems().join("; ");
    let Some(latest) = latest else {
        let details = if problems.is_empty() {
            String::new()
        } else {
            format!(" ({problems})")
        };
        return format!(
            "task {task} has no valid review receipt{details}; run oah review --task {task}"
        );
    };
    let record = &latest.record;
    let name = &latest.name;
    let Some(binding) = &lease.binding else {
        return format!(
            "task {task} has no intent binding in its lease records, so no receipt can be matched to a current intent"
        );
    };
    if !problems.is_empty() {
        return format!(
            "the review history of task {task} is incomplete or was changed: {problems}. Restore or complete the records"
        );
    }
    let base = word(&record["base"]);
    if let Some(waiting) = waiting(git, records, latest, base, head).all() {
        return waiting.to_owned();
    }
    let review = format!("oah review --task {task}");
    match word(&record["outcome"]) {
        "changes-requested" => {
            return format!("{name} requested changes; correct them, commit, then run {review}");
        }
        "needs-decision" => {
            return format!(
                "{name} stopped for a decision; decide, then run {review} --decision {DECISION}"
            );
        }
        _ => {}
    }
    let design_key = word(&record["design"]["evidence_key"]);
    if let Some(keys) = &lease.design {
        let why = if keys.is_empty() {
            Some(
                "the task's design could not be verified as current, so no review can complete it until that is resolved",
            )
        } else if !shape::is_digest(design_key) {
            Some("the receipt records no design evidence key, so it reviewed no design")
        } else if !keys.contains(design_key) {
            Some(
                "the receipt reviewed a design binding or task inputs this task no longer counts (it was rebound)",
            )
        } else {
            None
        };
        if let Some(why) = why {
            return format!("{name} {why}; run {review} for the current design");
        }
    } else if !record["design"].is_null() {
        return format!(
            "{name} records design evidence but the task's design binding cannot be verified"
        );
    }
    let reviewed = word(&record["head"]);
    if reviewed != head {
        return format!(
            "{name} approved head {}, not HEAD {}; run {review} for the current head",
            short(reviewed),
            short(head)
        );
    }
    if &record["intent"] != binding {
        return format!(
            "{name} approved another intent binding than {}; run {review} against the current binding",
            binding_line(binding)
        );
    }
    if records
        .round_log()
        .iter()
        .any(|line| line["round"].as_u64() > record["round"].as_u64())
    {
        return format!(
            "a review round started after {name}, so its approval no longer stands; finish that round with {review}"
        );
    }
    if records.entries().last() != Some(latest) {
        return format!(
            "a correction record was saved after {name}; inspect the review history before accepting this approval"
        );
    }
    if !binding_current(git, lease, binding, head) {
        return format!(
            "the intent bound to {name} could not be verified in this worktree and at HEAD"
        );
    }
    if !git.ancestor(base, head) {
        return format!("the review base of {name} could not be verified in the history of HEAD");
    }
    if record["verdict"] != "approve"
        || record["intent_digest"] != binding["digest"]
        || array(&record["findings"]).iter().any(blocking)
        || record["history_digest"].is_null()
        || !series_numbers(records)
    {
        return format!("{name} does not contain a complete, consistent approval receipt");
    }
    if !publication_current(records, latest) {
        return format!(
            "{name} lacks a complete current publication in the saved review round log; inspect the review history"
        );
    }
    String::new()
}

fn series_numbers(records: &Records) -> bool {
    let mut counts = std::collections::HashMap::new();
    records.receipts().all(|entry| {
        let count = counts.entry(word(&entry.record["base"])).or_insert(0_u64);
        *count += 1;
        entry.record["series_round"] == *count
    })
}

fn publication_current(records: &Records, latest: &Entry) -> bool {
    let record = &latest.record;
    let run = &record["reviewer"]["run_id"];
    if !run.is_string() {
        return false;
    }
    let matches_round = |line: &Value| {
        line["run_id"] == *run
            && ["base", "round", "series_round"]
                .iter()
                .all(|&key| line[key] == record[key])
    };
    let log = records.round_log();
    let mut starts = log
        .iter()
        .enumerate()
        .filter(|(_, line)| line["event"] == "start" && line["run_id"] == *run);
    let Some((start_at, start)) = starts.next() else {
        return false;
    };
    if starts.next().is_some() || !matches_round(start) || start["head"] != record["head"] {
        return false;
    }
    let mut finishes = log.iter().enumerate().filter(|(_, line)| {
        line["event"] == "finish" && (line["run_id"] == *run || line["receipt"] == latest.name)
    });
    let Some((finish_at, finish)) = finishes.next() else {
        return false;
    };
    if finishes.next().is_some()
        || finish_at <= start_at
        || !matches_round(finish)
        || finish["attempt"] != start["attempt"]
        || finish["code"] != "OAH_REVIEW_CONVERGED"
        || finish["counted"] != true
        || finish["receipt"] != latest.name
        || finish["outcome"] != record["outcome"]
    {
        return false;
    }
    log[start_at + 1..]
        .iter()
        .enumerate()
        .all(|(offset, line)| {
            let position = start_at + 1 + offset;
            match line["event"].as_str() {
                Some("finish") => position == finish_at,
                Some("reservation" | "dispatch") => {
                    position < finish_at && line["run_id"] == *run && line["stage"] == "review"
                }
                Some("limit") => true,
                _ => false,
            }
        })
}

#[derive(Default)]
struct Waiting {
    decision: Option<String>,
    corrections: Option<String>,
}

impl Waiting {
    fn all(&self) -> Option<&str> {
        self.decision.as_deref().or(self.corrections.as_deref())
    }
}

fn waiting(git: &Git<'_>, records: &Records, latest: &Entry, base: &str, head: &str) -> Waiting {
    let record = &latest.record;
    let mut waiting = Waiting::default();
    let source_attempts = records.entries().iter().filter(|entry| {
        entry.kind == Kind::AttemptStart && entry.record["source_receipt_digest"] == latest.digest
    });
    let mut covered = HashSet::new();
    let mut ambiguous = Vec::new();
    let outcomes: std::collections::HashMap<_, _> = records
        .entries()
        .iter()
        .filter(|entry| entry.kind == Kind::AttemptOutcome)
        .map(|entry| (word(&entry.record["attempt_id"]), &entry.record))
        .collect();
    let links: std::collections::HashMap<_, _> = records
        .entries()
        .iter()
        .filter(|entry| entry.kind == Kind::AttemptHead)
        .map(|entry| (word(&entry.record["attempt_id"]), &entry.record))
        .collect();
    for entry in source_attempts {
        let id = word(&entry.record["attempt_id"]);
        let outcome = outcomes.get(id);
        if outcome.is_some() {
            covered.extend(
                array(&entry.record["finding_ids"])
                    .iter()
                    .filter_map(Value::as_str),
            );
        }
        let before = word(&entry.record["before_head"]);
        let reviewed = word(&record["head"]);
        if !git.ancestor(reviewed, before) {
            ambiguous.push(format!("{id} started from {before}, which does not descend from the head {reviewed} that {} reviewed", latest.name));
        }
        let after = links
            .get(id)
            .or(outcome)
            .map_or("", |entry| word(&entry["after_head"]));
        for (label, commit) in [("before_head", before), ("after_head", after)] {
            if shape::valid_sha(commit) && !git.ancestor(commit, head) {
                ambiguous.push(format!("{id}: its {label} {commit} is not in the reviewed history (HEAD {head}); the branch was rewritten (amend, squash or rebase) after the correction"));
            }
        }
    }
    if record["outcome"] == "needs-decision" {
        let stop = record["decision_stop_reason"].as_str().unwrap_or("None");
        waiting.decision = Some(format!(
            "{} stopped the series for a decision: {stop}",
            latest.name
        ));
    } else if !ambiguous.is_empty() {
        waiting.decision = Some(format!(
            "the correction history is ambiguous: {}. Decide whether the rewritten commits still carry the corrections",
            ambiguous.join("; ")
        ));
    }
    if record["outcome"] == "changes-requested" {
        let uncorrected = array(&record["findings"])
            .iter()
            .filter(|item| blocking(item))
            .map(|item| word(&item["finding_id"]))
            .filter(|id| !covered.contains(id))
            .collect::<Vec<_>>();
        if !uncorrected.is_empty() {
            waiting.corrections = Some(format!(
                "{} requested changes, but no finished correction attempt is recorded for {}, so a recurrence could not be recognized. Record the corrections (oah fix records its own; record a committed manual correction with oah fix --manual --engine claude|human --task {}), or decide to go on without",
                latest.name,
                uncorrected.join(", "),
                records.task()
            ));
        }
    }
    let mut pending = None;
    for (index, line) in records.round_log().iter().enumerate() {
        if line["event"] == "start" && !line["decision"].is_null() {
            pending = None;
            let current = line
                .get("decision_for")
                .map_or(record["base"] == base, |value| value == &latest.digest);
            if current {
                waiting = Waiting::default();
            }
        } else if line["event"] == "finish" && line["code"] == "OAH_REVIEW_NEEDS_DECISION" {
            let saved = serde_json::to_string_pretty(line).expect("round JSON");
            let sha = digest(format!("{saved}\n").as_bytes());
            pending = Some(format!(
                "OAH_REVIEW_NEEDS_DECISION at saved event {} ({sha})",
                index + 1
            ));
        }
    }
    if pending.is_some() {
        waiting.decision = pending;
    }
    waiting
}

fn positive(config: &SourceConfig, key: &str) -> Result<Option<u64>, ()> {
    setting(config, key)?
        .map(|value| {
            value
                .as_integer()
                .and_then(|value| u64::try_from(value).ok())
                .filter(|n| *n > 0)
                .ok_or(())
        })
        .transpose()
}

fn setting<'a>(config: &'a SourceConfig, key: &str) -> Result<Option<&'a ConfigValue>, ()> {
    config
        .file()
        .values()
        .get("review")
        .map(|value| value.as_table().map(|table| table.get(key)).ok_or(()))
        .unwrap_or(Ok(None))
}

fn command(
    git: &Git<'_>,
    worktree: &std::path::Path,
    head: &str,
    records: &Records,
    latest: &Entry,
) -> Result<Value, ()> {
    if !records.problems().is_empty() {
        return Err(());
    }
    let log = records.round_log();
    let base = log
        .iter()
        .rev()
        .find(|line| line["event"] == "start")
        .map_or_else(|| word(&latest.record["base"]), |line| word(&line["base"]));
    let settings = base_config(git, base).map_err(|_| ())?;
    let attempts = positive(&settings, "round_attempts")?.unwrap_or(2);
    positive(&settings, "max_rounds")?;
    let _ = super::report::patterns(&settings).map_err(|_| ())?;
    let current = SourceConfig::load(worktree).map_err(|_| ())?;
    let limit = positive(&current, "max_rounds")?
        .into_iter()
        .chain(log.iter().filter_map(|line| line["max_rounds"].as_u64()))
        .min();
    let published: HashSet<_> = records
        .receipts()
        .filter_map(|entry| entry.record["reviewer"]["run_id"].as_str())
        .collect();
    let reserved = log
        .iter()
        .enumerate()
        .filter(|(_, line)| {
            line["event"] == "start"
                || (matches!(line["event"].as_str(), Some("reservation" | "dispatch"))
                    && line["stage"] == "review")
        })
        .filter_map(|(index, line)| {
            let run = line["run_id"].as_str();
            match run {
                Some(run) if published.contains(run) => None,
                Some(run) => Some(Ok(run)),
                None => Some(Err(index)),
            }
        })
        .collect::<HashSet<_>>();
    let extra_round =
        limit.is_some_and(|limit| (records.receipts().count() + reserved.len()) as u64 >= limit);
    let waiting = waiting(git, records, latest, base, head);
    let task = records.task();
    if waiting.corrections.is_some() && waiting.decision.is_none() && !extra_round {
        return Ok(json!({"command": format!("oah fix --task {task}"), "note": null}));
    }
    let note = (waiting.corrections.is_some() && waiting.decision.is_none() && extra_round).then(|| {
        format!("oah fix is refused at the round limit. If a correction is already committed, record it with oah fix --manual --engine claude|human --task {task}; then --decision is not needed")
    });
    let series_round = records
        .receipts()
        .filter(|entry| entry.record["base"] == base)
        .count() as u64
        + 1;
    let used = log
        .iter()
        .filter(|line| {
            line["event"] == "start" && line["base"] == base && line["series_round"] == series_round
        })
        .count() as u64;
    let mut command = format!("oah review --task {task} --base {base}");
    if extra_round {
        command.push_str(" --extra-round");
    }
    if used >= attempts {
        command.push_str(" --extra-attempt");
    }
    if waiting.all().is_some() {
        write!(command, " --decision {DECISION}").expect("write to string");
    }
    Ok(json!({"command": command, "note": note}))
}

pub(super) fn resume(
    git: &Git<'_>,
    worktree: &std::path::Path,
    head: &str,
    records: &Records,
    lease: &Lease,
    latest: Option<&Entry>,
) -> Value {
    let task = records.task();
    let mut result = if !lease.active {
        json!({"command": null, "note": format!(
            "Prerequisite: accept the packet, then start or bind an active lease in the task's worktree with `oah start --task {task} --agent \"<you>\" --packet \".oah/tasks/{task}/PACKET.md\"` (replace the agent placeholder with the lease holder and use your accepted packet's path). Run the summary again after binding"
        )})
    } else {
        latest
            .and_then(|entry| command(git, worktree, head, records, entry).ok())
            .unwrap_or_else(|| json!({"command": null, "note": REPAIR}))
    };
    result["guidance"] = json!(
        "This is a suggestion, not checked against the intent, packet or base state. A refusal names the next step."
    );
    result
}
