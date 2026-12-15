mod readout;

use std::path::Path;
use std::time::SystemTime;

use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::design_records::{RecordSource, ResolvedDesign, WorktreeReader};
use crate::fsx::Fingerprint;
use crate::intent::python_repr;
use crate::packet_design::{self, PacketDesign};
use crate::paths::{Env, Project, ProjectKind, verify_lease_worktree};

use super::{
    Identity, Task, design_context, design_events, judge, python_space, repo_identity, task_basis,
};
use crate::lease_document::{
    DesignField, LeaseStart, LeaseWriteError, mutation,
    renew::{Event, StoredLease, raw_value, utf8},
    transaction, validation,
};

pub(in crate::lease_document) struct StartDraft<'a> {
    revision: u32,
    digest: &'a str,
    reason: &'a str,
}

pub(in crate::lease_document) fn start_draft<'a>(
    request: &LeaseStart<'a>,
) -> Result<Option<StartDraft<'a>>, LeaseWriteError> {
    match (
        request.draft_revision,
        request.draft_digest,
        request.draft_reason,
    ) {
        (None, None, None) => Ok(None),
        (Some(revision), Some(digest), Some(reason)) => {
            if !(1..=999_999_999).contains(&revision) {
                return Err(error(
                    "OAH_DESIGN_ID_INVALID",
                    format!("draft revision {revision}: use a whole number from 1"),
                ));
            }
            if !validation::digest(digest.as_bytes()) {
                return Err(error(
                    "OAH_DESIGN_ID_INVALID",
                    format!(
                        "draft digest {}: use the sha256:<64 hex> digest that oah design status or show printed",
                        python_repr(digest)
                    ),
                ));
            }
            let reason = reason.trim_matches(python_space);
            if reason.is_empty()
                || reason.chars().count() > 200
                || reason.bytes().any(|b| b.is_ascii_control())
            {
                return Err(error(
                    "OAH_DESIGN_INPUT_INVALID",
                    "give the draft reason as one line of up to 200 characters, without tabs, control characters or characters UTF-8 cannot store",
                ));
            }
            Ok(Some(StartDraft {
                revision: revision as u32,
                digest,
                reason,
            }))
        }
        _ => Err(error(
            "OAH_DESIGN_INPUT_INVALID",
            "--draft-revision, --draft-digest and --draft-reason go together, with --packet; give all three",
        )),
    }
}

pub(in crate::lease_document) fn has_design_section(packet: &str) -> bool {
    !matches!(packet_design::parse_section(packet), Ok(None))
}

pub(in crate::lease_document) struct StartInputs<'a, 'record, 'raw> {
    pub project: &'a Project,
    pub task: &'a str,
    pub agent: &'a str,
    pub source: &'a str,
    pub section: Option<&'a PacketDesign>,
    pub worktree_section: bool,
    pub head_section: bool,
    pub locked: Option<&'a StoredLease<'record, 'raw>>,
    pub scope: &'a [String],
    pub gates: &'a [String],
    pub intent: Option<&'a RawValue>,
    pub draft: Option<&'a StartDraft<'a>>,
    pub head: Option<&'a str>,
}

#[derive(Default)]
pub(in crate::lease_document) struct StartDesign {
    fields: Event,
    output: Option<readout::Readout>,
    pub warnings: Vec<String>,
}

impl StartDesign {
    pub(in crate::lease_document) fn record(&self) -> Option<&RawValue> {
        self.fields.get("design").map(Box::as_ref)
    }

    pub(in crate::lease_document) fn event(&mut self, event: &mut Event) {
        event.append(&mut self.fields);
    }

    pub(in crate::lease_document) fn context(&self) -> Option<&RawValue> {
        self.output.as_ref().map(|output| output.json.as_ref())
    }

    pub(in crate::lease_document) fn add_readout(&self, line: &mut String, task: &str) {
        if let Some(output) = &self.output {
            output.append_to(line, task);
        }
    }
}

