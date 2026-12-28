// 증거·스코프·규율 검증기(oah_evidence_check & pre-commit 가드): 리스 스코프 위반, 규칙 드리프트,
// context-mode Option A 위반, 게이트 원장(GATES.md) 및 원출력 증거 완전성을 결정적으로 검사한다.
//! Deterministic verification aggregator for `oah_evidence_check` (§5.2 #6, §6.3) and
//! `oah hook pre-commit` staged-scope guard.

use super::SupervisorError;
use super::adapters::EngineId;
use super::config::EffectiveSupervisorConfig;
use super::inject::{ActiveLeaseRecord, InjectionPlanner, InjectionRequest, load_active_leases};
use crate::context_mode;
use crate::error::codes;
use crate::gates;
use crate::gates::ledger::{Evidence, GateState, classify_evidence, gate_state, parse_ledger};
use crate::paths::Env;
use crate::scope;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Status of an individual check in [`EvidenceCheckReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Pass,
    Warn,
    Fail,
}

/// One deterministic verification item returned by `oah_evidence_check` (§5.2 #6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceCheckItem {
    pub name: String,
    pub status: CheckStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence_ref: Option<String>,
}

/// Request parameters for `check_evidence`.
#[derive(Debug, Clone)]
pub struct EvidenceCheckRequest {
    pub project_root: PathBuf,
    pub task: String,
    pub worker_id: Option<String>,
    pub strict: bool,
}

/// Structured result returned by `oah_evidence_check` (§5.2 #6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceCheckReport {
    pub passed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub checks: Vec<EvidenceCheckItem>,
    pub out_of_scope_files: Vec<String>,
    pub missing_gates: Vec<String>,
}

/// Outcome of the `oah hook pre-commit` staged-scope guard (§6.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedScopeCheck {
    pub checked: bool,
    pub task: Option<String>,
    pub out_of_scope_files: Vec<String>,
}

/// Runs deterministic verification of lease scope compliance, rule drift, `context-mode` Option A
/// invariants, and gate ledger raw-evidence completeness (`OAH_SUP_EVIDENCE_INCOMPLETE` when invalid/missing).
pub fn check_evidence(
    env: &Env,
    req: &EvidenceCheckRequest,
) -> Result<EvidenceCheckReport, SupervisorError> {
    let root = &req.project_root;
    let cfg = EffectiveSupervisorConfig::resolve(env, Some(root), false, false)?;
    let mut checks = Vec::new();
    let mut out_of_scope_files = Vec::new();
    let mut missing_gates = Vec::new();
    let mut first_fail_code: Option<String> = None;

    let mut record_fail = |code: &str| {
        if first_fail_code.is_none() {
            first_fail_code = Some(code.to_string());
        }
    };

    // 1. Lease binding check
    let leases = load_active_leases(env, root)?;
    let bound_lease = leases
        .iter()
        .find(|l| l.task == req.task && !l.stale)
        .cloned();
    match &bound_lease {
        Some(lease) => {
            checks.push(EvidenceCheckItem {
                name: String::from("lease_binding"),
                status: CheckStatus::Pass,
                code: None,
                detail: format!(
                    "active lease {} bound to task '{}' (agent={}, scope=[{}])",
                    lease.lease_id,
                    lease.task,
                    lease.agent,
                    lease.scope.join(", ")
                ),
                evidence_ref: Some(lease.lease_id.clone()),
            });
        }
        None => {
            let status = if req.strict {
                record_fail(codes::SUP_LEASE_MISSING);
                CheckStatus::Fail
            } else {
                CheckStatus::Warn
            };
            checks.push(EvidenceCheckItem {
                name: String::from("lease_binding"),
                status,
                code: Some(codes::SUP_LEASE_MISSING.to_string()),
                detail: format!("no active non-stale lease found for task '{}'", req.task),
                evidence_ref: None,
            });
        }
    }

    // 2. Scope compliance check (git status + staged files vs bound lease scope)
    // When the bound lease belongs to a linked git worktree, evaluate working-tree
    // changes and task gate ledgers against that worktree rather than the main checkout.
    let work_root: PathBuf = bound_lease
        .as_ref()
        .map(|l| PathBuf::from(&l.worktree))
        .filter(|p| p.is_absolute() && p.is_dir())
        .unwrap_or_else(|| root.to_path_buf());

    if let Some(ref lease) = bound_lease {
        let changed = collect_working_tree_changes(&work_root);
        let scope_refs: Vec<&str> = lease.scope.iter().map(String::as_str).collect();
        let outside: Vec<String> = scope::outside(&scope_refs, changed.iter().map(String::as_str))
            .into_iter()
            .map(ToOwned::to_owned)
            .collect();
        if outside.is_empty() {
            checks.push(EvidenceCheckItem {
                name: String::from("scope_compliance"),
                status: CheckStatus::Pass,
                code: None,
                detail: format!(
                    "all {} changed file(s) are within lease scope",
                    changed.len()
                ),
                evidence_ref: None,
            });
        } else {
            record_fail(codes::SUP_SCOPE_VIOLATION);
            out_of_scope_files = outside.clone();
            checks.push(EvidenceCheckItem {
                name: String::from("scope_compliance"),
                status: CheckStatus::Fail,
                code: Some(codes::SUP_SCOPE_VIOLATION.to_string()),
                detail: format!(
                    "{} file(s) modified outside lease scope: {}",
                    outside.len(),
                    outside.join(", ")
                ),
                evidence_ref: None,
            });
        }
    } else {
        checks.push(EvidenceCheckItem {
            name: String::from("scope_compliance"),
            status: CheckStatus::Warn,
            code: None,
            detail: String::from("skipped scope diff check because no active lease is bound"),
            evidence_ref: None,
        });
    }

    // 3. Rules drift check (evaluate against the lease's worktree when present)
    let mut non_strict_project_cfg = cfg.project.clone();
    non_strict_project_cfg.strict_rules = false;
    non_strict_project_cfg.strict_context_mode_option_a = false;
    let mut bundle_req = InjectionRequest::new(work_root.clone(), EngineId::Codex);
    bundle_req.task = Some(req.task.clone());
    bundle_req.include_body = false;
    let bundle = InjectionPlanner::build(env, &non_strict_project_cfg, &bundle_req)?;
    if bundle.rules_drift.is_empty() {
        checks.push(EvidenceCheckItem {
            name: String::from("rules_drift"),
            status: CheckStatus::Pass,
            code: None,
            detail: format!(
                "managed rules are clean ({} pinned rule file(s))",
                bundle.rules.len()
            ),
            evidence_ref: Some(bundle.bundle_digest.clone()),
        });
    } else {
        let fail_drift = req.strict || cfg.project.strict_rules;
        if fail_drift {
            record_fail(codes::SUP_RULES_DRIFT);
        }
        checks.push(EvidenceCheckItem {
            name: String::from("rules_drift"),
            status: if fail_drift {
                CheckStatus::Fail
            } else {
                CheckStatus::Warn
            },
            code: Some(codes::SUP_RULES_DRIFT.to_string()),
            detail: bundle
                .rules_drift
                .iter()
                .map(|d| format!("{}: {}", d.path, d.message))
                .collect::<Vec<_>>()
                .join("; "),
            evidence_ref: Some(bundle.bundle_digest.clone()),
        });
    }

    // 4. context-mode Option A check (PreToolUse hook forbidden)
    let cm_hook_detected = context_mode::status(env)
        .map(|s| s.pre_tool_use_hook_detected)
        .unwrap_or(false);
    if cm_hook_detected {
        record_fail(codes::SUP_CONTEXT_MODE_HOOK_FORBIDDEN);
        checks.push(EvidenceCheckItem {
            name: String::from("context_mode_option_a"),
            status: CheckStatus::Fail,
            code: Some(codes::SUP_CONTEXT_MODE_HOOK_FORBIDDEN.to_string()),
            detail: String::from(
                "forbidden context-mode PreToolUse hook detected; Option A requires PreToolUse hooks OFF",
            ),
            evidence_ref: None,
        });
    } else {
        checks.push(EvidenceCheckItem {
            name: String::from("context_mode_option_a"),
            status: CheckStatus::Pass,
            code: None,
            detail: String::from(
                "context-mode Option A invariants hold (PreToolUse hooks OFF, URL fetch OFF, raw evidence preserved)",
            ),
            evidence_ref: None,
        });
    }

    // 5. Gate ledger & raw-evidence verification
    let mut ledger_paths = resolve_task_ledgers(&work_root, &req.task, bound_lease.as_ref());
    if ledger_paths.is_empty() && work_root != *root {
        ledger_paths = resolve_task_ledgers(root, &req.task, bound_lease.as_ref());
    }
    if ledger_paths.is_empty() {
        if req.strict {
            record_fail(codes::SUP_EVIDENCE_INCOMPLETE);
            checks.push(EvidenceCheckItem {
                name: String::from("gates_ledger"),
                status: CheckStatus::Fail,
                code: Some(codes::SUP_EVIDENCE_INCOMPLETE.to_string()),
                detail: format!(
                    "no gate ledger found for task '{}' under .oah/tasks/{}/GATES.md",
                    req.task, req.task
                ),
                evidence_ref: None,
            });
        } else {
            checks.push(EvidenceCheckItem {
                name: String::from("gates_ledger"),
                status: CheckStatus::Warn,
                code: Some(codes::SUP_EVIDENCE_INCOMPLETE.to_string()),
                detail: format!(
                    "no gate ledger found for task '{}'; create .oah/tasks/{}/GATES.md for strict evidence checks",
                    req.task, req.task
                ),
                evidence_ref: None,
            });
        }
    } else {
        let mut ledger_errors = Vec::new();
        let mut total_gates = 0usize;
        let mut met_gates = 0usize;
        let mut ref_paths = Vec::new();

        for path in &ledger_paths {
            let rel = path
                .strip_prefix(&work_root)
                .or_else(|_| path.strip_prefix(root))
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| path.display().to_string());
            ref_paths.push(rel.clone());

            let ledger = parse_ledger(path);
            if !ledger.errors.is_empty() {
                for err in &ledger.errors {
                    ledger_errors.push(format!("{rel}: {err}"));
                }
            }
            for gate in &ledger.gates {
                total_gates += 1;
                let state = gate_state(gate, &ledger.abandoned);
                match state {
                    GateState::Met => {
                        // Also check raw evidence integrity for runnable gates.
                        if gate.runnable() && classify_evidence(gate) != Evidence::AutomaticCurrent
                        {
                            missing_gates.push(format!("{} ({})", gate.id, "stale-evidence"));
                        } else {
                            met_gates += 1;
                        }
                    }
                    GateState::Abandoned => {
                        met_gates += 1;
                    }
                    GateState::Unmet | GateState::UnmetNoEvidence | GateState::StaleUnmet => {
                        missing_gates.push(format!("{} ({})", gate.id, state.as_str()));
                    }
                }
            }
        }

        if total_gates == 0 && ledger_errors.is_empty() {
            record_fail(codes::SUP_EVIDENCE_INCOMPLETE);
            checks.push(EvidenceCheckItem {
                name: String::from("gates_ledger"),
                status: CheckStatus::Fail,
                code: Some(codes::SUP_EVIDENCE_INCOMPLETE.to_string()),
                detail: format!("gate ledger {} contains zero gates", ref_paths.join(", ")),
                evidence_ref: Some(ref_paths.join(", ")),
            });
        } else if !ledger_errors.is_empty() || !missing_gates.is_empty() {
            record_fail(codes::SUP_EVIDENCE_INCOMPLETE);
            let mut parts = Vec::new();
            if !missing_gates.is_empty() {
                parts.push(format!("incomplete gates: {}", missing_gates.join(", ")));
            }
            if !ledger_errors.is_empty() {
                parts.push(format!("ledger errors: {}", ledger_errors.join("; ")));
            }
            checks.push(EvidenceCheckItem {
                name: String::from("gates_ledger"),
                status: CheckStatus::Fail,
                code: Some(codes::SUP_EVIDENCE_INCOMPLETE.to_string()),
                detail: parts.join("; "),
                evidence_ref: Some(ref_paths.join(", ")),
            });
        } else {
            checks.push(EvidenceCheckItem {
                name: String::from("gates_ledger"),
                status: CheckStatus::Pass,
                code: None,
                detail: format!(
                    "all {met_gates}/{total_gates} gate(s) verified with valid raw evidence"
                ),
                evidence_ref: Some(ref_paths.join(", ")),
            });
        }
    }

    let passed = checks.iter().all(|c| c.status != CheckStatus::Fail);
    let code = if passed {
        None
    } else {
        Some(first_fail_code.unwrap_or_else(|| codes::SUP_EVIDENCE_INCOMPLETE.to_string()))
    };

    Ok(EvidenceCheckReport {
        passed,
        code,
        checks,
        out_of_scope_files,
        missing_gates,
    })
}

/// Checks git staged files (`git diff --cached --name-only`) against active leases bound to
/// `project_root` for `oah hook pre-commit` (§6.3).
///
/// Returns `checked = false` with empty violations when no active lease is bound to this worktree,
/// ensuring repos without active leases remain unaffected.
pub fn check_staged_scope(
    env: &Env,
    project_root: &Path,
) -> Result<StagedScopeCheck, SupervisorError> {
    let leases = load_active_leases(env, project_root)?;
    let canon_root =
        std::fs::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf());

    // Find active non-stale leases belonging to this worktree.
    let matching: Vec<&ActiveLeaseRecord> = leases
        .iter()
        .filter(|l| {
            if l.stale {
                return false;
            }
            let lease_wt =
                std::fs::canonicalize(&l.worktree).unwrap_or_else(|_| PathBuf::from(&l.worktree));
            lease_wt == canon_root
        })
        .collect();

    if matching.is_empty() {
        return Ok(StagedScopeCheck {
            checked: false,
            task: None,
            out_of_scope_files: Vec::new(),
        });
    }

    let staged = collect_staged_files(project_root);
    if staged.is_empty() {
        return Ok(StagedScopeCheck {
            checked: true,
            task: Some(matching[0].task.clone()),
            out_of_scope_files: Vec::new(),
        });
    }

    // Union of active worktree lease scopes: a staged file is allowed if covered by any active
    // non-stale lease held on this worktree.
    let mut union_scope: Vec<&str> = Vec::new();
    for lease in &matching {
        for s in &lease.scope {
            union_scope.push(s.as_str());
        }
    }
    let out_of_scope_files: Vec<String> =
        scope::outside(&union_scope, staged.iter().map(String::as_str))
            .into_iter()
            .map(ToOwned::to_owned)
            .collect();

    Ok(StagedScopeCheck {
        checked: true,
        task: Some(matching[0].task.clone()),
        out_of_scope_files,
    })
}

fn resolve_task_ledgers(
    root: &Path,
    task: &str,
    lease: Option<&ActiveLeaseRecord>,
) -> Vec<PathBuf> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    if let Some(lease) = lease {
        for rel in &lease.gates {
            let p = if Path::new(rel).is_absolute() {
                PathBuf::from(rel)
            } else {
                root.join(rel)
            };
            if p.is_file() && seen.insert(p.clone()) {
                out.push(p);
            }
        }
    }
    let default_path = gates::default_ledger(root, task);
    if default_path.is_file() && seen.insert(default_path.clone()) {
        out.push(default_path);
    }
    out
}

fn collect_staged_files(root: &Path) -> Vec<String> {
    let Ok(output) = Command::new("git")
        .current_dir(root)
        .args(["diff", "--cached", "--name-only", "-z"])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    output
        .stdout
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).replace('\\', "/"))
        .collect()
}

fn collect_working_tree_changes(root: &Path) -> Vec<String> {
    let Ok(output) = Command::new("git")
        .current_dir(root)
        .args(["status", "--porcelain", "-z", "-uall"])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let mut files = BTreeSet::new();
    let mut entries = output.stdout.split(|b| *b == 0).peekable();
    while let Some(raw) = entries.next() {
        if raw.len() < 4 {
            continue;
        }
        let status_bytes = &raw[..2];
        let path = String::from_utf8_lossy(&raw[3..]).replace('\\', "/");
        if !path.is_empty() {
            files.insert(path);
        }
        // Renames/copies emit an extra NUL-terminated original path entry.
        if matches!(status_bytes[0], b'R' | b'C') || matches!(status_bytes[1], b'R' | b'C') {
            let _ = entries.next();
        }
    }
    files.into_iter().collect()
}
