use std::path::Path;
use std::time::SystemTime;

use serde::Serialize;
use serde_json::value::RawValue;

use crate::Coded;
use crate::fsx::LockOptions;
use crate::intent::python_space;
use crate::paths::Env;

use super::{DesignField, LeaseDocumentV1, LeaseRecordV1, json, mutation, transaction};
use mutation::LeaseWriteError;

pub fn release_lease(
    env: &Env,
    task: &str,
    agent: &str,
    reason: &str,
    force: bool,
) -> Result<String, LeaseWriteError> {
    release(env, task, agent, reason, force, None)
}

/// Releases `task` only if the stored lease record's `id` matches `id`, preventing
/// TOCTOU accidental release of a newer lease that reused the same task name.
pub fn release_lease_by_id(
    env: &Env,
    task: &str,
    agent: &str,
    reason: &str,
    force: bool,
    id: &str,
) -> Result<String, LeaseWriteError> {
    release(env, task, agent, reason, force, Some(id))
}

#[cfg(any(target_os = "macos", windows))]
pub(crate) fn release_owned_lease(
    env: &Env,
    task: &str,
    agent: &str,
    reason: &str,
    id: &str,
) -> Result<String, LeaseWriteError> {
    release(env, task, agent, reason, false, Some(id))
}

fn release(
    env: &Env,
    task: &str,
    agent: &str,
    reason: &str,
    force: bool,
    id: Option<&str>,
) -> Result<String, LeaseWriteError> {
    let project = mutation::locate_writer_project(env)?;
    mutation::validate_names(task, agent)?;
    let reason = reason.trim_matches(python_space);
    if reason.is_empty() {
        return Err(LeaseWriteError::new(
            "OAH_REASON_REQUIRED",
            "say why the lease is released (--reason)",
        ));
    }

    let lock_options = LockOptions::default();
    let state_root = transaction::lease_root(&project)?;
    let mut holder = None;
    transaction::transact_with(
        &project,
        env,
        lock_options,
        true,
        None,
        |document| {
            let publication = prepare(&document, task, agent, reason, force)?;
            if id.is_some_and(|id| publication.event.lease_id != id) {
                return if force {
                    Err(LeaseWriteError::new(
                        "OAH_LEASE_NOT_FOUND",
                        format!("lease {task} changed; refusing to release a different lease id"),
                    ))
                } else {
                    Err(LeaseWriteError::new(
                        "OAH_SKILLS_LEASE_REQUIRED",
                        "the skill publication lease expired or changed; rerun the skills command",
                    ))
                };
            }
            holder = Some(publication.event.holder.clone());
            Ok::<_, LeaseWriteError>(Some(publication))
        },
        |_| Ok(()),
    )
    .map_err(|error| {
        if error.code() != "OAH_STATE_LOCK_TIMEOUT" {
            return error;
        }
        let lock = env
            .non_empty("OAH_STATE_DIR")
            .map_or(state_root, Path::new)
            .join(".lock");
        LeaseWriteError::new(
            error.code(),
            format!(
                "another oah command holds {}; waited {}s",
                lock.display(),
                lock_options.wait.as_secs()
            ),
        )
    })?;
    Ok(holder.expect("release was published"))
}

#[derive(Serialize)]
struct ReleasedEvent<'a> {
    ts: String,
    event: &'static str,
    task: &'a str,
    agent: &'a str,
    lease_id: String,
    reason: &'a str,
    forced: bool,
    holder: String,
    transaction_id: String,
    #[serde(flatten)]
    design: Option<DesignSnapshot>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum DesignSnapshot {
    Bound {
        design_schema: u8,
        design: Box<RawValue>,
    },
    PreservedProblem {
        design_schema: u8,
        design_problem: String,
        design_problem_document: String,
    },
}

