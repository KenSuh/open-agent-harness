use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::sync::LazyLock;

use chrono::{SecondsFormat, Utc};
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};

mod interruption;
#[cfg(target_os = "macos")]
pub(super) use interruption::Hold;
#[cfg(test)]
mod tests;

use super::{Error, Redactor, digest, string};
use crate::fsx::{CheckedStage, ObservedFile};
use crate::review::json::spaced;
use crate::review_records::{Capture, Entry, INDEX, Kind, capture_ignoring_unindexed, shape};

pub(super) struct Plan {
    entries: Vec<Prepared>,
}

struct Prepared {
    name: String,
    bytes: Vec<u8>,
    line: Value,
    published: Published,
}

#[derive(Serialize)]
pub(super) struct Published {
    kind: Kind,
    digest: String,
}

pub(super) fn timestamp() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true)
}

pub(super) struct Correction<'a> {
    pub task: &'a str,
    pub id: &'a str,
    pub receipt: &'a Entry,
    pub selected: &'a [&'a Value],
    pub engine: &'a str,
    pub before: &'a str,
    pub head: &'a str,
    pub commits: &'a [(String, &'static str)],
}

pub(super) fn plan(
    correction: Correction<'_>,
    redact: &Redactor<impl Fn(&str) -> String>,
) -> Result<Plan, Error> {
    let Correction {
        task,
        id,
        receipt,
        selected,
        engine,
        before,
        head,
        commits,
    } = correction;
    static ID: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\AR[1-9][0-9]*-[FC][1-9][0-9]*\z").unwrap());
    let mut class_set = HashSet::new();
    let (finding_ids, class_ids): (Vec<_>, Vec<_>) = (
        selected
            .iter()
            .map(|item| string(&item["finding_id"]))
            .collect(),
        selected
            .iter()
            .map(|item| string(&item["class_id"]))
            .filter(|id| class_set.insert(*id))
            .collect(),
    );
    if !finding_ids
        .iter()
        .chain(&class_ids)
        .all(|id| ID.is_match(id))
    {
        return Err(Error("OAH_FIX_HISTORY_INVALID"));
    }
    let evidence = format!(
        "{engine} corrected {} finding(s) by hand in {} commit(s) after {} (oah fix --manual)",
        finding_ids.len(),
        commits.len(),
        &before[..12]
    );
    let authors = commits
        .iter()
        .rev()
        .map(|(sha, engine)| format!("{} ({engine})", &sha[..12]))
        .collect::<Vec<_>>()
        .join(", ");
    let evidence = (redact.0)(&evidence);
    let bound = (redact.0)(&format!("bound to {head} by oah fix --manual: {authors}"));
    let now = timestamp();
    let fields = [
        (
            "start",
            Kind::AttemptStart,
            json!({
                "source_receipt": receipt.name, "source_receipt_digest": receipt.digest,
                "finding_ids": finding_ids, "class_ids": class_ids, "before_head": before,
                "engine": engine, "manual": true, "started_at": now,
            }),
        ),
        (
            "outcome",
            Kind::AttemptOutcome,
            json!({
                "outcome": "applied", "after_head": null, "evidence": evidence, "finished_at": now,
            }),
        ),
        (
            "head",
            Kind::AttemptHead,
            json!({
                "after_head": head, "evidence": bound, "bound_at": now, "engine": engine,
            }),
        ),
    ];
    let entries = fields
        .into_iter()
        .map(|(suffix, kind, fields)| prepare(task, id, (suffix, kind, fields), redact))
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(Plan { entries })
}

#[cfg(target_os = "macos")]
pub(super) fn recovery(
    task: &str,
    id: &str,
    kind: Kind,
    fields: Value,
    redact: &Redactor<impl Fn(&str) -> String>,
) -> Result<Plan, Error> {
    let suffix = match kind {
        Kind::AttemptHead => "head",
        Kind::AttemptOutcome => "outcome",
        _ => return Err(Error("OAH_FIX_HISTORY_INVALID")),
    };
    let entry = prepare(task, id, (suffix, kind, fields), redact)?;
    Ok(Plan {
        entries: vec![entry],
    })
}

