use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};

use super::binding::{
    BindingDocument, BindingStore, Freshness, ledger_key, matches, project_freshness,
    safe_directory, state_dir, with_task_lease,
};
pub(crate) use super::inputs::GitInventory;
use super::ledger::{Ledger, parse_text};
use super::status::{LedgerStatus, Verdict, structural_status, with_unlazy};
use super::summary::{self, label};
use super::tools::{GateTools, ToolError};
use super::{default_ledger, input_env, inputs, settings, valid_task};
use crate::config::SourceValue;
use crate::fsx::read_regular_optional;
use crate::lease_document::gate_design_keys;
use crate::paths::{Env, Project, ProjectKind};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    None,
    Met,
    Handoff,
    Structural,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Met => "met",
            Self::Handoff => "handoff",
            Self::Structural => "structural",
        }
    }
}

#[derive(Debug)]
pub struct GuardReport {
    pub outcome: Outcome,
    pub verified: bool,
    pub handoff: Vec<String>,
    pub summary_text: Option<String>,
    pub reason: String,
    pub ledger_count: usize,
}

impl GuardReport {
    pub fn event(&self) -> Value {
        json!({
            "outcome": self.outcome.as_str(),
            "verified": self.verified,
            "handoff": self.handoff,
            "ledgers": self.ledger_count,
        })
    }
}

pub struct LedgerAssessment {
    pub path: PathBuf,
    pub key: String,
    pub status: LedgerStatus,
    pub freshness: Vec<(String, Freshness)>,
    ledger: Ledger,
    raw: Vec<u8>,
}

#[derive(Default)]
pub struct Assessment {
    pub ledgers: Vec<LedgerAssessment>,
    pub verified: bool,
    pub invalid: Vec<String>,
    pub unmet: Vec<String>,
    pub stale: Vec<String>,
    pub handoff: Vec<String>,
    pub reason: String,
    bindings: Option<BindingDocument>,
    commit_ledgers: bool,
    legacy_finish_binding: bool,
}

fn ledger_paths(root: &Path, task: &str, declared: &[String]) -> Result<Vec<PathBuf>, ToolError> {
    if !valid_task(task) {
        return Err(ToolError::new(
            "OAH_TASK_INVALID",
            "invalid task identifier",
        ));
    }
    if declared.is_empty() {
        Ok(vec![default_ledger(root, task)])
    } else {
        declared
            .iter()
            .map(|entry| {
                let path = Path::new(entry);
                if entry.is_empty()
                    || path
                        .components()
                        .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
                {
                    return Err(path_invalid(entry));
                }
                Ok(root.join(path))
            })
            .collect()
    }
}

pub fn resolve_ledgers(
    root: &Path,
    task: &str,
    declared: &[String],
) -> Result<Vec<PathBuf>, ToolError> {
    let paths = ledger_paths(root, task, declared)?;
    let mut missing = Vec::new();
    for (i, path) in paths.iter().enumerate() {
        let is_file = match fs::metadata(path) {
            Ok(metadata) => metadata.is_file(),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                false
            }
            Err(error) => return Err(cannot_read_ledger(task, path, error)),
        };
        if !is_file {
            if declared.is_empty() {
                return Ok(vec![]);
            }
            missing.push(declared[i].as_str());
        }
    }
    if !missing.is_empty() {
        return Err(ToolError::new(
            "OAH_GATES_MISSING",
            format!(
                "declared ledger {} does not exist; create it (oah gates new {task}) or renew the lease with the right --gates",
                missing.join(", ")
            ),
        ));
    }
    Ok(paths)
}

pub(crate) fn finish_evidence_paths(
    env: &Env,
    project: &Project,
    task: &str,
    declared: &[String],
) -> (Vec<PathBuf>, Option<PathBuf>) {
    let root = &project.root;
    let mut paths = ledger_paths(root, task, declared).unwrap_or_default();
    if !paths.iter().any(|path| path.is_file()) {
        return (paths, None);
    }
    let state = state_dir(project);
    let (tools, checkout) = super::tools::finish_tool_paths(root, env);
    paths.extend(tools);
    paths.extend(inputs::resolve_shell(env).map(PathBuf::from));
    paths.extend(std::env::current_exe().ok());
    paths.extend([
        BindingStore::new(state, task).path().to_owned(),
        summary::path(root, task),
    ]);
    (paths, checkout)
}

/// `project.root` is the verified, recorded lease worktree. The caller supplies the same
/// repository common directory and project state directory used to inspect the lease.
pub fn assess(
    env: &Env,
    project: &Project,
    task: &str,
    declared: &[String],
) -> Result<Assessment, ToolError> {
    assess_with_inventory(env, project, task, declared, None)
}

