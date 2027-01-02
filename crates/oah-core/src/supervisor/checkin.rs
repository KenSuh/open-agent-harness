// 외부 워커 체크인 및 하트비트: Orca·tmux·VS Code·Cursor·단독 터미널에서 띄운 워커를
// 리스·스코프 충돌 검사 및 자동 규율 번들 주입과 함께 Supervisor 상태 머신에 편입한다.
//! External multiplexer/IDE worker check-in, heartbeat, and governed managed-worker spawn helper (§6.2, §7).

use super::adapters::{EngineAdvisory, EngineId, EngineRegistry, SpawnRequest};
use super::config::{EffectiveSupervisorConfig, OptOutSource};
use super::daemon::request_once;
use super::inject::{
    ActiveLeaseRecord, InjectionBundle, InjectionPlanner, InjectionRequest, load_active_leases,
};
use super::ipc::{self, IO_TIMEOUT};
use super::protocol::{
    CheckinParams, CompleteWorkerParams, HeartbeatParams, RequestOp, ResponsePayload, SpawnParams,
    StatusParams, WorkerOrigin, WorkerState, WorkerSummary,
};
use super::{ClientOptions, StartReason, SupervisorError};
use crate::error::codes;
use crate::paths::{self, Env};
use crate::scope;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Canonical multiplexer identifiers accepted by `oah checkin --multiplexer`.
pub const MULTIPLEXERS: &[&str] = &["orca", "tmux", "vscode", "cursor", "terminal", "standalone"];

/// Roles considered write-capable for scope collision enforcement (§7.2 Pillar 4).
pub fn is_write_role(role: &str) -> bool {
    let r = role.trim().to_ascii_lowercase();
    !matches!(r.as_str(), "review" | "research" | "readonly" | "read-only")
}

/// Request to check an externally spawned worker (Orca/tmux/VS Code/Cursor/terminal) into the Supervisor.
#[derive(Debug, Clone)]
pub struct CheckinRequest {
    pub project_root: Option<PathBuf>,
    pub task: String,
    pub engine: String,
    pub role: String,
    pub multiplexer: Option<String>,
    pub external_id: Option<String>,
    pub scope: Vec<String>,
    pub effort: Option<String>,
    pub emit_bundle: bool,
    /// When `true` (default per §6.2), fails closed with `OAH_SUP_LEASE_MISSING` if `task` has no active lease.
    pub require_lease: bool,
    pub pid: Option<u32>,
    pub stall_warn_secs: Option<u64>,
    pub stall_timeout_secs: Option<u64>,
}

impl CheckinRequest {
    pub fn new(task: impl Into<String>, engine: impl Into<String>) -> Self {
        Self {
            project_root: None,
            task: task.into(),
            engine: engine.into(),
            role: String::from("implementation"),
            multiplexer: None,
            external_id: None,
            scope: Vec::new(),
            effort: None,
            emit_bundle: false,
            require_lease: true,
            pid: None,
            stall_warn_secs: None,
            stall_timeout_secs: None,
        }
    }
}

/// Structured outcome returned by [`checkin`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckinOutcome {
    pub worker: WorkerSummary,
    pub bundle: InjectionBundle,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundle_header: Option<String>,
}

