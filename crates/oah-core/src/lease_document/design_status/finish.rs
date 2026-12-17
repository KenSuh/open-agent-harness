use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Value, json};

use super::{
    DesignOutputReport, Judgment, canonical_digest, design_events, gate_design_key,
    has_design_section, held_bindings, lease_design_outputs, plain_path, required, unknown,
};
use crate::intent::{read::read_only_env, read_source, source_path};
use crate::lease_document::{
    DesignField, LeaseDocumentV1, LeaseStatusEntry, LeaseWriteError, renew::utf8,
    start::baseline::Git, validation,
};
use crate::packet_design::parse_section;
use crate::paths::{Env, verify_lease_worktree};

const CHANGED: &str = "OAH_DESIGN_CHANGED";
const RECORD_INVALID: &str = "OAH_DESIGN_RECORD_INVALID";
const INPUTS_CHANGED: &str = "OAH_DESIGN_TASK_INPUTS_CHANGED";

/// The captured task binding that the finish transaction must compare with the live binding.
#[derive(Debug)]
pub struct FinishDesignCheck {
    common_dir: PathBuf,
    state: PathBuf,
    record: Value,
    working: Value,
}

pub(crate) struct FinishDesignHistory(Result<design_events::History, &'static str>);

impl FinishDesignHistory {
    pub(crate) fn read(state: &Path, task: &str) -> Self {
        Self(design_events::read(state, task.as_bytes()))
    }

    pub(crate) fn unchanged(&self, state: &Path, task: &str) -> bool {
        self.0.is_ok() && self.0 == Self::read(state, task).0
    }
}

/// The contents of a finish event's `design_report` member.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct FinishDesignReport {
    pub version: u8,
    pub state: &'static str,
    pub fingerprint: String,
    pub evidence_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outputs: Option<DesignOutputReport>,
}

/// Check Design before running finish's gates. A lease with no Design origin returns `None`.
/// The caller checks the Intent return first and handles the lease's ownership and generation.
pub fn check_finish_design(
    env: &Env,
    common_dir: &Path,
    state: &Path,
    document: &LeaseDocumentV1<'_>,
    lease: &LeaseStatusEntry<'_, '_>,
) -> Result<Option<FinishDesignCheck>, LeaseWriteError> {
    let env = read_only_env(env);
    let Some(checked) = current_design(&env, common_dir, state, document, lease, || {
        packet_origin(&env, common_dir, lease)
    })?
    else {
        return Ok(None);
    };
    check_packet(lease, &checked.record)?;
    Ok(Some(FinishDesignCheck {
        common_dir: common_dir.to_owned(),
        state: state.to_owned(),
        record: checked.record,
        working: checked.working,
    }))
}

impl FinishDesignCheck {
    pub(crate) fn record(&self) -> &Value {
        &self.record
    }

    pub(crate) fn prepared_report(
        &self,
        outputs: Option<DesignOutputReport>,
    ) -> FinishDesignReport {
        finish_report(&self.record, &self.working, outputs)
    }

    pub(crate) fn validate_live(
        &self,
        live: &LeaseStatusEntry<'_, '_>,
    ) -> Result<(), LeaseWriteError> {
        if live.stale {
            return Err(refusal(
                live,
                Some(&self.record),
                None,
                required(
                    "the task's execution lease expired; resume it before using design authority",
                ),
                Some(CHANGED),
            ));
        }
        Ok(())
    }

    /// Recheck under the finish transaction's existing lock, after checking the live lease's
    /// generation, ownership and Intent. Pass the preliminary output report and a callback
    /// that inventories changed paths again under that lock. Return `Ok(None)` from the
    /// callback to omit output accounting. Neither Design check acquires a lock or writes state.
    pub fn check_locked(
        &self,
        env: &Env,
        document: &LeaseDocumentV1<'_>,
        live: &LeaseStatusEntry<'_, '_>,
        preliminary: Option<&DesignOutputReport>,
        changed_paths: impl FnOnce() -> Result<Option<Vec<String>>, LeaseWriteError>,
    ) -> Result<FinishDesignReport, LeaseWriteError> {
        let env = read_only_env(env);
        let task = utf8(&live.record.task)?;
        let checked = current_design(&env, &self.common_dir, &self.state, document, live, || None)?
            .ok_or_else(|| {
                refusal(
                    live,
                    None,
                    None,
                    required("its lease recorded a design"),
                    None,
                )
            })?;
        if checked.record != self.record {
            return Err(LeaseWriteError::new(
                CHANGED,
                format!(
                    "the design record of task {task} changed during finish; the lease stays open. Run oah finish again"
                ),
            ));
        }
        let outputs = match changed_paths()? {
            Some(paths) => lease_design_outputs(&env, &self.state, document, live.record, &paths)?,
            None => None,
        };
        if let (Some(outputs), Some(preliminary)) = (&outputs, preliminary)
            && outputs != preliminary
        {
            return Err(LeaseWriteError::new(
                CHANGED,
                format!(
                    "the design outputs of task {task} changed during finish (a file was added, changed or became unreadable); the lease stays open. Run oah finish again"
                ),
            ));
        }
        Ok(finish_report(&checked.record, &checked.working, outputs))
    }
}