fn prepare(
    task: &str,
    id: &str,
    (suffix, kind, mut fields): (&str, Kind, Value),
    redact: &Redactor<impl Fn(&str) -> String>,
) -> Result<Prepared, Error> {
    if redact.sensitive(&fields) || redact.credential(suffix) {
        return Err(Error("OAH_FIX_SENSITIVE_INPUT"));
    }
    if kind != Kind::AttemptStart {
        fields["evidence"] = json!(digest(string(&fields["evidence"]).as_bytes()));
    }
    fields["schema"] = json!(1);
    fields["kind"] = json!(kind);
    fields["task"] = json!(digest(task.as_bytes()));
    fields["attempt_id"] = json!(id);
    shape::check_record(&fields, kind, id, task).map_err(|_| Error("OAH_FIX_HISTORY_INVALID"))?;
    let mut bytes = serde_json::to_vec_pretty(&fields).map_err(|_| Error("OAH_STATE_IO"))?;
    bytes.push(b'\n');
    let name = format!("{id}-{suffix}.json");
    let digest = digest(&bytes);
    let mut line =
        json!({"kind": kind, "name": name, "digest": digest, "recorded_at": timestamp()});
    if kind == Kind::AttemptOutcome {
        line["outcome"] = fields["outcome"].clone();
    }
    Ok(Prepared {
        name,
        bytes,
        line,
        published: Published { kind, digest },
    })
}

impl Plan {
    pub(super) fn next_index(&self, previous: &[u8]) -> Vec<u8> {
        let mut next = previous.to_vec();
        for item in &self.entries {
            next.extend_from_slice(spaced(&item.line).as_bytes());
            next.push(b'\n');
        }
        next
    }
}

pub(super) fn unchanged(
    state: &Path,
    task: &str,
    expected: &Capture,
    owned: &[&str],
) -> Result<bool, Error> {
    let actual = capture_ignoring_unindexed(state, task, owned).map_err(super::read_error)?;
    Ok(actual.index == expected.index
        && actual.rounds == expected.rounds
        && actual.record_read_blocker == expected.record_read_blocker
        && actual.records == expected.records)
}

pub(super) fn publish(
    folder: &Path,
    plan: Plan,
    previous: &[u8],
    recheck: impl FnMut(&[&str]) -> Result<(), Error>,
) -> Result<Vec<Published>, Error> {
    let held = interruption::Hold::install().map_err(|_| Error("OAH_STATE_IO"))?;
    publish_held(&held, folder, plan, previous, recheck)
}

pub(super) fn publish_held(
    _held: &interruption::Hold,
    folder: &Path,
    plan: Plan,
    previous: &[u8],
    mut recheck: impl FnMut(&[&str]) -> Result<(), Error>,
) -> Result<Vec<Published>, Error> {
    let io_error = |_| Error("OAH_STATE_IO");
    let index = folder.join(INDEX);
    let original = ObservedFile::open(&index, previous).map_err(io_error)?;
    let next_bytes = plan.next_index(previous);
    let next = CheckedStage::new(&index, &next_bytes, Some(&original))
        .map_err(|_| Error("OAH_STATE_IO"))?;
    let names: Vec<_> = plan.entries.iter().map(|item| item.name.as_str()).collect();
    let receipts = plan
        .entries
        .iter()
        .map(|item| {
            let path = folder.join(&item.name);
            let stage = CheckedStage::new(&path, &item.bytes, None)?;
            Ok((path, stage))
        })
        .collect::<Result<Vec<_>, crate::fsx::FsxError>>()
        .map_err(|_| Error("OAH_STATE_IO"))?;

    let mut installed = 0;
    let result = (|| {
        for (path, stage) in &receipts {
            stage.install_new(path).map_err(|error| {
                if error.kind() == io::ErrorKind::AlreadyExists {
                    Error("OAH_REVIEW_RECORD_EXISTS")
                } else {
                    Error("OAH_STATE_IO")
                }
            })?;
            installed += 1;
        }
        next.sync_parent().map_err(io_error)?;
        let mut refusal = None;
        let replaced = next.replace(&index, || {
            recheck(&names).map_err(|error| {
                refusal = Some(error);
                io::Error::other("correction inputs changed")
            })?;
            for (path, stage) in &receipts {
                stage.verify(path)?;
            }
            original.check(&index)
        });
        replaced.map_err(|_| refusal.unwrap_or(Error("OAH_STATE_IO")))
    })();

    if let Err(error) = result {
        // The index is the commit point. If its old identity and bytes cannot be proved,
        // the new names may already be referenced and must survive for inspection.
        original.check(&index).map_err(io_error)?;
        let mut clean = true;
        for (path, stage) in receipts[..installed].iter().rev() {
            clean &= stage.remove(path).is_ok();
        }
        next.sync_parent().map_err(io_error)?;
        return Err(if clean { error } else { Error("OAH_STATE_IO") });
    }
    next.sync_parent().map_err(io_error)?;
    next.verify(&index).map_err(io_error)?;
    drop(receipts);
    drop(next);
    Ok(plan
        .entries
        .into_iter()
        .map(|item| item.published)
        .collect())
}
