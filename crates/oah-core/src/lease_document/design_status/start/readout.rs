mod block;
mod materials;
mod reference;

use std::fmt::Write as _;

use serde_json::{Value, json, value::RawValue};

use crate::design_records::{ResolvedDesign, RevisionInfo};
use crate::lease_document::{LeaseWriteError, renew::raw_value};
use crate::privacy;

use super::super::{canonical_digest, digest};
use super::{design_context, string};
use block::{Part, Required, assemble, included, over_budget, receiving};

const LIMIT: usize = 256 * 1024;
const PRIVACY_CODE: &str = "OAH_DESIGN_REFERENCE_UNAVAILABLE";

pub(super) struct Readout {
    action: &'static str,
    named: String,
    instance: String,
    block: Option<String>,
    plan: Option<String>,
    pub json: Box<RawValue>,
}

impl Readout {
    pub(super) fn append_to(&self, output: &mut String, task: &str) {
        let word = match self.action {
            "bound" => "OAH_DESIGN_BOUND",
            "rebound" => "OAH_DESIGN_REBOUND",
            "rebased" => "OAH_DESIGN_INPUTS_REBOUND",
            _ => "OAH_DESIGN_BINDING_KEPT",
        };
        write!(
            output,
            "\n{word} task={task} {} state=current instance={}",
            self.named, self.instance
        )
        .unwrap();
        if matches!(self.action, "rebound" | "rebased") {
            output.push_str("\nnote: the task's requirements or inputs moved; review receipts and gate evidence made for the earlier binding or inputs no longer count");
        }
        if let Some(block) = &self.block {
            write!(output, "\n{}", block.trim_end_matches('\n')).unwrap();
        } else if let Some(plan) = &self.plan {
            write!(output, "\nOAH_DESIGN_CONTEXT_NOT_DELIVERED: {plan}").unwrap();
        }
    }
}

pub(super) fn render(
    task: &str,
    action: &'static str,
    record: &Value,
    context: &ResolvedDesign<'_>,
    page_state: &str,
) -> Result<Readout, LeaseWriteError> {
    let view = render_view(
        task,
        "current",
        None,
        "",
        record,
        Some((context, page_state)),
    )?;
    let ReadoutView {
        information,
        block,
        plan,
    } = view;
    let json = raw_value(&json!({
        "state": "current", "delivered": false, "offered": block.is_some(), "block": block, "record": information, "plan": plan
    }));
    Ok(Readout {
        action,
        named: binding_line(&record["binding"]),
        instance: string(&record["task_identity"], "task_instance_id").to_owned(),
        block,
        plan,
        json,
    })
}

pub(in crate::lease_document::design_status) struct ReadoutView {
    pub information: Value,
    pub block: Option<String>,
    pub plan: Option<String>,
}

pub(in crate::lease_document::design_status) fn binding_line(binding: &Value) -> String {
    format!(
        "DESIGN {}/{}@r{} {}",
        string(binding, "project"),
        string(binding, "design"),
        binding["revision"],
        string(binding, "digest")
    )
}

