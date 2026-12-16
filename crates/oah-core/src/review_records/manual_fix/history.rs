use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::git::Git;
use super::{Error, Redactor, string};
use crate::review_records::{Capture, Entry, Kind, round_log};

#[derive(Default)]
pub(super) struct Attempt<'a> {
    pub(super) start: Option<&'a Entry>,
    pub(super) outcome: Option<&'a Entry>,
    pub(super) head: Option<&'a Entry>,
}

impl Attempt<'_> {
    pub(super) fn applied(&self) -> bool {
        self.outcome
            .is_some_and(|item| item.record["outcome"] == "applied")
    }

    pub(super) fn after(&self) -> Option<&str> {
        self.outcome
            .and_then(|item| item.record["after_head"].as_str())
            .or_else(|| {
                self.head
                    .and_then(|item| item.record["after_head"].as_str())
            })
    }

    fn belongs_to(&self, receipt: &Entry) -> bool {
        self.start
            .is_some_and(|item| item.record["source_receipt_digest"] == receipt.digest)
    }
}

pub(super) fn attempts<'a>(
    h: &'a Capture,
    redact: &Redactor<impl Fn(&str) -> String>,
) -> Result<Vec<Attempt<'a>>, Error> {
    let attempts = collect(h, redact)?;
    if attempts.iter().any(|a| a.outcome.is_none()) {
        return Err(Error("OAH_FIX_ATTEMPT_UNFINISHED"));
    }
    if attempts.iter().any(|a| a.applied() && a.after().is_none()) {
        return Err(Error("OAH_FIX_BIND_REQUIRED"));
    }
    if h.record_problem_count != 0 {
        return Err(Error("OAH_FIX_HISTORY_INVALID"));
    }
    Ok(attempts)
}

pub(super) fn collect<'a>(
    h: &'a Capture,
    redact: &Redactor<impl Fn(&str) -> String>,
) -> Result<Vec<Attempt<'a>>, Error> {
    if let Some(code) = h.record_read_blocker {
        return Err(Error(code));
    }
    let mut attempts = Vec::<Attempt>::new();
    let mut positions = HashMap::new();
    for item in h
        .records
        .entries()
        .iter()
        .filter(|item| item.kind != Kind::Receipt)
    {
        if item
            .record
            .get("run_id")
            .is_some_and(|id| !round_log::RUN_ID.is_match(string(id)))
        {
            return Err(Error("OAH_FIX_HISTORY_INVALID"));
        }
        let attempt = positions
            .entry(string(&item.record["attempt_id"]))
            .or_insert_with(|| {
                let index = attempts.len();
                attempts.push(Attempt::default());
                index
            });
        let a = &mut attempts[*attempt];
        match item.kind {
            Kind::AttemptStart => a.start = Some(item),
            Kind::AttemptOutcome => a.outcome = Some(item),
            Kind::AttemptHead => a.head = Some(item),
            Kind::Receipt => unreachable!(),
        }
    }
    if h.index
        .as_ref()
        .is_some_and(|data| std::str::from_utf8(data).is_ok_and(|text| redact.credential(text)))
        || h.records
            .entries()
            .iter()
            .any(|item| redact.sensitive(&item.record) || redact.sensitive(&item.line))
        || h.records.problems[..h.record_problem_count]
            .iter()
            .any(|problem| redact.credential(problem))
    {
        return Err(Error("OAH_FIX_SENSITIVE_INPUT"));
    }
    Ok(attempts)
}

pub(super) fn source<'a>(
    h: &'a Capture,
    redact: &Redactor<impl Fn(&str) -> String>,
    findings: &[&str],
) -> Result<&'a Entry, Error> {
    if h.records.problems.len() != h.record_problem_count {
        return Err(Error("OAH_REVIEW_STATE_INVALID"));
    }
    if h.records
        .round_log()
        .iter()
        .any(|event| redact.sensitive(event))
        || findings.iter().any(|id| redact.credential(id))
    {
        return Err(Error("OAH_FIX_SENSITIVE_INPUT"));
    }
    h.records
        .receipts()
        .next_back()
        .ok_or(Error("OAH_FIX_NOTHING_TO_FIX"))
}

