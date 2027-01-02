// 내장 Supervisor 공개 파사드: 자동 기동(ensure_started), 클라이언트 IPC 헬퍼, typed OAH_SUP_* 오류를 제공한다.
//! Built-in Auto-Starting Supervisor Daemon, cross-platform authenticated IPC,
//! managed process-tree execution, and event-driven Watchdog (OAH v1.9.0 Phase A).

pub mod adapters;
pub mod checkin;
pub mod config;
pub mod daemon;
pub mod evidence;
pub mod inject;
pub mod ipc;
pub mod mcp;
pub mod process;
pub mod protocol;
pub mod state;
pub mod watchdog;

use crate::error::{Coded, ErrorDto, codes, hint_for};
use crate::fsx::FsxError;
use crate::paths::{Env, PathsError};
use config::EffectiveSupervisorConfig;
pub use daemon::is_unresponsive_daemon_error;
use daemon::{ServeOptions, connect_authenticated, ensure_started_async, ping_once, request_once};
use ipc::{IO_TIMEOUT, read_reply, write_request};
use protocol::{
    AckAlertParams, CheckinParams, CompleteWorkerParams, DaemonInfo, EventsBatch, EventsParams,
    HeartbeatParams, InspectParams, IpcError, IpcRequest, IpcResponse, KillParams,
    PROTOCOL_VERSION, RecordEventParams, RequestOp, ResponsePayload, SpawnParams, StatusParams,
    StatusSnapshot, StopParams, StopResult, StreamItem, SubscribeParams, SupervisorEvent,
    WorkerDetail, WorkerSummary,
};
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::runtime::{Builder, Runtime};
use tokio::sync::Notify;
use tokio::time;

/// Cooperative cancellation handle for an active [`watch_events_cancelable`] subscription.
#[derive(Debug, Clone, Default)]
pub struct WatchCancel {
    cancelled: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl WatchCancel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Cancels the stream immediately, waking any blocked read and closing the IPC connection.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

/// Why a caller is requesting the Supervisor daemon (§3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartReason {
    /// Explicit `oah supervisor start` from the CLI.
    ExplicitCli,
    /// Explicit start button from OAH Desktop UI.
    ExplicitUi,
    /// Automatic lazy start during an orchestration CLI command (`oah start`, `oah finish`, etc.).
    AutoCli,
    /// Automatic background start during OAH Desktop `setup()`.
    DesktopLaunch,
    /// Automatic start on `oah mcp serve` initialize.
    McpServe,
    /// Automatic start on `oah checkin`.
    Checkin,
}

impl StartReason {
    pub fn is_explicit(self) -> bool {
        matches!(self, Self::ExplicitCli | Self::ExplicitUi)
    }
}

/// Optional overrides for Supervisor client operations and CLI flags.
#[derive(Debug, Clone, Default)]
pub struct ClientOptions {
    /// Explicit project root (defaults to auto-detecting from `env.cwd()`).
    pub project_root: Option<PathBuf>,
    /// True when `--no-supervisor` was passed on the command line.
    pub no_supervisor: bool,
    /// True when `--isolated` was passed (per-project isolated socket/state).
    pub isolated: bool,
    /// Optional idle auto-shutdown timeout override (in seconds) when starting a daemon.
    pub idle_timeout_secs: Option<u64>,
    /// Optional explicit daemon binary path (used by tests or custom launchers).
    pub daemon_bin: Option<PathBuf>,
}

/// Typed Supervisor failure implementing [`Coded`] and [`ErrorDto`] (§12.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupervisorError {
    code: &'static str,
    message: String,
    custom_hint: Option<String>,
}

