use std::path::Path;
use std::time::SystemTime;

use num_bigint::BigInt;
use serde_json::{Value, json};

use super::{
    Judgment, Task, basis_digest, canonical_digest, design_context, design_events, held_bindings,
    judge, python_space, required, unknown,
};
use crate::fsx::LockOptions;
use crate::intent::{self, python_repr, read::read_only_env};
use crate::lease_document::{
    DesignField, LeaseDocumentV1, LeaseWriteError, mutation,
    renew::{StoredLease, next_generation, raw_value, utf8},
    start::baseline::Git,
    status_render::StatusJson,
    transaction::{self, Publication},
    validation,
};
use crate::packet_design::parse_section;
use crate::paths::{Env, Project};

pub struct DesignCarryRequest<'a> {
    pub task: &'a str,
    pub agent: &'a str,
    pub revision: &'a BigInt,
    pub digest: &'a str,
    pub reason: &'a str,
}

pub fn carry_design(
    env: &Env,
    project: &Project,
    request: DesignCarryRequest<'_>,
) -> Result<String, LeaseWriteError> {
    let revision = u32::try_from(request.revision)
        .ok()
        .filter(|n| (1..=999_999_999).contains(n))
        .ok_or_else(|| {
            LeaseWriteError::new(
                "OAH_DESIGN_ID_INVALID",
                format!("revision {}: use a whole number from 1", request.revision),
            )
        })?;
    if !validation::digest(request.digest.as_bytes()) {
        return Err(LeaseWriteError::new(
            "OAH_DESIGN_ID_INVALID",
            format!(
                "digest {}: use the sha256:<64 hex> digest that oah design status or show printed",
                python_repr(request.digest)
            ),
        ));
    }
    if !validation::reason(request.reason.as_bytes()) {
        return Err(LeaseWriteError::new(
            "OAH_DESIGN_INPUT_INVALID",
            "give the reason as one line of up to 200 characters, without tabs, control characters or characters UTF-8 cannot store",
        ));
    }
    let request = DesignCarryRequest {
        reason: request.reason.trim_matches(python_space),
        ..request
    };
    mutation::validate_names(request.task, request.agent)?;
    let state = transaction::lease_root(project)?;
    let read_env = read_only_env(env);
    let mut output = None;
    transaction::transact_with(
        project,
        env,
        LockOptions::default(),
        true,
        None,
        |document| {
            let (publication, text) = prepare(
                &read_env,
                &project.root,
                state,
                &document,
                &request,
                revision,
            )?;
            output = Some(text);
            Ok::<_, LeaseWriteError>(publication)
        },
        |_| Ok(()),
    )?;
    Ok(output.expect("carry prepared under the lease lock"))
}