pub(in crate::lease_document) fn for_start(
    env: &Env,
    input: StartInputs<'_, '_, '_>,
) -> Result<StartDesign, LeaseWriteError> {
    let state = transaction::lease_root(input.project)?;
    let history = design_events::read(state, input.task.as_bytes());
    let origin = |code, detail: &str| {
        let StartInputs {
            task,
            agent,
            source,
            ..
        } = input;
        error(
            code,
            format!(
                "task {task} follows a design ({detail}), and nothing names its design here, so the lease would not be bound to it; nothing was changed. Restore the packet's ## Design section (oah packet design {task}), commit it and run oah start --task {task} --agent {agent} --packet {source}"
            ),
        )
    };
    let required = |detail: &str| origin("OAH_DESIGN_BINDING_REQUIRED", detail);
    if input.section.is_none() {
        if input.worktree_section {
            return Err(required("its packet has a ## Design section"));
        }
        if input.head_section {
            return Err(required(&format!(
                "the packet committed at HEAD ({}) has a ## Design section",
                input.source
            )));
        }
    }
    let history = history.map_err(|kind| error("OAH_DESIGN_ORIGIN_UNKNOWN", format!(
        "whether task {} follows a design is unknown (the event log cannot be read ({kind})); nothing was changed. Repair the state folder, then retry",
        input.task
    )))?;
    if let Some(problem) = &history.problem {
        return Err(origin("OAH_DESIGN_ORIGIN_INVALID", problem));
    }
    let Some(section) = input.section else {
        if !history.origins.is_empty() {
            return Err(required(&format!(
                "its events record a design ({})",
                history.origins.join(", ")
            )));
        }
        if input
            .locked
            .is_some_and(|lease| !matches!(lease.record.design, DesignField::Absent))
        {
            return Err(required("its lease records a design"));
        }
        return Ok(StartDesign::default());
    };
    let ProjectKind::Git { common_dir } = &input.project.kind else {
        unreachable!("lease project is Git")
    };
    let repo = repo_identity(common_dir).ok_or_else(|| {
        error(
            "OAH_DESIGN_FRESHNESS_UNKNOWN",
            format!(
                "the repository of {} cannot be identified",
                input.project.root.display()
            ),
        )
    })?;
    let (root, head) = if let Some(lease) = input.locked {
        let worktree = lease.text("worktree");
        let root = Path::new(utf8(&worktree)?).to_path_buf();
        if !root.is_absolute() || verify_lease_worktree(env, &root, common_dir).is_err() {
            return Err(error(
                "OAH_DESIGN_FRESHNESS_UNKNOWN",
                "the recorded worktree cannot be verified against this repository",
            ));
        }
        let head = lease
            .value("head_at_start")
            .and_then(|raw| serde_json::from_str::<String>(raw).ok());
        (root, head)
    } else {
        (input.project.root.clone(), input.head.map(str::to_owned))
    };
    let (identity, previous, resumed) = instance(&input, history, repo)?;
    let intent: Option<Value> = input
        .intent
        .map(|value| serde_json::from_str(value.get()))
        .transpose()
        .map_err(|_| unsupported("the intent cannot be represented in the design task inputs"))?;
    if intent
        .as_ref()
        .is_some_and(|binding| !binding["revision"].is_u64())
    {
        return Err(unsupported(
            "the intent revision cannot be represented in the design task inputs",
        ));
    }
    let basis = task_basis(
        &identity,
        &section.uid,
        &section.design,
        &intent.unwrap_or_else(|| json!({})),
        input.scope,
        input.gates,
    );
    design_context::with_context(
        env,
        &root,
        state,
        &section.project,
        &section.design,
        |resolved, reader, edited, page_state, wiki| {
            bind(
                &input,
                section,
                resolved,
                (edited, page_state),
                &identity,
                &basis,
                previous.as_ref(),
            )
            .map(|mut bound| {
                if input
                    .locked
                    .is_none_or(|lease| lease.value("design").is_none())
                {
                    bound.fields.insert(
                        "design_output_baseline",
                        raw_value(&output_baseline(reader, wiki, section, head.as_deref())),
                    );
                }
                if let Some(resumed) = &resumed {
                    bound.fields.insert("resume_from", raw_value(resumed));
                }
                bound
            })
        },
    )
    .map_err(|(verdict, reason)| judgment_error(&input, section, verdict, &reason, None))?
}

