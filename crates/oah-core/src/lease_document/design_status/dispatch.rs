use std::path::Path;

use serde_json::{Value, json};

use super::{
    DesignField, LeaseDocumentV1, LeaseStatusEntry, design_context, required, start::readout,
};
use crate::capabilities::assess::Stage;
use crate::packet_design::PacketDesign;
use crate::skills::admission::DispatchRequest;

pub(crate) struct DispatchDesign {
    pub(crate) bound: bool,
    pub(crate) coverage: Result<Option<(Value, String)>, String>,
    pub(crate) check: Result<(), String>,
}

pub(crate) fn dispatch_design(
    request: &DispatchRequest<'_>,
    common_dir: &Path,
    document: &LeaseDocumentV1<'_>,
    entry: &LeaseStatusEntry<'_, '_>,
    packet: Option<&PacketDesign>,
    agent: &str,
) -> DispatchDesign {
    let task = request.task;
    let record: Option<Value> = match &entry.record.design {
        DesignField::Valid { span } => document
            .raw
            .and_then(|raw| raw.get(span.clone()))
            .and_then(|raw| serde_json::from_slice(raw).ok()),
        DesignField::Invalid(_) | DesignField::Absent => None,
    };
    let binding = record.as_ref().map(|record| &record["binding"]);
    let named = binding.map_or_else(
        || format!("task {task}"),
        |binding| {
            format!(
                "DESIGN {}/{}@r{} {}",
                text(binding, "project"),
                text(binding, "design"),
                binding["revision"],
                text(binding, "digest")
            )
        },
    );
    let mut coverage = Ok(None);
    let mut delivery = Ok(());
    let mut working = None;
    let ((state, reason), code) = entry.design_decision(
        request.env,
        common_dir,
        request.state,
        document,
        || packet.map(|_| required("its packet has a ## Design section")),
        |resolved, (verdict, _)| {
            let current = resolved.record.current();
            working = Some(format!(
                "--revision {} --digest {}",
                current.revision, current.digest
            ));
            let Some(accepted) = resolved.record.accepted() else {
                return;
            };
            if let Some(info) = resolved.record.revision(&accepted.revision)
                && info.parts.contains_key("coverage")
            {
                coverage = design_context::part_text(resolved.source, info, "coverage")
                    .map(|content| {
                        Some((
                            json!({
                                "project": info.project, "design": info.design,
                                "revision": info.revision.to_string().parse::<u64>().ok(),
                                "digest": accepted.digest,
                            }),
                            content,
                        ))
                    })
                    .map_err(|error| error.to_string());
            }
            if let Some(record) = &record
                && matches!(*verdict, "current" | "needs-review")
            {
                delivery = readout::check_dispatch(task, record, resolved, verdict, request.engine)
                    .map_err(|error| error.to_string());
            }
        },
    );
    let check = if let Some(binding) = binding
        && !holds(record.as_ref(), binding, packet)
    {
        let packet = packet.map_or_else(|| "no design".into(), PacketDesign::line);
        Err(format!(
            "OAH_DESIGN_SOURCE_MISMATCH: the packet this dispatch reads names {packet}, but task {task} follows {named}; nothing was launched. Rebind with oah start --task {task} --agent {agent} --packet <packet>, or restore the packet's Design section"
        ))
    } else if matches!(state, "unbound" | "current")
        || (state == "needs-review" && request.stage == Stage::Review)
    {
        delivery
    } else {
        let (project, design) = binding.map_or(("<project>", "<design>"), |binding| {
            (text(binding, "project"), text(binding, "design"))
        });
        let working = working
            .as_deref()
            .unwrap_or("--revision <N> --digest <digest>");
        let rebind = format!(
            "accept the revision, rewrite the packet's Design section with oah packet design {task}, raise the intent Revision if the requirements changed, commit, then oah start --task {task} --agent {agent} --packet <packet>"
        );
        let carry = format!(
            "oah design carry {task} --agent {agent} {working} --reason \"<why it does not change {task}>\""
        );
        let (default, step) = match (code, state) {
            (Some("OAH_DESIGN_TASK_INPUTS_CHANGED"), _) => ("OAH_DESIGN_CONTEXT_STALE", format!("the task's intent, scope or gates changed since its design was bound; bind them together again with oah start --task {task} --agent {agent} --packet <packet> (earlier carries no longer apply)")),
            (Some("OAH_DESIGN_RECORD_INVALID"), _) => ("OAH_DESIGN_BINDING_INVALID", format!("the stored design record is invalid evidence (its original bytes are kept); release the lease and start the task again with oah start --task {task} --agent {agent} --packet <packet>")),
            (_, "required") => ("OAH_DESIGN_BINDING_REQUIRED", format!("restore the packet's ## Design section (oah packet design {task}), commit it and bind it with oah start --task {task} --agent {agent} --packet <packet>")),
            (_, "needs-review") => ("OAH_DESIGN_NEEDS_REVIEW", format!("read the newer draft with oah design task {task}; if it does not change this task, record that with {carry}; otherwise {rebind}")),
            (_, "stale") => ("OAH_DESIGN_CONTEXT_STALE", format!("read the change with oah design task {task}; if it does not change this task, record that with {carry}; otherwise {rebind}")),
            (_, "invalid") => ("OAH_DESIGN_BINDING_INVALID", format!("restore the design records from git, or bind the right design with oah packet design {task} and oah start --packet")),
            (_, "edited") => ("OAH_DESIGN_UNREGISTERED_EDIT", format!("register the page edit with oah design save {project} {design} --from-wiki --expect-revision <N> --expect-digest <digest> --reason <why> on the authority branch (then accept and carry or rebind), or delete the page and run oah design reconcile to discard it; in another worktree, restore the page with git checkout -- <page>")),
            (_, "missing") => ("OAH_DESIGN_NOT_FOUND", format!("restore the design, or bind an existing one with oah packet design {task}")),
            _ => ("OAH_DESIGN_FRESHNESS_UNKNOWN", "make the authority branch and the state folder readable (or run oah design recover when a write is pending), then retry".into()),
        };
        Err(format!(
            "{}: {named} is {state}: {reason}; nothing was launched. Next: {step}",
            code.unwrap_or(default)
        ))
    };
    DispatchDesign {
        bound: binding.is_some(),
        coverage,
        check,
    }
}

fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().unwrap_or_default()
}

fn holds(record: Option<&Value>, binding: &Value, packet: Option<&PacketDesign>) -> bool {
    let Some(packet) = packet else {
        return false;
    };
    if binding["project"] != packet.project
        || binding["uid"] != packet.uid
        || binding["design"] != packet.design
    {
        return false;
    }
    let matches = |reference: &Value| {
        reference["revision"] == packet.revision && reference["digest"] == packet.digest
    };
    matches(binding)
        || record.is_some_and(|record| {
            record["carried"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|item| item["basis"] == record["basis"] && matches(&item["from"]))
        })
}
