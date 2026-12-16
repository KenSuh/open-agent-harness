use super::{Entry, Kind, digest};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub(super) const UNFINISHED: &str =
    "attempt is unfinished or its head binding was recorded before its outcome";
pub(super) const UNBOUND: &str = "applied changes have no bound commit";

#[derive(Serialize)]
struct Item<'a> {
    digest: &'a str,
    kind: Kind,
    name: &'a str,
}

pub(super) fn validate(entries: &[Entry], problems: &mut Vec<String>) -> HashMap<String, String> {
    let mut receipts = HashMap::new();
    let mut attempts: HashMap<_, Vec<_>> = HashMap::new();
    for (index, entry) in entries.iter().enumerate() {
        if entry.kind == Kind::Receipt {
            receipts.insert(entry.name.as_str(), (index, entry));
        } else {
            attempts
                .entry(string(entry, "attempt_id"))
                .or_default()
                .push((index, entry));
        }
    }
    let mut attempts: Vec<_> = attempts.into_iter().collect();
    attempts.sort_unstable_by_key(|(_, records)| records[0].0);
    let mut attempt_bases = HashMap::new();
    for (id, records) in attempts {
        match attempt(&records, &receipts) {
            Ok(base) => {
                attempt_bases.insert(id, base);
            }
            Err(problem) => problems.push(format!("{id}: {problem}")),
        }
    }

    let mut histories: HashMap<&str, Vec<Item<'_>>> = HashMap::new();
    for entry in entries {
        let base = if entry.kind == Kind::Receipt {
            string(entry, "base")
        } else if let Some(base) = attempt_bases.get(string(entry, "attempt_id")) {
            base
        } else {
            continue;
        };
        let history = histories.entry(base).or_default();
        if entry.kind == Kind::Receipt
            && let Some(problem) = saved_history(entry, history)
        {
            problems.push(format!("{}: {problem}", entry.name));
        }
        history.push(Item {
            digest: &entry.digest,
            kind: entry.kind,
            name: &entry.name,
        });
    }
    histories
        .into_iter()
        .map(|(base, items)| (base.into(), history_digest(&items)))
        .collect()
}

fn history_digest(items: &[Item<'_>]) -> String {
    digest(&serde_json::to_vec(items).expect("history contains only strings and kinds"))
}

fn saved_history(entry: &Entry, prefix: &[Item<'_>]) -> Option<&'static str> {
    let history = entry.record.get("history");
    let expected = entry.record.get("history_digest");
    if history.is_none() && expected.is_none() {
        return None;
    }
    let (Some(history), Some(expected)) = (
        history.and_then(Value::as_array),
        expected.and_then(Value::as_str),
    ) else {
        return Some("saved history and its digest must both be present and well formed");
    };
    if history.len() != prefix.len()
        || history.iter().zip(prefix).any(|(saved, actual)| {
            saved.as_object().is_none_or(|object| object.len() != 3)
                || saved["kind"] != actual.kind.wire()
                || saved["name"] != actual.name
                || saved["digest"] != actual.digest
        })
    {
        return Some("saved history does not match the ordered same-base index prefix");
    }
    if expected != history_digest(prefix) {
        return Some("saved history digest does not match");
    }
    None
}

fn string<'a>(entry: &'a Entry, key: &str) -> &'a str {
    entry.record[key]
        .as_str()
        .expect("record field validated by reader")
}

fn attempt<'a>(
    records: &[(usize, &'a Entry)],
    receipts: &HashMap<&str, (usize, &'a Entry)>,
) -> Result<&'a str, &'static str> {
    let (index, start) = records[0];
    if start.kind != Kind::AttemptStart {
        return Err("outcome or head binding was recorded without an earlier start");
    }
    let source = receipts.get(string(start, "source_receipt"));
    let Some(&(_, source)) = source.filter(|(position, receipt)| {
        *position < index && receipt.digest == string(start, "source_receipt_digest")
    }) else {
        return Err("source receipt name and digest do not match an earlier indexed receipt");
    };
    let known: HashMap<_, _> = source.record["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|finding| {
            (
                finding["finding_id"].as_str().unwrap(),
                finding["class_id"].as_str().unwrap(),
            )
        })
        .collect();
    let classes: Option<HashSet<_>> = ids(start, "finding_ids")
        .map(|id| known.get(id).copied())
        .collect();
    let Some(classes) = classes else {
        return Err("finding_ids are not all in the source receipt");
    };
    if classes != ids(start, "class_ids").collect() {
        return Err("class_ids are not exactly the classes of the source findings");
    }

    let Some(&(_, end)) = records
        .get(1)
        .filter(|(_, entry)| entry.kind == Kind::AttemptOutcome)
    else {
        return Err(UNFINISHED);
    };
    let mut after = end.record["after_head"].as_str();
    let applied = end.record["outcome"] == "applied";
    if let Some((_, head)) = records.get(2) {
        if !applied || after.is_some() {
            return Err("a head binding may only follow an applied outcome without after_head");
        }
        after = Some(string(head, "after_head"));
    }
    if applied {
        match after {
            None => return Err(UNBOUND),
            Some(after) if after == string(start, "before_head") => {
                return Err("applied changes did not end at a new commit");
            }
            _ => {}
        }
    }
    Ok(string(source, "base"))
}

fn ids<'a>(entry: &'a Entry, key: &str) -> impl Iterator<Item = &'a str> {
    entry.record[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item.as_str().unwrap())
}