fn instance(
    input: &StartInputs<'_, '_, '_>,
    history: design_events::History,
    repo: String,
) -> Result<(Identity, Option<Value>, Option<Value>), LeaseWriteError> {
    let mut resumed = None;
    let previous = if let Some(lease) = input.locked {
        if matches!(lease.record.design, DesignField::Invalid(_)) {
            return Err(error(
                "OAH_DESIGN_RECORD_INVALID",
                "the stored design record is invalid evidence (its original bytes are kept); release the lease and start the task again",
            ));
        }
        let epoch = lease.text("id");
        lease
            .value("design")
            .map(serde_json::from_str)
            .transpose()
            .map_err(|_| {
                unsupported("the stored design record cannot be represented as JSON text")
            })?
            .or_else(|| {
                (history
                    .epoch
                    .as_ref()
                    .and_then(Value::as_str)
                    .map(str::as_bytes)
                    == Some(epoch.as_ref()))
                .then_some(history.current_record)
                .flatten()
            })
    } else if let Some(("expired", end)) = history.ended.as_ref() {
        if let Some(record) = &history.current_record {
            resumed = Some(json!({
                "expired_lease_id": history.epoch, "expired_event_transaction": end,
                "prior_record_digest": super::canonical_digest(record.clone())
            }));
        }
        history.current_record
    } else {
        None
    };
    let saved = previous
        .as_ref()
        .map(|record| &record["task_identity"])
        .or_else(|| {
            (input.locked.is_none() && !matches!(history.ended, Some(("finished" | "released", _))))
                .then_some(history.identity.as_ref())
                .flatten()
                .filter(|identity| identity["repo_common_identity"] == repo)
        });
    let identity = if let Some(saved) = saved {
        let identity: Identity =
            serde_json::from_value(saved.clone()).expect("validated task identity");
        if identity.repo_common_identity != repo || identity.task_id != input.task {
            return Err(error(
                "OAH_DESIGN_RECORD_INVALID",
                "the stored design record names another repository or task",
            ));
        }
        identity
    } else {
        Identity {
            repo_common_identity: repo,
            task_id: input.task.to_owned(),
            task_instance_id: mutation::transaction_id()?,
        }
    };
    Ok((identity, previous, resumed))
}