fn prepare(
    env: &Env,
    root: &Path,
    state: &Path,
    document: &LeaseDocumentV1<'_>,
    request: &DesignCarryRequest<'_>,
    revision: u32,
) -> Result<(Option<Publication<Value>>, String), LeaseWriteError> {
    let DesignCarryRequest {
        task,
        agent,
        reason,
        ..
    } = *request;
    let when = mutation::timestamp(SystemTime::now())?;
    let lease = document
        .records
        .iter()
        .find(|record| record.task == task.as_bytes())
        .map(|record| StoredLease {
            record,
            raw: std::str::from_utf8(document.raw.expect("a stored lease has document bytes"))
                .expect("validated lease document"),
        });
    if let Some(lease) = &lease {
        if lease.text("agent") != agent.as_bytes() {
            return Err(LeaseWriteError::new(
                "OAH_LEASE_NOT_YOURS",
                format!(
                    "{}; the lease holder records design carries",
                    lease.describe()?
                ),
            ));
        }
        if lease.expired_at(&when)? {
            return Err(LeaseWriteError::new(
                "OAH_LEASE_EXPIRED",
                format!(
                    "{}; resume it with oah start before carrying its design",
                    lease.describe()?
                ),
            ));
        }
    }

    let mut history = design_events::read(state, task.as_bytes()).map_err(|kind| {
        refusal(request, None, unknown(format!(
            "whether this task follows a design is unknown: the event log cannot be read ({kind})"
        )), Some("OAH_DESIGN_ORIGIN_UNKNOWN"))
    })?;
    let (old, epoch) = if let Some(lease) = &lease {
        let old = open_record(document, lease, request)?;
        let parse = |key| {
            serde_json::from_str::<Value>(lease.value(key).unwrap_or("null"))
                .map_err(|_| unsupported("the current lease inputs cannot be decoded"))
        };
        (
            old,
            json!({
                "lease_id": utf8(&lease.text("id"))?,
                "worktree": utf8(&lease.text("worktree"))?,
                "intent": parse("intent")?, "scope": parse("scope")?, "gates": parse("gates")?,
            }),
        )
    } else {
        if history.problem.is_some() && history.current_record.is_none() {
            return Err(bad_origin(request, &history));
        }
        let epoch = history.finished_inputs.take().filter(|_| history.closed == Some("finished"))
            .ok_or_else(|| LeaseWriteError::new("OAH_DESIGN_BINDING_REQUIRED", format!(
                "task {task} has no open lease and its last lease was {} finished; only an open lease's holder or a finished task can record a carry",
                history.closed.unwrap_or("never")
            )))?;
        (history.current_record.take().unwrap_or(Value::Null), epoch)
    };
    if old.is_null() {
        if history.problem.is_some() {
            return Err(bad_origin(request, &history));
        }
        return Err(LeaseWriteError::new(
            "OAH_DESIGN_BINDING_REQUIRED",
            format!(
                "task {task} has no design binding to carry; bind its packet with oah start --task {task} --agent {agent} --packet <packet>"
            ),
        ));
    }
    let task_record: Task = serde_json::from_value(old.clone())
        .map_err(|_| unsupported("the current task's design binding cannot be decoded"))?;
    let root = epoch["worktree"]
        .as_str()
        .map(Path::new)
        .filter(|path| path.is_dir())
        .unwrap_or(root);
    check_intent(env, root, &epoch["intent"], &old, lease.is_none(), request)?;
    let empty_intent = json!({});
    let intent = if epoch["intent"].is_null() {
        &empty_intent
    } else {
        &epoch["intent"]
    };
    let basis = basis_digest(&task_record, intent, &epoch["scope"], &epoch["gates"])
        .ok_or_else(|| unsupported("the current task inputs cannot be decoded"))?;
    let binding = &task_record.binding;
    let (judgment, accepted, (working_revision, working_digest)) = design_context::with_context(
        env,
        root,
        state,
        &binding.project,
        &binding.design,
        |resolved, _, edited, _, _| {
            let accepted = resolved
                .record
                .accepted()
                .map(|info| (info.revision.clone(), info.digest.clone()));
            let working = resolved.record.current();
            (
                judge(&task_record, resolved, edited),
                accepted,
                (working.revision.clone(), working.digest.clone()),
            )
        },
    )
    .map_err(|judgment| refusal(request, Some(&old), judgment, None))?;
    if basis != task_record.basis {
        return Err(LeaseWriteError::new(
            "OAH_DESIGN_TASK_INPUTS_CHANGED",
            format!(
                "task {task}'s intent, scope or gates are not the ones its design binding was made for, so a carry cannot keep its evidence; bind them together again with oah start --task {task} --agent {agent} --packet <packet>"
            ),
        ));
    }
    let before = binding_line(&old["binding"]);
    let action = match judgment.0 {
        "current" => {
            return Ok((
                None,
                format!(
                    "OAH_DESIGN_ALREADY_CURRENT task={task}: {before} is already current; nothing to carry\n"
                ),
            ));
        }
        "stale" => "carried",
        "needs-review" => "draft-acknowledged",
        _ => return Err(refusal(request, Some(&old), judgment, None)),
    };
    if working_revision != revision.into() || working_digest != request.digest {
        return Err(LeaseWriteError::new(
            "OAH_DESIGN_CHANGED",
            format!(
                "the newest revision is r{working_revision} {working_digest}, not the r{revision} {} you read; read it again with oah design task {task}, then carry",
                request.digest
            ),
        ));
    }
    let (accepted_revision, accepted_digest) = accepted.ok_or_else(|| {
        LeaseWriteError::new("OAH_DESIGN_NOT_ACCEPTED", "no revision is accepted")
    })?;
    let accepted_revision = u32::try_from(accepted_revision).map_err(|_| {
        unsupported("the accepted revision cannot be represented in a design decision")
    })?;
    let accepted = json!({"revision": accepted_revision, "digest": accepted_digest});
    let working = json!({"revision": revision, "digest": working_digest});

    if old["carried"]
        .as_array()
        .expect("validated decisions")
        .iter()
        .chain(std::iter::once(&old["draft_ack"]))
        .any(|decision| decision["authority"]["generation"].is_f64())
    {
        return Err(unsupported(
            "an earlier design decision has a generation outside the exact integer range",
        ));
    }
    let generation = if let Some(lease) = &lease {
        lease
            .value("generation")
            .unwrap_or("0")
            .trim_start_matches('-')
            .parse::<u64>()
            .map(Value::from)
            .map_err(|_| {
                unsupported("the lease generation cannot be represented in a design decision")
            })?
    } else {
        let generation = &epoch["generation"];
        if !generation.is_null() && generation.as_u64().is_none() {
            return Err(unsupported(
                "the closing generation cannot be represented in a design decision",
            ));
        }
        generation.clone()
    };
    let lease_id = &epoch["lease_id"];
    let authority = lease
        .as_ref()
        .map(|lease| -> Result<Value, LeaseWriteError> {
            Ok(json!({
                "lease_id": lease_id, "generation": generation,
                "expires_at": utf8(&lease.text("expires_at"))?, "worktree": epoch["worktree"],
                "task_instance_id": old["task_identity"]["task_instance_id"],
            }))
        })
        .transpose()?;
    let viewed = json!({"accepted": accepted, "working": working});
    let decision = |kind, from| -> Result<Value, LeaseWriteError> {
        Ok(json!({
            "kind": kind, "to": accepted, "from": from, "basis": basis, "viewed": viewed,
            "reason": reason, "actor": agent, "at": when,
            "decision_id": &mutation::transaction_id()?[..16], "authority": authority,
        }))
    };
    let mut new = old.clone();
    if action == "carried" {
        let from =
            json!({"revision": old["binding"]["revision"], "digest": old["binding"]["digest"]});
        new["carried"]
            .as_array_mut()
            .expect("validated decisions")
            .push(decision("carry", from)?);
        new["binding"]["revision"] = accepted["revision"].clone();
        new["binding"]["digest"] = accepted["digest"].clone();
    }
    new["draft_ack"] = if revision > accepted_revision {
        decision("draft", Value::Null)?
    } else {
        Value::Null
    };
    if new["carried"]
        .as_array()
        .expect("validated decisions")
        .len()
        > 64
        || StatusJson::from_value(&new).is_none_or(|record| record.compact_size() > 64 * 1024)
    {
        return Err(LeaseWriteError::new(
            "OAH_DESIGN_RECORD_FULL",
            format!(
                "the design record of task {task} would exceed its 65536-byte or 64-decision bound; nothing was changed. Finish the task, or rebind it to the accepted revision with oah start --packet (a rebind starts a new evidence set)"
            ),
        ));
    }

    let state = if let Some(lease) = &lease {
        mutation::check_design_preservation(document)?;
        lease.update_fields([
            (
                "generation",
                next_generation(lease.value("generation").unwrap_or("0")),
            ),
            ("design", raw_value(&new)),
        ])?
    } else {
        let raw = document.raw.unwrap_or(b"{\"version\":1,\"leases\":[]}\n");
        let mut state = raw.trim_ascii().to_vec();
        state.push(b'\n');
        state
    };
    let event = json!({
        "ts": mutation::timestamp(SystemTime::now())?, "event": "design_carried",
        "task": task, "agent": agent, "lease_id": lease.as_ref().map(|_| lease_id),
        "transaction_id": mutation::transaction_id()?, "design_schema": 2, "design": new,
        "design_action": action,
        "target": {
            "lease_id": lease_id, "closing_transaction_id": epoch["transaction_id"],
            "expected_generation": generation, "expected_design_record_digest": canonical_digest(old.clone()),
            "task_basis_digest": basis,
        },
        "old_design": old, "reason": reason, "actor": agent, "viewed": viewed,
    });
    let detail = if action == "carried" {
        format!(
            "evidence for r{} keeps counting for {task} with the same task inputs; the packet may keep naming it",
            binding.revision
        )
    } else {
        format!(
            "the newer draft r{working_revision} is acknowledged for these task inputs; it is still not accepted"
        )
    };
    let after = binding_line(&new["binding"]);
    Ok((
        Some(Publication { state, event }),
        format!("OAH_DESIGN_CARRIED task={task} {before} -> {after} ({action})\n{detail}\n"),
    ))
}