/// Structured outcome returned by [`heartbeat`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeartbeatOutcome {
    pub worker_id: String,
    pub last_activity_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Structured outcome returned by [`spawn_governed_worker`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GovernedSpawnOutcome {
    pub worker: WorkerSummary,
    pub bundle: InjectionBundle,
    pub model: Option<String>,
    pub advisories: Vec<EngineAdvisory>,
}

/// Auto-detects the surrounding terminal multiplexer or IDE from process environment variables.
pub fn detect_multiplexer(env: &Env) -> String {
    if env.non_empty("ORCA_TERMINAL_ID").is_some()
        || env.non_empty("ORCA_DISPATCH_ID").is_some()
        || env.non_empty("ORCA_WORKTREE").is_some()
    {
        return String::from("orca");
    }
    if env.non_empty("TMUX").is_some() || env.non_empty("TMUX_PANE").is_some() {
        return String::from("tmux");
    }
    if env.non_empty("CURSOR_TRACE_ID").is_some()
        || env
            .non_empty("TERM_PROGRAM")
            .and_then(|v| v.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("cursor"))
    {
        return String::from("cursor");
    }
    if env.non_empty("VSCODE_IPC_HOOK_CLI").is_some()
        || env.non_empty("VSCODE_PID").is_some()
        || env
            .non_empty("TERM_PROGRAM")
            .and_then(|v| v.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("vscode"))
    {
        return String::from("vscode");
    }
    String::from("terminal")
}

/// Auto-detects an external pane/dispatch identifier from environment variables when omitted.
pub fn detect_external_id(env: &Env) -> Option<String> {
    for key in ["ORCA_DISPATCH_ID", "ORCA_TERMINAL_ID", "TMUX_PANE"] {
        if let Some(val) = env.non_empty(key).and_then(|v| v.to_str()) {
            return Some(val.to_string());
        }
    }
    None
}

/// Atomically checks an externally-spawned worker into the Supervisor (§6.2):
/// 1. Resolves config & validates active lease (`OAH_SUP_LEASE_MISSING`)
/// 2. Verifies no write-role scope collision with active workers (`OAH_SUP_SCOPE_CONFLICT`)
/// 3. Compiles and verifies the SHA-256-pinned [`InjectionBundle`] (rules drift, `context-mode` Option A, skills, effort <= high)
/// 4. Auto-starts the Supervisor daemon (unless opted out) and registers the external worker.
pub fn checkin(
    env: &Env,
    req: CheckinRequest,
    options: &ClientOptions,
) -> Result<CheckinOutcome, SupervisorError> {
    if req.task.trim().is_empty() {
        return Err(SupervisorError::invalid_request(
            "checkin requires a non-empty --task",
        ));
    }
    let engine_id = EngineId::parse(&req.engine)?;
    let mut opts = options.clone();
    if opts.project_root.is_none() {
        opts.project_root = req.project_root.clone();
    }
    let cfg = EffectiveSupervisorConfig::resolve(
        env,
        opts.project_root.as_deref(),
        opts.no_supervisor,
        opts.isolated,
    )?;
    cfg.require_enabled(env, StartReason::Checkin)?;

    let project_root = cfg
        .project_root
        .clone()
        .unwrap_or_else(|| env.cwd().to_path_buf());
    let project_id = resolve_project_id(env, &project_root);

    // 1. Validate lease & resolve effective scope
    let lease = resolve_task_lease(env, &project_root, &req.task, req.require_lease)?;
    let effective_scope = resolve_effective_scope(&req.scope, lease.as_ref(), &project_root)?;

    // 2. Ensure Supervisor daemon is started and check active write-role scope conflicts.
    super::ensure_started_with(env, StartReason::Checkin, &opts)?;
    if is_write_role(&req.role) && !effective_scope.is_empty() {
        check_active_scope_conflict(
            env,
            project_id.as_deref(),
            &req.task,
            &effective_scope,
            &opts,
        )?;
    }

    // 3. Build & verify Discipline Injection Bundle (strict_rules + context-mode Option A + effort <= high)
    let mut inj_req = InjectionRequest::new(project_root.clone(), engine_id.clone());
    inj_req.task = Some(req.task.clone());
    inj_req.role = req.role.clone();
    inj_req.requested_effort = req.effort.clone();
    inj_req.requested_scope = effective_scope.clone();
    inj_req.include_body = req.emit_bundle;
    let bundle = InjectionPlanner::build(env, &cfg.project, &inj_req)?;

    // 4. Register ExternalWorker with Supervisor daemon
    let pid = req.pid.unwrap_or_else(std::process::id);
    let pid_started_at = ipc::process_identity(pid).map(|id| id.started_at);
    let multiplexer = req
        .multiplexer
        .map(|m| m.trim().to_ascii_lowercase())
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| detect_multiplexer(env));
    let external_id = req.external_id.or_else(|| detect_external_id(env));

    let params = CheckinParams {
        project_id,
        task: req.task,
        engine: engine_id.as_str(),
        role: req.role,
        multiplexer,
        external_id,
        pid,
        pid_started_at,
        cwd: env.cwd().display().to_string(),
        worktree: lease
            .as_ref()
            .map(|l| l.worktree.clone())
            .or_else(|| Some(project_root.display().to_string())),
        lease_id: lease.as_ref().map(|l| l.lease_id.clone()),
        lease_expires_at: lease.as_ref().map(|l| l.expires_at.clone()),
        scope: effective_scope,
        bundle_digest: Some(bundle.bundle_digest.clone()),
        effort: Some(
            req.effort
                .unwrap_or_else(|| bundle.effective_effort.clone()),
        ),
        stall_warn_secs: req.stall_warn_secs,
        stall_timeout_secs: req.stall_timeout_secs,
    };

    let worker = super::checkin_worker(env, params, &opts)?;
    let bundle_header = req.emit_bundle.then(|| bundle.render_prompt_header());

    Ok(CheckinOutcome {
        worker,
        bundle,
        bundle_header,
    })
}

/// Sends a heartbeat for an active worker (`oah checkin heartbeat --worker <id>`).
pub fn heartbeat(
    env: &Env,
    worker_id: String,
    note: Option<String>,
    options: &ClientOptions,
) -> Result<HeartbeatOutcome, SupervisorError> {
    if worker_id.trim().is_empty() {
        return Err(SupervisorError::invalid_request(
            "heartbeat requires a non-empty --worker id",
        ));
    }
    let last_activity_at = super::heartbeat_worker(
        env,
        HeartbeatParams {
            worker_id: worker_id.clone(),
            note: note.clone(),
            lease_id: None,
            lease_expires_at: None,
        },
        options,
    )?;
    Ok(HeartbeatOutcome {
        worker_id,
        last_activity_at,
        note,
    })
}