impl SupervisorError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            custom_hint: None,
        }
    }

    pub fn disabled(detail: impl Into<String>) -> Self {
        Self::new(codes::SUP_DISABLED, detail)
    }

    pub fn start_failed(detail: impl Into<String>) -> Self {
        Self::new(codes::SUP_START_FAILED, detail)
    }

    pub fn ipc_unauthenticated(detail: impl Into<String>) -> Self {
        Self::new(codes::SUP_IPC_UNAUTHENTICATED, detail)
    }

    pub fn ipc_overloaded(detail: impl Into<String>) -> Self {
        Self::new(codes::SUP_IPC_OVERLOADED, detail)
    }

    pub fn invalid_request(detail: impl Into<String>) -> Self {
        Self::new(codes::SUP_INVALID_REQUEST, detail)
    }

    pub fn io(err: io::Error) -> Self {
        Self::new(codes::SUP_IO, err.to_string())
    }

    pub(crate) fn from_ipc(err: IpcError) -> Self {
        let code = known_code(&err.code);
        Self {
            code,
            message: err.message,
            custom_hint: err.hint,
        }
    }

    pub fn to_dto(&self, env: &Env) -> ErrorDto {
        ErrorDto {
            code: self.code.to_string(),
            message: crate::dto::display_text(env, &self.message),
            hint: self
                .custom_hint
                .clone()
                .or_else(|| hint_for(self.code).map(ToOwned::to_owned)),
        }
    }
}

fn known_code(raw: &str) -> &'static str {
    match raw {
        codes::SUP_DISABLED => codes::SUP_DISABLED,
        codes::SUP_START_FAILED => codes::SUP_START_FAILED,
        codes::SUP_IPC_UNAUTHENTICATED => codes::SUP_IPC_UNAUTHENTICATED,
        codes::SUP_IPC_OVERLOADED => codes::SUP_IPC_OVERLOADED,
        codes::SUP_VERSION_DRIFT => codes::SUP_VERSION_DRIFT,
        codes::SUP_WORKERS_ACTIVE => codes::SUP_WORKERS_ACTIVE,
        codes::SUP_WORKER_NOT_FOUND => codes::SUP_WORKER_NOT_FOUND,
        codes::SUP_ENGINE_UNAVAILABLE => codes::SUP_ENGINE_UNAVAILABLE,
        codes::SUP_LEASE_MISSING => codes::SUP_LEASE_MISSING,
        codes::SUP_SCOPE_CONFLICT => codes::SUP_SCOPE_CONFLICT,
        codes::SUP_SCOPE_VIOLATION => codes::SUP_SCOPE_VIOLATION,
        codes::SUP_RULES_DRIFT => codes::SUP_RULES_DRIFT,
        codes::SUP_CONTEXT_MODE_HOOK_FORBIDDEN => codes::SUP_CONTEXT_MODE_HOOK_FORBIDDEN,
        codes::SUP_WORKER_STALLED => codes::SUP_WORKER_STALLED,
        codes::SUP_EVIDENCE_INCOMPLETE => codes::SUP_EVIDENCE_INCOMPLETE,
        codes::SUP_INVALID_REQUEST => codes::SUP_INVALID_REQUEST,
        codes::SUP_LIMIT_REACHED => codes::SUP_LIMIT_REACHED,
        _ => codes::SUP_IO,
    }
}

impl Coded for SupervisorError {
    fn code(&self) -> &'static str {
        self.code
    }

    fn message(&self) -> String {
        self.message.clone()
    }
}

impl fmt::Display for SupervisorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for SupervisorError {}

impl From<PathsError> for SupervisorError {
    fn from(err: PathsError) -> Self {
        Self::new(codes::SUP_START_FAILED, err.to_string())
    }
}

impl From<FsxError> for SupervisorError {
    fn from(err: FsxError) -> Self {
        Self::new(codes::SUP_IO, err.to_string())
    }
}

fn build_runtime() -> Result<Runtime, SupervisorError> {
    Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(SupervisorError::io)
}

/// Ensures the Supervisor daemon is running (synchronous facade for CLI/core callers).
pub fn ensure_started(env: &Env, reason: StartReason) -> Result<DaemonInfo, SupervisorError> {
    ensure_started_with(env, reason, &ClientOptions::default())
}

/// Ensures the Supervisor daemon is running with explicit [`ClientOptions`].
pub fn ensure_started_with(
    env: &Env,
    reason: StartReason,
    options: &ClientOptions,
) -> Result<DaemonInfo, SupervisorError> {
    build_runtime()?.block_on(ensure_started_async(env, reason, options))
}

