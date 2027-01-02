// Supervisor 데스크톱 IPC 명령: 앱 기동 시 비동기 자동 기동, 상태·이벤트·워커 점검·종료·알림 확인·실시간 전달을 oah-core에 위임한다.
//! Tauri backend commands and background event forwarder for the OAH v1.9.0
//! Built-in Auto-Starting Supervisor (§3.2, §11.1).

use super::Shell;
use crate::bundled;
use oah_core::dto::Empty;
use oah_core::error::codes;
use oah_core::paths::{self, Env};
use oah_core::supervisor::config::{EffectiveSupervisorConfig, OptOutSource};
use oah_core::supervisor::protocol::{
    DaemonInfo, EventSeverity, EventsBatch, EventsParams, StreamItem, SubscribeParams,
    SupervisorEvent, WorkerDetail, WorkerSummary,
};
use oah_core::supervisor::{self, ClientOptions, StartReason, SupervisorError, WatchCancel};
use oah_core::{Coded, ErrorDto};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Emitter, State};

/// Tauri event emitted for every live Watchdog / Supervisor event from the daemon stream.
pub const SUPERVISOR_EVENT: &str = "supervisor-event";

/// Tauri event emitted when daemon lifecycle or worker/alert state changes.
pub const SUPERVISOR_CHANGED: &str = "supervisor-changed";

static SUBSCRIBER_SLOT: OnceLock<Mutex<Option<(u64, WatchCancel)>>> = OnceLock::new();
static NEXT_SUBSCRIBER_GEN: AtomicU64 = AtomicU64::new(0);

fn subscriber_slot() -> &'static Mutex<Option<(u64, WatchCancel)>> {
    SUBSCRIBER_SLOT.get_or_init(|| Mutex::new(None))
}

/// Cancels and detaches any active background Supervisor event forwarder immediately.
pub(crate) fn cancel_event_forwarder() {
    let active = {
        let mut slot = subscriber_slot().lock().expect("subscriber slot lock");
        slot.take()
    };
    if let Some((_, cancel)) = active {
        cancel.cancel();
    }
}