fn finish_report(
    record: &Value,
    working: &Value,
    outputs: Option<DesignOutputReport>,
) -> FinishDesignReport {
    let binding = &record["binding"];
    FinishDesignReport {
        version: 1,
        state: "current",
        evidence_key: gate_design_key(record, binding),
        fingerprint: canonical_digest(json!({
            "state": "current", "task": record,
            "accepted": {"revision": binding["revision"], "digest": binding["digest"]},
            "working": working,
        })),
        outputs,
    }
}

struct CurrentDesign {
    record: Value,
    working: Value,
}

fn current_design(
    env: &Env,
    common_dir: &Path,
    state: &Path,
    document: &LeaseDocumentV1<'_>,
    lease: &LeaseStatusEntry<'_, '_>,
    origin: impl FnOnce() -> Option<Judgment>,
) -> Result<Option<CurrentDesign>, LeaseWriteError> {
    let mut working = None;
    let (judgment, code) =
        lease.design_decision(env, common_dir, state, document, origin, |resolved, _| {
            let current = resolved.record.current();
            working = Some((current.revision.to_string(), current.digest.clone()));
        });
    if judgment.0 == "unbound" {
        return Ok(None);
    }
    let record = match &lease.record.design {
        DesignField::Valid { span } => document
            .raw
            .and_then(|raw| raw.get(span.clone()))
            .and_then(|raw| serde_json::from_slice::<Value>(raw).ok())
            .and_then(|mut record| design_events::record(&mut record).ok().map(|()| record)),
        _ => None,
    };
    if judgment.0 != "current" {
        let bound = record.as_ref().filter(|_| {
            !matches!(
                code,
                Some("OAH_DESIGN_ORIGIN_UNKNOWN" | "OAH_DESIGN_ORIGIN_INVALID")
            )
        });
        return Err(refusal(lease, bound, working.as_ref(), judgment, code));
    }
    let record = record.ok_or_else(|| {
        LeaseWriteError::new(
            RECORD_INVALID,
            "the Design binding cannot be read from the captured lease",
        )
    })?;
    let (revision, digest) = working.expect("current Design has a context");
    let working = json!({
        "revision": revision.parse::<u32>().expect("current or acknowledged revision"),
        "digest": digest,
    });
    Ok(Some(CurrentDesign { record, working }))
}

fn packet_origin(
    env: &Env,
    common_dir: &Path,
    lease: &LeaseStatusEntry<'_, '_>,
) -> Option<Judgment> {
    let worktree = lease.worktree();
    let task = utf8(&lease.record.task)
        .ok()
        .filter(|_| validation::task_id(&lease.record.task));
    let (Ok(worktree), Some(task), Ok(intent)) = (utf8(&worktree), task, lease.intent_binding())
    else {
        return Some(unknown("the task's packet path cannot be verified"));
    };
    let root = Path::new(worktree);
    let source = intent.map_or_else(|| format!(".oah/tasks/{task}/PACKET.md"), |i| i.source);
    if !root.is_absolute() || verify_lease_worktree(env, root, common_dir).is_err() {
        return Some(unknown(
            "the recorded worktree cannot be verified against this repository",
        ));
    }
    if !plain_path(root, Path::new(&source)) {
        return Some(unknown(
            "the task's packet path is not a verified worktree path",
        ));
    }
    if read_source(&root.join(&source)).is_ok_and(|text| has_design_section(&text)) {
        return Some(required("its packet has a ## Design section"));
    }
    let object = format!("HEAD:{source}");
    let out = match Git::new(env)
        .and_then(|git| git.run(root, &["cat-file", "blob", &object], 1024 * 1024))
    {
        Ok(out) => out,
        Err(_) => return Some(unknown("the committed task packet cannot be checked")),
    };
    (out.status.success() && has_design_section(&String::from_utf8_lossy(&out.stdout))).then(|| {
        required(&format!(
            "the packet committed at HEAD ({source}) has a ## Design section"
        ))
    })
}