/// Runs the Supervisor daemon in the current process (`oah supervisor serve` or `--foreground`).
pub fn serve_foreground(
    env: &Env,
    options: &ClientOptions,
    foreground: bool,
) -> Result<(), SupervisorError> {
    let cfg = EffectiveSupervisorConfig::resolve(
        env,
        options.project_root.as_deref(),
        options.no_supervisor,
        options.isolated,
    )?;
    // Always respect hard CLI/env opt-outs even for explicit serve.
    cfg.require_enabled(env, StartReason::ExplicitCli)?;
    let serve_opts = ServeOptions {
        idle_shutdown_override: options.idle_timeout_secs.map(Duration::from_secs),
        binary_sha256_override: None,
        foreground,
        shutdown_rx: None,
        ready_tx: None,
    };
    build_runtime()?.block_on(daemon::serve(env, cfg, serve_opts))
}

/// Queries live Supervisor status without starting the daemon if it is stopped.
pub fn status_if_running(
    env: &Env,
    project_id: Option<String>,
    include_tail_lines: Option<usize>,
    options: &ClientOptions,
) -> Result<Option<StatusSnapshot>, SupervisorError> {
    let cfg = EffectiveSupervisorConfig::resolve(
        env,
        options.project_root.as_deref(),
        options.no_supervisor,
        options.isolated,
    )?;
    let rt = build_runtime()?;
    rt.block_on(async {
        match request_once(
            &cfg.instance_key,
            env,
            RequestOp::Status(StatusParams {
                project_id,
                include_tail_lines,
            }),
            IO_TIMEOUT,
        )
        .await
        {
            Ok(ResponsePayload::Status(snapshot)) => Ok(Some(snapshot)),
            Ok(ResponsePayload::Error(err)) => Err(SupervisorError::from_ipc(err)),
            Ok(_) => Err(SupervisorError::io(io::Error::other(
                "unexpected status reply",
            ))),
            Err(err)
                if err.code() == codes::SUP_IO && !daemon::is_unresponsive_daemon_error(&err) =>
            {
                Ok(None)
            }
            Err(err) => Err(err),
        }
    })
}

/// Pings the running Supervisor daemon (does not start one).
pub fn ping(env: &Env, options: &ClientOptions) -> Result<Option<DaemonInfo>, SupervisorError> {
    let cfg = EffectiveSupervisorConfig::resolve(
        env,
        options.project_root.as_deref(),
        options.no_supervisor,
        options.isolated,
    )?;
    let rt = build_runtime()?;
    rt.block_on(async {
        match ping_once(&cfg.instance_key, env, Duration::from_millis(500)).await {
            Ok(info) => Ok(Some(info)),
            Err(err) if err.code() == codes::SUP_IO => Ok(None),
            Err(err) => Err(err),
        }
    })
}

/// Spawns a managed worker on the running Supervisor (auto-starting unless opted out).
pub fn spawn_worker(
    env: &Env,
    params: SpawnParams,
    options: &ClientOptions,
) -> Result<WorkerSummary, SupervisorError> {
    let cfg = EffectiveSupervisorConfig::resolve(
        env,
        options.project_root.as_deref(),
        options.no_supervisor,
        options.isolated,
    )?;
    build_runtime()?.block_on(async {
        ensure_started_async(env, StartReason::AutoCli, options).await?;
        match request_once(&cfg.instance_key, env, RequestOp::Spawn(params), IO_TIMEOUT).await? {
            ResponsePayload::Spawned(summary) => Ok(summary),
            ResponsePayload::Error(err) => Err(SupervisorError::from_ipc(err)),
            _ => Err(SupervisorError::io(io::Error::other(
                "unexpected spawn reply",
            ))),
        }
    })
}