/// Spawns a governed managed worker using [`EngineRegistry`] + [`InjectionPlanner`] + Supervisor daemon.
/// Used by both `oah_worker_spawn` (MCP) and `oah supervisor spawn` (CLI).
#[allow(clippy::too_many_arguments)]
pub fn spawn_governed_worker(
    env: &Env,
    project_root: &Path,
    requested_engine: Option<&str>,
    task: String,
    brief: String,
    role: String,
    requested_effort: Option<String>,
    model: Option<String>,
    worktree: Option<PathBuf>,
    requested_scope: Vec<String>,
    explicit_skills: Vec<String>,
    timeout_secs: Option<u64>,
    stall_warn_secs: Option<u64>,
    stall_timeout_secs: Option<u64>,
    prior_executor: Option<&str>,
    require_lease: bool,
    options: &ClientOptions,
) -> Result<GovernedSpawnOutcome, SupervisorError> {
    if task.trim().is_empty() {
        return Err(SupervisorError::invalid_request("task must not be empty"));
    }
    if brief.trim().is_empty() {
        return Err(SupervisorError::invalid_request("brief must not be empty"));
    }
    if brief.len() > 65_536 {
        return Err(SupervisorError::invalid_request(
            "brief exceeds 65536-byte limit",
        ));
    }
    let mut opts = options.clone();
    opts.project_root = Some(project_root.to_path_buf());
    let cfg = EffectiveSupervisorConfig::resolve(
        env,
        Some(project_root),
        opts.no_supervisor,
        opts.isolated,
    )?;
    cfg.require_enabled(env, StartReason::AutoCli)?;

    let project_id = resolve_project_id(env, project_root);

    // 1. Resolve engine via EngineRegistry (handles built-ins, custom engines, and single-agent fallback)
    let registry = EngineRegistry::from_project_config(&cfg.project)?;
    let resolved = registry.resolve_engine(env, requested_engine, &role, prior_executor)?;

    // 2. Lease & scope check
    let lease = resolve_task_lease(env, project_root, &task, require_lease)?;
    let effective_scope = resolve_effective_scope(&requested_scope, lease.as_ref(), project_root)?;

    // 3. Auto-start daemon and verify no active write-role scope collision
    super::ensure_started_with(env, StartReason::AutoCli, &opts)?;
    if is_write_role(&role) && !effective_scope.is_empty() {
        check_active_scope_conflict(env, project_id.as_deref(), &task, &effective_scope, &opts)?;
    }

    // 4. Auto-select effort (low|medium|high) via local Stage-1 signal scorer when caller omits
    //    --effort, instead of blindly defaulting to `high`. Explicit `low` is always preserved.
    let resolved_effort = match requested_effort {
        Some(raw) if !raw.trim().is_empty() => Some(raw),
        _ => {
            let role_lower = role.trim().to_ascii_lowercase();
            let kind_hint = match role_lower.as_str() {
                "review" | "reviewer" | "audit" | "gate" => Some("review"),
                "docs" | "quick" | "chore" => Some("quick"),
                "design" | "architect" | "security" | "migration" => Some("design"),
                _ => None,
            };
            let stage1 =
                crate::router::signals::score_stage1(&crate::router::signals::SignalInput {
                    prompt: &brief,
                    kind_hint,
                    ..Default::default()
                });
            Some(stage1.effort.as_str().to_owned())
        }
    };

    // 5. Build SHA-256 InjectionBundle (enforces rules drift, context-mode Option A, effort <= high)
    let mut inj_req =
        InjectionRequest::new(project_root.to_path_buf(), resolved.adapter.id().clone());
    inj_req.task = Some(task.clone());
    inj_req.role = role.clone();
    inj_req.requested_effort = resolved_effort.clone();
    inj_req.explicit_skills = explicit_skills.clone();
    inj_req.requested_scope = effective_scope.clone();
    inj_req.include_body = true;
    let mut bundle = InjectionPlanner::build(env, &cfg.project, &inj_req)?;
    for adv in &resolved.advisories {
        bundle.advisories.push(super::inject::BundleAdvisory {
            code: adv.code.clone(),
            message: adv.message.clone(),
        });
    }

    // 6. Build non-shell SpawnSpec via the selected EngineExecutionAdapter
    let requested_effort_for_audit = resolved_effort.clone();
    let spawn_req = SpawnRequest {
        project_root: project_root.to_path_buf(),
        worktree: worktree
            .clone()
            .or_else(|| lease.as_ref().map(|l| PathBuf::from(&l.worktree))),
        task: task.clone(),
        role: role.clone(),
        brief,
        requested_effort: resolved_effort,
        effort_cap: Some(bundle.effective_effort_cap.clone()),
        model: model.clone(),
        scope: effective_scope.clone(),
        skills: explicit_skills,
        timeout_secs,
        stall_warn_secs,
        stall_timeout_secs,
    };
    let spec = resolved
        .adapter
        .build_spawn_spec(&spawn_req, &bundle, &resolved.probe)?;

    // 6. Dispatch Spawn IPC to Supervisor daemon
    let params = SpawnParams {
        program: spec.program.display().to_string(),
        args: spec.args,
        cwd: spec.cwd.display().to_string(),
        env_overrides: spec.env,
        project_id,
        task,
        engine: resolved.adapter.id().as_str(),
        role,
        effort: Some(requested_effort_for_audit.unwrap_or_else(|| spec.effective_effort.clone())),
        worktree: Some(spec.cwd.display().to_string()),
        lease_id: lease.as_ref().map(|l| l.lease_id.clone()),
        lease_expires_at: lease.as_ref().map(|l| l.expires_at.clone()),
        scope: effective_scope,
        bundle_digest: Some(bundle.bundle_digest.clone()),
        timeout_secs,
        stall_warn_secs,
        stall_timeout_secs,
    };

    let worker = super::spawn_worker(env, params, &opts)?;

    Ok(GovernedSpawnOutcome {
        worker,
        bundle,
        model: spec.model,
        advisories: resolved.advisories,
    })
}

fn resolve_task_lease(
    env: &Env,
    project_root: &Path,
    task: &str,
    require_lease: bool,
) -> Result<Option<ActiveLeaseRecord>, SupervisorError> {
    let leases = load_active_leases(env, project_root)?;
    let found = leases.into_iter().find(|l| l.task == task && !l.stale);
    if found.is_none() && require_lease {
        return Err(SupervisorError::new(
            codes::SUP_LEASE_MISSING,
            format!(
                "no active non-stale lease found for task '{task}'; run `oah start --task {task} ...` first"
            ),
        ));
    }
    Ok(found)
}