fn check_packet(lease: &LeaseStatusEntry<'_, '_>, record: &Value) -> Result<(), LeaseWriteError> {
    let Some(intent) = lease.intent_binding().map_err(|()| {
        LeaseWriteError::new(INPUTS_CHANGED, "the actual task intent cannot be checked")
    })?
    else {
        return Ok(());
    };
    let worktree = lease.worktree();
    let root = Path::new(utf8(&worktree)?);
    let source = Path::new(&intent.source);
    let section = plain_path(root, source)
        .then(|| source_path(source, root))
        .flatten()
        .and_then(|path| read_source(&path).ok())
        .and_then(|text| parse_section(&text).ok().flatten());
    let binding = &record["binding"];
    if let Some(s) = &section
        && binding["project"] == s.project
        && binding["uid"] == s.uid
        && binding["design"] == s.design
        && held_bindings(record)
            .any(|binding| binding["revision"] == s.revision && binding["digest"] == s.digest)
    {
        return Ok(());
    }
    let named = section.map_or_else(
        || "no valid design".into(),
        |s| {
            format!(
                "DESIGN {}/{}@r{} {}",
                s.project, s.design, s.revision, s.digest
            )
        },
    );
    let followed = binding_line(binding);
    let task = utf8(&lease.record.task)?;
    Err(LeaseWriteError::new(
        "OAH_DESIGN_SOURCE_MISMATCH",
        format!(
            "the bound packet {} names {named}, but task {task} follows {followed}; restore the packet's Design section, or rewrite it with oah packet design {task} and rebind with oah start --packet",
            intent.source
        ),
    ))
}

fn binding_line(binding: &Value) -> String {
    format!(
        "DESIGN {}/{}@r{} {}",
        text(binding, "project"),
        text(binding, "design"),
        binding["revision"],
        text(binding, "digest")
    )
}

fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().expect("validated Design record")
}

fn refusal(
    lease: &LeaseStatusEntry<'_, '_>,
    record: Option<&Value>,
    working: Option<&(String, String)>,
    (state, reason): Judgment,
    code: Option<&'static str>,
) -> LeaseWriteError {
    let task = String::from_utf8_lossy(&lease.record.task);
    let agent = lease.text_field("agent");
    let agent = String::from_utf8_lossy(&agent);
    let binding = record.map(|record| &record["binding"]);
    let named = binding.map_or_else(|| format!("task {task}"), binding_line);
    let code = code.unwrap_or(match state {
        "required" => "OAH_DESIGN_BINDING_REQUIRED",
        "needs-review" => "OAH_DESIGN_NEEDS_REVIEW",
        "stale" => "OAH_DESIGN_CONTEXT_STALE",
        "edited" => "OAH_DESIGN_UNREGISTERED_EDIT",
        "missing" => "OAH_DESIGN_NOT_FOUND",
        "unknown" if reason.starts_with("an interrupted design write is pending") => {
            "OAH_DESIGN_RECOVERY_PENDING"
        }
        "unknown" => "OAH_DESIGN_FRESHNESS_UNKNOWN",
        _ => "OAH_DESIGN_BINDING_INVALID",
    });
    let start = format!("oah start --task {task} --agent {agent} --packet <packet>");
    let next = match (state, code) {
        (_, INPUTS_CHANGED) => format!("the task's intent, scope or gates changed since its design was bound; bind them together again with {start} (earlier carries no longer apply)"),
        (_, RECORD_INVALID) => format!("the stored design record is invalid evidence (its original bytes are kept); release the lease and start the task again with {start}"),
        ("required", _) => format!("restore the packet's ## Design section (oah packet design {task}), commit it and bind it with {start}"),
        ("needs-review" | "stale", _) => {
            let change = if state == "needs-review" { "newer draft" } else { "change" };
            let working = working.map_or_else(|| "--revision <N> --digest <digest>".into(), |(revision, digest)|
                format!("--revision {revision} --digest {digest}")
            );
            format!("read the {change} with oah design task {task}; if it does not change this task, record that with oah design carry {task} --agent {agent} {working} --reason \"<why it does not change {task}>\"; otherwise accept the revision, rewrite the packet's Design section with oah packet design {task}, raise the intent Revision if the requirements changed, commit, then {start}")
        }
        ("edited", _) => {
            let (project, design) = binding.map_or(("<project>", "<design>"),
                |b| (text(b, "project"), text(b, "design")));
            format!("register the page edit with oah design save {project} {design} --from-wiki --expect-revision <N> --expect-digest <digest> --reason <why> on the authority branch (then accept and carry or rebind), or delete the page and run oah design reconcile to discard it; in another worktree, restore the page with git checkout -- <page>")
        }
        ("unknown", _) => "make the authority branch and the state folder readable (or run oah design recover when a write is pending), then retry".into(),
        ("missing", _) => format!("restore the design, or bind an existing one with oah packet design {task}"),
        _ => format!("restore the design records from git, or bind the right design with oah packet design {task} and oah start --packet"),
    };
    LeaseWriteError::new(
        code,
        format!("{named} is {state}: {reason}; the lease stays open. Next: {next}"),
    )
}
