use std::io;
use std::path::Path;
use std::time::SystemTime;

use serde_json::json;
use serde_json::value::RawValue;

use crate::fsx::LockOptions;
use crate::gates::guard::GuardReport;
use crate::paths::{Env, Project};
use crate::scope;

use super::renew::{Event, StoredLease, raw_value};
use super::{
    DesignField, FinishDesignReport, FinishIntentReport, LeaseDocumentV1, LeaseStatusEntry,
    LeaseWriteError, check_finish_intent, mutation, release::without_lease, transaction,
};

#[derive(Debug)]
pub struct CheckedLeaseFinish<'lease, 'raw> {
    lease: &'lease LeaseStatusEntry<'lease, 'raw>,
    intent: Option<FinishIntentReport>,
}

impl<'lease, 'raw> CheckedLeaseFinish<'lease, 'raw> {
    /// Check the return before evaluating the gates or scanning for scope exceptions.
    pub fn check(
        lease: &'lease LeaseStatusEntry<'lease, 'raw>,
        return_file: Option<&str>,
        stdin: impl FnOnce() -> io::Result<Vec<u8>>,
    ) -> Result<Self, LeaseWriteError> {
        Ok(Self {
            lease,
            intent: check_finish_intent(lease, return_file, stdin)?,
        })
    }

    pub fn intent_report(&self) -> Option<&FinishIntentReport> {
        self.intent.as_ref()
    }
}

