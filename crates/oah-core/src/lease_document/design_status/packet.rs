use std::ops::ControlFlow;
use std::path::Path;
use std::time::SystemTime;

use num_bigint::{BigInt, BigUint};
use serde_json::{Value, json};

use super::{design_events, plain_path, read_design_context, repo_identity};
use crate::Coded;
use crate::design_records::{DesignFreshness, DesignReadError};
use crate::fsx::{LockOptions, RegularOpenError, open_regular, write_atomic_preserving_access};
use crate::intent::{python_repr, read_source};
use crate::lease_document::{
    DesignField, LeaseDocumentV1, LeaseWriteError, log, mutation, renew::StoredLease, transaction,
};
use crate::packet_check::packet_path;
use crate::packet_design::{PacketDesign, parse_section, replace_section};
use crate::paths::{Env, Project, ProjectKind};

pub enum PacketDesignUpdate {
    Unchanged(PacketDesign),
    Rewritten {
        source: String,
        previous: Option<PacketDesign>,
        found: PacketDesign,
        accepted: bool,
    },
}

pub fn rewrite_packet_design(
    env: &Env,
    task: &str,
    spec: Option<&str>,
    revision: Option<&BigInt>,
) -> Result<PacketDesignUpdate, DesignReadError> {
    let project = mutation::locate_writer_project(&env.clone().without("OAH_WORKER"))
        .map_err(|error| state_error(error, None))?;
    let root = &project.root;
    let path = packet_path(root, task)
        .map_err(|problem| DesignReadError::refusal(problem.code, problem.message))?;
    let source = format!(".oah/tasks/{task}/PACKET.md");
    let text = read_source(&path).map_err(|problem| {
        DesignReadError::refusal(
            problem.code,
            format!(
                "{}; create the packet with oah packet new {task} --design PROJECT/DESIGN",
                problem.message
            ),
        )
    })?;
    let previous = parse_section(&text)
        .map_err(|problem| DesignReadError::refusal(problem.code, problem.message))?;
    let spec = spec.filter(|spec| !spec.is_empty());
    let existing_spec;
    let chosen = match &previous {
        Some(current) => {
            existing_spec = format!("{}/{}", current.project, current.design);
            if let Some(spec) = spec.filter(|spec| *spec != existing_spec) {
                return Err(mismatch(format!(
                    "the packet follows {existing_spec}, not {spec}; a task follows one design, so start another task for the other design"
                )));
            }
            existing_spec.as_str()
        }
        None => spec.ok_or_else(|| DesignReadError::refusal("OAH_USAGE", format!(
            "{source} has no ## Design section; link it with oah packet design {task} --design PROJECT/DESIGN"
        )))?,
    };
    let state =
        transaction::lease_root(&project).map_err(|error| state_error(error.into(), None))?;
    let (found, accepted) = choose_design(env, root, state, chosen, revision)?;
    if let Some(current) = &previous {
        if found.uid != current.uid {
            return Err(mismatch(format!(
                "the packet names project uid {}, but {} here has uid {}: another project with the same ID; nothing was changed",
                current.uid, current.project, found.uid
            )));
        }
        if found.revision < current.revision {
            return Err(DesignReadError::refusal(
                "OAH_DESIGN_PACKET_STALE",
                format!(
                    "the packet already names revision {}; revisions only move forward, and revision {} is older",
                    current.revision, found.revision
                ),
            ));
        }
        if current == &found {
            return Ok(PacketDesignUpdate::Unchanged(found));
        }
    }
    let folder = path.parent().expect("packet task folder");
    if !plain_path(root, folder) {
        return Err(DesignReadError::refusal(
            "OAH_INTENT_SOURCE_INVALID",
            format!("{} is outside an ordinary packet directory", path.display()),
        ));
    }
    let replacement = replace_section(text.clone(), &found);
    publish_packet_link(env, &project, task, &found, || {
        let (original, _) = open_regular(&path).map_err(|error| {
            packet_state_io(
                match error {
                    RegularOpenError::Inspect(error) | RegularOpenError::Open(error) => {
                        error.to_string()
                    }
                },
                state,
            )
        })?;
        write_atomic_preserving_access(&path, replacement.as_bytes(), (text.as_bytes(), original))
            .map(|_| ())
            .map_err(|error| packet_state_io(error.to_string(), state))
    })?;
    Ok(PacketDesignUpdate::Rewritten {
        source,
        previous,
        found,
        accepted,
    })
}

