use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

use chrono::{SecondsFormat, Utc};
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};

use super::{Error, Redactor, capture, digest, string};
use crate::fsx::{
    FsxErrorKind, check_preservable_access, open_regular_file, publish_new,
    write_atomic_preserving_access,
};
use crate::review::json::spaced;
use crate::review_records::{Capture, Entry, INDEX, Kind, shape};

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
    let task_digest = digest(task.as_bytes());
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
        .map(|(suffix, kind, mut fields)| {
            if redact.sensitive(&fields)
                || redact.credential(suffix)
                || (suffix == "outcome" && redact.credential("applied"))
            {
                return Err(Error("OAH_FIX_SENSITIVE_INPUT"));
            }
            if suffix != "start" {
                fields["evidence"] = json!(digest(string(&fields["evidence"]).as_bytes()));
            }
            fields["schema"] = json!(1);
            fields["kind"] = json!(kind);
            fields["task"] = json!(task_digest);
            fields["attempt_id"] = json!(id);
            shape::check_record(&fields, kind, id, task)
                .map_err(|_| Error("OAH_FIX_HISTORY_INVALID"))?;
            let mut bytes = serde_json::to_vec_pretty(&fields).expect("record JSON");
            bytes.push(b'\n');
            let name = format!("{id}-{suffix}.json");
            let digest = digest(&bytes);
            let mut line =
                json!({"kind": kind, "name": name, "digest": digest, "recorded_at": timestamp()});
            if kind == Kind::AttemptOutcome {
                line["outcome"] = json!("applied");
            }
            Ok(Prepared {
                name,
                bytes,
                line,
                published: Published { kind, digest },
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(Plan { entries })
}

pub(super) fn unchanged(state: &Path, task: &str, expected: &Capture) -> Result<bool, Error> {
    let actual = capture(state, task).map_err(super::read_error)?;
    Ok(actual.index == expected.index
        && actual.rounds == expected.rounds
        && actual.record_read_blocker == expected.record_read_blocker
        && actual.records == expected.records)
}

pub(super) fn publish(
    folder: &Path,
    plan: Plan,
    previous: &[u8],
    recheck: impl FnOnce() -> Result<(), Error>,
) -> Result<Vec<Published>, Error> {
    let exists = |error: crate::fsx::FsxError| {
        if error.kind() == FsxErrorKind::Exists {
            Error("OAH_REVIEW_RECORD_EXISTS")
        } else {
            Error("OAH_STATE_IO")
        }
    };
    let index = folder.join(INDEX);
    let original = open_regular_file(&index).map_err(|_| Error("OAH_STATE_IO"))?;
    check_preservable_access(&original).map_err(|_| Error("OAH_STATE_IO"))?;
    let mut next = previous.to_vec();
    for item in &plan.entries {
        publish_new(&folder.join(&item.name), &item.bytes).map_err(exists)?;
        next.extend_from_slice(spaced(&item.line).as_bytes());
        next.push(b'\n');
    }
    recheck()?;
    write_atomic_preserving_access(&index, &next, (previous, original))
        .map_err(|_| Error("OAH_STATE_IO"))?;
    Ok(plan
        .entries
        .into_iter()
        .map(|item| item.published)
        .collect())
}