fn bind(
    input: &StartInputs<'_, '_, '_>,
    section: &PacketDesign,
    context: &ResolvedDesign<'_>,
    page: (Option<String>, &'static str),
    identity: &Identity,
    basis: &str,
    previous: Option<&Value>,
) -> Result<StartDesign, LeaseWriteError> {
    let history = &context.record;
    let PacketDesign {
        project,
        design,
        uid,
        revision,
        digest,
    } = section;
    if *uid != history.project.uid {
        return Err(error(
            "OAH_DESIGN_BINDING_INVALID",
            format!(
                "the packet names {project} with project uid {uid}, but {project} here has uid {}: another project with the same ID. Rewrite the packet's Design section from this repository's design with oah packet design <task>",
                history.project.uid
            ),
        ));
    }
    if history
        .revision(&(*revision).into())
        .is_none_or(|info| info.digest != *digest)
    {
        return Err(error(
            "OAH_DESIGN_BINDING_INVALID",
            format!(
                "revision {revision} with digest {digest} is not in the history of {project}/{design}; rewrite the Design section with oah packet design <task>"
            ),
        ));
    }
    let Some(accepted) = history.accepted() else {
        return Err(error(
            "OAH_DESIGN_NOT_ACCEPTED",
            format!(
                "{project}/{design} has no accepted revision; accept the revision the task implements (oah design accept {project} {design} --revision {revision} --digest {digest} --reason <who approved it>) first"
            ),
        ));
    };
    let accepted_revision = u32::try_from(&accepted.revision)
        .map_err(|_| unsupported("the accepted design revision is outside the start profile"))?;
    let working = history.current();
    let accepted_ref = json!({"revision": accepted_revision, "digest": accepted.digest});
    let working_revision = u32::try_from(&working.revision)
        .map_err(|_| unsupported("the working design revision is outside the start profile"))?;
    let working_ref = json!({"revision": working_revision, "digest": working.digest});
    let mut output = StartDesign::default();
    let draft_ack = if let Some(draft) = input.draft {
        if working.revision <= accepted.revision {
            output.warnings.push("OAH_DESIGN_DRAFT_UNUSED: there is no newer draft than the accepted revision, so the draft acknowledgment was not recorded".to_owned());
            None
        } else if working.revision != draft.revision.into() || working.digest != draft.digest {
            return Err(error(
                "OAH_DESIGN_CHANGED",
                format!(
                    "the newest revision is r{} {}, not the r{} {} you read; read it again with oah design task {}",
                    working.revision, working.digest, draft.revision, draft.digest, input.task
                ),
            ));
        } else {
            let authority = input.locked.map(|lease| -> Result<Value, LeaseWriteError> {
                let generation = lease.value("generation").unwrap_or("0").trim_start_matches('-')
                    .parse::<u64>().map_err(|_| unsupported("the lease generation cannot be represented in the draft acknowledgment"))?;
                Ok(json!({
                    "lease_id": utf8(&lease.text("id"))?, "generation": generation,
                    "expires_at": utf8(&lease.text("expires_at"))?, "worktree": utf8(&lease.text("worktree"))?,
                    "task_instance_id": lease.value("design").and(previous).map(|record| &record["task_identity"]["task_instance_id"])
                }))
            }).transpose()?;
            Some(json!({
                "kind": "draft", "to": accepted_ref, "from": null, "basis": basis,
                "viewed": {"accepted": accepted_ref, "working": working_ref},
                "reason": draft.reason, "actor": input.agent, "at": mutation::timestamp(SystemTime::now())?,
                "decision_id": &mutation::transaction_id()?[..16], "authority": authority
            }))
        }
    } else {
        None
    };
    let binding = json!({"project": project, "uid": uid, "design": design, "revision": accepted_revision, "digest": accepted.digest});
    let packet = json!({"project": project, "uid": uid, "design": design, "revision": revision, "digest": digest});
    let build = || {
        json!({
            "version": 2, "task_identity": identity, "basis": basis, "binding": binding, "carried": [], "draft_ack": null
        })
    };
    let old_revision = if let Some(old) = previous {
        let old = &old["binding"];
        if old["project"] != *project || old["uid"] != *uid || old["design"] != *design {
            return Err(error(
                "OAH_DESIGN_SOURCE_MISMATCH",
                format!(
                    "this task follows {}/{}, and the packet names {project}/{design}; a task follows one design. Restore the packet's Design section, or start another task for the other design",
                    string(old, "project"),
                    string(old, "design")
                ),
            ));
        }
        old["revision"].as_u64()
    } else {
        None
    };
    let (mut record, action) = if old_revision.is_none_or(|old| u64::from(*revision) > old) {
        if *revision > accepted_revision {
            return Err(error(
                "OAH_DESIGN_NOT_ACCEPTED",
                format!(
                    "the packet names revision {revision}, a draft; the accepted revision is {accepted_revision}. Accept revision {revision} first, or rewrite the Design section to the accepted revision with oah packet design <task>"
                ),
            ));
        }
        if *revision < accepted_revision {
            return Err(error(
                "OAH_DESIGN_PACKET_STALE",
                format!(
                    "the packet was written from revision {revision}, but revision {accepted_revision} is accepted. Rewrite the Design section with oah packet design <task> (and raise the intent Revision if the requirements changed), commit, then start again"
                ),
            ));
        }
        (
            build(),
            if previous.is_some() {
                "rebound"
            } else {
                "bound"
            },
        )
    } else {
        let old = previous.expect("existing design with a revision");
        let carries = old["carried"]
            .as_array()
            .expect("validated carried decisions");
        let packet_ref = json!({"revision": revision, "digest": digest});
        let holds = old["binding"] == packet
            || carries
                .iter()
                .any(|item| item["basis"] == old["basis"] && item["from"] == packet_ref);
        if !holds || old_revision != Some(u64::from(accepted_revision)) {
            return Err(error(
                "OAH_DESIGN_PACKET_STALE",
                format!(
                    "the packet names revision {revision}, which is not this task's binding (r{}) or one carried to it, while revision {accepted_revision} is accepted. Record that the change does not affect the task with oah design carry, or rewrite the Design section with oah packet design <task>, commit and start again",
                    old_revision.expect("existing revision")
                ),
            ));
        }
        if old["basis"] == basis {
            (old.clone(), "kept")
        } else {
            output.warnings.push("OAH_DESIGN_TASK_INPUTS_CHANGED: the task's intent, scope or gates changed, so earlier carries and the draft acknowledgment no longer apply; evidence made for the old inputs stops counting".to_owned());
            let mut rebased = build();
            rebased["binding"] = old["binding"].clone();
            (rebased, "rebased")
        }
    };
    if let Some(draft_ack) = draft_ack {
        record["draft_ack"] = draft_ack;
    }
    let record_raw = raw_value(&record);
    if super::super::status_render::StatusJson::from_value(&record)
        .is_none_or(|public| public.compact_size() > 64 * 1024)
    {
        return Err(error(
            "OAH_DESIGN_RECORD_FULL",
            format!(
                "the design record of task {} would exceed its 65536-byte or 64-decision bound; nothing was changed. Finish the task, or rebind it to the accepted revision with oah start --packet (a rebind starts a new evidence set)",
                input.task
            ),
        ));
    }
    let task: Task = serde_json::from_value(record.clone()).expect("constructed design record");
    let (verdict, reason) = judge(&task, context, page.0);
    if verdict != "current" {
        return Err(judgment_error(
            input,
            section,
            verdict,
            &reason,
            Some(context),
        ));
    }
    output.output = Some(readout::render(
        input.task,
        action,
        &record,
        context,
        page.1,
        &accepted_ref,
        &working_ref,
    )?);
    output.fields = Event::from([
        ("design", record_raw),
        ("design_schema", raw_value(&2)),
        ("design_action", raw_value(action)),
        ("design_packet", raw_value(&packet)),
        ("task_basis_digest", raw_value(basis)),
    ]);
    if let Some(previous) = previous {
        if input
            .locked
            .and_then(|lease| lease.value("design"))
            .is_some()
            && *previous != record
        {
            output.fields.insert("old_design", raw_value(previous));
        }
        if previous["basis"] != basis {
            output
                .fields
                .insert("old_task_basis_digest", raw_value(&previous["basis"]));
        }
    }
    Ok(output)
}

fn string<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().unwrap_or_default()
}

