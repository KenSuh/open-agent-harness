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
    accepted_ref: &Value,
    working_ref: &Value,
) -> Result<Readout, LeaseWriteError> {
    let binding = &record["binding"];
    let project = &context.record.project;
    let accepted_number = binding["revision"].as_u64().expect("binding revision");
    let accepted = context
        .record
        .revision(&accepted_number.into())
        .expect("verified acceptance");
    let working = context.record.current();
    let design = &working.design;
    let named = format!(
        "DESIGN {}/{design}@r{accepted_number} {}",
        project.id, accepted.digest
    );
    let instance = string(&record["task_identity"], "task_instance_id").to_owned();
    let mut header = format!(
        "<!-- OAH_DESIGN_CONTEXT:BEGIN -->\n## Design context\n- Bound: {named} (project {}, uid {}); state current\n- Accepted: r{accepted_number} {}\n",
        project.id, project.uid, accepted.digest
    );
    if working.revision != accepted.revision {
        writeln!(
            header,
            "- Working: r{} {} — a newer draft, not accepted; its parts follow the accepted ones",
            working.revision, working.digest
        )
        .unwrap();
        for info in context
            .record
            .chain()
            .iter()
            .rev()
            .filter(|info| info.revision > accepted.revision)
        {
            writeln!(header, "  - r{}: {}", info.revision, info.reason).unwrap();
        }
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
    for (role, info) in [("accepted", accepted), ("draft", working)] {
        if role == "draft" && working.revision == accepted.revision {
            continue;
        }
        for name in part_order(info) {
            let part_digest = &info.parts[name];
            let revision: u32 = (&info.revision).try_into().expect("profile revision");
            if role == "draft" && accepted.parts.get(name) == Some(part_digest) {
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
    let size = block.len();
    let inline = size <= LIMIT;
    let mut information = json!({
        "version": 2, "state": "current", "code": null, "task": record,
        "evidence_key": canonical_digest(json!({
            "version": 2, "task_identity": record["task_identity"], "task_basis_digest": record["basis"], "design_binding": binding
        })),
        "accepted": accepted_ref, "working": working_ref,
        "page_state": page_state, "source": source, "freshness": freshness,
        "fingerprint": canonical_digest(json!({"state": "current", "task": record, "accepted": accepted_ref, "working": working_ref})),
        "limit": LIMIT, "included": [], "shared": shared, "omitted": [], "block_bytes": size,
        "block_sha256": null, "delivered": false, "inline_complete": inline
    });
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
                let plan = over_budget(&named, (&project.id, design), size, &required);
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
    let json = raw_value(&json!({
        "state": "current", "delivered": false, "offered": block.is_some(), "block": block, "record": information, "plan": plan
    }));
    Ok(Readout {
        action,
        named,
        instance,
        block,
        plan,
        json,
    })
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