fn resolve_effective_scope(
    requested: &[String],
    lease: Option<&ActiveLeaseRecord>,
    project_root: &Path,
) -> Result<Vec<String>, SupervisorError> {
    if requested.is_empty() {
        return Ok(lease.map(|l| l.scope.clone()).unwrap_or_default());
    }
    let refs: Vec<&str> = requested.iter().map(String::as_str).collect();
    let normalized = match scope::normalize(&refs, project_root) {
        Ok(norm) => norm,
        Err(_) => requested.to_vec(),
    };
    if let Some(lease) = lease {
        let lease_refs: Vec<&str> = lease.scope.iter().map(String::as_str).collect();
        let outside = scope::outside(&lease_refs, normalized.iter().map(String::as_str));
        if !outside.is_empty() {
            return Err(SupervisorError::new(
                codes::SUP_SCOPE_VIOLATION,
                format!(
                    "requested scope [{}] exceeds active lease scope [{}]",
                    outside.join(", "),
                    lease.scope.join(", ")
                ),
            ));
        }
    }
    Ok(normalized)
}

fn check_active_scope_conflict(
    env: &Env,
    project_id: Option<&str>,
    task: &str,
    requested_scope: &[String],
    options: &ClientOptions,
) -> Result<(), SupervisorError> {
    let Some(snapshot) =
        super::status_if_running(env, project_id.map(ToOwned::to_owned), Some(0), options)?
    else {
        return Ok(());
    };
    let req_refs: Vec<&str> = requested_scope.iter().map(String::as_str).collect();
    for worker in &snapshot.workers {
        if !worker.state.is_active() || worker.task == task || !is_write_role(&worker.role) {
            continue;
        }
        // Inspect worker detail to compare scopes.
        let Ok(detail) = super::inspect_worker(env, worker.worker_id.clone(), Some(0), options)
        else {
            continue;
        };
        if detail.scope.is_empty() {
            continue;
        }
        let other_refs: Vec<&str> = detail.scope.iter().map(String::as_str).collect();
        if scope::overlaps(&req_refs, &other_refs) {
            return Err(SupervisorError::new(
                codes::SUP_SCOPE_CONFLICT,
                format!(
                    "scope [{}] overlaps active write worker {} (task '{}', scope [{}])",
                    requested_scope.join(", "),
                    worker.worker_id,
                    worker.task,
                    detail.scope.join(", ")
                ),
            ));
        }
    }
    Ok(())
}

pub fn resolve_project_id(env: &Env, project_root: &Path) -> Option<String> {
    if let Ok(project) = paths::locate_project(env, project_root) {
        let canonical_root = canonical_repo_root(&project);
        return Some(paths::folder_id(&canonical_root));
    }
    Some(paths::folder_id(project_root))
}

fn canonical_repo_root(project: &paths::Project) -> PathBuf {
    match &project.kind {
        paths::ProjectKind::Git { common_dir } => {
            if common_dir.file_name().is_some_and(|name| name == ".git")
                && let Some(parent) = common_dir.parent()
                && let Ok(canon) = paths::canonical_folder(parent)
            {
                return canon;
            }
            paths::canonical_folder(common_dir).unwrap_or_else(|_| common_dir.clone())
        }
        paths::ProjectKind::Folder { .. } => {
            paths::canonical_folder(&project.root).unwrap_or_else(|_| project.root.clone())
        }
    }
}

/// Infers the surrounding multiplexer for a lease session. Falls back to inspecting the
/// lease's worktree path (for example Orca workspace paths) when called from a GUI process
/// that does not inherit terminal multiplexer environment variables.
pub fn infer_multiplexer_for_lease(env: &Env, worktree: &str) -> String {
    let detected = detect_multiplexer(env);
    if detected != "terminal" {
        return detected;
    }
    let components: Vec<String> = Path::new(worktree)
        .components()
        .filter_map(|c| c.as_os_str().to_str().map(|s| s.to_ascii_lowercase()))
        .collect();
    if components
        .windows(2)
        .any(|w| w[0] == "orca" && w[1] == "workspaces")
    {
        return String::from("orca");
    }
    detected
}

fn is_lease_synced_summary(worker: &WorkerSummary) -> bool {
    worker.origin == WorkerOrigin::External
        && worker.pid.is_none()
        && worker
            .external_id
            .as_deref()
            .is_some_and(|id| id.starts_with("lease:"))
}

fn build_lease_checkin_params(
    env: &Env,
    project_root: &Path,
    project_id: Option<String>,
    lease: &ActiveLeaseRecord,
) -> CheckinParams {
    let worktree = if lease.worktree.trim().is_empty() {
        project_root.display().to_string()
    } else {
        lease.worktree.clone()
    };
    let engine = EngineId::parse(&lease.agent)
        .map(|id| id.as_str())
        .unwrap_or_else(|_| lease.agent.trim().to_ascii_lowercase());
    let multiplexer = infer_multiplexer_for_lease(env, &worktree);
    let external_id = Some(format!("lease:{}", lease.lease_id));
    CheckinParams {
        project_id,
        task: lease.task.clone(),
        engine,
        role: String::from("implementation"),
        multiplexer,
        external_id,
        pid: 0,
        pid_started_at: None,
        cwd: worktree.clone(),
        worktree: Some(worktree),
        lease_id: Some(lease.lease_id.clone()),
        lease_expires_at: (!lease.expires_at.is_empty()).then(|| lease.expires_at.clone()),
        scope: lease.scope.clone(),
        bundle_digest: None,
        effort: None,
        // Lease-backed sessions do not emit periodic `oah checkin heartbeat` pings;
        // disable heartbeat-silence stall timers while preserving lease expiry alerts.
        stall_warn_secs: Some(0),
        stall_timeout_secs: Some(0),
    }
}