/// Drops Desktop's live event forwarder and stops an idle Supervisor daemon before app updates,
/// waiting briefly for the draining daemon to exit so executable file locks are released.
#[cfg(any(windows, test))]
pub(crate) fn stop_idle_for_update(env: &Env) {
    cancel_event_forwarder();
    let options = ClientOptions::default();
    let Ok(Some(stop)) =
        supervisor::stop_daemon(env, false, true, Some("desktop_update".into()), &options)
    else {
        return;
    };
    if !stop.draining {
        return;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        match supervisor::ping(env, &options) {
            Ok(None) | Err(_) => break,
            Ok(Some(_)) => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    }
}

/// High-level daemon state returned to the Desktop UI so stopped and opted-out states
/// render cleanly without raising transport errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SupervisorDaemonState {
    Running,
    Stopped,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SupervisorStatusDto {
    pub state: SupervisorDaemonState,
    pub disabled_code: Option<String>,
    pub disabled_reason: Option<String>,
    pub auto_start: bool,
    pub idle_shutdown_secs: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub daemon: Option<DaemonInfo>,
    pub workers: Vec<WorkerSummary>,
    pub recent_alerts: Vec<SupervisorEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SupervisorAckDto {
    pub seq: u64,
    pub acked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SupervisorStopDto {
    pub stopped: bool,
    pub draining: bool,
    pub active_workers: usize,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupervisorStatusReq {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub include_tail_lines: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupervisorEventsReq {
    #[serde(default)]
    pub since_seq: Option<u64>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub worker_id: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub min_severity: Option<EventSeverity>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupervisorInspectReq {
    pub worker_id: String,
    #[serde(default)]
    pub tail_lines: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupervisorKillReq {
    pub worker_id: String,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupervisorAckReq {
    pub seq: u64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupervisorStopReq {
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub if_idle: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

fn resolve_cli_binary(env: &Env) -> Option<PathBuf> {
    if let Ok(maintained) = paths::cli_bin(env)
        && maintained.is_file()
    {
        return Some(maintained);
    }
    let bundled = bundled::cli_source(env);
    if bundled.is_file() {
        return Some(bundled);
    }
    None
}

pub(crate) fn client_options(env: &Env, project_root: Option<PathBuf>) -> ClientOptions {
    ClientOptions {
        project_root,
        daemon_bin: resolve_cli_binary(env),
        ..ClientOptions::default()
    }
}

fn active_project_root(shell: &Shell) -> Option<PathBuf> {
    shell.session.project().map(|open| open.project.root)
}

fn is_hard_opt_out(opt_out: Option<&OptOutSource>) -> bool {
    matches!(
        opt_out,
        Some(OptOutSource::CliFlag | OptOutSource::EnvVar | OptOutSource::ProjectConfig)
    )
}

fn redact_home(env: &Env, text: &str) -> String {
    if let Ok(home) = paths::user_home(env) {
        let home_str = home.to_string_lossy();
        if !home_str.is_empty() && text.contains(home_str.as_ref()) {
            return text.replace(home_str.as_ref(), "~");
        }
    }
    text.to_string()
}

fn redact_daemon_info(env: &Env, mut info: DaemonInfo) -> DaemonInfo {
    info.endpoint = redact_home(env, &info.endpoint);
    info
}

fn redact_worker_detail(env: &Env, mut detail: WorkerDetail) -> WorkerDetail {
    detail.cwd = redact_home(env, &detail.cwd);
    detail.worktree = detail.worktree.map(|w| redact_home(env, &w));
    detail
}

fn effective_project_id(
    env: &Env,
    project_root: Option<&std::path::Path>,
    requested: Option<String>,
) -> Option<String> {
    project_root
        .and_then(|root| supervisor::checkin::resolve_project_id(env, root))
        .or(requested)
}

fn is_recoverable_unresponsive_error(err: &SupervisorError) -> bool {
    supervisor::is_unresponsive_daemon_error(err)
}

fn query_status(
    env: &Env,
    project_root: Option<PathBuf>,
    project_id: Option<String>,
    include_tail_lines: Option<usize>,
) -> Result<SupervisorStatusDto, ErrorDto> {
    let cfg = EffectiveSupervisorConfig::resolve(env, project_root.as_deref(), false, false)
        .map_err(|err| err.to_dto(env))?;
    let resolved_project_id = effective_project_id(env, project_root.as_deref(), project_id);
    let options = client_options(env, project_root.clone());

    let opt_out = cfg.opt_out_reason(env, StartReason::DesktopLaunch);
    if is_hard_opt_out(opt_out.as_ref()) {
        return Ok(SupervisorStatusDto {
            state: SupervisorDaemonState::Disabled,
            disabled_code: Some(codes::SUP_DISABLED.into()),
            disabled_reason: opt_out.as_ref().map(|s| s.description().to_string()),
            auto_start: cfg.user.auto_start,
            idle_shutdown_secs: cfg.user.idle_shutdown_secs,
            project_id: resolved_project_id,
            daemon: None,
            workers: Vec::new(),
            recent_alerts: Vec::new(),
        });
    }

    if let Some(ref root) = project_root {
        let _ = supervisor::checkin::reconcile_project_leases(env, root, &options);
    }

    let status_result = match supervisor::status_if_running(
        env,
        resolved_project_id.clone(),
        include_tail_lines,
        &options,
    ) {
        Err(err) if options.daemon_bin.is_some() && is_recoverable_unresponsive_error(&err) => {
            // Automatically recover an overloaded or wedged Supervisor daemon once so Desktop
            // never gets permanently stuck on `OAH_SUP_IPC_OVERLOADED` / handshake EOF.
            cancel_event_forwarder();
            let _ = supervisor::stop_daemon(
                env,
                true,
                false,
                Some("desktop_recover_unresponsive".into()),
                &options,
            );
            if cfg.user.auto_start {
                if supervisor::ensure_started_with(env, StartReason::DesktopLaunch, &options)
                    .is_ok()
                {
                    if let Some(ref root) = project_root {
                        let _ = supervisor::checkin::reconcile_project_leases(env, root, &options);
                    }
                    supervisor::status_if_running(
                        env,
                        resolved_project_id.clone(),
                        include_tail_lines,
                        &options,
                    )
                } else {
                    Err(err)
                }
            } else {
                supervisor::status_if_running(
                    env,
                    resolved_project_id.clone(),
                    include_tail_lines,
                    &options,
                )
            }
        }
        other => other,
    };

    match status_result {
        Ok(Some(snapshot)) => Ok(SupervisorStatusDto {
            state: SupervisorDaemonState::Running,
            disabled_code: None,
            disabled_reason: None,
            auto_start: cfg.user.auto_start,
            idle_shutdown_secs: snapshot.daemon.idle_shutdown_secs,
            project_id: resolved_project_id,
            daemon: Some(redact_daemon_info(env, snapshot.daemon)),
            workers: snapshot.workers,
            recent_alerts: snapshot.recent_alerts,
        }),
        Ok(None) => Ok(SupervisorStatusDto {
            state: SupervisorDaemonState::Stopped,
            disabled_code: None,
            disabled_reason: None,
            auto_start: cfg.user.auto_start,
            idle_shutdown_secs: cfg.user.idle_shutdown_secs,
            project_id: resolved_project_id,
            daemon: None,
            workers: Vec::new(),
            recent_alerts: Vec::new(),
        }),
        Err(err) if err.code() == codes::SUP_DISABLED => Ok(SupervisorStatusDto {
            state: SupervisorDaemonState::Disabled,
            disabled_code: Some(codes::SUP_DISABLED.into()),
            disabled_reason: Some(redact_home(env, &err.message())),
            auto_start: cfg.user.auto_start,
            idle_shutdown_secs: cfg.user.idle_shutdown_secs,
            project_id: resolved_project_id,
            daemon: None,
            workers: Vec::new(),
            recent_alerts: Vec::new(),
        }),
        Err(err) => Err(err.to_dto(env)),
    }
}

fn interrupted_error(context: &str) -> ErrorDto {
    ErrorDto {
        code: "OAH_SUP_INTERRUPTED".into(),
        message: format!("The Supervisor {context} request was interrupted."),
        hint: Some("Try refreshing the Supervisor view.".into()),
    }
}

/// Resolves the daemon's current latest event sequence so live subscriptions start at the tail
/// instead of replaying the entire historical event log.
fn latest_event_seq(env: &Env, options: &ClientOptions) -> u64 {
    match supervisor::events(
        env,
        EventsParams {
            since_seq: Some(0),
            limit: Some(1),
            worker_id: None,
            project_id: None,
            min_severity: None,
            wait_secs: None,
        },
        options,
    ) {
        Ok(batch) => batch.next_seq,
        Err(_) => 0,
    }
}

/// Ensures at most one background event subscriber forwards live daemon events to the UI.
fn ensure_event_forwarder(env: Env, options: ClientOptions, app: AppHandle) {
    let (generation, cancel) = {
        let mut slot = subscriber_slot().lock().expect("subscriber slot lock");
        if slot.is_some() {
            return;
        }
        let generation = NEXT_SUBSCRIBER_GEN.fetch_add(1, Ordering::Relaxed) + 1;
        let cancel = WatchCancel::new();
        *slot = Some((generation, cancel.clone()));
        (generation, cancel)
    };
    tauri::async_runtime::spawn_blocking(move || {
        if !cancel.is_cancelled() {
            let since_seq = latest_event_seq(&env, &options);
            let params = SubscribeParams {
                since_seq: Some(since_seq),
                ..SubscribeParams::default()
            };
            let _ = supervisor::watch_events_cancelable(&env, params, &options, &cancel, |item| {
                match item {
                    StreamItem::Event(event) => {
                        let _ = app.emit(SUPERVISOR_EVENT, &event);
                        !cancel.is_cancelled()
                    }
                    StreamItem::Keepalive { .. } => !cancel.is_cancelled(),
                    StreamItem::End { .. } => false,
                }
            });
        }
        {
            let mut slot = subscriber_slot().lock().expect("subscriber slot lock");
            if slot.as_ref().is_some_and(|(g, _)| *g == generation) {
                *slot = None;
            }
        }
        if !cancel.is_cancelled() {
            let _ = app.emit(SUPERVISOR_CHANGED, ());
        }
    });
}

/// Reconciles active/merged leases for the currently open project against a running Supervisor
/// daemon without auto-starting it. Safe to call from blocking background tasks.
pub(crate) fn reconcile_active_project_sync(shell: &Shell) {
    let env = shell.session.env().clone();
    let Some(root) = active_project_root(shell) else {
        return;
    };
    let options = client_options(&env, Some(root.clone()));
    if options.daemon_bin.is_none() {
        return;
    }
    let _ = supervisor::checkin::reconcile_project_leases(&env, &root, &options);
}

/// Spawns a non-blocking lease reconciliation pass for the currently open project and notifies
/// the UI when complete.
pub(crate) fn reconcile_active_project_background(shell: &Shell, app: AppHandle) {
    let shell = Shell {
        session: std::sync::Arc::clone(&shell.session),
    };
    tauri::async_runtime::spawn_blocking(move || {
        reconcile_active_project_sync(&shell);
        let _ = app.emit(SUPERVISOR_CHANGED, ());
    });
}

/// Starts the Supervisor daemon asynchronously during OAH Desktop `setup()` (§3.2, §11.1).
/// Never blocks window paint and never crashes Desktop startup when opted out or when
/// no bundled/maintained CLI binary is available yet.
pub(crate) fn ensure_started_on_launch(shell: &Shell, app: AppHandle) {
    let env = shell.session.env().clone();
    let session = std::sync::Arc::clone(&shell.session);
    tauri::async_runtime::spawn_blocking(move || {
        let initial_root = session.project().map(|open| open.project.root);
        let options = client_options(&env, initial_root);
        if options.daemon_bin.is_none() {
            return;
        }
        if supervisor::ensure_started_with(&env, StartReason::DesktopLaunch, &options).is_ok() {
            // Re-read the active project after startup because `restore_recent` runs concurrently.
            let current_root = session
                .project()
                .map(|open| open.project.root)
                .or_else(|| options.project_root.clone());
            let reconcile_options = client_options(&env, current_root.clone());
            if let Some(ref root) = current_root {
                let _ =
                    supervisor::checkin::reconcile_project_leases(&env, root, &reconcile_options);
            }
            let _ = app.emit(SUPERVISOR_CHANGED, ());
            ensure_event_forwarder(env, reconcile_options, app);
        }
    });
}

#[tauri::command]
pub async fn supervisor_status(
    req: SupervisorStatusReq,
    shell: State<'_, Shell>,
    app: AppHandle,
) -> Result<SupervisorStatusDto, ErrorDto> {
    let env = shell.session.env().clone();
    let project_root = active_project_root(&shell);
    let result = tauri::async_runtime::spawn_blocking(move || {
        let status = query_status(
            &env,
            project_root.clone(),
            req.project_id,
            req.include_tail_lines,
        )?;
        Ok::<_, ErrorDto>((status, env, project_root))
    })
    .await
    .map_err(|_| interrupted_error("status"))??;

    let (status, env, project_root) = result;
    if status.state == SupervisorDaemonState::Running {
        let options = client_options(&env, project_root);
        ensure_event_forwarder(env, options, app);
    }
    Ok(status)
}

#[tauri::command]
pub async fn supervisor_events(
    req: SupervisorEventsReq,
    shell: State<'_, Shell>,
) -> Result<EventsBatch, ErrorDto> {
    let env = shell.session.env().clone();
    let project_root = active_project_root(&shell);
    tauri::async_runtime::spawn_blocking(move || {
        let resolved_project_id =
            effective_project_id(&env, project_root.as_deref(), req.project_id);
        let options = client_options(&env, project_root);
        let since_seq = req.since_seq.unwrap_or(0);
        let params = EventsParams {
            since_seq: req.since_seq,
            limit: req.limit,
            worker_id: req.worker_id,
            project_id: resolved_project_id,
            min_severity: req.min_severity,
            wait_secs: None,
        };
        match supervisor::events(&env, params, &options) {
            Ok(batch) => Ok(batch),
            Err(err) if matches!(err.code(), codes::SUP_IO | codes::SUP_DISABLED) => {
                Ok(EventsBatch {
                    next_seq: since_seq,
                    timed_out: false,
                    events: Vec::new(),
                })
            }
            Err(err) => Err(err.to_dto(&env)),
        }
    })
    .await
    .map_err(|_| interrupted_error("events"))?
}

#[tauri::command]
pub async fn supervisor_inspect_worker(
    req: SupervisorInspectReq,
    shell: State<'_, Shell>,
) -> Result<WorkerDetail, ErrorDto> {
    let env = shell.session.env().clone();
    let project_root = active_project_root(&shell);
    tauri::async_runtime::spawn_blocking(move || {
        let options = client_options(&env, project_root);
        supervisor::inspect_worker(&env, req.worker_id, req.tail_lines, &options)
            .map(|detail| redact_worker_detail(&env, detail))
            .map_err(|err| err.to_dto(&env))
    })
    .await
    .map_err(|_| interrupted_error("inspect"))?
}

#[tauri::command]
pub async fn supervisor_kill_worker(
    req: SupervisorKillReq,
    shell: State<'_, Shell>,
    app: AppHandle,
) -> Result<WorkerSummary, ErrorDto> {
    let env = shell.session.env().clone();
    let project_root = active_project_root(&shell);
    let summary = tauri::async_runtime::spawn_blocking(move || {
        let active_root_project_id = effective_project_id(&env, project_root.as_deref(), None);
        let resolved_project_id =
            effective_project_id(&env, project_root.as_deref(), req.project_id);
        let options = client_options(&env, project_root.clone());
        let kill_reason = req.reason.clone();
        let killed = supervisor::kill_worker(
            &env,
            req.worker_id,
            req.force,
            req.reason,
            resolved_project_id,
            &options,
        )
        .map_err(|err| err.to_dto(&env))?;

        // When the operator kills an auto-synced lease session from Supervisor UI, also
        // release its pinned lease_id (verified against the active project root's id) so
        // Working & Supervisor lease counts clear together without risking a newer lease
        // or a different project.
        let is_lease_synced = killed.origin
            == oah_core::supervisor::protocol::WorkerOrigin::External
            && killed.pid.is_none()
            && killed
                .external_id
                .as_deref()
                .is_some_and(|id| id.starts_with("lease:"));
        let pinned_lease_id = killed.lease_id.as_deref().or_else(|| {
            killed
                .external_id
                .as_deref()
                .and_then(|id| id.strip_prefix("lease:"))
        });
        if is_lease_synced
            && active_root_project_id.is_some()
            && killed.project_id == active_root_project_id
            && let Some(lease_id) = pinned_lease_id.filter(|id| !id.is_empty())
            && let Some(ref root) = project_root
            && let Ok(mut release_env) = Env::new(root)
        {
            for (k, v) in env.vars() {
                release_env.set(k, v);
            }
            let reason = kill_reason
                .as_deref()
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .unwrap_or("Stopped from OAH Desktop Supervisor UI");
            let _ = oah_core::lease_document::release_lease_by_id(
                &release_env,
                &killed.task,
                "oah-supervisor",
                reason,
                true,
                lease_id,
            );
        }
        Ok::<_, ErrorDto>(killed)
    })
    .await
    .map_err(|_| interrupted_error("kill"))??;

    let _ = app.emit(SUPERVISOR_CHANGED, ());
    Ok(summary)
}

#[tauri::command]
pub async fn supervisor_ack_alert(
    req: SupervisorAckReq,
    shell: State<'_, Shell>,
    app: AppHandle,
) -> Result<SupervisorAckDto, ErrorDto> {
    let env = shell.session.env().clone();
    let project_root = active_project_root(&shell);
    let seq = req.seq;
    let acked = tauri::async_runtime::spawn_blocking(move || {
        let options = client_options(&env, project_root);
        supervisor::ack_alert(&env, seq, &options).map_err(|err| err.to_dto(&env))
    })
    .await
    .map_err(|_| interrupted_error("acknowledge alert"))??;

    let _ = app.emit(SUPERVISOR_CHANGED, ());
    Ok(SupervisorAckDto { seq, acked })
}

#[tauri::command]
pub async fn supervisor_start(
    req: Empty,
    shell: State<'_, Shell>,
    app: AppHandle,
) -> Result<SupervisorStatusDto, ErrorDto> {
    let _ = req;
    let env = shell.session.env().clone();
    let project_root = active_project_root(&shell);
    let result = tauri::async_runtime::spawn_blocking(move || {
        let options = client_options(&env, project_root.clone());
        if options.daemon_bin.is_none() {
            return Err(SupervisorError::start_failed(
                "The bundled OAH CLI binary is not available to launch the Supervisor daemon.",
            )
            .to_dto(&env));
        }
        match supervisor::ensure_started_with(&env, StartReason::ExplicitUi, &options) {
            Ok(_) => {}
            Err(err) if err.code() == codes::SUP_DISABLED => {
                let status = query_status(&env, project_root.clone(), None, None)?;
                return Ok((status, env, options));
            }
            Err(err) => return Err(err.to_dto(&env)),
        }
        let status = query_status(&env, project_root, None, None)?;
        Ok((status, env, options))
    })
    .await
    .map_err(|_| interrupted_error("start"))??;

    let (status, env, options) = result;
    if status.state == SupervisorDaemonState::Running {
        ensure_event_forwarder(env, options, app.clone());
    }
    let _ = app.emit(SUPERVISOR_CHANGED, ());
    Ok(status)
}

#[tauri::command]
pub async fn supervisor_stop(
    req: SupervisorStopReq,
    shell: State<'_, Shell>,
    app: AppHandle,
) -> Result<SupervisorStopDto, ErrorDto> {
    let env = shell.session.env().clone();
    let project_root = active_project_root(&shell);
    let result = tauri::async_runtime::spawn_blocking(move || {
        let options = client_options(&env, project_root);
        match supervisor::stop_daemon(&env, req.force, req.if_idle, req.reason, &options) {
            Ok(Some(stop)) => Ok(SupervisorStopDto {
                stopped: stop.draining,
                draining: stop.draining,
                active_workers: stop.active_workers,
            }),
            Ok(None) => Ok(SupervisorStopDto {
                stopped: true,
                draining: false,
                active_workers: 0,
            }),
            Err(err) => Err(err.to_dto(&env)),
        }
    })
    .await
    .map_err(|_| interrupted_error("stop"))??;

    if result.draining || result.stopped {
        cancel_event_forwarder();
    }
    let _ = app.emit(SUPERVISOR_CHANGED, ());
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_home(tag: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("oah-desktop-sup-{tag}-{nonce}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn disabled_env_returns_structured_disabled_state() {
        let home = temp_home("disabled");
        let env = Env::new(&home)
            .unwrap()
            .with("OAH_HOME", &home)
            .with("OAH_NO_SUPERVISOR", "1");
        let status = query_status(&env, None, None, None).unwrap();
        assert_eq!(status.state, SupervisorDaemonState::Disabled);
        assert_eq!(status.disabled_code.as_deref(), Some(codes::SUP_DISABLED));
        assert!(status.disabled_reason.is_some());
        assert!(status.daemon.is_none());
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn stopped_home_returns_structured_stopped_state() {
        let home = temp_home("stopped");
        let env = Env::new(&home).unwrap().with("OAH_HOME", &home);
        let status = query_status(&env, None, None, None).unwrap();
        assert_eq!(status.state, SupervisorDaemonState::Stopped);
        assert!(status.disabled_code.is_none());
        assert!(status.daemon.is_none());
        assert!(status.workers.is_empty());
        assert!(status.recent_alerts.is_empty());
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn stop_idle_for_update_cancels_active_forwarder_slot_and_handles_stopped_daemon() {
        let home = temp_home("update-stop");
        let env = Env::new(&home).unwrap().with("OAH_HOME", &home);
        let cancel = WatchCancel::new();
        {
            let mut slot = subscriber_slot().lock().expect("subscriber slot lock");
            *slot = Some((999, cancel.clone()));
        }
        stop_idle_for_update(&env);
        assert!(
            cancel.is_cancelled(),
            "stop_idle_for_update must cancel Desktop's active event forwarder"
        );
        assert!(
            subscriber_slot().lock().expect("slot").is_none(),
            "subscriber slot must be cleared on cancel"
        );
        let _ = fs::remove_dir_all(&home);
    }
}