fn prepare<'a>(
    document: &LeaseDocumentV1<'_>,
    task: &'a str,
    agent: &'a str,
    reason: &'a str,
    force: bool,
) -> Result<transaction::Publication<ReleasedEvent<'a>>, LeaseWriteError> {
    let (index, record) = document
        .records
        .iter()
        .enumerate()
        .find(|(_, record)| record.task == task.as_bytes())
        .ok_or_else(|| {
            LeaseWriteError::new("OAH_LEASE_NOT_FOUND", format!("no lease for task {task}"))
        })?;
    let raw = document.raw.expect("a stored lease has document bytes");
    let holder: String = read_field(raw, record, "agent")?;
    let forced = holder != agent;
    if forced && !force {
        let scope: Vec<String> = read_field(raw, record, "scope")?;
        let expires_at: String = read_field(raw, record, "expires_at")?;
        let worktree: String = read_field(raw, record, "worktree")?;
        return Err(LeaseWriteError::new(
            "OAH_LEASE_NOT_YOURS",
            format!(
                "task {task} held by {holder} (scope {}; expires {expires_at}; worktree {worktree}); pass --force to release it anyway",
                scope.join(", ")
            ),
        ));
    }

    mutation::check_design_preservation(document)?;
    let state = without_lease(document, raw, index);
    mutation::check_state_size(state.len())?;
    let event = ReleasedEvent {
        ts: mutation::timestamp(SystemTime::now())?,
        event: "lease_released",
        task,
        agent,
        lease_id: read_field(raw, record, "id")?,
        reason,
        forced,
        holder,
        transaction_id: mutation::transaction_id()?,
        design: design_snapshot(raw, &record.design)?,
    };
    Ok(transaction::Publication { state, event })
}

fn read_field<T: serde::de::DeserializeOwned>(
    raw: &[u8],
    record: &LeaseRecordV1<'_>,
    name: &str,
) -> Result<T, LeaseWriteError> {
    let field = record
        .core
        .iter()
        .find(|member| member.name == name.as_bytes())
        .expect("required member of a validated lease");
    serde_json::from_slice(&raw[field.value_span.clone()]).map_err(|_| {
        LeaseWriteError::new(
            "OAH_STATE_UNSUPPORTED",
            format!("the lease field {name} cannot be represented as UTF-8 text"),
        )
    })
}

pub(super) fn without_lease(document: &LeaseDocumentV1<'_>, raw: &[u8], removed: usize) -> Vec<u8> {
    let mut state = b"{\n  \"leases\": [".to_vec();
    for (position, (_, record)) in document
        .records
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != removed)
        .enumerate()
    {
        state.extend_from_slice(if position == 0 { b"\n    " } else { b",\n    " });
        state.extend_from_slice(&raw[record.span.clone()]);
    }
    if document.records.len() > 1 {
        state.extend_from_slice(b"\n  ");
    }
    state.extend_from_slice(b"],\n  \"version\": 1");

    let outer = json::object(std::str::from_utf8(raw).expect("validated document text"))
        .expect("validated lease envelope");
    for member in outer.members {
        if !matches!(member.name.as_ref(), b"leases" | b"version") {
            state.extend_from_slice(b",\n  ");
            state.extend_from_slice(&raw[member.key_start..member.value.span.end]);
        }
    }
    state.extend_from_slice(b"\n}\n");
    state
}

fn design_snapshot(
    raw: &[u8],
    design: &DesignField<'_>,
) -> Result<Option<DesignSnapshot>, LeaseWriteError> {
    let unsupported = || {
        LeaseWriteError::new(
            "OAH_STATE_UNSUPPORTED",
            "the released lease's design provenance cannot be represented in an event",
        )
    };
    const DESIGN_SCHEMA: u8 = 2;
    Ok(match design {
        DesignField::Absent => None,
        DesignField::Valid { span } => Some(DesignSnapshot::Bound {
            design_schema: DESIGN_SCHEMA,
            design: serde_json::from_slice(&raw[span.clone()]).map_err(|_| unsupported())?,
        }),
        DesignField::Invalid(field) => {
            let digest = field
                .preserved_document_sha256
                .as_deref()
                .ok_or_else(unsupported)?;
            let text = |value: &[u8]| {
                std::str::from_utf8(value)
                    .map(str::to_owned)
                    .map_err(|_| unsupported())
            };
            Some(DesignSnapshot::PreservedProblem {
                design_schema: DESIGN_SCHEMA,
                design_problem: text(&field.code)?,
                design_problem_document: text(digest)?,
            })
        }
    })
}