/// Best-effort syncs a started or renewed lease session (`oah start` / `oah renew`) into the
/// Supervisor daemon so active CLI/worktree sessions appear live in Supervisor views.
pub fn sync_lease_session(
    env: &Env,
    project_root: &Path,
    task: &str,
    options: &ClientOptions,
) -> Result<Option<WorkerSummary>, SupervisorError> {
    let mut opts = options.clone();
    if opts.project_root.is_none() {
        opts.project_root = Some(project_root.to_path_buf());
    }
    let cfg = EffectiveSupervisorConfig::resolve(
        env,
        opts.project_root.as_deref(),
        opts.no_supervisor,
        opts.isolated,
    )?;
    if cfg.opt_out_reason(env, StartReason::AutoCli).is_some() {
        return Ok(None);
    }
    super::ensure_started_with(env, StartReason::AutoCli, &opts)?;

    let leases = load_active_leases(env, project_root)?;
    let Some(lease) = leases.into_iter().find(|l| l.task == task && !l.stale) else {
        return Ok(None);
    };
    let project_id = resolve_project_id(env, project_root);

    if let Ok(Some(snapshot)) = super::status_if_running(env, project_id.clone(), Some(0), &opts)
        && let Some(existing) = snapshot
            .workers
            .iter()
            .find(|w| w.state.is_active() && w.task == lease.task)
    {
        let _ = super::heartbeat_worker(
            env,
            HeartbeatParams {
                worker_id: existing.worker_id.clone(),
                note: Some(String::from("Lease active.")),
                lease_id: (!lease.lease_id.is_empty()).then(|| lease.lease_id.clone()),
                lease_expires_at: (!lease.expires_at.is_empty()).then(|| lease.expires_at.clone()),
            },
            &opts,
        );
        return Ok(Some(existing.clone()));
    }

    let params = build_lease_checkin_params(env, project_root, project_id, &lease);
    let worker = super::checkin_worker(env, params, &opts)?;
    Ok(Some(worker))
}

/// Best-effort reconciles active on-disk leases for `project_root` into an already-running
/// Supervisor daemon (never auto-starts a stopped daemon).
/// - Active non-stale leases without an active worker (and not explicitly revoked via Kill)
///   are registered as lease-backed external workers.
/// - Lease-backed external workers whose lease is no longer present on disk are completed cleanly
///   (expired `stale` leases still present on disk remain visible in their alert state).
pub fn reconcile_project_leases(
    env: &Env,
    project_root: &Path,
    options: &ClientOptions,
) -> Result<(), SupervisorError> {
    super::build_runtime()?.block_on(reconcile_project_leases_async(env, project_root, options))
}

fn is_hard_opt_out(cfg: &EffectiveSupervisorConfig, env: &Env) -> bool {
    cfg.cli_no_supervisor
        || !cfg.project.enabled
        || matches!(
            cfg.opt_out_reason(env, StartReason::AutoCli),
            Some(OptOutSource::CliFlag | OptOutSource::EnvVar | OptOutSource::ProjectConfig)
        )
}

fn clean_git_command(env: &Env, dir: &Path) -> Option<std::process::Command> {
    let git = paths::find_git(env).ok()?;
    let mut cmd = std::process::Command::new(git);
    cmd.current_dir(dir);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    for (k, _) in std::env::vars_os() {
        let upper = k.to_string_lossy().to_ascii_uppercase();
        if upper.starts_with("GIT_") {
            cmd.env_remove(k);
        }
    }
    for (k, v) in env.vars() {
        let upper = k.to_string_lossy().to_ascii_uppercase();
        if !upper.starts_with("GIT_") {
            cmd.env(k, v);
        }
    }
    Some(cmd)
}

