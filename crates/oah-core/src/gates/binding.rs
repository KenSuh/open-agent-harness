use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{Map, Value, json};

use super::inputs::{self, Manifest, uncovered};
use super::ledger::{Gate, GateState, Ledger, gate_state, sha256_text};
use super::tools::{ToolError, Unlazy};
use crate::dto::rfc3339_utc;
use crate::fsx;
use crate::lease_document::{
    LeaseStatusEntry, gate_design_keys, project_lease_status, read_lease_document,
    read_lease_snapshot,
};
use crate::paths::{Env, Project, ProjectKind};

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Freshness {
    Fresh,
    Stale,
    Missing,
    Abandoned,
}

impl Freshness {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Stale => "stale",
            Self::Missing => "missing",
            Self::Abandoned => "abandoned",
        }
    }
}

pub fn freshness<'a>(
    env: &Env,
    project: &Project,
    task: &str,
    ledger_path: &Path,
    ledger: &'a Ledger,
    unlazy: &Unlazy,
    env_names: &[&str],
) -> Result<Vec<(&'a str, Freshness)>, ToolError> {
    if !super::valid_task(task) {
        return Err(ToolError::new(
            "OAH_TASK_INVALID",
            "invalid task identifier",
        ));
    }
    if !ledger.errors.is_empty() {
        return Err(ToolError::new(
            "OAH_GATES_INVALID",
            ledger.errors.join(", "),
        ));
    }
    let ProjectKind::Git { common_dir } = &project.kind else {
        return Err(ToolError::new(
            "OAH_NOT_A_REPO",
            "gates require a Git worktree",
        ));
    };
    let state = project
        .state_dir
        .parent()
        .expect("Git project state includes v1");
    let snapshot = read_lease_snapshot(state).map_err(|error| {
        use crate::Coded;
        ToolError::new(error.code(), error.message())
    })?;
    let document = read_lease_document(snapshot.raw())
        .map_err(|error| ToolError::new("OAH_STATE_CORRUPT", error.to_string()))?;
    let now = rfc3339_utc(SystemTime::now());
    let entries = project_lease_status(&document, now.as_bytes())
        .map_err(|error| ToolError::new("OAH_STATE_CORRUPT", error.to_string()))?;
    let lease = entries
        .iter()
        .find(|entry| entry.record.task == task.as_bytes());
    let key = ledger_key(&project.root, ledger_path)?;
    let mut excludes = BTreeSet::from([key.clone()]);
    excludes.extend(declared_ledgers(&project.root, lease)?);
    let manifest = inputs::collect(&project.root, env, &excludes, env_names, unlazy)?;
    let bindings = binding_entries(state, task, &key)?;
    let design_keys = gate_design_keys(
        env,
        common_dir,
        &project.root,
        state,
        &document,
        task,
        lease,
    );
    Ok(project_freshness(
        ledger,
        &manifest,
        &bindings,
        design_keys.as_ref(),
    ))
}

fn declared_ledgers(
    root: &Path,
    lease: Option<&LeaseStatusEntry<'_, '_>>,
) -> Result<Vec<String>, ToolError> {
    let Some(lease) = lease else {
        return Ok(vec![]);
    };
    let worktree = lease.worktree();
    let worktree =
        std::str::from_utf8(&worktree).map_err(|_| uncovered("lease worktree is not UTF-8"))?;
    if resolve(&root.join(worktree))? != resolve(root)? {
        return Ok(vec![]);
    }
    let gates: Option<Vec<String>> =
        serde_json::from_str(lease.core_field("gates").unwrap_or("null")).map_err(|_| {
            ToolError::new(
                "OAH_STATE_CORRUPT",
                "cannot read the lease's declared gates",
            )
        })?;
    gates
        .unwrap_or_default()
        .iter()
        .map(|name| ledger_key(root, &root.join(name)))
        .collect()
}

