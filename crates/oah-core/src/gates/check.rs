use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::path::Path;

use serde_json::{Map, Value, json};

use super::activity::Activity;
use super::binding::{
    self, BindingStore, declared_ledgers, ledger_key, state_dir, storage, with_task_lease,
};
use super::inputs;
use super::ledger::{GateState, Ledger, gate_state, parse_ledger, sha256_text};
use super::summary;
pub use super::summary::Summary;
use super::tools::{ToolError, ToolResult, ToolVerdict, Unlazy};
use crate::Coded;
use crate::fsx::LockOptions;
use crate::lease_document::{StateLock, gate_design_keys, gate_design_record};
use crate::paths::{Env, Project, ProjectKind};

pub struct Check<'a> {
    pub env: &'a Env,
    pub project: &'a Project,
    pub task: &'a str,
    pub unlazy: &'a Unlazy,
    pub env_names: &'a [&'a str],
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Abandoned,
    Invalidated,
    Failed,
    Run,
    Carry,
    NotRun,
    Attest,
    Stale,
    Unmet,
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Abandoned => "abandoned",
            Self::Invalidated => "invalidated",
            Self::Failed => "failed",
            Self::Run => "run",
            Self::Carry => "carry",
            Self::NotRun => "not-run",
            Self::Attest => "attest",
            Self::Stale => "stale",
            Self::Unmet => "unmet",
        }
    }

    pub fn resolved(self) -> bool {
        matches!(
            self,
            Self::Run | Self::Carry | Self::Attest | Self::Abandoned
        )
    }
}

pub struct Report {
    pub actions: Vec<(String, Action)>,
    pub unlazy: Option<ToolResult>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.actions.iter().all(|(_, action)| action.resolved())
            && self
                .unlazy
                .as_ref()
                .is_none_or(|result| result.verdict != ToolVerdict::Unmet)
    }

    pub fn approval_required(&self) -> bool {
        self.unlazy
            .as_ref()
            .is_some_and(|result| result.stdout.contains("APPROVAL REQUIRED"))
    }
}

#[derive(PartialEq, Eq)]
struct Authority {
    current: String,
    accepts: BTreeSet<String>,
    lease: String,
    generation: u64,
}

impl Authority {
    fn observation(&self) -> String {
        let accepts = self
            .accepts
            .iter()
            .map(|key| json!(key).to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let payload = format!(
            r#"{{"accepts": [{accepts}], "current": {}, "generation": {}, "state": "current"}}"#,
            json!(self.current),
            self.generation
        );
        format!("sha256:{}", sha256_text(&payload))
    }

    fn stamp(&self, entry: &mut Value) {
        let observation = self.observation();
        entry["design"] = json!(self.current);
        entry["observation"] = json!({"p0": observation, "p1": observation});
    }
}

#[derive(PartialEq, Eq)]
struct LeaseInputs {
    excludes: BTreeSet<String>,
    authority: Option<Authority>,
}

impl Check<'_> {
    pub fn run(&self, path: &Path, approve: bool, timeout: i64) -> Result<Report, ToolError> {
        self.validate()?;
        let activity = approve.then(|| Activity::begin(self, path)).flatten();
        let report = self.reverify(path, approve, timeout)?;
        if let Some(activity) = activity {
            activity.finish(path, &report.actions);
        }
        Ok(report)
    }

    pub fn write_summary(&self) -> Result<Summary, ToolError> {
        self.validate()?;
        summary::write(self)
    }

    fn validate(&self) -> Result<(), ToolError> {
        if !super::valid_task(self.task) {
            return Err(ToolError::new(
                "OAH_TASK_INVALID",
                "invalid task identifier",
            ));
        }
        if !matches!(self.project.kind, ProjectKind::Git { .. }) {
            return Err(ToolError::new(
                "OAH_NOT_A_REPO",
                "gates require a Git worktree",
            ));
        }
        Ok(())
    }