fn git_stdout_trimmed(env: &Env, dir: &Path, args: &[&str]) -> Option<String> {
    let out = clean_git_command(env, dir)?.args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn git_status_ok(env: &Env, dir: &Path, args: &[&str]) -> bool {
    clean_git_command(env, dir)
        .and_then(|mut cmd| cmd.args(args).status().ok())
        .is_some_and(|s| s.success())
}

fn is_integration_branch(env: &Env, main_root: &Path, branch: &str) -> bool {
    if matches!(branch, "main" | "master" | "trunk" | "develop") {
        return true;
    }
    if let Some(origin_head) = git_stdout_trimmed(
        env,
        main_root,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    ) && let Some(default_name) = origin_head.strip_prefix("origin/")
        && branch == default_name
    {
        return true;
    }
    false
}

fn is_oah_metadata_path(rel: &str) -> bool {
    let clean = rel.trim_end_matches('/');
    clean == ".oah"
        || clean.starts_with(".oah/")
        || matches!(clean, "AGENTS.md" | "CLAUDE.md" | "GEMINI.md")
}

/// Returns `Some((lease_branch, main_branch))` ONLY when a linked worktree's feature branch
/// has provably already been merged into the main checkout's default/integration branch:
/// 1. `lease.worktree` is an existing linked worktree belonging to the SAME repository
///    (`--git-common-dir` matches `project`'s `common_dir`), distinct from `main_root`.
/// 2. `main_root` is checked out on a recognized integration/default branch (`main`, `master`,
///    `trunk`, `develop`, or `origin/HEAD`).
/// 3. The worktree's actual current branch equals `lease.branch` (not detached / switched)
///    and differs from `main_branch`.
/// 4. `wt_head` moved strictly forward from `head_at_start` (`is-ancestor head_at_start wt_head`,
///    `wt_head != head_at_start`), differs from `main_head`, is an ancestor of `main_head`,
///    and is NOT on `main`'s `--first-parent` line (excluding `git rebase main` / fast-forwards).
/// 5. There are no staged changes in the worktree, and no non-OAH modified/untracked file
///    in the worktree has a modification time newer than the merge commit.
pub fn is_lease_landed_on_main(
    env: &Env,
    project_root: &Path,
    lease: &ActiveLeaseRecord,
) -> Option<(String, String)> {
    let wt_path = Path::new(&lease.worktree);
    if !wt_path.is_absolute() || !wt_path.is_dir() {
        return None;
    }
    let project = paths::locate_project(env, project_root).ok()?;
    let paths::ProjectKind::Git { ref common_dir } = project.kind else {
        return None;
    };
    let main_root = canonical_repo_root(&project);
    let wt_canon = paths::canonical_folder(wt_path).ok()?;
    if wt_canon == main_root {
        return None;
    }

    // Verify `wt_canon` belongs to the exact same Git repository (`common_dir`).
    let common_canon = paths::canonical_folder(common_dir).ok()?;
    let wt_common_raw = git_stdout_trimmed(env, &wt_canon, &["rev-parse", "--git-common-dir"])?;
    let wt_common_path = if Path::new(&wt_common_raw).is_absolute() {
        PathBuf::from(&wt_common_raw)
    } else {
        wt_canon.join(&wt_common_raw)
    };
    let wt_common_canon = paths::canonical_folder(&wt_common_path).ok()?;
    if wt_common_canon != common_canon {
        return None;
    }

    let lease_branch = lease
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())?;
    let head_at_start = lease
        .head_at_start
        .as_deref()
        .filter(|sha| crate::project_tools::runner::is_commit_id(sha))?;

    // Main checkout must be on a recognized default/integration branch (never a stacked child branch).
    let main_branch = git_stdout_trimmed(env, &main_root, &["symbolic-ref", "--short", "HEAD"])?;
    if !is_integration_branch(env, &main_root, &main_branch) || lease_branch == main_branch {
        return None;
    }

    // Worktree must still be checked out on `lease_branch` (not detached HEAD or switched branch).
    let wt_branch = git_stdout_trimmed(env, &wt_canon, &["symbolic-ref", "--short", "HEAD"])?;
    if wt_branch != lease_branch {
        return None;
    }

    let wt_head = git_stdout_trimmed(env, &wt_canon, &["rev-parse", "--verify", "HEAD"])?;
    let main_head = git_stdout_trimmed(env, &main_root, &["rev-parse", "--verify", "HEAD"])?;
    if !crate::project_tools::runner::is_commit_id(&wt_head)
        || !crate::project_tools::runner::is_commit_id(&main_head)
        || wt_head == head_at_start
        || wt_head == main_head
    {
        return None;
    }

    // `wt_head` must have moved strictly forward from `head_at_start` and now be merged into `main_head`.
    if !git_status_ok(
        env,
        &main_root,
        &["merge-base", "--is-ancestor", head_at_start, &wt_head],
    ) {
        return None;
    }
    if !git_status_ok(
        env,
        &main_root,
        &["merge-base", "--is-ancestor", &wt_head, &main_head],
    ) {
        return None;
    }

    // Exclude commits on `main`'s first-parent line (`git rebase main` / `git merge --ff-only main`).
    let first_parent_range = format!("{head_at_start}..{main_head}");
    let first_parent = git_stdout_trimmed(
        env,
        &main_root,
        &["rev-list", "--first-parent", &first_parent_range],
    )?;
    if first_parent.lines().any(|sha| sha.trim() == wt_head) {
        return None;
    }

    // Must have an actual merge commit on `main_head`'s ancestry path from `wt_head`.
    let merge_range = format!("{wt_head}..{main_head}");
    let merge_commits = git_stdout_trimmed(
        env,
        &main_root,
        &["rev-list", "--ancestry-path", "--merges", &merge_range],
    )?;
    let merge_commit = merge_commits.lines().last()?.trim();
    if !crate::project_tools::runner::is_commit_id(merge_commit) {
        return None;
    }
    let merge_ts: u64 = git_stdout_trimmed(
        env,
        &main_root,
        &["show", "-s", "--format=%ct", merge_commit],
    )?
    .parse()
    .ok()?;

    // No staged changes waiting to be committed.
    if !git_status_ok(env, &wt_canon, &["diff", "--cached", "--quiet"]) {
        return None;
    }

    // Reject if any non-OAH modified, deleted, or untracked file was touched after the merge commit.
    let porcelain = clean_git_command(env, &wt_canon)?
        .args(["status", "--porcelain=v1", "-z", "--untracked-files=normal"])
        .output()
        .ok()?;
    if !porcelain.status.success() {
        return None;
    }
    let mut entries = porcelain.stdout.split(|&b| b == 0).peekable();
    while let Some(raw) = entries.next() {
        if raw.len() < 4 {
            continue;
        }
        let status_bytes = &raw[..2];
        // Rename/copy entries carry an extra NUL-terminated source path; consume it.
        if matches!(status_bytes[0], b'R' | b'C') || matches!(status_bytes[1], b'R' | b'C') {
            let _ = entries.next();
        }
        let Ok(rel) = std::str::from_utf8(&raw[3..]) else {
            return None;
        };
        if is_oah_metadata_path(rel) {
            continue;
        }
        let file_path = wt_canon.join(rel);
        let Ok(meta) = std::fs::metadata(&file_path) else {
            // Deleted or unreadable tracked file: do not auto-release.
            return None;
        };
        let Ok(modified) = meta.modified() else {
            return None;
        };
        let Ok(mtime_secs) = modified.duration_since(std::time::UNIX_EPOCH) else {
            return None;
        };
        if mtime_secs.as_secs() > merge_ts {
            return None;
        }
    }

    Some((lease_branch.to_string(), main_branch))
}