pub fn ledger_key(root: &Path, ledger: &Path) -> Result<String, ToolError> {
    let path = resolve(ledger)?;
    let root = resolve(root)?;
    let key = path
        .strip_prefix(&root)
        .unwrap_or(&path)
        .to_str()
        .ok_or_else(|| uncovered("ledger path is not UTF-8"))?;
    #[cfg(windows)]
    let key = if let Some(unc) = key.strip_prefix(r"\\?\UNC\") {
        format!("//{}", unc.replace('\\', "/"))
    } else {
        key.strip_prefix(r"\\?\").unwrap_or(key).replace('\\', "/")
    };
    #[cfg(not(windows))]
    let key = key.to_owned();
    Ok(key)
}

fn resolve(path: &Path) -> Result<PathBuf, ToolError> {
    match fs::canonicalize(path) {
        Ok(path) => Ok(path),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
                return Ok(resolve(parent)?.join(name));
            }
            Err(uncovered(format!(
                "cannot resolve {}: {error}",
                path.display()
            )))
        }
        Err(error) => Err(uncovered(format!(
            "cannot resolve {}: {error}",
            path.display()
        ))),
    }
}

fn binding_entries(state: &Path, task: &str, key: &str) -> Result<Map<String, Value>, ToolError> {
    let path = state.join("gates").join(task).join("bindings.json");
    let Some(data) = fsx::read_optional(&path)
        .map_err(|error| ToolError::new("OAH_STORAGE_ERROR", error.to_string()))?
    else {
        return Ok(Map::new());
    };
    let corrupt = || {
        ToolError::new(
            "OAH_STATE_CORRUPT",
            format!(
                "{} is not a version-1 binding file; remove it and run oah gates check again",
                path.display(),
            ),
        )
    };
    let mut value: Value = serde_json::from_slice(&data).map_err(|_| corrupt())?;
    if value["version"] != 1 {
        return Err(corrupt());
    }
    let ledgers = value
        .get_mut("ledgers")
        .and_then(Value::as_object_mut)
        .filter(|ledgers| ledgers.values().all(Value::is_object))
        .ok_or_else(corrupt)?;
    Ok(ledgers
        .remove(key)
        .and_then(|entry| match entry {
            Value::Object(entries) => Some(entries),
            _ => None,
        })
        .unwrap_or_default())
}

fn project_freshness<'a>(
    ledger: &'a Ledger,
    manifest: &Manifest,
    bindings: &Map<String, Value>,
    design_keys: Option<&BTreeSet<String>>,
) -> Vec<(&'a str, Freshness)> {
    let mut digests = std::collections::BTreeMap::new();
    ledger
        .gates
        .iter()
        .map(|gate| {
            let state = gate_state(gate, &ledger.abandoned);
            let freshness = match (state, bindings.get(&gate.id)) {
                (GateState::Abandoned, _) => Freshness::Abandoned,
                (_, None) => Freshness::Missing,
                (GateState::Met, Some(binding)) => {
                    let digest = digests
                        .entry(gate.inputs.as_deref())
                        .or_insert_with(|| manifest.digest_for(gate.inputs.as_deref()));
                    if matches(binding, gate, digest, design_keys) {
                        Freshness::Fresh
                    } else {
                        Freshness::Stale
                    }
                }
                _ => Freshness::Stale,
            };
            (gate.id.as_str(), freshness)
        })
        .collect()
}

fn matches(
    binding: &Value,
    gate: &Gate,
    digest: &str,
    design_keys: Option<&BTreeSet<String>>,
) -> bool {
    binding.is_object()
        && binding["definition"] == json!(gate.definition())
        && binding["title"] == sha256_text(&gate.title)
        && binding["evidence"] == sha256_text(gate.evidence.as_deref().unwrap_or_default())
        && binding["prefixes"] == json!(gate.inputs)
        && binding["inputs"] == digest
        && design_keys.is_none_or(|keys| {
            binding["design"]
                .as_str()
                .is_some_and(|key| keys.contains(key))
        })
}