fn judgment_error(
    input: &StartInputs<'_, '_, '_>,
    section: &PacketDesign,
    verdict: &str,
    reason: &str,
    context: Option<&ResolvedDesign<'_>>,
) -> LeaseWriteError {
    let PacketDesign {
        project,
        design,
        revision,
        digest,
        ..
    } = section;
    let task = input.task;
    let (code, step) = match verdict {
        "needs-review" => {
            let working = context.expect("draft context").record.current();
            ("OAH_DESIGN_NEEDS_REVIEW", format!(
                "read the newer draft with oah design show {project} {design} --revision {0}; if it does not change this task, start again with --draft-revision {0} --draft-digest {1} --draft-reason \"<why>\"; otherwise accept it, rewrite the Design section with oah packet design <task>, commit and start again",
                working.revision, working.digest
            ))
        }
        "invalid" => ("OAH_DESIGN_BINDING_INVALID", format!("restore the design records from git, or bind the right design with oah packet design {task} and oah start --packet")),
        "missing" => ("OAH_DESIGN_NOT_FOUND", format!("restore the design, or bind an existing one with oah packet design {task}")),
        "stale" => ("OAH_DESIGN_CONTEXT_STALE", format!("read the change with oah design task {task}, then carry or rebind the design")),
        "edited" => ("OAH_DESIGN_UNREGISTERED_EDIT", format!(
            "register the page edit with oah design save {project} {design} --from-wiki --expect-revision <N> --expect-digest <digest> --reason <why> on the authority branch (then accept and carry or rebind), or delete the page and run oah design reconcile to discard it; in another worktree, restore the page with git checkout -- <page>"
        )),
        _ => (if reason.starts_with("an interrupted design write is pending") {
            "OAH_DESIGN_RECOVERY_PENDING"
        } else { "OAH_DESIGN_FRESHNESS_UNKNOWN" }, "make the authority branch and the state folder readable (or run oah design recover when a write is pending), then retry".to_owned()),
    };
    let named = if let Some(accepted) = context.and_then(|ctx| ctx.record.accepted()) {
        format!(
            "DESIGN {project}/{design}@r{} {}",
            accepted.revision, accepted.digest
        )
    } else if context.is_some() {
        format!("DESIGN {project}/{design}@r{revision} {digest}")
    } else {
        format!("task {task}")
    };
    error(
        code,
        format!("{named} is {verdict}: {reason}; this lease cannot bind. Next: {step}"),
    )
}