fn assess_with_inventory(
    env: &Env,
    project: &Project,
    task: &str,
    declared: &[String],
    inventory: Option<GitInventory<'_>>,
) -> Result<Assessment, ToolError> {
    let root = &project.root;
    let settings = settings(root).map_err(|error| ToolError::new(error.code(), error.message()))?;
    let paths = resolve_ledgers(root, task, declared)?;
    let mut found = Assessment::default();
    if paths.is_empty() {
        found.reason = "no ledger".into();
        return Ok(found);
    }
    let unlazy = match GateTools::find(root, env)? {
        GateTools::Available(unlazy) => {
            found.verified = true;
            Some(unlazy)
        }
        GateTools::Unavailable(reason) => {
            found.reason = reason;
            None
        }
    };
    found.commit_ledgers = matches!(
        settings.get("commit_ledgers"),
        Some(SourceValue::Value(value)) if value.value().as_bool() == Some(true)
    );
    let many = paths.len() > 1;
    for path in paths {
        let key = relative_ledger_key(root, &path)?;
        let raw = read_regular_optional(&path)
            .map_err(|error| cannot_read_ledger(task, &path, error))?
            .ok_or_else(|| cannot_read_ledger(task, &path, "file disappeared"))?
            .0;
        let ledger = parse_text(&String::from_utf8_lossy(&raw));
        let mut status = structural_status(&ledger);
        if let Some(unlazy) = &unlazy
            && status.verdict != Verdict::Invalid
        {
            status = with_unlazy(status, &unlazy.status(env, root, &path)?);
        }
        if status.verdict == Verdict::Invalid {
            found.invalid.push(format!("{key}: {}", status.detail));
        }
        found
            .unmet
            .extend(status.unmet.iter().map(|id| label(&key, id, many)));
        found
            .handoff
            .extend(status.abandoned.iter().map(|id| label(&key, id, many)));
        found.ledgers.push(LedgerAssessment {
            path,
            key,
            status,
            freshness: vec![],
            ledger,
            raw,
        });
    }
    if let Some(unlazy) = &unlazy
        && found
            .ledgers
            .iter()
            .any(|entry| entry.status.verdict != Verdict::Invalid)
    {
        let ProjectKind::Git { common_dir } = &project.kind else {
            return Err(ToolError::new(
                "OAH_NOT_A_REPO",
                "gates require a Git worktree",
            ));
        };
        let state = state_dir(project);
        let design_keys = with_task_lease(state, task, |document, lease| {
            Ok(gate_design_keys(
                env, common_dir, root, state, document, task, lease,
            ))
        })?;
        let excludes: BTreeSet<_> = found
            .ledgers
            .iter()
            .map(|entry| entry.key.clone())
            .collect();
        let env_names = input_env(&settings).ok_or_else(|| {
            ToolError::new(
                "OAH_CONFIG_INVALID",
                "[gates] input_env must contain only environment variable names",
            )
        })?;
        let manifest =
            inputs::collect_with_inventory(root, env, &excludes, &env_names, unlazy, inventory)?;
        let bindings = BindingStore::new(state, task).load(false)?;
        for entry in &mut found.ledgers {
            if entry.status.verdict == Verdict::Invalid {
                continue;
            }
            let entries = bindings.entries(&entry.key);
            for (id, freshness) in
                project_freshness(&entry.ledger, &manifest, entries, design_keys.as_ref())
            {
                if matches!(freshness, Freshness::Stale | Freshness::Missing)
                    && !entry.status.unmet.iter().any(|unmet| unmet == id)
                {
                    if freshness == Freshness::Stale
                        && let Some(binding) = entries.get(id)
                        && let Some(inputs) = binding["inputs"].as_str()
                        && let Some(gate) = entry.ledger.gates.iter().find(|gate| gate.id == id)
                    {
                        found.legacy_finish_binding |=
                            matches(binding, gate, inputs, design_keys.as_ref());
                    }
                    found.stale.push(format!(
                        "{} ({})",
                        label(&entry.key, id, many),
                        freshness.as_str()
                    ));
                }
                entry.freshness.push((id.to_owned(), freshness));
            }
        }
        found.bindings = Some(bindings);
    }
    Ok(found)
}

/// Decide whether the recorded gate evidence permits finish. The caller verifies any returned summary.
pub fn evaluate(
    env: &Env,
    project: &Project,
    task: &str,
    declared: &[String],
    allow_structural: bool,
) -> Result<GuardReport, ToolError> {
    evaluate_with_inventory(env, project, task, declared, allow_structural, None)
}