    fn lease_inputs(&self, key: &str) -> Result<LeaseInputs, ToolError> {
        let root = &self.project.root;
        let state = state_dir(self.project);
        let ProjectKind::Git { common_dir } = &self.project.kind else {
            unreachable!("validated Git project");
        };
        with_task_lease(state, self.task, |doc, lease| {
            let mut excludes = BTreeSet::from([key.to_owned()]);
            excludes.extend(declared_ledgers(root, lease)?);
            let authority = if let Some(lease) = lease {
                let (judgment, reason) = lease.design_judgment(self.env, common_dir, state, doc);
                if judgment == "unbound" {
                    None
                } else {
                    if judgment != "current" {
                        return Err(design_refusal(self.task, judgment, &reason));
                    }
                    if !binding::lease_in_worktree(root, lease)? {
                        return Err(design_refusal(
                            self.task,
                            "required",
                            "the current lease names a different worktree",
                        ));
                    }
                    let (current, accepts) = gate_design_record(doc, lease).ok_or_else(|| {
                        design_refusal(
                            self.task,
                            "invalid",
                            "the current gate evidence key cannot be read",
                        )
                    })?;
                    let lease_id: String = lease_value(lease, "id")?;
                    let generation = lease_value(lease, "generation")?;
                    Some(Authority {
                        current,
                        accepts,
                        lease: lease_id,
                        generation,
                    })
                }
            } else {
                if gate_design_keys(self.env, common_dir, root, state, doc, self.task, None)
                    .is_some()
                {
                    return Err(ToolError::new(
                        "OAH_DESIGN_BINDING_REQUIRED",
                        "new gate evidence requires the task's current unexpired lease; resume the task before checking gates",
                    ));
                }
                None
            };
            Ok(LeaseInputs {
                excludes,
                authority,
            })
        })
    }