pub(in crate::lease_document::design_status) fn render_view(
    task: &str,
    verdict: &str,
    code: Option<&str>,
    reason: &str,
    record: &Value,
    observed: Option<(&ResolvedDesign<'_>, &str)>,
) -> Result<ReadoutView, LeaseWriteError> {
    let binding = &record["binding"];
    let (accepted_ref, working_ref, page_state, source, freshness) = match observed {
        Some((context, page)) => (
            context.record.accepted().map(|accepted| json!({"revision": u32::try_from(&accepted.revision).expect("revision"), "digest": accepted.digest})),
            Some(revision_ref(context.record.current())), Some(page),
            Some(context.source.as_str()), Some(context.freshness.as_str()),
        ),
        None => (None, None, None, None, None),
    };
    let mut information = json!({
        "version": 2, "state": verdict, "code": code, "task": record,
        "evidence_key": (!record.is_null()).then(|| super::super::gate_design_key(record, binding)),
        "accepted": accepted_ref, "working": working_ref,
        "page_state": page_state, "source": source, "freshness": freshness,
        "fingerprint": canonical_digest(json!({"state": verdict, "task": record, "accepted": accepted_ref, "working": working_ref})),
        "limit": LIMIT, "included": [], "shared": [], "omitted": [], "block_bytes": 0,
        "block_sha256": null, "delivered": false, "inline_complete": false
    });
    let Some((context, _)) = observed.filter(|_| !record.is_null()) else {
        let plan = if record.is_null() {
            "no design is bound to this task".into()
        } else {
            format!("the design cannot be read ({verdict}: {reason})")
        };
        block::screen_local_metadata(&plan, &information)?;
        return Ok(ReadoutView {
            information,
            block: None,
            plan: Some(plan),
        });
    };
    let ScreenedBlock {
        header,
        required,
        shared,
        block,
        named,
    } = screened_block(task, record, context, verdict)?;
    let size = block.len();
    let inline = size <= LIMIT;
    information["shared"] = json!(shared);
    information["block_bytes"] = json!(size);
    information["inline_complete"] = json!(inline);
    let (block, plan) = if inline {
        information["included"] = json!(
            required
                .iter()
                .map(|item| included(&item.part, item.part.text.len(), None))
                .collect::<Vec<_>>()
        );
        information["block_sha256"] = json!(digest(block.as_bytes()));
        information["receiving"] = receiving(0);
        (Some(block), None)
    } else {
        match reference::preview(task, &header, &required, &mut information) {
            Ok(preview) => (Some(preview), None),
            Err(reference::Failure::Privacy(error)) => return Err(error),
            Err(reference::Failure::Unavailable(reason)) => {
                let project = &context.record.project.id;
                let design = &context.record.current().design;
                let plan = over_budget(&named, (project, design), size, &required);
                information["omitted"] = json!(
                    required
                        .iter()
                        .map(|item| {
                            let mut entry = included(&item.part, item.part.text.len(), None);
                            entry["reason"] = json!("over-budget");
                            entry
                        })
                        .collect::<Vec<_>>()
                );
                let reason = match reason {
                    Some(reason) => reason,
                    None => format!(
                        "task {task}: {plan}; no part holds verified public originals that could be delivered by reference, so nothing was launched"
                    ),
                };
                (
                    None,
                    Some(format!(
                        "{plan}. Reference delivery is not possible either: {reason}"
                    )),
                )
            }
        }
    };
    Ok(ReadoutView {
        information,
        block,
        plan,
    })
}

struct ScreenedBlock<'a> {
    header: String,
    required: Vec<Required<'a>>,
    shared: Vec<Value>,
    block: String,
    named: String,
}