pub(super) fn check_source(
    h: &Capture,
    git: &Git<'_>,
    attempts: &[Attempt<'_>],
    receipt: &Entry,
    head: &str,
) -> Result<(), Error> {
    let reviewed = string(&receipt.record["head"]);
    let mut reason = false;
    for attempt in attempts
        .iter()
        .filter(|attempt| attempt.belongs_to(receipt))
    {
        let before =
            string(&attempt.start.expect("source match has a start").record["before_head"]);
        if !git.ancestor(reviewed, before) || !git.ancestor(before, head) {
            reason = true;
        }
        if let Some(after) = attempt.after()
            && !git.ancestor(after, head)
        {
            reason = true;
        }
    }
    let mut pending_stop = false;
    for line in h.records.round_log() {
        match string(&line["event"]) {
            "start"
                if line["decision"]
                    .as_str()
                    .is_some_and(|text| !text.is_empty()) =>
            {
                pending_stop = false;
                if line
                    .get("decision_for")
                    .is_none_or(|target| target == &receipt.digest)
                {
                    reason = false;
                }
            }
            "finish" if line["code"] == "OAH_REVIEW_NEEDS_DECISION" => pending_stop = true,
            _ => {}
        }
    }
    if reason || pending_stop || receipt.record["outcome"] != "changes-requested" {
        return Err(Error("OAH_FIX_NOT_REQUESTED"));
    }
    Ok(())
}

pub(super) fn raw_section(text: &str) -> Option<String> {
    use std::sync::LazyLock;
    static BREAK: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"\r\n|[\r\n\x0B\x0C\x1C-\x1E\x{85}\x{2028}\x{2029}]").unwrap()
    });
    let mut begin = None;
    let mut end = None;
    let mut start = 0;
    for stop in BREAK
        .find_iter(text)
        .map(|line_end| line_end.end())
        .chain(std::iter::once(text.len()))
    {
        let line = text[start..stop].trim_end_matches(['\r', '\n']);
        if line == crate::intent::BEGIN && begin.replace(start).is_some() {
            return None;
        }
        if line == crate::intent::END && end.replace(stop).is_some() {
            return None;
        }
        start = stop;
    }
    let section = text.get(begin?..end?)?;
    let mut section = section.to_owned();
    if !section.ends_with(['\r', '\n']) {
        section.push('\n');
    }
    Some(section)
}

pub(super) fn select<'a>(
    receipt: &'a Entry,
    attempts: &[Attempt<'_>],
    findings: &[&str],
) -> Result<Vec<&'a Value>, Error> {
    let blocking: Vec<_> = receipt.record["findings"]
        .as_array()
        .expect("validated findings")
        .iter()
        .filter(|item| matches!(string(&item["severity"]), "P0" | "P1"))
        .collect();
    if findings
        .iter()
        .any(|id| !blocking.iter().any(|item| item["finding_id"] == *id))
    {
        return Err(Error("OAH_FIX_FINDING_UNKNOWN"));
    }
    let already_applied: HashSet<_> = attempts
        .iter()
        .filter(|a| a.applied() && a.belongs_to(receipt))
        .filter_map(|a| a.start)
        .flat_map(|start| {
            start.record["finding_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .map(string)
        })
        .collect();
    let selected: Vec<_> = blocking
        .into_iter()
        .filter(|item| {
            let id = string(&item["finding_id"]);
            if findings.is_empty() {
                !already_applied.contains(id)
            } else {
                findings.contains(&id)
            }
        })
        .collect();
    if selected.is_empty() {
        return Err(Error("OAH_FIX_NOTHING_TO_FIX"));
    }
    Ok(selected)
}

pub(super) fn before<'a>(
    git: &Git<'_>,
    receipt: &'a Entry,
    attempts: &'a [Attempt<'_>],
    head: &str,
) -> &'a str {
    let mut before = string(&receipt.record["head"]);
    for attempt in attempts
        .iter()
        .filter(|a| a.applied() && a.belongs_to(receipt))
    {
        if let Some(after) = attempt.after()
            && after != before
            && git.ancestor(before, after)
            && git.ancestor(after, head)
        {
            before = after;
        }
    }
    before
}

pub(super) fn next_id(h: &Capture) -> Result<String, Error> {
    let latest = h
        .records
        .entries()
        .iter()
        .filter(|entry| entry.kind != Kind::Receipt)
        .map(|entry| {
            string(&entry.record["attempt_id"])[1..]
                .parse::<u32>()
                .expect("validated id")
        })
        .max()
        .unwrap_or(0);
    let next = format!("A{}", latest + 1);
    if super::super::shape::name(&format!("{next}-start.json")).is_none() {
        return Err(Error("OAH_FIX_HISTORY_INVALID"));
    }
    Ok(next)
}