/// Registers an external worker on the running Supervisor (auto-starting unless opted out).
pub fn checkin_worker(
    env: &Env,
    params: CheckinParams,
    options: &ClientOptions,
) -> Result<WorkerSummary, SupervisorError> {
    let cfg = EffectiveSupervisorConfig::resolve(
        env,
        options.project_root.as_deref(),
        options.no_supervisor,
        options.isolated,
    )?;
    build_runtime()?.block_on(async {
        ensure_started_async(env, StartReason::Checkin, options).await?;
        match request_once(
            &cfg.instance_key,
            env,
            RequestOp::Checkin(params),
            IO_TIMEOUT,
        )
        .await?
        {
            ResponsePayload::CheckedIn(summary) => Ok(summary),
            ResponsePayload::Error(err) => Err(SupervisorError::from_ipc(err)),
            _ => Err(SupervisorError::io(io::Error::other(
                "unexpected checkin reply",
            ))),
        }
    })
}

/// Sends a heartbeat for an active managed or external worker.
pub fn heartbeat_worker(
    env: &Env,
    params: HeartbeatParams,
    options: &ClientOptions,
) -> Result<String, SupervisorError> {
    let cfg = EffectiveSupervisorConfig::resolve(
        env,
        options.project_root.as_deref(),
        options.no_supervisor,
        options.isolated,
    )?;
    build_runtime()?.block_on(async {
        match request_once(
            &cfg.instance_key,
            env,
            RequestOp::Heartbeat(params),
            IO_TIMEOUT,
        )
        .await?
        {
            ResponsePayload::HeartbeatAck {
                last_activity_at, ..
            } => Ok(last_activity_at),
            ResponsePayload::Error(err) => Err(SupervisorError::from_ipc(err)),
            _ => Err(SupervisorError::io(io::Error::other(
                "unexpected heartbeat reply",
            ))),
        }
    })
}

/// Queries (or long-poll waits for) Supervisor/Watchdog events.
pub fn events(
    env: &Env,
    params: EventsParams,
    options: &ClientOptions,
) -> Result<EventsBatch, SupervisorError> {
    let cfg = EffectiveSupervisorConfig::resolve(
        env,
        options.project_root.as_deref(),
        options.no_supervisor,
        options.isolated,
    )?;
    let wait_budget = Duration::from_secs(params.wait_secs.unwrap_or(0).min(120) + 5);
    build_runtime()?.block_on(async {
        match request_once(
            &cfg.instance_key,
            env,
            RequestOp::Events(params),
            wait_budget.max(IO_TIMEOUT),
        )
        .await?
        {
            ResponsePayload::Events(batch) => Ok(batch),
            ResponsePayload::Error(err) => Err(SupervisorError::from_ipc(err)),
            _ => Err(SupervisorError::io(io::Error::other(
                "unexpected events reply",
            ))),
        }
    })
}

/// Opens a live streaming subscription to Supervisor events until `on_item` returns `false` or the
/// daemon ends the stream.
pub fn watch_events<F>(
    env: &Env,
    params: SubscribeParams,
    options: &ClientOptions,
    on_item: F,
) -> Result<(), SupervisorError>
where
    F: FnMut(StreamItem) -> bool,
{
    watch_events_cancelable(env, params, options, &WatchCancel::new(), on_item)
}