fn mismatch(message: String) -> DesignReadError {
    DesignReadError::refusal("OAH_DESIGN_SOURCE_MISMATCH", message)
}

pub fn choose_packet_design(
    env: &Env,
    project: &Project,
    spec: &str,
    revision: Option<&BigInt>,
) -> Result<(PacketDesign, bool), DesignReadError> {
    let state =
        transaction::lease_root(project).map_err(|error| state_error(error.into(), None))?;
    choose_design(env, &project.root, state, spec, revision)
}

fn choose_design(
    env: &Env,
    root: &Path,
    state: &Path,
    spec: &str,
    revision: Option<&BigInt>,
) -> Result<(PacketDesign, bool), DesignReadError> {
    let (project, design) = spec.split_once('/').ok_or_else(|| {
        DesignReadError::refusal(
            "OAH_DESIGN_INPUT_INVALID",
            format!(
                "--design {}: write PROJECT/DESIGN, such as acme/booking",
                python_repr(spec)
            ),
        )
    })?;
    read_design_context(env, root, state, project, design, |context| {
        if context.resolved.freshness == DesignFreshness::Unknown {
            return Err(DesignReadError::unknown(format!(
                "the authority copy of {spec} cannot be read, so the packet would name a revision that may not be current; make the authority branch readable"
            )));
        }
        if matches!(context.page_state, "edited" | "foreign") {
            return Err(DesignReadError::refusal(
                "OAH_DESIGN_UNREGISTERED_EDIT",
                format!(
                    "{} was edited after oah wrote it; register the edit with oah design save {project} {design} --from-wiki --expect-revision <N> --expect-digest <digest> --reason <why>, or delete the page and run oah design reconcile, then link again",
                    context.page
                ),
            ));
        }
        let record = &context.resolved.record;
        let accepted = record.accepted();
        let chosen = if let Some(revision) = revision {
            let number = u32::try_from(revision)
                .ok()
                .filter(|n| (1..=999_999_999).contains(n));
            let number = number.ok_or_else(|| {
                DesignReadError::refusal(
                    "OAH_DESIGN_ID_INVALID",
                    format!("revision {revision}: use a whole number from 1"),
                )
            })?;
            record.revision(&BigUint::from(number)).ok_or_else(|| DesignReadError::refusal("OAH_DESIGN_NOT_FOUND", format!(
                "revision {revision} is not in the history of {spec}; oah design status {project} {design} lists it"
            )))?
        } else {
            accepted.map_or_else(
                || record.current(),
                |item| {
                    record
                        .revision(&item.revision)
                        .expect("verified acceptance")
                },
            )
        };
        let revision = u32::try_from(&chosen.revision)
            .ok()
            .filter(|n| (1..=999_999_999).contains(n))
            .ok_or_else(|| {
                DesignReadError::refusal(
                    "OAH_DESIGN_ID_INVALID",
                    format!("revision {}: use a whole number from 1", chosen.revision),
                )
            })?;
        Ok((
            PacketDesign {
                project: project.into(),
                uid: record.project.uid.clone(),
                design: design.into(),
                revision,
                digest: chosen.digest.clone(),
            },
            accepted.is_some_and(|item| item.revision == chosen.revision),
        ))
    })?
}

