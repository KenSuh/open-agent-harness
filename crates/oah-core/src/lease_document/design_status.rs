//! Read-only Design judgment for a captured, open lease (including an expired one).
mod carry;
mod design_context;
mod design_events;
mod dispatch;
mod finish;
#[cfg(test)]
mod finish_tests;
mod outputs;
mod packet;
mod project_plan;
mod public_read;
mod public_status;
mod start;
#[cfg(any(target_os = "macos", windows))]
mod task_blob;
mod task_run;
mod task_view;
#[cfg(test)]
mod tests;

pub use carry::{DesignCarryRequest, carry_design};
pub(crate) use dispatch::dispatch_design;
pub(crate) use finish::FinishDesignHistory;
pub use finish::{FinishDesignCheck, FinishDesignReport, check_finish_design};
pub use outputs::{
    DesignOutputReport, OrdinaryDesignOutput, VerifiedDesignOutput, lease_design_outputs,
};
pub use packet::{
    PacketDesignUpdate, choose_packet_design, publish_packet_link, rewrite_packet_design,
};
pub use project_plan::{
    DesignProjectAction, DesignProjectEdit, DesignProjectOperation, DesignProjectPlan,
    DesignProjectPlanError, DesignProjectRequest, DesignRevisionCommand, DesignRevisionRequest,
    plan_design_project, reconcile_design, recover_design, write_design_project,
    write_design_revision,
};
pub use public_read::{
    DesignContext, DesignDiagnostic, read_design_context, read_design_revision,
    read_skill_design_coverage,
};
pub(crate) use public_read::{SkillDesignSnapshot, read_skill_design_snapshot};
pub use public_status::read_design_status;
pub(super) use start::{
    StartDesign, StartDraft, StartInputs, for_start, has_design_section, start_draft,
};
#[cfg(any(target_os = "macos", windows))]
pub use task_blob::read_task_design_blob;
pub use task_run::read_task_design_run;
pub(crate) use task_run::{TransportView, replay_transport_lines};
pub use task_view::read_task_design;

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Component, Path};

use caseless::Caseless;
use serde::Deserialize;
use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization;

use super::{DOCUMENT_LIMIT, DesignField, LeaseDocumentV1, LeaseStatusEntry};
use crate::design_records::{DesignFreshness, ResolvedDesign};
use crate::fsx::{Fingerprint, links, open_regular};
use crate::intent::python_space;
use crate::paths::{Env, canonical_folder, verify_lease_worktree};