/// Opens a live streaming subscription to Supervisor events that can be cancelled cleanly from
/// another thread (e.g. when Desktop stops the Supervisor daemon for an app update).
pub fn watch_events_cancelable<F>(
    env: &Env,
    params: SubscribeParams,
    options: &ClientOptions,
    cancel: &WatchCancel,
    mut on_item: F,
) -> Result<(), SupervisorError>
where
    F: FnMut(StreamItem) -> bool,
{
    if cancel.is_cancelled() {
        return Ok(());
    }
    let cfg = EffectiveSupervisorConfig::resolve(
        env,
        options.project_root.as_deref(),
        options.no_supervisor,
        options.isolated,
    )?;
    build_runtime()?.block_on(async {
        if cancel.is_cancelled() {
            return Ok(());
        }
        let mut stream = connect_authenticated(&cfg.instance_key, env, IO_TIMEOUT).await?;
        if cancel.is_cancelled() {
            return Ok(());
        }
        let req = IpcRequest::new(1, RequestOp::Subscribe(params));
        time::timeout(IO_TIMEOUT, write_request(&mut stream, &req))
            .await
            .map_err(|_| {
                SupervisorError::io(io::Error::new(io::ErrorKind::TimedOut, "IPC write timeout"))
            })?
            .map_err(SupervisorError::io)?;

        let read_budget = ipc::STREAM_KEEPALIVE_INTERVAL + Duration::from_secs(15);
        loop {
            if cancel.is_cancelled() {
                return Ok(());
            }
            let resp: IpcResponse = tokio::select! {
                _ = cancel.notify.notified() => {
                    return Ok(());
                }
                res = time::timeout(read_budget, read_reply(&mut stream)) => {
                    match res {
                        Ok(Ok(resp)) => resp,
                        Ok(Err(err)) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                        Ok(Err(err)) => return Err(SupervisorError::io(err)),
                        Err(_) => {
                            return Err(SupervisorError::io(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "Supervisor event stream keepalive timeout",
                            )));
                        }
                    }
                }
            };
            if cancel.is_cancelled() {
                return Ok(());
            }
            if resp.protocol_version != PROTOCOL_VERSION {
                return Err(SupervisorError::invalid_request(
                    "protocol version mismatch",
                ));
            }
            match resp.payload {
                ResponsePayload::StreamItem(item) => {
                    let is_end = matches!(item, StreamItem::End { .. });
                    if !on_item(item) || is_end {
                        return Ok(());
                    }
                }
                ResponsePayload::Error(err) => return Err(SupervisorError::from_ipc(err)),
                _ => {
                    return Err(SupervisorError::io(io::Error::other(
                        "unexpected stream frame",
                    )));
                }
            }
        }
    })
}

/// Inspects a single worker's metadata, output tail, and alerts.
pub fn inspect_worker(
    env: &Env,
    worker_id: String,
    tail_lines: Option<usize>,
    options: &ClientOptions,
) -> Result<WorkerDetail, SupervisorError> {
    let cfg = EffectiveSupervisorConfig::resolve(
        env,
        options.project_root.as_deref(),
        options.no_supervisor,
        options.isolated,
    )?;
    build_runtime()?.block_on(async {
        match request_once(
            &cfg.instance_key,
            env,
            RequestOp::Inspect(InspectParams {
                worker_id,
                tail_lines,
            }),
            IO_TIMEOUT,
        )
        .await?
        {
            ResponsePayload::Inspect(detail) => Ok(detail),
            ResponsePayload::Error(err) => Err(SupervisorError::from_ipc(err)),
            _ => Err(SupervisorError::io(io::Error::other(
                "unexpected inspect reply",
            ))),
        }
    })
}

/// Kills a managed worker's process tree (or revokes an external worker).
pub fn kill_worker(
    env: &Env,
    worker_id: String,
    force: bool,
    reason: Option<String>,
    project_id: Option<String>,
    options: &ClientOptions,
) -> Result<WorkerSummary, SupervisorError> {
    let cfg = EffectiveSupervisorConfig::resolve(
        env,
        options.project_root.as_deref(),
        options.no_supervisor,
        options.isolated,
    )?;
    build_runtime()?.block_on(async {
        match request_once(
            &cfg.instance_key,
            env,
            RequestOp::Kill(KillParams {
                worker_id,
                force,
                reason,
                project_id,
            }),
            Duration::from_secs(15),
        )
        .await?
        {
            ResponsePayload::Killed(summary) => Ok(summary),
            ResponsePayload::Error(err) => Err(SupervisorError::from_ipc(err)),
            _ => Err(SupervisorError::io(io::Error::other(
                "unexpected kill reply",
            ))),
        }
    })
}