pub(crate) fn evaluate_with_inventory(
    env: &Env,
    project: &Project,
    task: &str,
    declared: &[String],
    allow_structural: bool,
    inventory: Option<GitInventory<'_>>,
) -> Result<GuardReport, ToolError> {
    let found = assess_with_inventory(env, project, task, declared, inventory)?;
    if !found.invalid.is_empty() {
        return Err(ToolError::new(
            "OAH_GATES_INVALID",
            format!(
                "{}. Fix the ledger and run oah gates lint {task}",
                found.invalid.join("; ")
            ),
        ));
    }
    if !found.unmet.is_empty() {
        let how = if found.verified {
            format!(
                "run oah gates check {task} (inspect the CHECK commands; add --approve to run them)"
            )
        } else {
            "meet them and record their evidence".into()
        };
        return Err(ToolError::new(
            "OAH_GATES_UNMET",
            format!(
                "gates not met: {}. To finish, {how}, then run oah finish again. If a gate is genuinely impossible, write ABANDON: <id> <reason> in the ledger",
                found.unmet.join(", ")
            ),
        ));
    }
    if !found.stale.is_empty() {
        let mut error = ToolError::new(
            "OAH_GATES_STALE",
            format!(
                "evidence does not match the current files for {}. Run oah gates check {task}, then oah finish again",
                found.stale.join(", ")
            ),
        );
        error.legacy_finish_binding = found.legacy_finish_binding;
        return Err(error);
    }
    let outcome = if found.ledgers.is_empty() {
        Outcome::None
    } else if found.verified {
        if found.handoff.is_empty() {
            Outcome::Met
        } else {
            Outcome::Handoff
        }
    } else if allow_structural {
        Outcome::Structural
    } else {
        return Err(ToolError::new(
            "OAH_GATES_UNVERIFIED",
            format!(
                "{}. Install unlazy and run oah gates check {task}, or pass --allow-structural to finish on the boxes alone (recorded as unverified)",
                found.reason
            ),
        ));
    };
    let mut summary_text = found
        .bindings
        .as_ref()
        .filter(|_| !found.commit_ledgers)
        .map(|_| String::from(summary::HEADER));
    for entry in &found.ledgers {
        if relative_ledger_key(&project.root, &entry.path)? != entry.key
            || !read_regular_optional(&entry.path)
                .is_ok_and(|read| read.is_some_and(|(bytes, _)| bytes == entry.raw))
        {
            return Err(inputs::uncovered(
                "a gate ledger changed while finish assessed it; run oah finish again",
            ));
        }
        if let (Some(text), Some(bindings)) = (&mut summary_text, &found.bindings) {
            summary::render_ledger(
                text,
                &entry.raw,
                &entry.ledger,
                bindings.entries(&entry.key),
            )?;
        }
    }
    Ok(GuardReport {
        outcome,
        verified: found.verified,
        handoff: found.handoff,
        summary_text,
        reason: found.reason,
        ledger_count: found.ledgers.len(),
    })
}

pub fn verify_summary(root: &Path, task: &str, expected: &str) -> Result<(), ToolError> {
    if !valid_task(task) {
        return Err(ToolError::new(
            "OAH_TASK_INVALID",
            "invalid task identifier",
        ));
    }
    let path = summary::path(root, task);
    let relative = format!(".oah/tasks/{task}/GATES.summary.md");
    let unreadable = |error: &dyn std::fmt::Display| {
        ToolError::new(
            "OAH_GATES_SUMMARY_STALE",
            format!("{relative} cannot be read ({error}); run oah gates check {task} again"),
        )
    };
    for directory in path.ancestors().skip(1).take(3) {
        safe_directory(directory).map_err(|error| unreadable(&error))?;
    }
    let Some((bytes, _)) = read_regular_optional(&path).map_err(|error| unreadable(&error))? else {
        return Err(ToolError::new(
            "OAH_GATES_SUMMARY_MISSING",
            format!(
                "{relative} does not exist. Run oah gates check {task} to write it, commit it with your work, then finish"
            ),
        ));
    };
    let actual = std::str::from_utf8(&bytes).map_err(|error| unreadable(&error))?;
    if actual.replace("\r\n", "\n") != expected {
        return Err(ToolError::new(
            "OAH_GATES_SUMMARY_STALE",
            format!(
                "{relative} does not match the current gate records. Run oah gates check {task} to rewrite it, commit it, then finish"
            ),
        ));
    }
    Ok(())
}

fn relative_ledger_key(root: &Path, path: &Path) -> Result<String, ToolError> {
    let key = ledger_key(root, path)?;
    if key.is_empty() || Path::new(&key).is_absolute() {
        return Err(path_invalid(&path.display().to_string()));
    }
    Ok(key)
}

fn path_invalid(path: &str) -> ToolError {
    ToolError::new(
        "OAH_GATES_PATH_INVALID",
        format!("{path}: a gate ledger must be inside the repository"),
    )
}

fn cannot_read_ledger(task: &str, path: &Path, error: impl std::fmt::Display) -> ToolError {
    ToolError::new(
        "OAH_GATES_INVALID",
        format!(
            "cannot read {}: {error}. Fix the ledger and run oah gates lint {task}",
            path.display()
        ),
    )
}