fn open_record(
    document: &LeaseDocumentV1<'_>,
    lease: &StoredLease<'_, '_>,
    request: &DesignCarryRequest<'_>,
) -> Result<Value, LeaseWriteError> {
    let mut record = match &lease.record.design {
        DesignField::Absent => return Ok(Value::Null),
        DesignField::Valid { span } => serde_json::from_str(&lease.raw[span.clone()])
            .map_err(|_| unsupported("the current task's design binding cannot be decoded"))?,
        DesignField::Invalid(field) => {
            let hash = field
                .preserved_document_sha256
                .as_deref()
                .map(String::from_utf8_lossy)
                .or_else(|| document.sha256.as_deref().map(Into::into))
                .expect("captured document");
            let spans: Vec<_> = field
                .spans
                .iter()
                .map(|span| (span.start, span.len()))
                .collect();
            return Err(bad_origin_detail(
                request,
                &format!(
                    "OAH_DESIGN_RECORD_INVALID: {} document {hash} spans {spans:?}",
                    String::from_utf8_lossy(&field.code)
                ),
            ));
        }
    };
    design_events::record(&mut record).map_err(|reason| bad_origin_detail(request, &reason))?;
    Ok(record)
}

fn check_intent(
    env: &Env,
    root: &Path,
    value: &Value,
    old: &Value,
    closed: bool,
    request: &DesignCarryRequest<'_>,
) -> Result<(), LeaseWriteError> {
    if value.is_null() {
        return Ok(());
    }
    let invalid = || unsupported("the task's intent binding cannot be decoded");
    let source = value["source"].as_str().ok_or_else(invalid)?;
    let revision = value["revision"].as_u64().ok_or_else(invalid)?.to_string();
    let acs = serde_json::from_value::<Vec<String>>(value["acs"].clone()).map_err(|_| invalid())?;
    let binding = intent::Binding {
        source,
        revision_decimal: &revision,
        acs: &acs,
        id: value["id"].as_str().ok_or_else(invalid)?,
        digest: value["digest"].as_str().ok_or_else(invalid)?,
    };
    let (state, why) = intent::explain_binding(Some(binding), root).ok_or_else(invalid)?;
    if state != "current" {
        return Err(LeaseWriteError::new(
            "OAH_INTENT_NOT_CURRENT",
            format!(
                "the task's intent is {state} ({why}); a carry never stands in for a changed goal. Bind the new revision with oah start --packet instead"
            ),
        ));
    }
    let packet = if closed {
        Git::new(env)
            .and_then(|git| {
                git.run(
                    root,
                    &["cat-file", "blob", &format!("HEAD:{source}")],
                    1024 * 1024,
                )
            })
            .ok()
            .filter(|out| out.status.success())
            .and_then(|out| String::from_utf8(out.stdout).ok())
    } else {
        intent::source_path(Path::new(source), root)
            .and_then(|path| intent::read_source(&path).ok())
    };
    let section = packet.and_then(|text| parse_section(&text).ok().flatten());
    let followed = &old["binding"];
    if section.is_some_and(|section| {
        followed["uid"] == section.uid
            && followed["project"] == section.project
            && followed["design"] == section.design
            && held_bindings(old).any(|binding| {
                binding["revision"] == section.revision && binding["digest"] == section.digest
            })
    }) {
        return Ok(());
    }
    Err(LeaseWriteError::new(
        "OAH_DESIGN_SOURCE_MISMATCH",
        format!(
            "the bound packet {source} does not name a revision task {} follows ({}); restore it, or rebind with oah packet design and oah start --packet",
            request.task,
            binding_line(followed)
        ),
    ))
}