pub fn publish_packet_link(
    env: &Env,
    project: &Project,
    task: &str,
    design: &PacketDesign,
    write: impl FnOnce() -> Result<(), DesignReadError>,
) -> Result<(), DesignReadError> {
    let state =
        transaction::lease_root(project).map_err(|error| state_error(error.into(), None))?;
    let map_state = |error: LeaseWriteError| state_error(error, Some(state));
    transaction::check_pending(state).map_err(|error| map_state(error.into()))?;
    let source = format!(".oah/tasks/{task}/PACKET.md");
    let mut operation = mutation::transaction_id().map_err(map_state)?;
    operation.truncate(16);
    let mut write = Some(write);
    let mut task_identity = None;
    let mut write_error = None;
    transaction::transact_steps(
        project,
        env,
        LockOptions::default(),
        true,
        None,
        |document| -> Result<_, LeaseWriteError> {
            let pending = task_identity.is_none();
            let identity = match &task_identity {
                Some(identity) => identity,
                None => task_identity.insert(link_identity(project, state, task, &document)?),
            };
            let state = log::unchanged_state(document)?;
            let status = if pending {
                "pending"
            } else {
                write_error = write.take().expect("pending origin precedes write")().err();
                if write_error.is_some() {
                    "error"
                } else {
                    "linked"
                }
            };
            let publication = transaction::Publication {
                state,
                event: json!({
                    "ts": mutation::timestamp(SystemTime::now())?, "event": "design_origin",
                    "task": task, "agent": "oah", "lease_id": null,
                    "transaction_id": mutation::transaction_id()?, "design_schema": 2,
                    "task_identity": identity,
                    "origin": {
                        "status": status, "packet_source": source, "packet_design": design,
                        "operation_id": operation,
                        "problem_code": write_error.as_ref().map(Coded::code),
                    },
                }),
            };
            if pending {
                Ok(ControlFlow::Continue(publication))
            } else {
                Ok(ControlFlow::Break(Some(publication)))
            }
        },
        |_| Ok(()),
    )
    .map_err(map_state)?;
    match write_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn packet_state_io(message: String, state: &Path) -> DesignReadError {
    state_error(LeaseWriteError::new("OAH_STATE_IO", message), Some(state))
}

fn link_identity(
    project: &Project,
    state: &Path,
    task: &str,
    document: &LeaseDocumentV1<'_>,
) -> Result<Value, LeaseWriteError> {
    if let Some(record) = document
        .records
        .iter()
        .find(|record| record.task == task.as_bytes())
    {
        if matches!(record.design, DesignField::Invalid(_)) {
            return Err(LeaseWriteError::new(
                "OAH_DESIGN_RECORD_INVALID",
                format!("the design record of task {task} is invalid"),
            ));
        }
        let lease = StoredLease {
            record,
            raw: std::str::from_utf8(document.raw.expect("present lease document"))
                .expect("validated document"),
        };
        if let Some(design) = lease.value("design") {
            let mut design: Value = serde_json::from_str(design).map_err(|error| {
                LeaseWriteError::new("OAH_DESIGN_RECORD_INVALID", error.to_string())
            })?;
            return Ok(design["task_identity"].take());
        }
    }
    let ProjectKind::Git { common_dir } = &project.kind else {
        unreachable!("located Git project")
    };
    let repo = repo_identity(common_dir).ok_or_else(|| {
        LeaseWriteError::new(
            "OAH_DESIGN_FRESHNESS_UNKNOWN",
            format!(
                "the repository of {} cannot be identified",
                project.root.display()
            ),
        )
    })?;
    let history = design_events::read(state, task.as_bytes()).map_err(|reason| {
        LeaseWriteError::new(
            "OAH_STATE_CORRUPT",
            format!("the event log cannot be read ({reason})"),
        )
    })?;
    if let Some(("expired", _)) = history.ended
        && let Some(mut record) = history.current_record
    {
        return Ok(record["task_identity"].take());
    }
    if !matches!(history.ended, Some(("finished" | "released", _)))
        && let Some(identity) = history
            .identity
            .filter(|identity| identity["repo_common_identity"] == repo)
    {
        return Ok(identity);
    }
    Ok(
        json!({"repo_common_identity": repo, "task_id": task, "task_instance_id": mutation::transaction_id()?}),
    )
}

fn state_error(error: LeaseWriteError, state: Option<&Path>) -> DesignReadError {
    let code = error.code();
    let message = match (code, state) {
        ("OAH_STATE_LOCK_TIMEOUT", Some(state)) => {
            format!(
                "another oah command holds {}; waited 10s",
                state.join(".lock").display()
            )
        }
        ("OAH_STATE_PENDING", Some(state)) => format!(
            "{} needs recovery. The next mutating oah command replays it under the state lock.",
            state.join("transaction.json").display()
        ),
        _ => error.message(),
    };
    let exit_code = match code {
        "OAH_WORKER_LEASE_REFUSED" | "OAH_DESIGN_RECORD_INVALID" | "OAH_STATE_TOO_LARGE" => 1,
        _ => 69,
    };
    DesignReadError::Resolution {
        code,
        message,
        exit_code,
    }
}