/// Stops the running Supervisor daemon.
pub fn stop_daemon(
    env: &Env,
    force: bool,
    if_idle: bool,
    reason: Option<String>,
    options: &ClientOptions,
) -> Result<Option<StopResult>, SupervisorError> {
    let cfg = EffectiveSupervisorConfig::resolve(
        env,
        options.project_root.as_deref(),
        options.no_supervisor,
        options.isolated,
    )?;
    build_runtime()?.block_on(async {
        let stop_res = match request_once(
            &cfg.instance_key,
            env,
            RequestOp::Stop(StopParams {
                force,
                if_idle,
                reason,
            }),
            Duration::from_secs(15),
        )
        .await
        {
            Ok(ResponsePayload::Stopped(res)) => Ok(res),
            Ok(ResponsePayload::Error(err)) => Err(SupervisorError::from_ipc(err)),
            Ok(_) => Err(SupervisorError::io(io::Error::other(
                "unexpected stop reply",
            ))),
            Err(err) => Err(err),
        };
        match stop_res {
            Ok(res) => Ok(Some(res)),
            Err(err) if force && daemon::is_unresponsive_daemon_error(&err) => {
                daemon::force_terminate_unresponsive_daemon(&cfg, env).await
            }
            Err(err)
                if err.code() == codes::SUP_IO && !daemon::is_unresponsive_daemon_error(&err) =>
            {
                Ok(None)
            }
            Err(err) => Err(err),
        }
    })
}

/// Acknowledges a Supervisor alert by sequence number.
pub fn ack_alert(env: &Env, seq: u64, options: &ClientOptions) -> Result<bool, SupervisorError> {
    let cfg = EffectiveSupervisorConfig::resolve(
        env,
        options.project_root.as_deref(),
        options.no_supervisor,
        options.isolated,
    )?;
    build_runtime()?.block_on(async {
        match request_once(
            &cfg.instance_key,
            env,
            RequestOp::AckAlert(AckAlertParams { seq }),
            IO_TIMEOUT,
        )
        .await?
        {
            ResponsePayload::Acked { acked, .. } => Ok(acked),
            ResponsePayload::Error(err) => Err(SupervisorError::from_ipc(err)),
            _ => Err(SupervisorError::io(io::Error::other(
                "unexpected ack reply",
            ))),
        }
    })
}

/// Records a governance event (e.g. `ScopeViolation`, `EvidenceFailed`) on the running Supervisor daemon.
/// Returns `Ok(None)` cleanly if the Supervisor daemon is not running.
pub fn record_event_if_running(
    env: &Env,
    params: RecordEventParams,
    options: &ClientOptions,
) -> Result<Option<SupervisorEvent>, SupervisorError> {
    let cfg = EffectiveSupervisorConfig::resolve(
        env,
        options.project_root.as_deref(),
        options.no_supervisor,
        options.isolated,
    )?;
    build_runtime()?.block_on(async {
        match request_once(
            &cfg.instance_key,
            env,
            RequestOp::RecordEvent(params),
            Duration::from_millis(500),
        )
        .await
        {
            Ok(ResponsePayload::EventRecorded(ev)) => Ok(Some(ev)),
            Ok(ResponsePayload::Error(err)) => Err(SupervisorError::from_ipc(err)),
            Ok(_) => Err(SupervisorError::io(io::Error::other(
                "unexpected record_event reply",
            ))),
            Err(err) if err.code() == codes::SUP_IO => Ok(None),
            Err(err) => Err(err),
        }
    })
}

/// Marks a bound active worker completed on the running Supervisor daemon (used by `oah finish`).
/// Returns `Ok(None)` cleanly if the daemon is stopped or no active worker matches.
pub fn complete_worker_if_running(
    env: &Env,
    params: CompleteWorkerParams,
    options: &ClientOptions,
) -> Result<Option<WorkerSummary>, SupervisorError> {
    let cfg = EffectiveSupervisorConfig::resolve(
        env,
        options.project_root.as_deref(),
        options.no_supervisor,
        options.isolated,
    )?;
    build_runtime()?.block_on(async {
        match request_once(
            &cfg.instance_key,
            env,
            RequestOp::CompleteWorker(params),
            Duration::from_millis(1000),
        )
        .await
        {
            Ok(ResponsePayload::Completed(summary)) => Ok(Some(summary)),
            Ok(ResponsePayload::Error(err)) if err.code == codes::SUP_WORKER_NOT_FOUND => Ok(None),
            Ok(ResponsePayload::Error(err)) => Err(SupervisorError::from_ipc(err)),
            Ok(_) => Err(SupervisorError::io(io::Error::other(
                "unexpected complete_worker reply",
            ))),
            Err(err) if err.code() == codes::SUP_IO => Ok(None),
            Err(err) => Err(err),
        }
    })
}