fn binding_line(binding: &Value) -> String {
    let text = |key| binding[key].as_str().expect("validated design binding");
    format!(
        "DESIGN {}/{}@r{} {}",
        text("project"),
        text("design"),
        binding["revision"],
        text("digest")
    )
}

fn unsupported(message: &str) -> LeaseWriteError {
    LeaseWriteError::new("OAH_STATE_UNSUPPORTED", message)
}

fn bad_origin(
    request: &DesignCarryRequest<'_>,
    history: &design_events::History,
) -> LeaseWriteError {
    bad_origin_detail(
        request,
        history.problem.as_deref().expect("history has a problem"),
    )
}

fn bad_origin_detail(request: &DesignCarryRequest<'_>, detail: &str) -> LeaseWriteError {
    refusal(
        request,
        None,
        required(detail),
        Some("OAH_DESIGN_ORIGIN_INVALID"),
    )
}

fn refusal(
    request: &DesignCarryRequest<'_>,
    old: Option<&Value>,
    (state, reason): Judgment,
    code: Option<&'static str>,
) -> LeaseWriteError {
    let task = request.task;
    let agent = request.agent;
    let start = format!("oah start --task {task} --agent {agent} --packet <packet>");
    let named = old.map_or_else(
        || format!("task {task}"),
        |old| binding_line(&old["binding"]),
    );
    let (judgment_code, next) = match state {
        "required" => ("OAH_DESIGN_BINDING_REQUIRED", format!(
            "restore the packet's ## Design section (oah packet design {task}), commit it and bind it with {start}"
        )),
        "edited" => {
            let binding = &old.expect("bound design with edited page")["binding"];
            let project = binding["project"].as_str().expect("project ID");
            let design = binding["design"].as_str().expect("design ID");
            ("OAH_DESIGN_UNREGISTERED_EDIT", format!(
                "register the page edit with oah design save {project} {design} --from-wiki --expect-revision <N> --expect-digest <digest> --reason <why> on the authority branch (then accept and carry or rebind), or delete the page and run oah design reconcile to discard it; in another worktree, restore the page with git checkout -- <page>"
            ))
        }
        "missing" => ("OAH_DESIGN_NOT_FOUND", format!(
            "restore the design, or bind an existing one with oah packet design {task}"
        )),
        "unknown" => (
            if reason.starts_with("an interrupted design write is pending") {
                "OAH_DESIGN_RECOVERY_PENDING"
            } else {
                "OAH_DESIGN_FRESHNESS_UNKNOWN"
            },
            "make the authority branch and the state folder readable (or run oah design recover when a write is pending), then retry".into(),
        ),
        _ => ("OAH_DESIGN_BINDING_INVALID", format!(
            "restore the design records from git, or bind the right design with oah packet design {task} and oah start --packet"
        )),
    };
    LeaseWriteError::new(
        code.unwrap_or(judgment_code),
        format!("{named} is {state}: {reason}; nothing was recorded. Next: {next}"),
    )
}