    fn reverify(&self, path: &Path, approve: bool, timeout: i64) -> Result<Report, ToolError> {
        let root = &self.project.root;
        let state = state_dir(self.project);
        let key = ledger_key(root, path)?;
        let original = checked_ledger(path)?;
        let initial = self.lease_inputs(&key)?;
        let authority = initial.authority.as_ref();
        let design_keys = authority.map(|design| &design.accepts);
        let store = BindingStore::new(state, self.task);
        let document = store.load(authority.is_some())?;
        let bound = document.entries(&key);
        if authority.is_none()
            && (document.has_design_history()
                || bound.values().any(|entry| !entry["design"].is_null()))
        {
            return Err(ToolError::new(
                "OAH_DESIGN_BINDING_REQUIRED",
                "stored gate evidence follows a design; resume the task with its Design binding before checking gates",
            ));
        }
        let collect = || {
            inputs::collect(
                root,
                self.env,
                &initial.excludes,
                self.env_names,
                self.unlazy,
            )
        };
        let before = collect()?;
        let digests = |ledger: &Ledger, manifest: &inputs::Manifest| {
            let mut digests = HashMap::new();
            for gate in &ledger.gates {
                digests
                    .entry(gate.inputs.clone())
                    .or_insert_with(|| manifest.digest_for(gate.inputs.as_deref()));
            }
            digests
        };
        let before_digests = digests(&original, &before);
        let affected: HashSet<_> = original
            .gates
            .iter()
            .filter(|gate| {
                !original.abandoned.contains_key(&gate.id)
                    && !bound.get(&gate.id).is_some_and(|entry| {
                        binding::matches(entry, gate, &before_digests[&gate.inputs], design_keys)
                    })
            })
            .map(|gate| gate.id.as_str())
            .collect();
        let mut outcomes = HashMap::new();
        let run = original
            .gates
            .iter()
            .any(|gate| gate.runnable() && affected.contains(gate.id.as_str()));
        let (ledger, after, unlazy) = if run {
            let result = self
                .unlazy
                .reverify(self.env, root, path, approve, timeout)?;
            if result.verdict == ToolVerdict::Error {
                let detail = [result.stderr.trim(), result.stdout.trim()]
                    .into_iter()
                    .find(|text| !text.is_empty())
                    .map_or_else(|| format!("exit {}", result.exit_label()), str::to_owned);
                let tail: String = detail
                    .chars()
                    .rev()
                    .take(600)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                return Err(ToolError::new(
                    "OAH_UNLAZY_FAILED",
                    format!("unlazy gate-check failed: {tail}"),
                ));
            }
            outcomes = result_actions(&result.stdout);
            let after = collect()?;
            (checked_ledger(path)?, after, Some(result))
        } else {
            (original.clone(), before, None)
        };
        let after_digests = digests(&ledger, &after);
        let mut report = Report {
            actions: Vec::new(),
            unlazy,
        };
        let mut entries = Map::new();
        let mut replaced = Vec::new();
        for gate in &ledger.gates {
            let id = gate.id.as_str();
            let state = gate_state(gate, &ledger.abandoned);
            let old = bound.get(id).filter(|entry| entry.is_object());
            let final_digest = &after_digests[&gate.inputs];
            let outcome = outcomes.get(id);
            let action = if state == GateState::Abandoned {
                Action::Abandoned
            } else if outcome == Some(&Action::Invalidated)
                || original.gate(id).is_none_or(|initial| {
                    initial.definition() != gate.definition()
                        || initial.title != gate.title
                        || initial.inputs != gate.inputs
                })
                || before_digests.get(&gate.inputs) != Some(final_digest)
            {
                Action::Invalidated
            } else if gate.runnable() && outcome == Some(&Action::Failed) {
                Action::Failed
            } else if gate.runnable() && outcome == Some(&Action::Run) && state == GateState::Met {
                Action::Run
            } else if !affected.contains(id)
                && state == GateState::Met
                && old.is_some_and(|entry| binding::matches(entry, gate, final_digest, design_keys))
            {
                Action::Carry
            } else if gate.runnable() && affected.contains(id) {
                Action::NotRun
            } else if !gate.runnable() && state == GateState::Met {
                let evidence = sha256_text(gate.evidence.as_deref().unwrap_or_default());
                if old.is_none_or(|entry| entry["evidence"] != evidence) {
                    Action::Attest
                } else {
                    Action::Stale
                }
            } else {
                Action::Unmet
            };
            report.actions.push((gate.id.clone(), action));
            let mut entry = match action {
                Action::Run | Action::Attest => {
                    binding::record(action.as_str(), gate, final_digest)
                }
                Action::Carry => {
                    let old = old.expect("a carry matched an existing entry");
                    if authority.is_some_and(|design| old["design"] == design.current) {
                        entries.insert(gate.id.clone(), old.clone());
                        continue;
                    }
                    let mut entry = binding::record("carry", gate, final_digest);
                    entry["carry"] = json!({"old_inputs": old["inputs"], "new_inputs": final_digest, "evidence": old["evidence"]});
                    if let Some(design) = authority {
                        entry["carry"]["source_kind"] = binding::source_kind(old).clone();
                        entry["carry"]["old_design"] = old["design"].clone();
                        entry["carry"]["new_design"] = json!(design.current);
                        entry["carry"]["decision"] = json!("explicit-design-carry");
                    }
                    entry
                }
                _ => {
                    if let Some(old) = old.filter(|_| authority.is_some() || !gate.runnable()) {
                        entries.insert(gate.id.clone(), old.clone());
                    }
                    continue;
                }
            };
            if let Some(design) = authority {
                design.stamp(&mut entry);
                if let Some(old) = old
                    && binding::semantic_identity(&entry) != binding::semantic_identity(old)
                {
                    replaced.push(old.clone());
                }
            }
            entries.insert(gate.id.clone(), entry);
        }
        for gate in &original.gates {
            if ledger.gate(&gate.id).is_none() {
                report.actions.push((gate.id.clone(), Action::Invalidated));
            }
        }

        binding::safe_directory(state)?;
        fs::create_dir_all(state).map_err(storage)?;
        let lock = StateLock::acquire_named(state, OsStr::new(".lock"), LockOptions::default())
            .map_err(|error| ToolError::new(error.code(), error.message()))?;
        let changed = || {
            ToolError::new(
                "OAH_DESIGN_CHANGED",
                format!(
                    "task {}'s design or lease changed while its gates were checked; nothing new was recorded and earlier evidence is unchanged. Run oah gates check again",
                    self.task
                ),
            )
        };
        let later = self.lease_inputs(&key).map_err(|error| {
            if authority.is_some() || error.code.starts_with("OAH_DESIGN_") {
                changed()
            } else {
                error
            }
        })?;
        if initial.authority != later.authority {
            return Err(changed());
        }
        if initial.excludes != later.excludes
            || checked_ledger(path)? != ledger
            || ledger_key(root, path)? != key
        {
            return Err(inputs::uncovered(
                "the gate ledger or its declared input exclusions changed before publication; run oah gates check again",
            ));
        }
        let live = store.load(authority.is_some())?;
        if live.entries(&key) != bound {
            return Err(inputs::uncovered(
                "the gate bindings changed before publication; run oah gates check again",
            ));
        }
        store.publish(&lock, live, &key, entries, authority.map(|_| replaced))?;
        Ok(report)
    }
}