/// Async variant of [`reconcile_project_leases`] for callers already inside a Tokio runtime
/// (such as the Pure Rust MCP server).
pub async fn reconcile_project_leases_async(
    env: &Env,
    project_root: &Path,
    options: &ClientOptions,
) -> Result<(), SupervisorError> {
    let mut opts = options.clone();
    if opts.project_root.is_none() {
        opts.project_root = Some(project_root.to_path_buf());
    }
    let cfg = EffectiveSupervisorConfig::resolve(
        env,
        opts.project_root.as_deref(),
        opts.no_supervisor,
        opts.isolated,
    )?;
    if is_hard_opt_out(&cfg, env) {
        return Ok(());
    }
    let project_id = resolve_project_id(env, project_root);

    let snapshot = match request_once(
        &cfg.instance_key,
        env,
        RequestOp::Status(StatusParams {
            project_id: project_id.clone(),
            include_tail_lines: Some(0),
        }),
        IO_TIMEOUT,
    )
    .await
    {
        Ok(ResponsePayload::Status(snapshot)) => snapshot,
        // Daemon not running or unreachable: never auto-start on a status read.
        Ok(_) | Err(_) => return Ok(()),
    };

    // Never treat a transient lease-file read error as "all leases disappeared".
    let Ok(mut leases) = load_active_leases(env, project_root) else {
        return Ok(());
    };

    // 0. Auto-release linked-worktree leases (both active and already-expired) whose feature
    //    branch has already been merged into the main checkout's default/integration branch
    //    (when no active managed worker or explicit `oah checkin` worker owns that task).
    //    Unmerged expired leases fail `is_lease_landed_on_main` and stay visible as expired.
    //    Runs blocking git probes off the Tokio executor via `spawn_blocking`, and pins
    //    `lease_id` via `release_lease_by_id`.
    let protected_tasks: std::collections::BTreeSet<String> = snapshot
        .workers
        .iter()
        .filter(|w| {
            w.state.is_active()
                && (w.origin == WorkerOrigin::Managed || !is_lease_synced_summary(w))
        })
        .map(|w| w.task.clone())
        .collect();
    let candidate_leases: Vec<ActiveLeaseRecord> = leases
        .iter()
        .filter(|l| !l.lease_id.is_empty() && !protected_tasks.contains(&l.task))
        .cloned()
        .collect();
    let (landed_reasons, landed_lease_ids) = if candidate_leases.is_empty() {
        (
            std::collections::BTreeMap::new(),
            std::collections::BTreeSet::new(),
        )
    } else {
        let env_clone = env.clone();
        let root_owned = project_root.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let mut reasons = std::collections::BTreeMap::new();
            let mut ids = std::collections::BTreeSet::new();
            let Ok(mut release_env) = Env::new(&root_owned) else {
                return (reasons, ids);
            };
            for (k, v) in env_clone.vars() {
                release_env.set(k, v);
            }
            for lease in &candidate_leases {
                if let Some((branch, main_branch)) =
                    is_lease_landed_on_main(&env_clone, &root_owned, lease)
                {
                    let reason = format!("branch '{branch}' already merged into '{main_branch}'");
                    if crate::lease_document::release_lease_by_id(
                        &release_env,
                        &lease.task,
                        "oah-supervisor",
                        &reason,
                        true,
                        &lease.lease_id,
                    )
                    .is_ok()
                    {
                        reasons.insert(lease.task.clone(), reason);
                        ids.insert(lease.lease_id.clone());
                    }
                }
            }
            (reasons, ids)
        })
        .await
        .unwrap_or_default()
    };
    if !landed_lease_ids.is_empty() {
        leases.retain(|l| !landed_lease_ids.contains(&l.lease_id));
    }

    let active_leases: Vec<&ActiveLeaseRecord> = leases
        .iter()
        .filter(|l| !l.stale && (l.worktree.trim().is_empty() || Path::new(&l.worktree).is_dir()))
        .collect();

    // 1. First retire any active external workers whose bound lease disappeared from disk:
    //    - Lease-synced placeholders: retire if their `(task, lease_id)` is absent or their
    //      worktree directory no longer exists on disk.
    //    - Explicit external workers (`oah checkin`) bound to a `lease_id`: retire if NO lease
    //      (active or stale) for `worker.task` remains in `.git/oah/leases.json` (i.e. `oah finish`
    //      or `oah release` cleared it while the daemon was unreachable).
    //    Note: expired (`stale == true`) leases that are STILL present on disk are NOT
    //    auto-completed as `Succeeded` so their `LeaseExpired` / `Alert` state stays visible.
    let mut retired_worker_ids = std::collections::BTreeSet::new();
    for worker in &snapshot.workers {
        if !worker.state.is_active() || worker.origin != WorkerOrigin::External {
            continue;
        }
        let is_lease_synced = is_lease_synced_summary(worker);
        if !is_lease_synced && worker.lease_id.is_none() {
            continue;
        }
        let matching_lease = if is_lease_synced {
            leases.iter().find(|l| {
                l.task == worker.task
                    && worker
                        .lease_id
                        .as_deref()
                        .is_none_or(|id| l.lease_id.is_empty() || l.lease_id == id)
            })
        } else {
            // Explicit external worker bound to a lease: keep alive if ANY lease for `worker.task`
            // (same id, replacement id, or expired stale lease) is still present on disk.
            // Step 2 re-binds it to a newer active lease if the lease_id changed.
            leases.iter().find(|l| l.task == worker.task)
        };
        let missing_worktree = is_lease_synced
            && matching_lease.is_some_and(|l| {
                !l.stale && !l.worktree.trim().is_empty() && !Path::new(&l.worktree).is_dir()
            });
        if matching_lease.is_none() || missing_worktree {
            let summary = if let Some(reason) = landed_reasons.get(&worker.task) {
                format!(
                    "Lease '{}' auto-released ({reason}); worker completed.",
                    worker.task
                )
            } else if missing_worktree {
                format!(
                    "Worktree for lease '{}' is no longer on disk; worker completed.",
                    worker.task
                )
            } else {
                format!(
                    "Lease '{}' is no longer present; worker completed.",
                    worker.task
                )
            };
            let _ = request_once(
                &cfg.instance_key,
                env,
                RequestOp::CompleteWorker(CompleteWorkerParams {
                    worker_id: Some(worker.worker_id.clone()),
                    task: Some(worker.task.clone()),
                    project_id: project_id.clone(),
                    summary: Some(summary),
                }),
                IO_TIMEOUT,
            )
            .await;
            retired_worker_ids.insert(worker.worker_id.clone());
        }
    }

    // 2. Then register missing active non-stale leases (skipping any lease_id explicitly revoked
    //    via Kill, and ignoring workers retired in Step 1 so `L1 -> L2` replacement completes in 1 pass).
    for lease in &active_leases {
        if let Some(existing) = snapshot.workers.iter().find(|w| {
            w.state.is_active()
                && !retired_worker_ids.contains(&w.worker_id)
                && w.task == lease.task
        }) {
            let lease_id_changed = !lease.lease_id.is_empty()
                && existing.lease_id.as_deref() != Some(lease.lease_id.as_str());
            let expiry_changed = !lease.expires_at.is_empty()
                && existing.lease_expires_at.as_deref() != Some(lease.expires_at.as_str());
            let needs_alert_clear = existing.health == super::protocol::WorkerHealth::Alert;
            if existing.origin == WorkerOrigin::External
                && (lease_id_changed || expiry_changed || needs_alert_clear)
            {
                let _ = request_once(
                    &cfg.instance_key,
                    env,
                    RequestOp::Heartbeat(HeartbeatParams {
                        worker_id: existing.worker_id.clone(),
                        note: Some(if lease_id_changed {
                            String::from("Bound to active lease.")
                        } else {
                            String::from("Lease expiration updated.")
                        }),
                        lease_id: (!lease.lease_id.is_empty()).then(|| lease.lease_id.clone()),
                        lease_expires_at: (!lease.expires_at.is_empty())
                            .then(|| lease.expires_at.clone()),
                    }),
                    IO_TIMEOUT,
                )
                .await;
            }
            continue;
        }
        let explicitly_killed = !lease.lease_id.is_empty()
            && snapshot.workers.iter().any(|w| {
                w.state == WorkerState::Killed
                    && w.lease_id.as_deref() == Some(lease.lease_id.as_str())
            });
        if explicitly_killed {
            continue;
        }
        let params = build_lease_checkin_params(env, project_root, project_id.clone(), lease);
        let _ = request_once(
            &cfg.instance_key,
            env,
            RequestOp::Checkin(params),
            IO_TIMEOUT,
        )
        .await;
    }

    Ok(())
}

/// Best-effort completes any active external worker bound to `task` when a lease is released.
pub fn release_lease_session(
    env: &Env,
    project_root: &Path,
    task: &str,
    agent: &str,
    reason: &str,
    options: &ClientOptions,
) {
    let mut opts = options.clone();
    if opts.project_root.is_none() {
        opts.project_root = Some(project_root.to_path_buf());
    }
    let Ok(cfg) = EffectiveSupervisorConfig::resolve(
        env,
        opts.project_root.as_deref(),
        opts.no_supervisor,
        opts.isolated,
    ) else {
        return;
    };
    if is_hard_opt_out(&cfg, env) {
        return;
    }
    let project_id = resolve_project_id(env, project_root);
    let _ = super::complete_worker_if_running(
        env,
        CompleteWorkerParams {
            worker_id: None,
            task: Some(task.to_string()),
            project_id,
            summary: Some(format!("Lease '{task}' released by '{agent}' ({reason}).")),
        },
        &opts,
    );
}