fn screened_block<'a>(
    task: &str,
    record: &Value,
    context: &'a ResolvedDesign<'_>,
    verdict: &str,
) -> Result<ScreenedBlock<'a>, LeaseWriteError> {
    let binding = &record["binding"];
    let project = &context.record.project;
    let bound = binding["revision"].as_u64().expect("binding revision");
    let accepted = context.record.accepted().map(|accepted| {
        context
            .record
            .revision(&accepted.revision)
            .expect("verified acceptance")
    });
    let working = context.record.current();
    let named = binding_line(binding);
    let mut header = format!(
        "<!-- OAH_DESIGN_CONTEXT:BEGIN -->\n## Design context\n- Bound: {named} (project {}, uid {}); state {verdict}\n",
        project.id, project.uid
    );
    if let Some(accepted) = accepted {
        write!(
            header,
            "- Accepted: r{} {}",
            accepted.revision, accepted.digest
        )
        .unwrap();
        if accepted.revision != bound.into() {
            write!(
                header,
                " — the task is still bound to r{bound}; work waits until it is carried or rebound"
            )
            .unwrap();
        }
        header.push('\n');
    }
    if accepted.is_none_or(|accepted| working.revision != accepted.revision) {
        writeln!(
            header,
            "- Working: r{} {} — a newer draft, not accepted; its parts follow the accepted ones",
            working.revision, working.digest
        )
        .unwrap();
    }
    let baseline = accepted.map_or(0, |info| {
        bound.min(u64::try_from(&info.revision).expect("revision"))
    });
    for info in context
        .record
        .chain()
        .iter()
        .rev()
        .filter(|info| info.revision > baseline.into())
    {
        writeln!(header, "  - r{}: {}", info.revision, info.reason).unwrap();
    }
    let ack = &record["draft_ack"];
    if !ack.is_null() {
        let viewed = &ack["viewed"]["working"];
        writeln!(
            header,
            "- Draft acknowledged: r{} {} by {} at {}: {}",
            viewed["revision"],
            string(viewed, "digest"),
            string(ack, "actor"),
            string(ack, "at"),
            string(ack, "reason")
        )
        .unwrap();
    }
    for item in record["carried"].as_array().expect("carried decisions") {
        let source = &item["from"];
        let destination = &item["to"];
        writeln!(
            header,
            "- Carried: r{} {} -> r{} by {}: {}",
            source["revision"],
            string(source, "digest"),
            destination["revision"],
            string(item, "actor"),
            string(item, "reason")
        )
        .unwrap();
    }
    let mut shared = Vec::new();
    let mut required = Vec::new();
    let draft = accepted
        .is_none_or(|info| working.revision != info.revision)
        .then_some(working);
    for (role, info) in [("accepted", accepted), ("draft", draft)] {
        let Some(info) = info else { continue };
        for name in part_order(info) {
            let part_digest = &info.parts[name];
            let revision: u32 = (&info.revision).try_into().expect("profile revision");
            if role == "draft"
                && let Some(accepted) =
                    accepted.filter(|info| info.parts.get(name) == Some(part_digest))
            {
                let accepted_number = u32::try_from(&accepted.revision).expect("revision");
                writeln!(header, "- Draft r{revision} {name}: the same text as accepted r{accepted_number} ({part_digest}), shown once below").unwrap();
                shared.push(json!({"revision": revision, "part": name, "digest": part_digest, "same_as": accepted_number}));
                continue;
            }
            let text = design_context::part_text(context.source, info, name).map_err(|_| {
                LeaseWriteError::new(
                    "OAH_DESIGN_FRESHNESS_UNKNOWN",
                    "a verified design part changed during readout; retry oah start",
                )
            })?;
            let part = Part {
                role,
                revision,
                name,
                digest: part_digest,
                text,
            };
            let screened = materials::screen(task, &part)?;
            required.push(Required { part, screened });
        }
    }
    let source = context.source.as_str();
    let freshness = context.freshness.as_str();
    if source == "authority" {
        let branch = project
            .authority
            .strip_prefix("refs/heads/")
            .unwrap_or(&project.authority);
        writeln!(
            header,
            "- Copy: read from the authority branch {branch} (this worktree's copy is {freshness})"
        )
        .unwrap();
    }
    let block = assemble(&header, required.iter().map(Required::whole), None)?;
    Ok(ScreenedBlock {
        header,
        required,
        shared,
        block,
        named,
    })
}

pub(in crate::lease_document::design_status) fn check_dispatch(
    task: &str,
    record: &Value,
    context: &ResolvedDesign<'_>,
    state: &str,
    engine: crate::capabilities::Engine,
) -> Result<(), LeaseWriteError> {
    use crate::capabilities::Engine;

    let ScreenedBlock {
        required,
        block,
        named,
        ..
    } = screened_block(task, record, context, state)?;
    if block.len() <= LIMIT {
        return Ok(());
    }
    let project = &context.record.project.id;
    let design = &context.record.current().design;
    let plan = || over_budget(&named, (project, design), block.len(), &required);
    match engine {
        Engine::Codex => Err(LeaseWriteError::new(
            "OAH_DESIGN_CODEX_REFERENCE_PROFILE_PENDING",
            format!(
                "task {task}: {}. Codex has no qualified reference-read profile yet (its pinned CLI reports no observed reads), so a design that needs original references is not sent to it; nothing was launched. Run this design with Claude, or split it so the whole text fits the brief",
                plan()
            ),
        )),
        Engine::Claude if cfg!(windows) => Err(LeaseWriteError::new(
            PRIVACY_CODE,
            format!(
                "task {task}: {}. Reference delivery is unsupported(windows-process-profile-pending) on native Windows until its process profile is qualified; nothing was launched",
                plan()
            ),
        )),
        Engine::Claude => Ok(()),
    }
}

fn revision_ref(info: &RevisionInfo) -> Value {
    json!({"revision": u32::try_from(&info.revision).expect("revision"), "digest": info.digest})
}

fn part_order(info: &RevisionInfo) -> impl Iterator<Item = &str> {
    std::iter::once("design").chain(
        info.parts
            .keys()
            .map(String::as_str)
            .filter(|name| *name != "design"),
    )
}

fn refused(task: &str, reason: String) -> LeaseWriteError {
    LeaseWriteError::new(
        PRIVACY_CODE,
        format!(
            "task {task}: the design cannot be delivered because {reason}; nothing was launched"
        ),
    )
}
