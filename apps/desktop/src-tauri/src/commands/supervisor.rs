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
use oah_core::supervisor::{self, ClientOptions, StartReason, SupervisorError};
use oah_core::{Coded, ErrorDto};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Emitter, State};

/// Tauri event emitted for every live Watchdog / Supervisor event from the daemon stream.
pub const SUPERVISOR_EVENT: &str = "supervisor-event";

/// Tauri event emitted when daemon lifecycle or worker/alert state changes.
pub const SUPERVISOR_CHANGED: &str = "supervisor-changed";

static SUBSCRIBER_ACTIVE: AtomicBool = AtomicBool::new(false);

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

fn client_options(env: &Env, project_root: Option<PathBuf>) -> ClientOptions {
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

fn query_status(
    env: &Env,
    project_root: Option<PathBuf>,
    project_id: Option<String>,
    include_tail_lines: Option<usize>,
) -> Result<SupervisorStatusDto, ErrorDto> {
    let cfg = EffectiveSupervisorConfig::resolve(env, project_root.as_deref(), false, false)
        .map_err(|err| err.to_dto(env))?;
    let options = client_options(env, project_root);

    let opt_out = cfg.opt_out_reason(env, StartReason::DesktopLaunch);
    if is_hard_opt_out(opt_out.as_ref()) {
        return Ok(SupervisorStatusDto {
            state: SupervisorDaemonState::Disabled,
            disabled_code: Some(codes::SUP_DISABLED.into()),
            disabled_reason: opt_out.as_ref().map(|s| s.description().to_string()),
            auto_start: cfg.user.auto_start,
            idle_shutdown_secs: cfg.user.idle_shutdown_secs,
            daemon: None,
            workers: Vec::new(),
            recent_alerts: Vec::new(),
        });
    }

    match supervisor::status_if_running(env, project_id, include_tail_lines, &options) {
        Ok(Some(snapshot)) => Ok(SupervisorStatusDto {
            state: SupervisorDaemonState::Running,
            disabled_code: None,
            disabled_reason: None,
            auto_start: cfg.user.auto_start,
            idle_shutdown_secs: snapshot.daemon.idle_shutdown_secs,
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

/// Ensures at most one background event subscriber forwards live daemon events to the UI.
fn ensure_event_forwarder(env: Env, options: ClientOptions, app: AppHandle) {
    if SUBSCRIBER_ACTIVE
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    tauri::async_runtime::spawn_blocking(move || {
        let _ =
            supervisor::watch_events(
                &env,
                SubscribeParams::default(),
                &options,
                |item| match item {
                    StreamItem::Event(event) => {
                        let _ = app.emit(SUPERVISOR_EVENT, &event);
                        true
                    }
                    StreamItem::Keepalive { .. } => true,
                    StreamItem::End { .. } => false,
                },
            );
        SUBSCRIBER_ACTIVE.store(false, Ordering::Release);
        let _ = app.emit(SUPERVISOR_CHANGED, ());
    });
}

/// Starts the Supervisor daemon asynchronously during OAH Desktop `setup()` (§3.2, §11.1).
/// Never blocks window paint and never crashes Desktop startup when opted out or when
/// no bundled/maintained CLI binary is available yet.
pub(crate) fn ensure_started_on_launch(shell: &Shell, app: AppHandle) {
    let env = shell.session.env().clone();
    let project_root = active_project_root(shell);
    tauri::async_runtime::spawn_blocking(move || {
        let options = client_options(&env, project_root);
        if options.daemon_bin.is_none() {
            return;
        }
        if supervisor::ensure_started_with(&env, StartReason::DesktopLaunch, &options).is_ok() {
            let _ = app.emit(SUPERVISOR_CHANGED, ());
            ensure_event_forwarder(env, options, app);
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
        let options = client_options(&env, project_root);
        let since_seq = req.since_seq.unwrap_or(0);
        let params = EventsParams {
            since_seq: req.since_seq,
            limit: req.limit,
            worker_id: req.worker_id,
            project_id: req.project_id,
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
        let options = client_options(&env, project_root);
        supervisor::kill_worker(
            &env,
            req.worker_id,
            req.force,
            req.reason,
            req.project_id,
            &options,
        )
        .map_err(|err| err.to_dto(&env))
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
}