fn lease_value<T: serde::de::DeserializeOwned>(
    lease: &crate::lease_document::LeaseStatusEntry<'_, '_>,
    field: &str,
) -> Result<T, ToolError> {
    serde_json::from_str(lease.core_field(field).unwrap_or("null")).map_err(|_| {
        ToolError::new(
            "OAH_STATE_CORRUPT",
            format!("cannot read the lease's {field}"),
        )
    })
}

fn invalid_ledger(path: &Path, ledger: &Ledger) -> ToolError {
    ToolError::new(
        "OAH_GATES_INVALID",
        format!(
            "{}: {}. Fix the ledger, then run oah gates lint",
            path.display(),
            ledger
                .errors
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ")
        ),
    )
}

fn checked_ledger(path: &Path) -> Result<Ledger, ToolError> {
    let ledger = parse_ledger(path);
    if ledger.errors.is_empty() {
        Ok(ledger)
    } else {
        Err(invalid_ledger(path, &ledger))
    }
}

fn design_refusal(task: &str, judgment: &str, reason: &str) -> ToolError {
    let code = match judgment {
        "required" => "OAH_DESIGN_BINDING_REQUIRED",
        "needs-review" => "OAH_DESIGN_NEEDS_REVIEW",
        "stale" => "OAH_DESIGN_CONTEXT_STALE",
        "edited" => "OAH_DESIGN_UNREGISTERED_EDIT",
        "missing" => "OAH_DESIGN_NOT_FOUND",
        "unknown" => "OAH_DESIGN_FRESHNESS_UNKNOWN",
        _ => "OAH_DESIGN_BINDING_INVALID",
    };
    ToolError::new(
        code,
        format!(
            "task {task}'s design is {judgment} ({reason}); no gate can certify it. Resolve the design (oah design task shows the next step), then run oah gates check again"
        ),
    )
}

fn result_actions(stdout: &str) -> HashMap<String, Action> {
    let mut outcomes = HashMap::new();
    for line in stdout.lines() {
        let Some((outcome, rest)) = line
            .strip_prefix("  ")
            .and_then(|line| line.split_once(' '))
        else {
            continue;
        };
        let action = match outcome {
            "PASS" => Action::Run,
            "FAIL" => Action::Failed,
            "STALE" => Action::Invalidated,
            _ => continue,
        };
        if let Some((label, _)) = rest.split_once(": ") {
            let id = label.rsplit(':').next().unwrap_or(label).to_owned();
            let previous = outcomes.entry(id).or_insert(action);
            if action == Action::Invalidated
                || (*previous == Action::Run && action == Action::Failed)
            {
                *previous = action;
            }
        }
    }
    outcomes
}