#[derive(Debug)]
pub enum FinishWikiReport<'a> {
    Verified { exempt: &'a [(String, String)] },
    Override { problems: &'a [String] },
}

#[derive(Debug)]
pub struct LeaseFinish<'a, 'raw> {
    pub checked: &'a CheckedLeaseFinish<'a, 'raw>,
    pub agent: &'a str,
    pub summary: &'a str,
    /// Paths after the caller's preflight checks and artifact accounting.
    pub changed: &'a [String],
    pub allow_out_of_scope: bool,
    pub gate_report: Option<&'a GuardReport>,
    pub wiki_report: Option<FinishWikiReport<'a>>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct FinishedLease {
    pub task: String,
    pub agent: String,
    pub lease_id: String,
    pub out_of_scope: Vec<String>,
}

/// Revalidate the inspected lease, then close it and append `lease_finished` under one lock.
/// The callback must rejudge Design and any Design exemptions against the locked lease. It must
/// return a report for a current bound Design and `None` only for an origin-free lease. The
/// callback runs with the state lock held and must not acquire it again.
pub fn finish_lease<E: From<LeaseWriteError>>(
    env: &Env,
    request: LeaseFinish<'_, '_>,
    recheck_design: impl FnOnce(
        &LeaseDocumentV1<'_>,
        &LeaseStatusEntry<'_, '_>,
    ) -> Result<Option<FinishDesignReport>, E>,
) -> Result<FinishedLease, E> {
    let project = mutation::locate_writer_project(env)?;
    finish_in_project(env, &project, request, |document, live| {
        Ok((recheck_design(document, live)?, None))
    })
}

fn finish_in_project<E: From<LeaseWriteError>>(
    env: &Env,
    project: &Project,
    request: LeaseFinish<'_, '_>,
    recheck_design: impl FnOnce(
        &LeaseDocumentV1<'_>,
        &LeaseStatusEntry<'_, '_>,
    ) -> Result<
        (
            Option<FinishDesignReport>,
            Option<command::FinishTransportReport>,
        ),
        E,
    >,
) -> Result<FinishedLease, E> {
    let inspected = request.checked.lease;
    let task = std::str::from_utf8(&inspected.record.task).map_err(|_| unsupported())?;
    mutation::validate_names(task, request.agent)?;
    let mut finished = None;
    transaction::transact_with(
        project,
        env,
        LockOptions::default(),
        true,
        None,
        |document| {
            let (publication, result) = prepare(&document, task, request, recheck_design)?;
            finished = Some(result);
            Ok::<_, TransactionError<E>>(Some(publication))
        },
        |_| Ok(()),
    )
    .map_err(|error| error.0)?;
    Ok(finished.expect("finish was published"))
}

struct TransactionError<E>(E);

impl<E: From<LeaseWriteError>> From<transaction::Error> for TransactionError<E> {
    fn from(error: transaction::Error) -> Self {
        LeaseWriteError::from(error).into()
    }
}

impl<E: From<LeaseWriteError>> From<LeaseWriteError> for TransactionError<E> {
    fn from(error: LeaseWriteError) -> Self {
        Self(error.into())
    }
}

fn prepare<E: From<LeaseWriteError>>(
    document: &LeaseDocumentV1<'_>,
    task: &str,
    request: LeaseFinish<'_, '_>,
    recheck_design: impl FnOnce(
        &LeaseDocumentV1<'_>,
        &LeaseStatusEntry<'_, '_>,
    ) -> Result<
        (
            Option<FinishDesignReport>,
            Option<command::FinishTransportReport>,
        ),
        E,
    >,
) -> Result<(transaction::Publication<Event>, FinishedLease), TransactionError<E>> {
    let checked = request.checked.lease;
    let (index, live) = checked_record(document, task, checked)?;
    let lease = StoredLease {
        record: live.record,
        raw: live.raw,
    };
    if lease.text("agent") != request.agent.as_bytes() {
        return Err(LeaseWriteError::new("OAH_LEASE_NOT_YOURS", lease.describe()?).into());
    }
    check_intent(&live, request.checked.intent_report())?;
    let (design, transport_report) = recheck_design(document, &live).map_err(TransactionError)?;
    match (&live.record.design, &design) {
        (DesignField::Absent, None) => {}
        (DesignField::Valid { .. }, Some(report)) if report.version == 1 && report.state == "current" => {}
        (DesignField::Invalid(_), _) => return Err(LeaseWriteError::new(
            "OAH_DESIGN_RECORD_INVALID", format!("the Design binding of task {task} is invalid"),
        ).into()),
        _ => return Err(LeaseWriteError::new(
            "OAH_DESIGN_CHANGED", format!("the Design recheck did not confirm the binding of task {task}; the lease stays open"),
        ).into()),
    }

    let scope = lease.strings("scope")?;
    let scope_entries: Vec<_> = scope.iter().map(String::as_str).collect();
    let beyond = scope::outside(&scope_entries, request.changed.iter().map(String::as_str));
    if !beyond.is_empty() && !request.allow_out_of_scope {
        let mut shown = beyond[..beyond.len().min(20)].join(", ");
        if beyond.len() > 20 {
            shown.push_str(&format!(" and {} more", beyond.len() - 20));
        }
        return Err(LeaseWriteError::new(
            "OAH_SCOPE_EXCEEDED",
            format!(
                "changes outside scope {}: {shown}. Widen the scope with oah renew --scope, or pass --allow-out-of-scope (recorded)",
                scope.join(", "),
            ),
        ).into());
    }

    mutation::check_design_preservation(document)?;
    let raw = live.raw.as_bytes();
    let state = without_lease(document, raw, index);
    mutation::check_state_size(state.len())?;
    let finished = FinishedLease {
        task: task.to_owned(),
        agent: request.agent.to_owned(),
        lease_id: String::from_utf8(lease.text("id").into_owned()).map_err(|_| unsupported())?,
        out_of_scope: beyond.into_iter().map(str::to_owned).collect(),
    };
    let event = finished_event(&lease, request, &finished, design, transport_report)?;
    Ok((transaction::Publication { state, event }, finished))
}

fn checked_record<'doc, 'raw>(
    document: &'doc LeaseDocumentV1<'raw>,
    task: &str,
    checked: &LeaseStatusEntry<'_, '_>,
) -> Result<(usize, LeaseStatusEntry<'doc, 'raw>), LeaseWriteError> {
    let stale = || {
        LeaseWriteError::new(
            "OAH_LEASE_CHANGED",
            format!(
                "the lease for {task} changed during the command's checks; inspect it with oah status and run the command again"
            ),
        )
    };
    let (index, record) = document
        .records
        .iter()
        .enumerate()
        .find(|(_, record)| record.task == task.as_bytes())
        .ok_or_else(stale)?;
    let raw = std::str::from_utf8(document.raw.expect("a stored lease has document bytes"))
        .expect("validated lease document");
    let lease = StoredLease { record, raw };
    if lease.text("id") != checked.text_field("id")
        || lease.value("generation").unwrap_or("0")
            != checked.core_field("generation").unwrap_or("0")
        || raw[record.span.clone()] != checked.raw[checked.record.span.clone()]
    {
        return Err(stale());
    }
    let now = mutation::timestamp(SystemTime::now())?;
    Ok((
        index,
        LeaseStatusEntry {
            record,
            stale: lease.expired_at(&now)?,
            raw,
        },
    ))
}

fn check_intent(
    live: &LeaseStatusEntry<'_, '_>,
    report: Option<&FinishIntentReport>,
) -> Result<(), LeaseWriteError> {
    let Some(binding) = live.intent_binding().map_err(|()| unsupported())? else {
        return Ok(());
    };
    if report.is_none() {
        return Err(LeaseWriteError::new(
            "OAH_LEASE_CHANGED",
            "the lease's intent was not checked with this return; run oah finish --return FILE again against the current lease",
        ));
    }
    let worktree = live.worktree();
    let worktree = std::str::from_utf8(&worktree).map_err(|_| unsupported())?;
    let (state, reason) = binding
        .judgment(Path::new(worktree))
        .ok_or_else(unsupported)?;
    if state != "current" {
        return Err(LeaseWriteError::new(
            "OAH_INTENT_NOT_CURRENT",
            format!(
                "the checked intent is {state}: {reason}. Restore the bound source or accept and bind its new revision with oah start --packet, then update the return and retry oah finish"
            ),
        ));
    }
    Ok(())
}

fn finished_event(
    lease: &StoredLease<'_, '_>,
    request: LeaseFinish<'_, '_>,
    finished: &FinishedLease,
    design: Option<FinishDesignReport>,
    transport: Option<command::FinishTransportReport>,
) -> Result<Event, LeaseWriteError> {
    let mut event = Event::from([
        ("ts", raw_value(&mutation::timestamp(SystemTime::now())?)),
        ("event", raw_value("lease_finished")),
        ("task", raw_value(&finished.task)),
        ("agent", raw_value(&finished.agent)),
        ("lease_id", raw_value(&finished.lease_id)),
        ("summary", raw_value(request.summary)),
        ("out_of_scope", raw_value(&finished.out_of_scope)),
        (
            "allowed_out_of_scope",
            raw_value(&!finished.out_of_scope.is_empty()),
        ),
        ("transaction_id", raw_value(&mutation::transaction_id()?)),
    ]);
    if let Some(report) = request.gate_report {
        event.insert("gates", raw_value(&report.event()));
    }
    if let Some(report) = request.wiki_report {
        let wiki = match report {
            FinishWikiReport::Verified { exempt } => {
                json!({"task": finished.task, "exempt": exempt})
            }
            FinishWikiReport::Override { problems } => {
                json!({"task": finished.task, "override": true, "problems": problems})
            }
        };
        event.insert("wiki_maintenance", raw_value(&wiki));
    }
    if let Some(report) = request.checked.intent_report() {
        event.insert("intent", raw_value(report));
    }
    if let Some(report) = design {
        lease.record_design(&mut event)?;
        for (key, member, default) in [
            ("bound_intent", "intent", "null"),
            ("scope", "scope", "[]"),
            ("declared_gates", "gates", "[]"),
            ("worktree", "worktree", "null"),
            ("generation", "generation", "0"),
        ] {
            let value = lease
                .value(member)
                .filter(|value| *value != "null")
                .unwrap_or(default);
            event.insert(
                key,
                RawValue::from_string(value.to_owned()).expect("validated lease JSON"),
            );
        }
        event.insert("design_report", raw_value(&report));
        if let Some(transport) = transport {
            event.insert("transport_report", raw_value(&transport));
        }
    }
    Ok(event)
}

fn unsupported() -> LeaseWriteError {
    LeaseWriteError::new(
        "OAH_STATE_UNSUPPORTED",
        "the inspected lease is outside the native finish profile",
    )
}
mod command;
pub use command::{FinishCommand, FinishCommandError, FinishCommandResult, run_finish};