type Judgment = (&'static str, String);
type SelectionDesign = (bool, Option<(Value, String)>);

pub(crate) fn selection_design(
    env: &Env,
    common_dir: &Path,
    state: &Path,
    document: &LeaseDocumentV1<'_>,
    entry: &LeaseStatusEntry<'_, '_>,
) -> Result<SelectionDesign, String> {
    let mut coverage: Result<_, String> = Ok(None);
    let (judgment, _) = entry.design_decision(
        env,
        common_dir,
        state,
        document,
        || None,
        |resolved, _| {
            let Some(accepted) = resolved.record.accepted() else {
                return;
            };
            let info = resolved
                .record
                .revision(&accepted.revision)
                .expect("verified acceptance");
            if !info.parts.contains_key("coverage") {
                return;
            }
            coverage = (|| {
                let revision = u64::try_from(&accepted.revision).map_err(|_| {
                    "the accepted design revision exceeds the supported range".to_owned()
                })?;
                let text = design_context::part_text(resolved.source, info, "coverage")
                    .map_err(|error| error.to_string())?;
                Ok(Some((
                    json!({
                        "project": info.project, "design": info.design,
                        "revision": revision, "digest": accepted.digest,
                    }),
                    text,
                )))
            })();
        },
    );
    Ok((judgment.0 != "unbound", coverage?))
}

pub(crate) fn gate_design_keys(
    env: &Env,
    common_dir: &Path,
    root: &Path,
    state: &Path,
    document: &LeaseDocumentV1<'_>,
    task: &str,
    entry: Option<&LeaseStatusEntry<'_, '_>>,
) -> Option<BTreeSet<String>> {
    let reject = || Some(BTreeSet::new());
    let Some(entry) = entry else {
        return match design_events::read(state, task.as_bytes()) {
            Ok(history)
                if !history.has_record()
                    && history.origins.is_empty()
                    && history.problem.is_none() =>
            {
                None
            }
            Ok(history) if history.problem.is_none() => Some(
                finished_evidence_keys(env, common_dir, root, state, task, &history)
                    .unwrap_or_default(),
            ),
            _ => reject(),
        };
    };
    match entry.design_judgment(env, common_dir, state, document).0 {
        "unbound" => return None,
        "current" => {}
        _ => return reject(),
    }
    let worktree = entry.worktree();
    if std::str::from_utf8(&worktree).ok().map(Path::new) != Some(root) {
        return reject();
    }
    gate_design_record(document, entry)
        .map(|(_, keys)| keys)
        .or_else(reject)
}

pub(crate) fn gate_design_record(
    document: &LeaseDocumentV1<'_>,
    entry: &LeaseStatusEntry<'_, '_>,
) -> Option<(String, BTreeSet<String>)> {
    let DesignField::Valid { span } = &entry.record.design else {
        return None;
    };
    let record: Value = serde_json::from_slice(document.raw?.get(span.clone())?).ok()?;
    Some((
        gate_design_key(&record, &record["binding"]),
        evidence_keys(&record),
    ))
}

fn finished_evidence_keys(
    env: &Env,
    common_dir: &Path,
    root: &Path,
    state: &Path,
    name: &str,
    history: &design_events::History,
) -> Option<BTreeSet<String>> {
    let record = history.current_record.as_ref()?;
    let inputs = history.finished_inputs.as_ref()?;
    let task: Task = serde_json::from_value(record.clone()).ok()?;
    if task.task_identity.task_id != name
        || repo_identity(common_dir).as_deref() != Some(&task.task_identity.repo_common_identity)
        || inputs["worktree"].as_str().map(Path::new) != Some(root)
        || verify_lease_worktree(env, root, common_dir).is_err()
    {
        return None;
    }
    let intent = &inputs["intent"];
    let source = intent["source"].as_str()?;
    let revision_decimal = intent["revision"].as_u64()?.to_string();
    let acs = serde_json::from_value::<Vec<String>>(intent["acs"].clone()).ok()?;
    let binding = crate::intent::Binding {
        source,
        id: intent["id"].as_str()?,
        revision_decimal: &revision_decimal,
        digest: intent["digest"].as_str()?,
        acs: &acs,
    };
    if !plain_path(root, Path::new(source))
        || crate::intent::explain_binding(Some(binding), root)?.0 != "current"
        || basis_digest(&task, intent, &inputs["scope"], &inputs["gates"])? != task.basis
        || design_context::read(env, root, state, &task).0 != "current"
    {
        return None;
    }
    Some(evidence_keys(record))
}

fn evidence_keys(record: &Value) -> BTreeSet<String> {
    held_bindings(record)
        .map(|binding| gate_design_key(record, binding))
        .collect()
}

fn held_bindings(record: &Value) -> impl Iterator<Item = &Value> {
    std::iter::once(&record["binding"]).chain(
        record["carried"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|decision| decision["basis"] == record["basis"])
            .map(|decision| &decision["from"]),
    )
}

fn gate_design_key(record: &Value, reference: &Value) -> String {
    let binding = &record["binding"];
    canonical_digest(json!({
        "version": 2, "task_identity": record["task_identity"], "task_basis_digest": record["basis"],
        "design_binding": {"project": binding["project"], "uid": binding["uid"], "design": binding["design"],
            "revision": reference["revision"], "digest": reference["digest"]},
    }))
}

fn unknown(reason: impl Into<String>) -> Judgment {
    ("unknown", reason.into())
}

fn required(detail: &str) -> Judgment {
    (
        "required",
        format!("the task follows a design ({detail}) but has no design binding"),
    )
}

pub(crate) fn intent_design_line(
    env: &Env,
    common_dir: &Path,
    state: &Path,
    document: &LeaseDocumentV1<'_>,
    task: &str,
    entry: Option<&LeaseStatusEntry<'_, '_>>,
) -> Option<String> {
    let Some(entry) = entry else {
        let (verdict, reason) = match design_events::read(state, task.as_bytes()) {
            Err(kind) => unknown(format!(
                "whether this task follows a design is unknown: the event log cannot be read ({kind})"
            )),
            Ok(history) if history.has_record() => {
                return Some(
                    "design=unknown (closed design records are outside the native profile)".into(),
                );
            }
            Ok(history) => match history.problem {
                Some(problem) => required(&problem),
                None if !history.origins.is_empty() => required(&format!(
                    "its events record a design ({})",
                    history.origins.join(", ")
                )),
                None => return None,
            },
        };
        return design_line(verdict, &reason, "no design binding");
    };
    let (verdict, reason) = entry.design_judgment(env, common_dir, state, document);
    let named = match &entry.record.design {
        DesignField::Valid { span } => document
            .raw
            .and_then(|raw| raw.get(span.clone()))
            .and_then(|raw| serde_json::from_slice::<Task>(raw).ok())
            .map(|task| {
                let b = task.binding;
                format!(
                    "DESIGN {}/{}@r{} {}",
                    b.project, b.design, b.revision, b.digest
                )
            }),
        _ => None,
    };
    let named = if reason.starts_with("whether this task follows a design is unknown:")
        || reason.contains("but has no design binding")
    {
        None
    } else {
        named
    };
    design_line(
        verdict,
        &reason,
        named.as_deref().unwrap_or("no design binding"),
    )
}

fn design_line(verdict: &str, reason: &str, named: &str) -> Option<String> {
    match verdict {
        "unbound" => None,
        "unknown" => {
            let code = if reason.starts_with("whether this task follows a design is unknown:") {
                "OAH_DESIGN_ORIGIN_UNKNOWN"
            } else if reason.starts_with("an interrupted design write is pending") {
                "OAH_DESIGN_RECOVERY_PENDING"
            } else {
                "OAH_DESIGN_FRESHNESS_UNKNOWN"
            };
            Some(format!(
                "design=unknown {named} code={code}: {reason}; next: make the authority branch and the state folder readable (or run oah design recover when a write is pending), then retry"
            ))
        }
        _ => Some(format!("design={verdict} {named}")),
    }
}

impl LeaseStatusEntry<'_, '_> {
    /// Use the invocation's checked Git common directory and the state and document
    /// captured by the status adapter.
    #[doc(hidden)]
    pub fn design_judgment(
        &self,
        env: &Env,
        common_dir: &Path,
        state: &Path,
        document: &LeaseDocumentV1<'_>,
    ) -> (&'static str, String) {
        self.design_decision(env, common_dir, state, document, || None, |_, _| ())
            .0
    }

    fn design_decision(
        &self,
        env: &Env,
        common_dir: &Path,
        state: &Path,
        document: &LeaseDocumentV1<'_>,
        packet_origin: impl FnOnce() -> Option<Judgment>,
        inspect_context: impl FnOnce(&ResolvedDesign<'_>, &Judgment),
    ) -> (Judgment, Option<&'static str>) {
        let history = match design_events::read(state, &self.record.task) {
            Ok(history) => history,
            Err(kind) => {
                return (
                    unknown(format!(
                        "whether this task follows a design is unknown: the event log cannot be read ({kind})"
                    )),
                    Some("OAH_DESIGN_ORIGIN_UNKNOWN"),
                );
            }
        };
        if !document
            .records
            .iter()
            .any(|r| std::ptr::eq(r, self.record))
        {
            return (
                unknown("the lease and its captured document do not match"),
                None,
            );
        }
        if let DesignField::Invalid(field) = &self.record.design {
            let code = String::from_utf8_lossy(&field.code);
            let hash = field
                .preserved_document_sha256
                .as_deref()
                .map(String::from_utf8_lossy)
                .or_else(|| document.sha256.as_deref().map(Into::into))
                .expect("captured document");
            let spans: Vec<_> = field.spans.iter().map(|s| (s.start, s.len())).collect();
            return (
                ("invalid", format!("{code} document {hash} spans {spans:?}")),
                Some("OAH_DESIGN_RECORD_INVALID"),
            );
        }
        if let Some(problem) = history.problem {
            return (required(&problem), Some("OAH_DESIGN_ORIGIN_INVALID"));
        }
        let DesignField::Valid { span } = &self.record.design else {
            if let Some(origin) = packet_origin() {
                return (origin, None);
            }
            return if history.origins.is_empty() {
                (("unbound", "no design is bound to this task".into()), None)
            } else {
                (
                    required(&format!(
                        "its events record a design ({})",
                        history.origins.join(", ")
                    )),
                    None,
                )
            };
        };
        if self.stale {
            return (
                (
                    "required",
                    "the task's execution lease expired; resume it before using design authority"
                        .into(),
                ),
                Some("OAH_DESIGN_CHANGED"),
            );
        }
        let Some(task) = document
            .raw
            .and_then(|bytes| bytes.get(span.clone()))
            .and_then(|raw| serde_json::from_slice::<Task>(raw).ok())
        else {
            return (unknown("the design binding cannot be decoded"), None);
        };
        let worktree = self.worktree();
        let Ok(root) = std::str::from_utf8(&worktree).map(Path::new) else {
            return (unknown("the recorded worktree cannot be verified"), None);
        };
        if !root.is_absolute() || verify_lease_worktree(env, root, common_dir).is_err() {
            return (
                unknown("the recorded worktree cannot be verified against this repository"),
                None,
            );
        }
        if task.task_identity.task_id.as_bytes() != self.record.task.as_ref() {
            return (unknown("the design record names another task"), None);
        }
        if repo_identity(common_dir).as_deref() != Some(&task.task_identity.repo_common_identity) {
            return (
                unknown("the design record cannot be verified against this repository"),
                None,
            );
        }
        let Ok(intent) =
            serde_json::from_str::<Option<Value>>(self.core_field("intent").unwrap_or("null"))
        else {
            return (unknown("the actual task intent cannot be checked"), None);
        };
        if let Some(intent) = &intent
            && !plain_path(
                root,
                Path::new(intent["source"].as_str().unwrap_or_default()),
            )
        {
            return (
                unknown("the bound intent source is not a verified worktree path"),
                None,
            );
        }
        let inputs_changed = Some("OAH_DESIGN_TASK_INPUTS_CHANGED");
        match self.intent_judgment() {
            Some(("current", _)) => {}
            Some((state, reason)) => {
                return (
                    (
                        "stale",
                        format!("the actual task intent is {state}: {reason}"),
                    ),
                    inputs_changed,
                );
            }
            None => return (unknown("the actual task intent cannot be checked"), None),
        }
        let b = &task.binding;
        let verdict = match design_context::with_context(
            env,
            root,
            state,
            &b.project,
            &b.design,
            |resolved, _, edited, _, _| {
                let judgment = judge(&task, resolved, edited);
                inspect_context(resolved, &judgment);
                judgment
            },
        ) {
            Ok(result) | Err(result) => result,
        };
        if matches!(verdict.0, "current" | "needs-review") {
            let Some(basis) = basis(self, &task, intent) else {
                return (unknown("the execution inputs cannot be checked"), None);
            };
            if basis != task.basis {
                return (("stale", "the task's intent, scope or gates are not the ones its design binding was made for".into()), inputs_changed);
            }
        }
        (verdict, None)
    }
}

#[derive(Deserialize, serde::Serialize)]
struct Identity {
    repo_common_identity: String,
    task_id: String,
    task_instance_id: String,
}

#[derive(Deserialize, serde::Serialize)]
struct Binding {
    project: String,
    uid: String,
    design: String,
    revision: u32,
    digest: String,
}

#[derive(Deserialize)]
struct Task {
    task_identity: Identity,
    basis: String,
    binding: Binding,
    draft_ack: Option<Value>,
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", Fingerprint::of(bytes).to_hex())
}

pub(crate) fn repo_identity(common_dir: &Path) -> Option<String> {
    let path = canonical_folder(common_dir).ok()?;
    let text = path.to_str()?;
    #[cfg(windows)]
    let text = text.replace('\\', "/");
    Some(digest(text.nfc().collect::<String>().as_bytes()))
}

fn canonical_digest(mut value: Value) -> String {
    value.sort_all_objects();
    digest(&serde_json::to_vec(&value).expect("JSON value"))
}

fn basis(entry: &LeaseStatusEntry<'_, '_>, task: &Task, intent: Option<Value>) -> Option<String> {
    let parse = |name| serde_json::from_str::<Value>(entry.core_field(name).unwrap_or("null")).ok();
    basis_digest(
        task,
        &intent.unwrap_or_else(|| json!({})),
        &parse("scope")?,
        &parse("gates")?,
    )
}

fn basis_digest(task: &Task, intent: &Value, scope: &Value, gates: &Value) -> Option<String> {
    let entries = |value: &Value| {
        if value.is_null() {
            Some(Vec::new())
        } else {
            value
                .as_array()?
                .iter()
                .map(|path| path.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
        }
    };
    Some(task_basis(
        &task.task_identity,
        &task.binding.uid,
        &task.binding.design,
        intent,
        &entries(scope)?,
        &entries(gates)?,
    ))
}

fn task_basis(
    identity: &Identity,
    uid: &str,
    design: &str,
    intent: &Value,
    scope: &[String],
    gates: &[String],
) -> String {
    let paths = |entries: &[String]| {
        entries
            .iter()
            .map(|path| path.nfc().default_case_fold().collect::<String>())
            .collect::<BTreeSet<_>>()
    };
    canonical_digest(json!({
        "version": 2, "task_identity": identity, "project_uid": uid,
        "design_id": design, "intent": intent, "scope": paths(scope), "gates": paths(gates)
    }))
}

fn judge(task: &Task, resolved: &ResolvedDesign<'_>, edited: Option<String>) -> Judgment {
    let record = &resolved.record;
    let b = &task.binding;
    if b.uid != record.project.uid {
        return (
            "invalid",
            format!(
                "the binding names project uid {}, but {} here has uid {}: another project with the same ID",
                b.uid, b.project, record.project.uid
            ),
        );
    }
    if resolved.freshness == DesignFreshness::Unknown {
        return unknown("the authority copy cannot be read, so whether this is current is unknown");
    }
    let revision = b.revision.into();
    let target = record.accepted();
    if target.is_none_or(|a| a.revision != revision) {
        if record
            .revision(&revision)
            .is_none_or(|r| r.digest != b.digest)
        {
            return (
                "invalid",
                format!("revision {revision} with that digest is not in the history"),
            );
        }
        return (
            "stale",
            target.map_or_else(
                || "no revision is accepted".into(),
                |a| {
                    format!(
                        "the design moved from revision {revision} to revision {}",
                        a.revision
                    )
                },
            ),
        );
    }
    let accepted = target.expect("matching revision");
    if b.digest != accepted.digest {
        return (
            "invalid",
            format!(
                "revision {revision} has digest {} here, not {}: its bytes changed under the same revision, or the binding comes from another copy",
                accepted.digest, b.digest
            ),
        );
    }
    if let Some(page) = edited {
        return (
            "edited",
            format!(
                "{page} was edited after oah wrote it (or cannot be checked); the human copy may say something else than the record"
            ),
        );
    }
    let reason = format!(
        "matches DESIGN {}/{}@r{revision} {}",
        b.project, b.design, b.digest
    );
    let working = record.current();
    if working.revision > revision {
        let newer = &working.revision;
        if let Some(ack) = &task.draft_ack
            && ack["basis"] == task.basis
            && ack["to"] == json!({"revision": b.revision, "digest": b.digest})
            && ack["viewed"]["working"]["revision"]
                .as_u64()
                .is_some_and(|n| newer == &n.into())
            && ack["viewed"]["working"]["digest"] == working.digest
            && let Some(why) = ack["reason"].as_str()
        {
            return (
                "current",
                format!(
                    "{reason}; the newer draft r{newer} was acknowledged ({})",
                    why.trim_matches(python_space)
                ),
            );
        }
        return (
            "needs-review",
            format!(
                "revision {newer} ({}) is a newer draft than the accepted revision {revision}, and nobody has recorded for these task inputs whether it changes this task",
                working.digest
            ),
        );
    }
    ("current", reason)
}

// Keep absence distinct from an unreadable, redirected or oversized file.
fn plain_path(root: &Path, path: &Path) -> bool {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let mut current = root.to_path_buf();
    let mut missing = false;
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return false;
        };
        current.push(name);
        if !missing {
            match links::inspect(&current) {
                Ok(links::Entry::Missing) => missing = true,
                Ok(links::Entry::Directory | links::Entry::File) => (),
                _ => return false,
            }
        }
    }
    !relative.as_os_str().is_empty()
}

fn optional(root: &Path, relative: &str, limit: usize) -> Result<Option<Vec<u8>>, ()> {
    if !plain_path(root, Path::new(relative)) {
        return Err(());
    }
    let path = root.join(relative);
    if matches!(links::inspect(&path), Ok(links::Entry::Missing)) {
        return Ok(None);
    }
    let (file, meta) = open_regular(&path).map_err(|_| ())?;
    if meta.len() > limit as u64 {
        return Err(());
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ())?;
    if bytes.len() != meta.len() as usize {
        return Err(());
    }
    Ok(Some(bytes))
}