fn output_baseline(
    reader: &WorktreeReader,
    wiki: &str,
    binding: &PacketDesign,
    head: Option<&str>,
) -> Value {
    let project = &binding.project;
    let path = format!("{wiki}/designs/{project}.md");
    let (Ok(record), Ok(page)) = (
        reader.read(&format!(".oah/designs/{project}/project.json")),
        reader.read_page(&path),
    ) else {
        return json!({"version": 1, "reliable": false, "problem": "StorageError"});
    };
    let (state, tail, eol) = match page.as_deref() {
        None => ("missing", "", "\n"),
        Some(bytes) => project_page(bytes),
    };
    let sha = |data: &[u8]| Fingerprint::of(data).to_hex();
    json!({
        "version": 1, "reliable": matches!(state, "missing" | "marked"), "project_uid": binding.uid,
        "project": project, "design": binding.design, "project_json_sha256": record.as_deref().map(sha),
        "wiki_dir": wiki, "head_at_start": head, "project_page": {
            "state": state, "sha256": page.as_deref().map(sha), "tail_bytes": tail.len(),
            "tail_sha256": sha(tail.as_bytes()), "eol": eol
        }
    })
}

fn project_page(bytes: &[u8]) -> (&'static str, &str, &'static str) {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return ("foreign", "", "\n");
    };
    if crate::review::frontmatter::parse_frontmatter(
        text.trim_start_matches('\u{feff}')
            .replace("\r\n", "\n")
            .as_str(),
    )
    .get("oah")
    .is_none_or(|value| value != "design-project")
    {
        return ("foreign", "", "\n");
    }
    let eol = if text
        .find('\n')
        .is_some_and(|n| text.as_bytes().get(n.wrapping_sub(1)) == Some(&b'\r'))
    {
        "\r\n"
    } else {
        "\n"
    };
    let mut begin = false;
    let mut tail = None;
    let mut offset = 0;
    let mut fence = None::<(char, usize)>;
    for line in text.split_inclusive('\n') {
        offset += line.len();
        let candidate = line.trim_end_matches(python_space).trim_start_matches(' ');
        let clock = candidate
            .chars()
            .next()
            .filter(|ch| matches!(ch, '`' | '~'));
        if let Some(ch) = clock {
            let count = candidate.chars().take_while(|item| *item == ch).count();
            if line.len() - line.trim_start_matches(' ').len() < 4 {
                match fence {
                    Some((mark, width))
                        if ch == mark && count >= width && candidate[count..].trim().is_empty() =>
                    {
                        fence = None
                    }
                    None if count >= 3 => fence = Some((ch, count)),
                    _ => {}
                }
            }
        }
        if fence.is_some() {
            continue;
        }
        match line.trim_end_matches(python_space) {
            "<!-- OAH:DESIGN_LIST:BEGIN -->" if !begin => begin = true,
            "<!-- OAH:DESIGN_LIST:END -->" if begin && tail.is_none() => {
                tail = Some(&text[offset..])
            }
            "<!-- OAH:DESIGN_LIST:BEGIN -->" | "<!-- OAH:DESIGN_LIST:END -->" => {
                return ("unreadable", "", eol);
            }
            _ => {}
        }
    }
    tail.map_or(("unreadable", "", eol), |tail| ("marked", tail, eol))
}

fn error(code: &'static str, message: impl Into<String>) -> LeaseWriteError {
    LeaseWriteError::new(code, message)
}

fn unsupported(message: &str) -> LeaseWriteError {
    error("OAH_STATE_UNSUPPORTED", message)
}
