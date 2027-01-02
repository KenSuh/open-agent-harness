// Supervisor 데몬 수명 주기: daemon.lock 단일 인스턴스 보장, 동시 시작 수렴, stale 소켓/PID 복구,
// 유휴 자동 종료 타이머, Windows 스테이징 실행 파일 관리, 로컬 IPC 서버 루프를 담당한다.
//! Single-instance Supervisor daemon loop, concurrent-start convergence, stale recovery,
//! Windows runtime binary staging, and idle auto-shutdown (§3, §10).

use super::config::{EffectiveSupervisorConfig, HARD_MAX_CONCURRENT_WORKERS};
use super::ipc::{
    self, IO_TIMEOUT, IpcListener, IpcServer, MAX_IPC_CONNECTIONS, STREAM_KEEPALIVE_INTERVAL,
    read_request, write_reply,
};
use super::process::{ManagedProcess, ProcessSpawnSpec, build_worker_env};
use super::protocol::{
    AckAlertParams, CheckinParams, CompleteWorkerParams, DaemonInfo, DaemonMetadata, EventKind,
    EventSeverity, EventsBatch, EventsParams, InspectParams, IpcRequest, IpcResponse, KillParams,
    MAX_TAIL_LINES, PROTOCOL_VERSION, RecordEventParams, RequestOp, ResponsePayload, SpawnParams,
    StatusParams, StatusSnapshot, StopParams, StopResult, StreamItem, SubscribeParams,
    SupervisorEvent, WorkerHealth, WorkerOrigin, WorkerState,
};
use super::state::{
    StatePaths, StateStore, WorkerRecord, now_rfc3339, read_daemon_metadata, redact_secrets,
    write_daemon_metadata,
};
use super::watchdog::{
    WatchdogCommand, WatchdogContext, WatchdogTimings, run_external_worker_watchdog,
    run_managed_worker_watchdog,
};
use super::{ClientOptions, StartReason, SupervisorError};
use crate::error::{Coded, codes};
#[cfg(windows)]
use crate::fsx::{self, Fingerprint};
use crate::fsx::{FileLock, FsxErrorKind, LockOptions};
use crate::paths::Env;
use crate::worker_effort::{AUTO_EFFORT_CAP, cap_auto_label, effective_auto_cap};
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::sync::{Notify, Semaphore, broadcast, mpsc, oneshot, watch};
use tokio::time;

const FAST_PING_TIMEOUT: Duration = Duration::from_millis(500);
const READY_PING_TIMEOUT: Duration = Duration::from_secs(1);
const START_READY_TIMEOUT: Duration = Duration::from_secs(10);
const START_LOCK_WAIT: Duration = Duration::from_secs(20);
const START_LOCK_POLL_SLICE: Duration = Duration::from_millis(100);
const STOP_REPLY_DRAIN_TIMEOUT: Duration = Duration::from_millis(250);
const UPGRADE_DRAIN_WAIT: Duration = Duration::from_secs(3);
const UNRESPONSIVE_PROBE_WAIT: Duration = Duration::from_millis(1500);
const FORCE_TERM_GRACE: Duration = Duration::from_secs(2);
#[cfg(unix)]
const FORCE_KILL_GRACE: Duration = Duration::from_secs(1);
const OVERLOAD_REJECT_LIMIT: usize = 16;
const OVERLOAD_REJECT_TIMEOUT: Duration = Duration::from_secs(2);
const EVENT_BROADCAST_CAPACITY: usize = 1024;
const MAX_WAIT_EVENTS_SECS: u64 = 120;
const KILL_REPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// Sanitized allowlist of environment variables inherited by the detached Supervisor daemon (§3.3, §10.3 #4).
const DAEMON_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "PATHEXT",
    "HOME",
    "USERPROFILE",
    "LOCALAPPDATA",
    "APPDATA",
    "SystemRoot",
    "WINDIR",
    "XDG_RUNTIME_DIR",
    "TMPDIR",
    "TEMP",
    "TMP",
    "OAH_HOME",
    "OAH_SUPERVISOR_SCOPE",
];

/// Options controlling `serve()` execution (both production CLI and in-process tests).
#[derive(Debug, Clone)]
pub struct ServeOptions {
    /// Override idle shutdown duration (`Some(Duration::ZERO)` disables idle shutdown).
    pub idle_shutdown_override: Option<Duration>,
    /// Optional explicit binary SHA-256 (defaults to hashing `current_exe()`).
    pub binary_sha256_override: Option<String>,
    /// Whether this daemon runs in foreground (skips `setsid()`).
    pub foreground: bool,
    /// Optional external shutdown trigger (useful for tests).
    pub shutdown_rx: Option<watch::Receiver<bool>>,
    /// Optional readiness channel notified once lock + IPC listener are bound.
    pub ready_tx: Option<Arc<Mutex<Option<oneshot::Sender<DaemonInfo>>>>>,
}

impl Default for ServeOptions {
    fn default() -> Self {
        Self {
            idle_shutdown_override: None,
            binary_sha256_override: None,
            foreground: true,
            shutdown_rx: None,
            ready_tx: None,
        }
    }
}

/// Ensures the Supervisor daemon is running for `env`, respecting opt-out precedence and
/// converging concurrent callers onto a single daemon PID (§3.2, §3.3).
pub async fn ensure_started_async(
    env: &Env,
    reason: StartReason,
    options: &ClientOptions,
) -> Result<DaemonInfo, SupervisorError> {
    let cfg = EffectiveSupervisorConfig::resolve(
        env,
        options.project_root.as_deref(),
        options.no_supervisor,
        options.isolated,
    )?;
    cfg.require_enabled(env, reason)?;

    let daemon_bin = resolve_daemon_binary(env, options)?;
    let expected_sha_cache = std::sync::OnceLock::new();
    let expected_sha = || -> &str {
        expected_sha_cache
            .get_or_init(|| binary_sha256(&daemon_bin).unwrap_or_default())
            .as_str()
    };

    // 1. Fast path: try authenticated IPC connect + Ping BEFORE acquiring `start.lock`.
    if let Ok(mut info) = ping_once(&cfg.instance_key, env, FAST_PING_TIMEOUT).await {
        if daemon_matches(&info, expected_sha()) {
            return Ok(info);
        }
        let can_auto_upgrade =
            if info.active_managed_workers == 0 && info.active_checked_in_workers == 0 {
                true
            } else if info.active_managed_workers == 0 {
                // Only auto-upgrade over external workers when every active external worker is a
                // lease-synced placeholder (never detach explicit `oah checkin` workers whose
                // worker_id/heartbeat streams are bound to a live agent).
                match request_once(
                    &cfg.instance_key,
                    env,
                    RequestOp::Status(StatusParams {
                        project_id: None,
                        include_tail_lines: Some(0),
                    }),
                    FAST_PING_TIMEOUT,
                )
                .await
                {
                    Ok(ResponsePayload::Status(snapshot)) => snapshot
                        .workers
                        .iter()
                        .filter(|w| w.state.is_active())
                        .all(|w| {
                            w.origin == WorkerOrigin::External
                                && w.pid.is_none()
                                && w.external_id
                                    .as_deref()
                                    .is_some_and(|id| id.starts_with("lease:"))
                        }),
                    _ => false,
                }
            } else {
                false
            };
        if can_auto_upgrade {
            let _ = request_once(
                &cfg.instance_key,
                env,
                RequestOp::Stop(StopParams {
                    force: false,
                    if_idle: info.active_checked_in_workers == 0,
                    reason: Some(String::from("upgrade")),
                }),
                IO_TIMEOUT,
            )
            .await;
            wait_for_daemon_exit(&cfg.instance_key, env, UPGRADE_DRAIN_WAIT).await;
        } else {
            info.version_drift = true;
            return Ok(info);
        }
    }

    // 2. Serialize start/recovery across concurrent callers via `start.lock`, polling in short
    //    slices so parallel callers converge immediately via IPC once the winning starter brings
    //    the daemon online (avoids `OAH_FILE_BUSY` on slow Windows cold starts).
    let state_paths = StatePaths::new(cfg.state_dir.clone());
    state_paths.ensure_private_dir()?;

    let lock_deadline = Instant::now() + START_LOCK_WAIT;
    let _start_lock = loop {
        let remaining = lock_deadline.saturating_duration_since(Instant::now());
        let slice = remaining.min(START_LOCK_POLL_SLICE);
        let start_lock_target = state_paths.start_lock_target.clone();
        let attempt = tokio::task::spawn_blocking(move || {
            FileLock::acquire(
                &start_lock_target,
                LockOptions {
                    wait: slice,
                    poll: Duration::from_millis(25),
                },
            )
        })
        .await
        .map_err(|err| SupervisorError::start_failed(format!("start lock task failed: {err}")))?;

        match attempt {
            Ok(lock) => break lock,
            Err(err) if err.kind() == FsxErrorKind::Busy => {
                if let Ok(info) = ping_once(&cfg.instance_key, env, FAST_PING_TIMEOUT).await
                    && daemon_matches(&info, expected_sha())
                {
                    return Ok(info);
                }
                if Instant::now() >= lock_deadline {
                    return Err(SupervisorError::start_failed(format!(
                        "could not acquire start lock: OAH_FILE_BUSY: another writer held the lock for {} ms",
                        START_LOCK_WAIT.as_millis()
                    )));
                }
            }
            Err(err) => {
                return Err(SupervisorError::start_failed(format!(
                    "could not acquire start lock: {err}"
                )));
            }
        }
    };

    // Double-check fast path now that we hold `start.lock` (concurrent callers converge here).
    if let Ok(mut info) = ping_once(&cfg.instance_key, env, FAST_PING_TIMEOUT).await {
        if !daemon_matches(&info, expected_sha()) {
            info.version_drift = true;
        }
        return Ok(info);
    }

    // 3. Stale PID/socket recovery: try non-blocking `daemon.lock`. If we obtain it, no live
    //    daemon holds it, so clean up stale metadata and stale socket before spawning.
    let daemon_lock_target = state_paths.daemon_lock_target.clone();
    let stale_lock = tokio::task::spawn_blocking(move || {
        FileLock::acquire(
            &daemon_lock_target,
            LockOptions {
                wait: Duration::ZERO,
                poll: Duration::from_millis(10),
            },
        )
    })
    .await
    .map_err(|err| SupervisorError::start_failed(format!("daemon lock probe failed: {err}")))?;

    let should_spawn = match stale_lock {
        Ok(lock) => {
            if let Some(meta) = read_daemon_metadata(&state_paths.daemon_json) {
                let _ = meta;
                let _ = fs::remove_file(&state_paths.daemon_json);
            }
            ipc::remove_stale_endpoint_if_owned(&cfg.instance_key, env).map_err(|err| {
                if err.kind() == io::ErrorKind::PermissionDenied {
                    SupervisorError::ipc_unauthenticated(err.to_string())
                } else {
                    SupervisorError::start_failed(format!(
                        "could not clean up stale Supervisor socket: {err}"
                    ))
                }
            })?;
            // Release lock so the spawned daemon can claim it immediately.
            drop(lock);
            true
        }
        Err(_) => {
            // Another daemon process already holds `daemon.lock`. Wait briefly in case it is
            // still starting up; if it stays wedged (overloaded/EOF/timeout) with an existing
            // `daemon.json`, terminate and replace it on explicit/desktop recovery paths.
            let probe_deadline = Instant::now() + UNRESPONSIVE_PROBE_WAIT;
            let mut last_probe_err: Option<SupervisorError> = None;
            while Instant::now() < probe_deadline {
                match ping_once(&cfg.instance_key, env, FAST_PING_TIMEOUT).await {
                    Ok(mut info) => {
                        if !daemon_matches(&info, expected_sha()) {
                            info.version_drift = true;
                        }
                        return Ok(info);
                    }
                    Err(err) => {
                        last_probe_err = Some(err);
                    }
                }
                time::sleep(Duration::from_millis(100)).await;
            }
            if last_probe_err
                .as_ref()
                .is_some_and(is_unresponsive_daemon_error)
                && read_daemon_metadata(&state_paths.daemon_json).is_some()
                && (reason.is_explicit() || matches!(reason, StartReason::DesktopLaunch))
            {
                let _ = force_terminate_unresponsive_daemon(&cfg, env).await?;
                true
            } else {
                false
            }
        }
    };

    if should_spawn {
        spawn_detached_daemon(env, &cfg, &daemon_bin, options)?;
    }

    // 4. Wait for readiness with exponential backoff (20ms -> 50ms -> 100ms -> 250ms).
    let deadline = Instant::now() + START_READY_TIMEOUT;
    let backoffs = [
        Duration::from_millis(20),
        Duration::from_millis(50),
        Duration::from_millis(100),
        Duration::from_millis(250),
    ];
    let mut step = 0usize;
    let mut last_err = String::from("Supervisor daemon did not respond before deadline");
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let ping_budget = remaining
            .min(READY_PING_TIMEOUT)
            .max(Duration::from_millis(50));
        match ping_once(&cfg.instance_key, env, ping_budget).await {
            Ok(info) => return Ok(info),
            Err(err) => {
                last_err = err.to_string();
            }
        }
        let delay = backoffs[step.min(backoffs.len() - 1)];
        step += 1;
        time::sleep(delay).await;
    }

    Err(SupervisorError::start_failed(format!(
        "Supervisor daemon failed readiness handshake within {}s: {last_err}",
        START_READY_TIMEOUT.as_secs()
    )))
}

fn daemon_matches(info: &DaemonInfo, expected_sha: &str) -> bool {
    info.oah_version == crate::VERSION
        && (expected_sha.is_empty() || info.binary_sha256 == expected_sha)
}

async fn wait_for_daemon_exit(key: &str, env: &Env, limit: Duration) {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if ping_once(key, env, FAST_PING_TIMEOUT).await.is_err() {
            return;
        }
        time::sleep(Duration::from_millis(50)).await;
    }
}

/// Returns true when an IPC failure matches an overloaded or wedged daemon (never a socket
/// permission/ownership security refusal or a clean stopped-daemon `ConnectionRefused`/`NotFound`).
pub fn is_unresponsive_daemon_error(err: &SupervisorError) -> bool {
    if err.code() == codes::SUP_IPC_OVERLOADED {
        return true;
    }
    let lower = err.message().to_ascii_lowercase();
    if err.code() == codes::SUP_IO {
        return lower.contains("timeout")
            || lower.contains("timed out")
            || lower.contains("unexpected end of file")
            || lower.contains("early eof")
            || lower.contains("broken pipe")
            || lower.contains("connection reset");
    }
    if err.code() == codes::SUP_IPC_UNAUTHENTICATED {
        return lower.contains("unexpected end of file")
            || lower.contains("early eof")
            || lower.contains("broken pipe")
            || lower.contains("connection reset");
    }
    false
}

/// Force-terminates a wedged Supervisor daemon that still holds `daemon.lock` when normal IPC
/// fails (e.g. FD exhaustion on an older daemon or connection-limit overload). Verifies PID and
/// `pid_started_at` identity before signalling so unrelated processes are never touched.
pub(crate) async fn force_terminate_unresponsive_daemon(
    cfg: &EffectiveSupervisorConfig,
    env: &Env,
) -> Result<Option<StopResult>, SupervisorError> {
    let state_paths = StatePaths::new(cfg.state_dir.clone());
    let lock_target = state_paths.daemon_lock_target.clone();
    let probe = tokio::task::spawn_blocking(move || {
        FileLock::acquire(
            &lock_target,
            LockOptions {
                wait: Duration::ZERO,
                poll: Duration::from_millis(10),
            },
        )
    })
    .await
    .map_err(|err| SupervisorError::start_failed(format!("daemon lock probe failed: {err}")))?;

    if let Ok(lock) = probe {
        let _ = fs::remove_file(&state_paths.daemon_json);
        ipc::remove_stale_endpoint_if_owned(&cfg.instance_key, env).map_err(|err| {
            if err.kind() == io::ErrorKind::PermissionDenied {
                SupervisorError::ipc_unauthenticated(err.to_string())
            } else {
                SupervisorError::io(err)
            }
        })?;
        drop(lock);
        return Ok(None);
    }

    let Some(meta) = read_daemon_metadata(&state_paths.daemon_json) else {
        return Err(SupervisorError::start_failed(
            "Supervisor daemon holds daemon.lock without readable daemon.json; cannot force-stop safely",
        ));
    };
    if meta.pid == 0 || meta.pid == std::process::id() {
        return Err(SupervisorError::start_failed(
            "Refusing to force-terminate invalid or current-process Supervisor PID",
        ));
    }

    if meta.pid_started_at == 0 {
        return Err(SupervisorError::start_failed(format!(
            "Supervisor daemon.json for PID {} is missing pid_started_at; refusing to signal without PID-reuse verification",
            meta.pid
        )));
    }
    if !ipc::is_current_user_process(meta.pid) {
        return Err(SupervisorError::ipc_unauthenticated(format!(
            "Refusing to signal PID {}: process is not owned by the current user",
            meta.pid
        )));
    }
    let Some(identity) = ipc::process_identity(meta.pid) else {
        return Err(SupervisorError::start_failed(format!(
            "Could not verify process identity for unresponsive Supervisor PID {}",
            meta.pid
        )));
    };
    if identity.started_at != meta.pid_started_at {
        return Err(SupervisorError::start_failed(format!(
            "PID {} no longer matches recorded Supervisor start time; refusing to signal reused PID",
            meta.pid
        )));
    }

    terminate_verified_daemon_pid(meta.pid, meta.pid_started_at).await?;

    // Wait briefly for the terminated process to release `daemon.lock`, then clean stale metadata/socket.
    let cleanup_target = state_paths.daemon_lock_target.clone();
    let cleanup_lock = tokio::task::spawn_blocking(move || {
        FileLock::acquire(
            &cleanup_target,
            LockOptions {
                wait: Duration::from_secs(1),
                poll: Duration::from_millis(25),
            },
        )
    })
    .await
    .map_err(|err| SupervisorError::start_failed(format!("daemon lock cleanup failed: {err}")))?;

    if let Ok(lock) = cleanup_lock {
        let _ = fs::remove_file(&state_paths.daemon_json);
        ipc::remove_stale_endpoint_if_owned(&cfg.instance_key, env).map_err(|err| {
            if err.kind() == io::ErrorKind::PermissionDenied {
                SupervisorError::ipc_unauthenticated(err.to_string())
            } else {
                SupervisorError::io(err)
            }
        })?;
        drop(lock);
    }

    Ok(Some(StopResult {
        draining: true,
        active_workers: 0,
    }))
}

async fn terminate_verified_daemon_pid(pid: u32, started_at: u64) -> Result<(), SupervisorError> {
    #[cfg(unix)]
    {
        use rustix::process::{Pid, Signal, kill_process};
        let raw = i32::try_from(pid)
            .map_err(|_| SupervisorError::start_failed(format!("invalid Supervisor PID {pid}")))?;
        let Some(target) = Pid::from_raw(raw) else {
            return Err(SupervisorError::start_failed(format!(
                "invalid Supervisor PID {pid}"
            )));
        };
        let _ = kill_process(target, Signal::TERM);
        let grace_deadline = Instant::now() + FORCE_TERM_GRACE;
        while Instant::now() < grace_deadline {
            if !ipc::is_process_alive(pid, started_at) {
                return Ok(());
            }
            time::sleep(Duration::from_millis(50)).await;
        }
        if ipc::is_process_alive(pid, started_at) {
            let _ = kill_process(target, Signal::KILL);
            let kill_deadline = Instant::now() + FORCE_KILL_GRACE;
            while Instant::now() < kill_deadline {
                if !ipc::is_process_alive(pid, started_at) {
                    return Ok(());
                }
                time::sleep(Duration::from_millis(50)).await;
            }
        }
        if ipc::is_process_alive(pid, started_at) {
            return Err(SupervisorError::start_failed(format!(
                "Unresponsive Supervisor PID {pid} did not exit after SIGKILL"
            )));
        }
        Ok(())
    }

    #[cfg(windows)]
    {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_TERMINATE, TerminateProcess,
        };
        // SAFETY: `OpenProcess` takes scalar values and returns null on failure.
        let raw = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
        if !raw.is_null() {
            // SAFETY: `raw` is a valid owned process handle returned by `OpenProcess`.
            let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
            // SAFETY: `handle` has `PROCESS_TERMINATE` permission for the verified daemon PID.
            let _ = unsafe { TerminateProcess(handle.as_raw_handle(), 1) };
        }
        let deadline = Instant::now() + FORCE_TERM_GRACE;
        while Instant::now() < deadline {
            if !ipc::is_process_alive(pid, started_at) {
                return Ok(());
            }
            time::sleep(Duration::from_millis(50)).await;
        }
        if ipc::is_process_alive(pid, started_at) {
            return Err(SupervisorError::start_failed(format!(
                "Unresponsive Supervisor PID {pid} did not exit after TerminateProcess"
            )));
        }
        Ok(())
    }
}

fn resolve_daemon_binary(env: &Env, options: &ClientOptions) -> Result<PathBuf, SupervisorError> {
    if let Some(ref bin) = options.daemon_bin {
        return bin
            .canonicalize()
            .map_err(|err| SupervisorError::start_failed(format!("invalid daemon binary: {err}")));
    }
    if let Ok(current) = std::env::current_exe()
        && let Ok(canon) = current.canonicalize()
    {
        return Ok(canon);
    }
    let cli = crate::paths::cli_bin(env)?;
    cli.canonicalize()
        .map_err(|err| SupervisorError::start_failed(format!("could not locate oah binary: {err}")))
}

fn spawn_detached_daemon(
    env: &Env,
    cfg: &EffectiveSupervisorConfig,
    daemon_bin: &Path,
    options: &ClientOptions,
) -> Result<(), SupervisorError> {
    let launch_bin = prepare_launch_binary(cfg, daemon_bin)?;
    let work_dir = match &cfg.scope {
        super::config::InstanceScope::Project(project_root) if project_root.is_dir() => {
            project_root.clone()
        }
        _ => crate::paths::user_home(env).unwrap_or_else(|_| cfg.oah_home.clone()),
    };

    #[cfg(not(windows))]
    {
        let mut cmd = crate::proc::background_command(&launch_bin);
        cmd.args(["supervisor", "serve", "--home"])
            .arg(&cfg.oah_home);

        if let Some(idle_secs) = options.idle_timeout_secs {
            cmd.args(["--idle-timeout", &idle_secs.to_string()]);
        }
        if let super::config::InstanceScope::Project(ref scope_root) = cfg.scope {
            cmd.arg("--isolated");
            let project_arg = cfg.project_root.as_ref().unwrap_or(scope_root);
            cmd.arg("--project").arg(project_arg);
        }

        cmd.current_dir(work_dir)
            .env_clear()
            .envs(
                DAEMON_ENV_ALLOWLIST
                    .iter()
                    .filter_map(|name| env.var(name).map(|val| (*name, val))),
            )
            .env("OAH_HOME", &cfg.oah_home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let mut child = cmd.spawn().map_err(|err| {
            SupervisorError::start_failed(format!("failed to spawn daemon: {err}"))
        })?;
        // Reap in a detached helper thread so the parent CLI does not leave zombies while still running.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }

    #[cfg(windows)]
    {
        spawn_detached_daemon_windows(env, cfg, &launch_bin, &work_dir, options)
    }
}

#[cfg(windows)]
fn spawn_detached_daemon_windows(
    env: &Env,
    cfg: &EffectiveSupervisorConfig,
    launch_bin: &Path,
    work_dir: &Path,
    options: &ClientOptions,
) -> Result<(), SupervisorError> {
    use std::ffi::{OsStr, OsString};
    use std::mem::{size_of, size_of_val};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{
        CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
        DETACHED_PROCESS, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
        InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, STARTF_USESTDHANDLES,
        STARTUPINFOEXW, STARTUPINFOW, UpdateProcThreadAttribute,
    };

    fn wide_no_nul(value: &OsStr) -> Result<Vec<u16>, SupervisorError> {
        let wide: Vec<u16> = value.encode_wide().collect();
        if wide.contains(&0) {
            return Err(SupervisorError::start_failed(
                "daemon launch parameter contains embedded NUL",
            ));
        }
        Ok(wide)
    }

    struct AttrListGuard {
        _storage: Vec<usize>,
        ptr: LPPROC_THREAD_ATTRIBUTE_LIST,
    }

    impl Drop for AttrListGuard {
        fn drop(&mut self) {
            // SAFETY: `self.ptr` was initialized by `InitializeProcThreadAttributeList`.
            unsafe { DeleteProcThreadAttributeList(self.ptr) };
        }
    }

    // Build arguments matching the Unix launcher.
    let mut raw_args: Vec<OsString> = vec![
        OsString::from("supervisor"),
        OsString::from("serve"),
        OsString::from("--home"),
        cfg.oah_home.as_os_str().to_os_string(),
    ];
    if let Some(idle_secs) = options.idle_timeout_secs {
        raw_args.push(OsString::from("--idle-timeout"));
        raw_args.push(OsString::from(idle_secs.to_string()));
    }
    if let super::config::InstanceScope::Project(ref scope_root) = cfg.scope {
        raw_args.push(OsString::from("--isolated"));
        let project_arg = cfg.project_root.as_ref().unwrap_or(scope_root);
        raw_args.push(OsString::from("--project"));
        raw_args.push(project_arg.as_os_str().to_os_string());
    }

    let app_units = wide_no_nul(launch_bin.as_os_str())?;
    let mut app_wide = app_units.clone();
    app_wide.push(0);

    let arg_units: Vec<Vec<u16>> = raw_args
        .iter()
        .map(|arg| wide_no_nul(arg.as_os_str()))
        .collect::<Result<_, _>>()?;
    let mut cmdline_wide = encode_windows_command_line(&app_units, &arg_units);

    let mut env_entries: Vec<(Vec<u16>, Vec<u16>)> = Vec::new();
    for name in DAEMON_ENV_ALLOWLIST {
        if let Some(val) = env.var(name) {
            env_entries.push((wide_no_nul(OsStr::new(name))?, wide_no_nul(val)?));
        }
    }
    env_entries.push((
        wide_no_nul(OsStr::new("OAH_HOME"))?,
        wide_no_nul(cfg.oah_home.as_os_str())?,
    ));
    let env_block = encode_windows_env_block(&env_entries);

    let mut cwd_wide = strip_windows_verbatim_prefix(&wide_no_nul(work_dir.as_os_str())?);
    cwd_wide.push(0);

    // Open `\\.\NUL` as the ONLY inheritable handle for the detached daemon's stdio.
    // Using `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` prevents the detached daemon from inheriting
    // the parent CLI's piped stdout/stderr handles (which would otherwise keep `Command::output()`
    // blocked until the daemon exits).
    let nul_path: Vec<u16> = r"\\.\NUL".encode_utf16().chain([0]).collect();
    let nul_sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    // SAFETY: `nul_path` is NUL-terminated UTF-16 and `nul_sa` stays live during `CreateFileW`.
    let raw_nul = unsafe {
        CreateFileW(
            nul_path.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &nul_sa,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    if raw_nul == INVALID_HANDLE_VALUE || raw_nul.is_null() {
        return Err(SupervisorError::start_failed(format!(
            "failed to open Windows NUL device for daemon stdio: {}",
            io::Error::last_os_error()
        )));
    }
    // SAFETY: `raw_nul` is a valid owned handle returned by `CreateFileW`.
    let nul_handle = unsafe { OwnedHandle::from_raw_handle(raw_nul) };
    let handle_list: [HANDLE; 1] = [nul_handle.as_raw_handle()];

    let mut attr_bytes: usize = 0;
    // SAFETY: Querying required byte size for a 1-attribute list.
    unsafe {
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut attr_bytes);
    }
    if attr_bytes == 0 {
        return Err(SupervisorError::start_failed(format!(
            "InitializeProcThreadAttributeList size query failed: {}",
            io::Error::last_os_error()
        )));
    }
    let mut attr_storage = vec![0usize; attr_bytes.div_ceil(size_of::<usize>())];
    let attr_ptr: LPPROC_THREAD_ATTRIBUTE_LIST = attr_storage.as_mut_ptr().cast();
    // SAFETY: `attr_storage` is pointer-aligned and holds at least `attr_bytes` bytes.
    if unsafe { InitializeProcThreadAttributeList(attr_ptr, 1, 0, &mut attr_bytes) } == 0 {
        return Err(SupervisorError::start_failed(format!(
            "InitializeProcThreadAttributeList failed: {}",
            io::Error::last_os_error()
        )));
    }
    let attr_guard = AttrListGuard {
        _storage: attr_storage,
        ptr: attr_ptr,
    };

    // SAFETY: `handle_list` stays alive until after `CreateProcessW` returns and `attr_guard` drops.
    let updated = unsafe {
        UpdateProcThreadAttribute(
            attr_guard.ptr,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            handle_list.as_ptr().cast(),
            size_of_val(&handle_list),
            null_mut(),
            null(),
        )
    };
    if updated == 0 {
        return Err(SupervisorError::start_failed(format!(
            "UpdateProcThreadAttribute(HANDLE_LIST) failed: {}",
            io::Error::last_os_error()
        )));
    }

    let si_ex = STARTUPINFOEXW {
        StartupInfo: STARTUPINFOW {
            cb: size_of::<STARTUPINFOEXW>() as u32,
            dwFlags: STARTF_USESTDHANDLES,
            hStdInput: nul_handle.as_raw_handle(),
            hStdOutput: nul_handle.as_raw_handle(),
            hStdError: nul_handle.as_raw_handle(),
            ..STARTUPINFOW::default()
        },
        lpAttributeList: attr_guard.ptr,
    };

    let mut pi = PROCESS_INFORMATION::default();
    let creation_flags = CREATE_NEW_PROCESS_GROUP
        | DETACHED_PROCESS
        | CREATE_NO_WINDOW
        | CREATE_UNICODE_ENVIRONMENT
        | EXTENDED_STARTUPINFO_PRESENT;

    // SAFETY: All UTF-16 buffers, `si_ex`, `attr_guard`, `nul_handle`, and `handle_list` remain
    // valid and pinned in place for the full duration of `CreateProcessW`.
    let ok = unsafe {
        CreateProcessW(
            app_wide.as_ptr(),
            cmdline_wide.as_mut_ptr(),
            null(),
            null(),
            1, // bInheritHandles = TRUE; restricted strictly to `handle_list` (`\\.\NUL`).
            creation_flags,
            env_block.as_ptr().cast(),
            cwd_wide.as_ptr(),
            (&raw const si_ex).cast::<STARTUPINFOW>(),
            &mut pi,
        )
    };
    if ok == 0 {
        return Err(SupervisorError::start_failed(format!(
            "failed to spawn detached Windows daemon: {}",
            io::Error::last_os_error()
        )));
    }

    // Drop our process/thread handles immediately so the daemon is fully detached and leaves no
    // lingering kernel handle references in the parent CLI process.
    // SAFETY: Handles returned by `CreateProcessW` are owned by this caller.
    unsafe {
        if !pi.hThread.is_null() {
            CloseHandle(pi.hThread);
        }
        if !pi.hProcess.is_null() {
            CloseHandle(pi.hProcess);
        }
    }
    drop(attr_guard);
    drop(nul_handle);
    Ok(())
}

#[cfg(any(windows, test))]
fn append_windows_arg(cmd: &mut Vec<u16>, arg: &[u16]) {
    let quote = arg.is_empty()
        || arg
            .iter()
            .any(|&u| u == u16::from(b' ') || u == u16::from(b'\t') || u == u16::from(b'"'));
    if quote {
        cmd.push(u16::from(b'"'));
    }
    let mut backslashes = 0usize;
    for &u in arg {
        if u == u16::from(b'\\') {
            backslashes += 1;
        } else if u == u16::from(b'"') {
            for _ in 0..(backslashes * 2 + 1) {
                cmd.push(u16::from(b'\\'));
            }
            cmd.push(u16::from(b'"'));
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                cmd.push(u16::from(b'\\'));
            }
            backslashes = 0;
            cmd.push(u);
        }
    }
    if quote {
        for _ in 0..(backslashes * 2) {
            cmd.push(u16::from(b'\\'));
        }
        cmd.push(u16::from(b'"'));
    } else {
        for _ in 0..backslashes {
            cmd.push(u16::from(b'\\'));
        }
    }
}

#[cfg(any(windows, test))]
fn encode_windows_command_line(program: &[u16], args: &[Vec<u16>]) -> Vec<u16> {
    let mut cmd = Vec::new();
    cmd.push(u16::from(b'"'));
    cmd.extend_from_slice(program);
    cmd.push(u16::from(b'"'));
    for arg in args {
        cmd.push(u16::from(b' '));
        append_windows_arg(&mut cmd, arg);
    }
    cmd.push(0);
    cmd
}

#[cfg(any(windows, test))]
fn encode_windows_env_block(entries: &[(Vec<u16>, Vec<u16>)]) -> Vec<u16> {
    let mut sorted = std::collections::BTreeMap::<Vec<u16>, (Vec<u16>, Vec<u16>)>::new();
    for (k, v) in entries {
        let upper_key: Vec<u16> = k
            .iter()
            .map(|&u| {
                if (u16::from(b'a')..=u16::from(b'z')).contains(&u) {
                    u - 32
                } else {
                    u
                }
            })
            .collect();
        sorted.insert(upper_key, (k.clone(), v.clone()));
    }
    let mut blk = Vec::new();
    if sorted.is_empty() {
        blk.push(0);
    }
    for (_, (k, v)) in sorted {
        blk.extend_from_slice(&k);
        blk.push(u16::from(b'='));
        blk.extend_from_slice(&v);
        blk.push(0);
    }
    blk.push(0);
    blk
}

#[cfg(any(windows, test))]
fn strip_windows_verbatim_prefix(path: &[u16]) -> Vec<u16> {
    const VERBATIM_UNC: &[u16] = &[
        b'\\' as u16,
        b'\\' as u16,
        b'?' as u16,
        b'\\' as u16,
        b'U' as u16,
        b'N' as u16,
        b'C' as u16,
        b'\\' as u16,
    ];
    const VERBATIM: &[u16] = &[b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    if let Some(rest) = path.strip_prefix(VERBATIM_UNC) {
        let mut out = Vec::with_capacity(rest.len() + 2);
        out.push(u16::from(b'\\'));
        out.push(u16::from(b'\\'));
        out.extend_from_slice(rest);
        out
    } else if let Some(rest) = path.strip_prefix(VERBATIM)
        && rest.len() >= 3
        && ((u16::from(b'A')..=u16::from(b'Z')).contains(&rest[0])
            || (u16::from(b'a')..=u16::from(b'z')).contains(&rest[0]))
        && rest[1] == u16::from(b':')
        && rest[2] == u16::from(b'\\')
    {
        rest.to_vec()
    } else {
        path.to_vec()
    }
}

/// On Windows, stages a versioned copy of `oah.exe` into `$OAH_HOME/supervisor-runtime/` with
/// SHA-256 verification before launch so Desktop self-updates are never blocked (§3.3, §10.3 #6).
fn prepare_launch_binary(
    cfg: &EffectiveSupervisorConfig,
    source_bin: &Path,
) -> Result<PathBuf, SupervisorError> {
    #[cfg(not(windows))]
    {
        let _ = cfg;
        Ok(source_bin.to_path_buf())
    }

    #[cfg(windows)]
    {
        use std::convert::Infallible;
        let runtime_dir = cfg.oah_home.join("supervisor-runtime");
        fs::create_dir_all(&runtime_dir).map_err(SupervisorError::io)?;
        let (source_bytes, _) = fsx::read_regular_optional(source_bin)?
            .ok_or_else(|| SupervisorError::start_failed("source oah binary is missing"))?;
        let digest = Fingerprint::of(&source_bytes).to_hex();
        let staged = runtime_dir.join(format!("oah-{}-{}.exe", crate::VERSION, &digest[..24]));
        let _lock = FileLock::acquire(&staged, LockOptions::default())?;
        let needs_publish = match fsx::read_regular_optional(&staged)? {
            Some((existing, _)) => Fingerprint::of(&existing).to_hex() != digest,
            None => true,
        };
        if needs_publish {
            // `publish_executable` reads back and SHA-256 verifies the published file (§10.3 #6).
            let receipt =
                fsx::publish_executable(&staged, &source_bytes, |_| Ok::<(), Infallible>(()))?
                    .unwrap_or_else(|never| match never {});
            if receipt.fingerprint().to_hex() != digest {
                return Err(SupervisorError::ipc_unauthenticated(
                    "staged Windows runtime binary SHA-256 verification failed",
                ));
            }
        }
        cleanup_old_staged_binaries(&runtime_dir, &staged);
        Ok(staged)
    }
}

#[cfg(windows)]
fn cleanup_old_staged_binaries(runtime_dir: &Path, active: &Path) {
    let Ok(entries) = fs::read_dir(runtime_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path == active {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with("oah-") && name.ends_with(".exe") {
            let _ = fs::remove_file(&path);
        }
    }
}

pub fn binary_sha256(path: &Path) -> io::Result<String> {
    use io::Read;
    use sha2::{Digest, Sha256};

    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push(DIGITS[(byte >> 4) as usize] as char);
        hex.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    Ok(hex)
}

// ---------------------------------------------------------------------------
// Authenticated client request helpers
// ---------------------------------------------------------------------------

pub async fn ping_once(
    key: &str,
    env: &Env,
    timeout: Duration,
) -> Result<DaemonInfo, SupervisorError> {
    match request_once(key, env, RequestOp::Ping, timeout).await? {
        ResponsePayload::Pong(info) => Ok(info),
        ResponsePayload::Error(err) => Err(SupervisorError::from_ipc(err)),
        other => Err(SupervisorError::io(io::Error::other(format!(
            "unexpected Pong response: {other:?}"
        )))),
    }
}

pub async fn request_once(
    key: &str,
    env: &Env,
    op: RequestOp,
    timeout: Duration,
) -> Result<ResponsePayload, SupervisorError> {
    let mut stream = connect_authenticated(key, env, timeout).await?;
    let req = IpcRequest::new(1, op);
    time::timeout(timeout, ipc::write_request(&mut stream, &req))
        .await
        .map_err(|_| {
            SupervisorError::io(io::Error::new(io::ErrorKind::TimedOut, "IPC write timeout"))
        })?
        .map_err(SupervisorError::io)?;
    let resp: IpcResponse = time::timeout(timeout, ipc::read_reply(&mut stream))
        .await
        .map_err(|_| {
            SupervisorError::io(io::Error::new(io::ErrorKind::TimedOut, "IPC read timeout"))
        })?
        .map_err(SupervisorError::io)?;
    if resp.protocol_version != PROTOCOL_VERSION {
        return Err(SupervisorError::invalid_request(format!(
            "unsupported Supervisor protocol version {}",
            resp.protocol_version
        )));
    }
    Ok(resp.payload)
}

pub async fn connect_authenticated(
    key: &str,
    env: &Env,
    timeout: Duration,
) -> Result<ipc::IpcClient, SupervisorError> {
    let mut stream = time::timeout(timeout, ipc::connect(key, env))
        .await
        .map_err(|_| {
            SupervisorError::io(io::Error::new(
                io::ErrorKind::TimedOut,
                "IPC connect timeout",
            ))
        })?
        .map_err(|err| {
            if err.kind() == io::ErrorKind::PermissionDenied {
                SupervisorError::ipc_unauthenticated(err.to_string())
            } else {
                SupervisorError::io(err)
            }
        })?;
    let _server = time::timeout(timeout, ipc::authenticate_server(&mut stream))
        .await
        .map_err(|_| {
            SupervisorError::io(io::Error::new(io::ErrorKind::TimedOut, "IPC auth timeout"))
        })?
        .map_err(|err| SupervisorError::ipc_unauthenticated(err.to_string()))?;
    Ok(stream)
}

// ---------------------------------------------------------------------------
// Daemon Server Loop
// ---------------------------------------------------------------------------

struct DaemonRuntime {
    env: Env,
    cfg: EffectiveSupervisorConfig,
    started_at: String,
    started_instant: Instant,
    pid: u32,
    pid_started_at: u64,
    binary_sha256: String,
    generation: u64,
    endpoint: String,
    idle_shutdown: Duration,
    state: Arc<Mutex<StateStore>>,
    events_tx: broadcast::Sender<SupervisorEvent>,
    activity_notify: Arc<Notify>,
    subscribers: Arc<AtomicUsize>,
    workers: Arc<Mutex<HashMap<String, mpsc::Sender<WatchdogCommand>>>>,
    worker_seq: AtomicU64,
    shutdown_tx: watch::Sender<bool>,
    kill_timeout: Duration,
}

impl DaemonRuntime {
    fn watchdog_ctx(&self) -> Arc<WatchdogContext> {
        let wakeup = self
            .cfg
            .project
            .wakeup
            .enabled
            .then(|| self.cfg.project.wakeup.clone());
        Arc::new(WatchdogContext {
            state: Arc::clone(&self.state),
            events_tx: self.events_tx.clone(),
            activity_notify: Arc::clone(&self.activity_notify),
            wakeup,
            wakeup_env: Some(self.env.clone()),
            wakeup_cwd: self.cfg.project_root.clone(),
        })
    }

    fn daemon_info(&self) -> DaemonInfo {
        let (active_managed, active_external) = {
            let guard = self.state.lock().expect("state lock");
            guard.active_counts()
        };
        DaemonInfo {
            pid: self.pid,
            pid_started_at: self.pid_started_at,
            started_at: self.started_at.clone(),
            uptime_secs: self.started_instant.elapsed().as_secs(),
            oah_version: crate::VERSION.to_string(),
            binary_sha256: self.binary_sha256.clone(),
            generation: self.generation,
            endpoint: self.endpoint.clone(),
            protocol_version: PROTOCOL_VERSION,
            scope_key: self.cfg.instance_key.clone(),
            active_managed_workers: active_managed,
            active_checked_in_workers: active_external,
            active_subscribers: self.subscribers.load(Ordering::SeqCst),
            idle_shutdown_secs: self.idle_shutdown.as_secs(),
            version_drift: false,
        }
    }

    fn is_idle(&self) -> bool {
        let (managed, external) = {
            let guard = self.state.lock().expect("state lock");
            guard.active_counts()
        };
        managed == 0 && external == 0 && self.subscribers.load(Ordering::SeqCst) == 0
    }

    fn next_worker_id(&self) -> String {
        let seq = self.worker_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let ts = chrono::Utc::now().timestamp_millis();
        format!("wrk_{ts:x}_{seq:04x}")
    }
}

struct SubscriberGuard {
    counter: Arc<AtomicUsize>,
    activity: Arc<Notify>,
}

impl SubscriberGuard {
    fn enter(counter: Arc<AtomicUsize>, activity: Arc<Notify>) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        activity.notify_one();
        Self { counter, activity }
    }
}

impl Drop for SubscriberGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::SeqCst);
        self.activity.notify_one();
    }
}

/// Runs the Supervisor daemon loop until idle auto-shutdown, `Stop` IPC, or OS signal (§3.4).
pub async fn serve(
    env: &Env,
    cfg: EffectiveSupervisorConfig,
    options: ServeOptions,
) -> Result<(), SupervisorError> {
    serve_with_max_connections(env, cfg, options, MAX_IPC_CONNECTIONS).await
}

/// Runs the Supervisor daemon loop with an explicit concurrent IPC connection cap (used by tests
/// to deterministically exercise connection-limit handling and FD cleanup without opening 65 sockets).
pub async fn serve_with_max_connections(
    env: &Env,
    cfg: EffectiveSupervisorConfig,
    options: ServeOptions,
    max_connections: usize,
) -> Result<(), SupervisorError> {
    #[cfg(unix)]
    if !options.foreground && rustix::process::getpgrp() != rustix::process::getpid() {
        let _ = rustix::process::setsid();
    }

    let state_paths = StatePaths::new(cfg.state_dir.clone());
    state_paths.ensure_private_dir()?;

    // Exclusive single-instance daemon lock (non-blocking: if another daemon holds it, exit cleanly).
    let lock_target = state_paths.daemon_lock_target.clone();
    let _daemon_lock = FileLock::acquire(
        &lock_target,
        LockOptions {
            wait: Duration::ZERO,
            poll: Duration::from_millis(10),
        },
    )
    .map_err(|err| {
        SupervisorError::start_failed(format!(
            "another Supervisor daemon already holds daemon.lock: {err}"
        ))
    })?;

    // Load state and hash our own executable BEFORE binding the IPC listener so clients
    // can never connect to a bound socket and hit `IPC auth timeout` while startup I/O runs.
    let store = StateStore::load(state_paths.clone())?;
    let previous_gen = read_daemon_metadata(&state_paths.daemon_json).map_or(0, |m| m.generation);
    let generation = previous_gen.saturating_add(1);
    let self_id = ipc::current_process_identity();
    let pid = self_id.as_ref().map_or_else(std::process::id, |id| id.pid);
    let pid_started_at = self_id.as_ref().map_or(0, |id| id.started_at);
    let binary_sha256 = options
        .binary_sha256_override
        .clone()
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| binary_sha256(&p).ok())
        })
        .unwrap_or_default();
    let endpoint = ipc::endpoint_for(&cfg.instance_key, env);
    let started_at = now_rfc3339();

    let mut listener = IpcListener::bind(&cfg.instance_key, env).map_err(|err| {
        if err.kind() == io::ErrorKind::PermissionDenied {
            SupervisorError::ipc_unauthenticated(err.to_string())
        } else {
            SupervisorError::start_failed(format!("failed to bind Supervisor IPC: {err}"))
        }
    })?;

    let daemon_meta = DaemonMetadata {
        pid,
        pid_started_at,
        started_at: started_at.clone(),
        oah_version: crate::VERSION.to_string(),
        binary_sha256: binary_sha256.clone(),
        generation,
        endpoint: endpoint.clone(),
        protocol_version: PROTOCOL_VERSION,
        scope_key: cfg.instance_key.clone(),
    };
    write_daemon_metadata(&state_paths.daemon_json, &daemon_meta)?;

    let idle_shutdown = options
        .idle_shutdown_override
        .unwrap_or_else(|| Duration::from_secs(cfg.user.idle_shutdown_secs));

    let (events_tx, _) = broadcast::channel(EVENT_BROADCAST_CAPACITY);
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

    let runtime = Arc::new(DaemonRuntime {
        env: env.clone(),
        cfg,
        started_at,
        started_instant: Instant::now(),
        pid,
        pid_started_at,
        binary_sha256,
        generation,
        endpoint,
        idle_shutdown,
        state: Arc::new(Mutex::new(store)),
        events_tx,
        activity_notify: Arc::new(Notify::new()),
        subscribers: Arc::new(AtomicUsize::new(0)),
        workers: Arc::new(Mutex::new(HashMap::new())),
        worker_seq: AtomicU64::new(0),
        shutdown_tx,
        kill_timeout: KILL_REPLY_TIMEOUT,
    });

    runtime.watchdog_ctx().emit(
        None,
        None,
        None,
        EventSeverity::Info,
        EventKind::DaemonStarted,
        None,
        format!("Supervisor daemon started (pid {pid}, generation {generation})."),
        None,
        json!({
            "pid": pid,
            "generation": generation,
            "endpoint": runtime.endpoint,
            "idle_shutdown_secs": runtime.idle_shutdown.as_secs(),
        }),
    );

    if let Some(ready_slot) = options.ready_tx
        && let Some(tx) = ready_slot.lock().expect("ready_tx lock").take()
    {
        let _ = tx.send(runtime.daemon_info());
    }

    let mut external_shutdown = options.shutdown_rx;
    let mut internal_shutdown_open = true;
    let max_connections = max_connections.max(1);
    let conn_semaphore = Arc::new(Semaphore::new(max_connections));
    let overload_semaphore = Arc::new(Semaphore::new(OVERLOAD_REJECT_LIMIT));

    // Idle auto-shutdown sleep (armed only when idle_shutdown > 0 and runtime.is_idle()).
    let idle_enabled = !runtime.idle_shutdown.is_zero();
    let idle_sleep = time::sleep(if idle_enabled {
        runtime.idle_shutdown
    } else {
        Duration::from_secs(3600)
    });
    tokio::pin!(idle_sleep);

    let already_shutdown =
        *shutdown_rx.borrow() || external_shutdown.as_ref().is_some_and(|rx| *rx.borrow());

    if !already_shutdown {
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let stream = match accepted {
                        Ok(stream) => stream,
                        Err(_) => continue,
                    };
                    if idle_enabled {
                        idle_sleep.as_mut().reset(time::Instant::now() + runtime.idle_shutdown);
                    }
                    if let Ok(permit) = conn_semaphore.clone().try_acquire_owned() {
                        let rt = Arc::clone(&runtime);
                        tokio::spawn(async move {
                            let _permit = permit;
                            handle_connection(stream, rt).await;
                        });
                    } else if let Ok(reject_permit) = overload_semaphore.clone().try_acquire_owned() {
                        tokio::spawn(async move {
                            let _permit = reject_permit;
                            reject_overloaded_connection(stream, max_connections).await;
                        });
                    }
                }
                _ = runtime.activity_notify.notified() => {
                    if idle_enabled {
                        idle_sleep.as_mut().reset(time::Instant::now() + runtime.idle_shutdown);
                    }
                }
                _ = &mut idle_sleep, if idle_enabled => {
                    if runtime.is_idle() {
                        break;
                    }
                    // Still active; re-arm timer until next quiet period.
                    idle_sleep.as_mut().reset(time::Instant::now() + runtime.idle_shutdown);
                }
                changed = shutdown_rx.changed(), if internal_shutdown_open => {
                    match changed {
                        Ok(()) => {
                            if *shutdown_rx.borrow() {
                                break;
                            }
                        }
                        Err(_) => {
                            internal_shutdown_open = false;
                        }
                    }
                }
                changed = async {
                    match external_shutdown.as_mut() {
                        Some(rx) => rx.changed().await,
                        None => std::future::pending().await,
                    }
                }, if external_shutdown.is_some() => {
                    match changed {
                        Ok(()) => {
                            if external_shutdown.as_ref().is_some_and(|rx| *rx.borrow()) {
                                break;
                            }
                        }
                        Err(_) => {
                            // Sender dropped without triggering shutdown; disarm this branch so
                            // `tokio::select!` cannot busy-spin on a closed channel.
                            external_shutdown = None;
                        }
                    }
                }
                _ = wait_for_termination_signal() => {
                    break;
                }
            }
        }
    }

    // Draining phase (§3.4)
    runtime.watchdog_ctx().emit(
        None,
        None,
        None,
        EventSeverity::Info,
        EventKind::DaemonDraining,
        None,
        format!("Supervisor daemon draining (pid {pid})."),
        None,
        json!({ "pid": pid }),
    );

    drain_workers_on_shutdown(&runtime).await;

    {
        let mut guard = runtime.state.lock().expect("state lock");
        let _ = guard.detach_active_external_workers();
        let _ = guard.flush();
    }

    let _ = fs::remove_file(&state_paths.daemon_json);
    drop(listener);
    Ok(())
}

async fn wait_for_termination_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        let mut sigint = signal(SignalKind::interrupt()).ok();
        tokio::select! {
            _ = async {
                match sigterm.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => {}
            _ = async {
                match sigint.as_mut() {
                    Some(s) => { s.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn drain_workers_on_shutdown(runtime: &Arc<DaemonRuntime>) {
    let entries: Vec<(String, WorkerOrigin, mpsc::Sender<WatchdogCommand>)> = {
        let state = runtime.state.lock().expect("state lock");
        let map = runtime.workers.lock().expect("workers map lock");
        map.iter()
            .filter_map(|(id, tx)| {
                let origin = state.worker(id)?.origin;
                Some((id.clone(), origin, tx.clone()))
            })
            .collect()
    };

    let mut waiters = Vec::new();
    for (_id, origin, tx) in entries {
        match origin {
            WorkerOrigin::Managed => {
                let (reply_tx, reply_rx) = oneshot::channel();
                if tx
                    .send(WatchdogCommand::Kill {
                        force: false,
                        reason: Some(String::from("daemon shutdown")),
                        reply: reply_tx,
                    })
                    .await
                    .is_ok()
                {
                    waiters.push(reply_rx);
                }
            }
            WorkerOrigin::External => {
                // External workers (Orca/tmux/IDE) are NEVER killed on daemon shutdown (§3.4).
                let _ = tx.send(WatchdogCommand::DetachOnShutdown).await;
            }
        }
    }
    let deadline = time::Instant::now() + runtime.kill_timeout;
    for rx in waiters {
        let remaining = deadline.saturating_duration_since(time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        let _ = time::timeout(remaining, rx).await;
    }
}

async fn reject_overloaded_connection(mut stream: IpcServer, max_connections: usize) {
    let auth_result = time::timeout(OVERLOAD_REJECT_TIMEOUT, async {
        let (peer, proof) = ipc::authenticate_client_initial(&mut stream).await?;
        let req: IpcRequest = read_request(&mut stream).await?;
        ipc::reverify_client_after_frame(&stream, &peer, proof).await?;
        Ok::<_, io::Error>(req)
    })
    .await;

    let Ok(Ok(req)) = auth_result else {
        return;
    };

    let resp = IpcResponse::err(
        req.request_id,
        codes::SUP_IPC_OVERLOADED,
        format!(
            "Supervisor daemon reached its concurrent IPC connection limit ({max_connections})."
        ),
        crate::error::hint_for(codes::SUP_IPC_OVERLOADED).map(ToOwned::to_owned),
    );
    let _ = time::timeout(OVERLOAD_REJECT_TIMEOUT, write_reply(&mut stream, &resp)).await;
}

async fn handle_connection(mut stream: IpcServer, runtime: Arc<DaemonRuntime>) {
    // 1. Mutual peer authentication + initial frame read + post-frame PID-reuse re-check (§10.1, §10.3 #3).
    let auth_result = time::timeout(IO_TIMEOUT, async {
        let (peer, proof) = ipc::authenticate_client_initial(&mut stream).await?;
        let req: IpcRequest = read_request(&mut stream).await?;
        ipc::reverify_client_after_frame(&stream, &peer, proof).await?;
        Ok::<_, io::Error>((peer, req))
    })
    .await;

    let Ok(Ok((_peer, req))) = auth_result else {
        return;
    };

    runtime.activity_notify.notify_one();

    if req.protocol_version != PROTOCOL_VERSION {
        let resp = IpcResponse::err(
            req.request_id,
            codes::SUP_INVALID_REQUEST,
            format!("unsupported protocol_version {}", req.protocol_version),
            None,
        );
        let _ = time::timeout(IO_TIMEOUT, write_reply(&mut stream, &resp)).await;
        return;
    }

    match req.op {
        RequestOp::Subscribe(params) => {
            handle_subscribe(stream, req.request_id, params, runtime).await;
        }
        op => {
            let (response, trigger_shutdown) = dispatch_request(req.request_id, op, &runtime).await;
            let _ = time::timeout(IO_TIMEOUT, write_reply(&mut stream, &response)).await;
            if trigger_shutdown {
                // Wait briefly for the caller to finish reading the Stop reply and close its end
                // before signaling daemon shutdown. On Windows Named Pipes (and single-threaded
                // Tokio runtimes), breaking out of `serve()` immediately can tear down the pipe
                // before the client reads `draining: true`.
                let mut eof_buf = [0u8; 1];
                let _ = time::timeout(STOP_REPLY_DRAIN_TIMEOUT, stream.read(&mut eof_buf)).await;
                let _ = runtime.shutdown_tx.send(true);
            }
        }
    }
}

async fn write_stream_frame<W>(writer: &mut W, frame: &IpcResponse) -> bool
where
    W: tokio::io::AsyncWrite + Unpin,
{
    matches!(
        time::timeout(IO_TIMEOUT, write_reply(writer, frame)).await,
        Ok(Ok(()))
    )
}

async fn handle_subscribe(
    stream: IpcServer,
    request_id: u64,
    params: SubscribeParams,
    runtime: Arc<DaemonRuntime>,
) {
    let _sub_guard = SubscriberGuard::enter(
        Arc::clone(&runtime.subscribers),
        Arc::clone(&runtime.activity_notify),
    );
    let (mut reader, mut writer) = tokio::io::split(stream);
    let mut rx = runtime.events_tx.subscribe();
    let mut shutdown_rx = runtime.shutdown_tx.subscribe();

    let mut last_seq = params.since_seq.unwrap_or(0);
    let backlog = {
        let guard = runtime.state.lock().expect("state lock");
        guard.query_events(
            last_seq,
            512,
            params.worker_id.as_deref(),
            params.project_id.as_deref(),
            params.min_severity,
        )
    };
    for ev in backlog {
        last_seq = last_seq.max(ev.seq);
        let frame = IpcResponse::ok(
            request_id,
            ResponsePayload::StreamItem(StreamItem::Event(ev)),
        );
        if !write_stream_frame(&mut writer, &frame).await {
            return;
        }
    }

    if *shutdown_rx.borrow() {
        let frame = IpcResponse::ok(
            request_id,
            ResponsePayload::StreamItem(StreamItem::End {
                reason: String::from("daemon draining"),
            }),
        );
        let _ = write_stream_frame(&mut writer, &frame).await;
        return;
    }

    let mut keepalive = time::interval(STREAM_KEEPALIVE_INTERVAL);
    keepalive.tick().await; // consume immediate first tick
    let mut peer_buf = [0u8; 64];

    loop {
        tokio::select! {
            // Detect peer EOF / disconnect immediately so subscriber FDs and semaphore permits
            // are reclaimed without waiting for the next event or keepalive tick.
            _ = reader.read(&mut peer_buf) => {
                return;
            }
            received = rx.recv() => {
                match received {
                    Ok(ev) => {
                        if ev.seq <= last_seq || !event_matches(&ev, params.worker_id.as_deref(), params.project_id.as_deref(), params.min_severity) {
                            continue;
                        }
                        last_seq = ev.seq;
                        let frame = IpcResponse::ok(
                            request_id,
                            ResponsePayload::StreamItem(StreamItem::Event(ev)),
                        );
                        if !write_stream_frame(&mut writer, &frame).await {
                            return;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
            _ = keepalive.tick() => {
                let frame = IpcResponse::ok(
                    request_id,
                    ResponsePayload::StreamItem(StreamItem::Keepalive {
                        ts: now_rfc3339(),
                        last_seq,
                    }),
                );
                if !write_stream_frame(&mut writer, &frame).await {
                    return;
                }
            }
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    let frame = IpcResponse::ok(
                        request_id,
                        ResponsePayload::StreamItem(StreamItem::End {
                            reason: String::from("daemon draining"),
                        }),
                    );
                    let _ = write_stream_frame(&mut writer, &frame).await;
                    return;
                }
            }
        }
    }
}

async fn dispatch_request(
    request_id: u64,
    op: RequestOp,
    runtime: &Arc<DaemonRuntime>,
) -> (IpcResponse, bool) {
    match op {
        RequestOp::Ping => (
            IpcResponse::ok(request_id, ResponsePayload::Pong(runtime.daemon_info())),
            false,
        ),
        RequestOp::Status(params) => (handle_status(request_id, params, runtime), false),
        RequestOp::Spawn(params) => (handle_spawn(request_id, params, runtime), false),
        RequestOp::Checkin(params) => (handle_checkin(request_id, params, runtime), false),
        RequestOp::Heartbeat(params) => {
            (handle_heartbeat(request_id, params, runtime).await, false)
        }
        RequestOp::Events(params) => (handle_events(request_id, params, runtime).await, false),
        RequestOp::Inspect(params) => (handle_inspect(request_id, params, runtime), false),
        RequestOp::Kill(params) => (handle_kill(request_id, params, runtime).await, false),
        RequestOp::Stop(params) => handle_stop(request_id, params, runtime).await,
        RequestOp::AckAlert(params) => (handle_ack_alert(request_id, params, runtime), false),
        RequestOp::RecordEvent(params) => (handle_record_event(request_id, params, runtime), false),
        RequestOp::CompleteWorker(params) => (
            handle_complete_worker(request_id, params, runtime).await,
            false,
        ),
        RequestOp::Subscribe(_) => (
            IpcResponse::err(
                request_id,
                codes::SUP_INVALID_REQUEST,
                "subscribe must be handled as a stream",
                None,
            ),
            false,
        ),
    }
}

fn handle_status(
    request_id: u64,
    params: StatusParams,
    runtime: &Arc<DaemonRuntime>,
) -> IpcResponse {
    let tail = params.include_tail_lines.unwrap_or(0).min(MAX_TAIL_LINES);
    let (workers, recent_alerts) = {
        let guard = runtime.state.lock().expect("state lock");
        (
            guard.list_summaries(params.project_id.as_deref(), tail),
            guard.recent_alerts(params.project_id.as_deref(), 50),
        )
    };
    IpcResponse::ok(
        request_id,
        ResponsePayload::Status(StatusSnapshot {
            daemon: runtime.daemon_info(),
            workers,
            recent_alerts,
        }),
    )
}

fn is_lease_synced_checkin(params: &CheckinParams) -> bool {
    params.pid == 0
        && params
            .external_id
            .as_deref()
            .is_some_and(|id| id.starts_with("lease:"))
}

fn retire_lease_placeholders(runtime: &Arc<DaemonRuntime>, project_id: Option<&str>, task: &str) {
    let placeholder_ids = {
        let mut guard = runtime.state.lock().expect("state lock");
        let ids = guard.active_lease_placeholder_ids(project_id, task);
        for id in &ids {
            guard.remove_worker(id);
        }
        if !ids.is_empty() {
            let _ = guard.flush();
        }
        ids
    };
    if placeholder_ids.is_empty() {
        return;
    }
    let removed_senders: Vec<_> = {
        let mut workers = runtime.workers.lock().expect("workers map lock");
        placeholder_ids
            .iter()
            .filter_map(|id| workers.remove(id))
            .collect()
    };
    for tx in removed_senders {
        let _ = tx.try_send(WatchdogCommand::DetachOnShutdown);
    }
}

fn handle_spawn(request_id: u64, params: SpawnParams, runtime: &Arc<DaemonRuntime>) -> IpcResponse {
    // Enforce concurrency limit (§10.2).
    let max_workers = runtime
        .cfg
        .user
        .max_concurrent_workers
        .min(HARD_MAX_CONCURRENT_WORKERS);
    {
        let guard = runtime.state.lock().expect("state lock");
        let (active_managed, _) = guard.active_counts();
        if active_managed >= max_workers {
            return IpcResponse::err(
                request_id,
                codes::SUP_LIMIT_REACHED,
                format!("max concurrent managed workers reached ({max_workers})"),
                crate::error::hint_for(codes::SUP_LIMIT_REACHED).map(ToOwned::to_owned),
            );
        }
    }

    // Clamp automatic effort unconditionally to <= high (§7.2, §10.3 #5).
    let requested_effort = params.effort.as_deref().unwrap_or(AUTO_EFFORT_CAP);
    let project_cap = effective_auto_cap(Some(&runtime.cfg.project.effort_cap));
    let capped = clamp_effort(requested_effort, project_cap);
    let clamped_from = (capped != requested_effort).then(|| requested_effort.to_string());

    let base_env = runtime
        .env
        .vars()
        .filter_map(|(k, v)| Some((k.to_str()?.to_owned(), v.to_str()?.to_owned())));
    let spec = ProcessSpawnSpec {
        program: PathBuf::from(&params.program),
        args: params.args.clone(),
        cwd: PathBuf::from(&params.cwd),
        env: build_worker_env(base_env, &params.env_overrides),
    };

    let (line_tx, line_rx) = mpsc::channel(256);
    let process = match ManagedProcess::spawn(&spec, line_tx) {
        Ok(proc) => proc,
        Err(err) => {
            return IpcResponse::err(
                request_id,
                err.code(),
                err.message(),
                crate::error::hint_for(err.code()).map(ToOwned::to_owned),
            );
        }
    };

    let pid = process.pid();
    let pid_started_at = ipc::process_identity(pid).map(|id| id.started_at);

    // Only supersede an active lease placeholder AFTER `ManagedProcess::spawn` succeeds
    // so a failed spawn (e.g. `OAH_SUP_LIMIT_REACHED` or missing binary) never drops tracking.
    retire_lease_placeholders(runtime, params.project_id.as_deref(), &params.task);

    let worker_id = runtime.next_worker_id();
    let now = now_rfc3339();

    let record = WorkerRecord {
        worker_id: worker_id.clone(),
        origin: WorkerOrigin::Managed,
        multiplexer: String::from("oah"),
        external_id: None,
        project_id: params.project_id.clone(),
        task: params.task.clone(),
        engine: params.engine.clone(),
        role: params.role.clone(),
        state: WorkerState::Running,
        health: WorkerHealth::Healthy,
        pid: Some(pid),
        pid_started_at,
        cwd: params.cwd.clone(),
        worktree: params.worktree.clone(),
        scope: params.scope.clone(),
        lease_id: params.lease_id.clone(),
        lease_expires_at: params.lease_expires_at.clone(),
        bundle_digest: params.bundle_digest.clone(),
        effort: capped.clone(),
        effort_clamped_from: clamped_from.clone(),
        started_at: now.clone(),
        last_activity_at: now,
        finished_at: None,
        exit_code: None,
        last_note: None,
        alerts_count: 0,
        tail: Default::default(),
    };
    let summary = record.summary(0);

    {
        let mut guard = runtime.state.lock().expect("state lock");
        guard.insert_worker(record);
        let _ = guard.flush();
    }

    let ctx = runtime.watchdog_ctx();
    ctx.emit(
        params.project_id.clone(),
        Some(worker_id.clone()),
        Some(params.task.clone()),
        EventSeverity::Info,
        EventKind::WorkerSpawned,
        None,
        format!(
            "Spawned managed worker {worker_id} ({}, pid {pid}, effort {capped}).",
            params.engine
        ),
        None,
        json!({
            "pid": pid,
            "engine": params.engine,
            "effort": capped,
            "origin": "managed",
        }),
    );

    if let Some(ref original) = clamped_from {
        ctx.emit(
            params.project_id.clone(),
            Some(worker_id.clone()),
            Some(params.task.clone()),
            EventSeverity::Warn,
            EventKind::EffortClamped,
            None,
            format!("Clamped worker {worker_id} automatic effort from '{original}' to '{capped}'."),
            None,
            json!({ "requested": original, "effective": capped }),
        );
    }

    let stall_timeout_secs = params
        .stall_timeout_secs
        .unwrap_or(runtime.cfg.user.default_stall_timeout_secs);
    let stall_warn_secs = params
        .stall_warn_secs
        .unwrap_or(runtime.cfg.user.default_stall_warn_secs)
        .min(stall_timeout_secs);
    let hard_timeout_secs = params
        .timeout_secs
        .unwrap_or(runtime.cfg.user.default_worker_timeout_secs);

    let timings = WatchdogTimings {
        stall_warn: (stall_warn_secs > 0).then(|| Duration::from_secs(stall_warn_secs)),
        stall_timeout: (stall_timeout_secs > 0).then(|| Duration::from_secs(stall_timeout_secs)),
        hard_timeout: (hard_timeout_secs > 0).then(|| Duration::from_secs(hard_timeout_secs)),
        lease_expires_at: params.lease_expires_at,
    };

    let (cmd_tx, cmd_rx) = mpsc::channel(32);
    runtime
        .workers
        .lock()
        .expect("workers map lock")
        .insert(worker_id.clone(), cmd_tx);

    let workers_map = Arc::clone(&runtime.workers);
    let activity = Arc::clone(&runtime.activity_notify);
    tokio::spawn(run_managed_worker_watchdog(
        worker_id,
        params.project_id,
        params.task,
        params.engine,
        process,
        line_rx,
        cmd_rx,
        timings,
        ctx,
        move |wid| {
            workers_map.lock().expect("workers map lock").remove(wid);
            activity.notify_one();
        },
    ));

    IpcResponse::ok(request_id, ResponsePayload::Spawned(summary))
}

fn handle_checkin(
    request_id: u64,
    params: CheckinParams,
    runtime: &Arc<DaemonRuntime>,
) -> IpcResponse {
    let lease_synced = is_lease_synced_checkin(&params);
    if !lease_synced {
        // Explicit `oah checkin` upgrades and replaces any auto-attached lease placeholder
        // for the same `(project_id, task)` so there is never a duplicate row.
        retire_lease_placeholders(runtime, params.project_id.as_deref(), &params.task);
    }

    let requested_effort = params.effort.as_deref().unwrap_or(AUTO_EFFORT_CAP);
    let project_cap = effective_auto_cap(Some(&runtime.cfg.project.effort_cap));
    let capped = clamp_effort(requested_effort, project_cap);
    let clamped_from = (capped != requested_effort).then(|| requested_effort.to_string());

    let pid_started_at = if params.pid > 0 {
        params
            .pid_started_at
            .or_else(|| ipc::process_identity(params.pid).map(|id| id.started_at))
            .unwrap_or(0)
    } else {
        0
    };

    // Hold `runtime.state` lock across dedup-check and insert when `lease_synced` is true
    // to eliminate TOCTOU duplicate rows on multi-threaded runtimes.
    let (worker_id, summary) = {
        let mut guard = runtime.state.lock().expect("state lock");
        if lease_synced
            && let Some(existing) =
                guard.find_active_for_task(params.project_id.as_deref(), &params.task)
        {
            return IpcResponse::ok(request_id, ResponsePayload::CheckedIn(existing.summary(0)));
        }
        let worker_id = runtime.next_worker_id();
        let now = now_rfc3339();
        let record = WorkerRecord {
            worker_id: worker_id.clone(),
            origin: WorkerOrigin::External,
            multiplexer: params.multiplexer.clone(),
            external_id: params.external_id.clone(),
            project_id: params.project_id.clone(),
            task: params.task.clone(),
            engine: params.engine.clone(),
            role: params.role.clone(),
            state: WorkerState::Running,
            health: WorkerHealth::Healthy,
            pid: (params.pid > 0).then_some(params.pid),
            pid_started_at: (params.pid > 0).then_some(pid_started_at),
            cwd: params.cwd.clone(),
            worktree: params.worktree.clone(),
            scope: params.scope.clone(),
            lease_id: params.lease_id.clone(),
            lease_expires_at: params.lease_expires_at.clone(),
            bundle_digest: params.bundle_digest.clone(),
            effort: capped.clone(),
            effort_clamped_from: clamped_from.clone(),
            started_at: now.clone(),
            last_activity_at: now,
            finished_at: None,
            exit_code: None,
            last_note: None,
            alerts_count: 0,
            tail: Default::default(),
        };
        let summary = record.summary(0);
        guard.insert_worker(record);
        let _ = guard.flush();
        (worker_id, summary)
    };

    let ctx = runtime.watchdog_ctx();
    let checkin_summary = if params.pid > 0 {
        format!(
            "External worker {worker_id} ({}, multiplexer {}, pid {}) checked in.",
            params.engine, params.multiplexer, params.pid
        )
    } else {
        format!(
            "External worker {worker_id} ({}, multiplexer {}, lease-tracked) checked in.",
            params.engine, params.multiplexer
        )
    };
    ctx.emit(
        params.project_id.clone(),
        Some(worker_id.clone()),
        Some(params.task.clone()),
        EventSeverity::Info,
        EventKind::WorkerCheckedIn,
        None,
        checkin_summary,
        None,
        json!({
            "pid": (params.pid > 0).then_some(params.pid),
            "multiplexer": params.multiplexer,
            "origin": "external",
        }),
    );

    if let Some(ref original) = clamped_from {
        ctx.emit(
            params.project_id.clone(),
            Some(worker_id.clone()),
            Some(params.task.clone()),
            EventSeverity::Warn,
            EventKind::EffortClamped,
            None,
            format!(
                "Clamped external worker {worker_id} automatic effort from '{original}' to '{capped}'."
            ),
            None,
            json!({ "requested": original, "effective": capped }),
        );
    }

    let stall_timeout_secs = params
        .stall_timeout_secs
        .unwrap_or(runtime.cfg.user.default_stall_timeout_secs);
    let stall_warn_secs = params
        .stall_warn_secs
        .unwrap_or(runtime.cfg.user.default_stall_warn_secs)
        .min(stall_timeout_secs);

    let timings = WatchdogTimings {
        stall_warn: (stall_warn_secs > 0).then(|| Duration::from_secs(stall_warn_secs)),
        stall_timeout: (stall_timeout_secs > 0).then(|| Duration::from_secs(stall_timeout_secs)),
        hard_timeout: None,
        lease_expires_at: params.lease_expires_at,
    };

    let (cmd_tx, cmd_rx) = mpsc::channel(32);
    runtime
        .workers
        .lock()
        .expect("workers map lock")
        .insert(worker_id.clone(), cmd_tx);

    let workers_map = Arc::clone(&runtime.workers);
    let activity = Arc::clone(&runtime.activity_notify);
    tokio::spawn(run_external_worker_watchdog(
        worker_id,
        params.project_id,
        params.task,
        params.engine,
        params.pid,
        pid_started_at,
        cmd_rx,
        timings,
        ctx,
        move |wid| {
            workers_map.lock().expect("workers map lock").remove(wid);
            activity.notify_one();
        },
    ));

    IpcResponse::ok(request_id, ResponsePayload::CheckedIn(summary))
}

async fn handle_heartbeat(
    request_id: u64,
    params: super::protocol::HeartbeatParams,
    runtime: &Arc<DaemonRuntime>,
) -> IpcResponse {
    let tx = {
        runtime
            .workers
            .lock()
            .expect("workers map lock")
            .get(&params.worker_id)
            .cloned()
    };
    let Some(tx) = tx else {
        return IpcResponse::err(
            request_id,
            codes::SUP_WORKER_NOT_FOUND,
            format!("no active worker with id {}", params.worker_id),
            crate::error::hint_for(codes::SUP_WORKER_NOT_FOUND).map(ToOwned::to_owned),
        );
    };
    let (reply_tx, reply_rx) = oneshot::channel();
    if tx
        .send(WatchdogCommand::Heartbeat {
            note: params.note.as_deref().map(redact_secrets),
            lease_id: params.lease_id,
            lease_expires_at: params.lease_expires_at,
            reply: reply_tx,
        })
        .await
        .is_err()
    {
        return IpcResponse::err(
            request_id,
            codes::SUP_WORKER_NOT_FOUND,
            format!("no active worker with id {}", params.worker_id),
            crate::error::hint_for(codes::SUP_WORKER_NOT_FOUND).map(ToOwned::to_owned),
        );
    }
    match time::timeout(IO_TIMEOUT, reply_rx).await {
        Ok(Ok(last_activity_at)) => IpcResponse::ok(
            request_id,
            ResponsePayload::HeartbeatAck {
                worker_id: params.worker_id,
                last_activity_at,
            },
        ),
        Ok(Err(_)) => IpcResponse::err(
            request_id,
            codes::SUP_WORKER_NOT_FOUND,
            format!(
                "worker {} exited before applying heartbeat",
                params.worker_id
            ),
            crate::error::hint_for(codes::SUP_WORKER_NOT_FOUND).map(ToOwned::to_owned),
        ),
        Err(_) => IpcResponse::err(
            request_id,
            codes::SUP_IO,
            format!(
                "timed out waiting for worker {} heartbeat acknowledgement",
                params.worker_id
            ),
            crate::error::hint_for(codes::SUP_IO).map(ToOwned::to_owned),
        ),
    }
}

async fn handle_events(
    request_id: u64,
    params: EventsParams,
    runtime: &Arc<DaemonRuntime>,
) -> IpcResponse {
    let since_seq = params.since_seq.unwrap_or(0);
    let limit = params.limit.unwrap_or(100).clamp(1, 1000);
    let wait_secs = params.wait_secs.unwrap_or(0).min(MAX_WAIT_EVENTS_SECS);

    let initial = {
        let guard = runtime.state.lock().expect("state lock");
        guard.query_events(
            since_seq,
            limit,
            params.worker_id.as_deref(),
            params.project_id.as_deref(),
            params.min_severity,
        )
    };
    if !initial.is_empty() || wait_secs == 0 {
        let next_seq = initial.last().map_or(since_seq, |e| e.seq);
        return IpcResponse::ok(
            request_id,
            ResponsePayload::Events(EventsBatch {
                next_seq,
                timed_out: false,
                events: initial,
            }),
        );
    }

    // Event-driven long-poll: subscribe to broadcast channel (zero polling!).
    let _sub_guard = SubscriberGuard::enter(
        Arc::clone(&runtime.subscribers),
        Arc::clone(&runtime.activity_notify),
    );
    let mut rx = runtime.events_tx.subscribe();
    let mut shutdown_rx = runtime.shutdown_tx.subscribe();

    // Re-check once after subscribing so no event emitted between query & subscribe is missed.
    let recheck = {
        let guard = runtime.state.lock().expect("state lock");
        guard.query_events(
            since_seq,
            limit,
            params.worker_id.as_deref(),
            params.project_id.as_deref(),
            params.min_severity,
        )
    };
    if !recheck.is_empty() {
        let next_seq = recheck.last().map_or(since_seq, |e| e.seq);
        return IpcResponse::ok(
            request_id,
            ResponsePayload::Events(EventsBatch {
                next_seq,
                timed_out: false,
                events: recheck,
            }),
        );
    }

    if *shutdown_rx.borrow() {
        return IpcResponse::ok(
            request_id,
            ResponsePayload::Events(EventsBatch {
                next_seq: since_seq,
                timed_out: true,
                events: Vec::new(),
            }),
        );
    }

    let sleep = time::sleep(Duration::from_secs(wait_secs));
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            received = rx.recv() => {
                match received {
                    Ok(ev) => {
                        if ev.seq > since_seq
                            && event_matches(&ev, params.worker_id.as_deref(), params.project_id.as_deref(), params.min_severity)
                        {
                            let next_seq = ev.seq;
                            return IpcResponse::ok(
                                request_id,
                                ResponsePayload::Events(EventsBatch {
                                    next_seq,
                                    timed_out: false,
                                    events: vec![ev],
                                }),
                            );
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => {
                        return IpcResponse::ok(
                            request_id,
                            ResponsePayload::Events(EventsBatch {
                                next_seq: since_seq,
                                timed_out: true,
                                events: Vec::new(),
                            }),
                        );
                    }
                }
            }
            _ = &mut sleep => {
                return IpcResponse::ok(
                    request_id,
                    ResponsePayload::Events(EventsBatch {
                        next_seq: since_seq,
                        timed_out: true,
                        events: Vec::new(),
                    }),
                );
            }
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    return IpcResponse::ok(
                        request_id,
                        ResponsePayload::Events(EventsBatch {
                            next_seq: since_seq,
                            timed_out: true,
                            events: Vec::new(),
                        }),
                    );
                }
            }
        }
    }
}

fn handle_inspect(
    request_id: u64,
    params: InspectParams,
    runtime: &Arc<DaemonRuntime>,
) -> IpcResponse {
    let tail = params.tail_lines.unwrap_or(50).min(MAX_TAIL_LINES);
    let detail = {
        let guard = runtime.state.lock().expect("state lock");
        guard.inspect(&params.worker_id, tail)
    };
    match detail {
        Some(detail) => IpcResponse::ok(request_id, ResponsePayload::Inspect(detail)),
        None => IpcResponse::err(
            request_id,
            codes::SUP_WORKER_NOT_FOUND,
            format!("worker {} not found", params.worker_id),
            crate::error::hint_for(codes::SUP_WORKER_NOT_FOUND).map(ToOwned::to_owned),
        ),
    }
}

async fn handle_kill(
    request_id: u64,
    params: KillParams,
    runtime: &Arc<DaemonRuntime>,
) -> IpcResponse {
    // Enforce project isolation boundary (§10.3 #5).
    {
        let guard = runtime.state.lock().expect("state lock");
        let Some(worker) = guard.worker(&params.worker_id) else {
            return IpcResponse::err(
                request_id,
                codes::SUP_WORKER_NOT_FOUND,
                format!("worker {} not found", params.worker_id),
                crate::error::hint_for(codes::SUP_WORKER_NOT_FOUND).map(ToOwned::to_owned),
            );
        };
        if let Some(ref req_proj) = params.project_id
            && worker.project_id.as_deref() != Some(req_proj.as_str())
        {
            return IpcResponse::err(
                request_id,
                codes::SUP_SCOPE_VIOLATION,
                format!(
                    "worker {} belongs to another project and cannot be killed from project {req_proj}",
                    params.worker_id
                ),
                crate::error::hint_for(codes::SUP_SCOPE_VIOLATION).map(ToOwned::to_owned),
            );
        }
    }

    let tx = {
        runtime
            .workers
            .lock()
            .expect("workers map lock")
            .get(&params.worker_id)
            .cloned()
    };
    if let Some(tx) = tx {
        let (reply_tx, reply_rx) = oneshot::channel();
        if tx
            .send(WatchdogCommand::Kill {
                force: params.force,
                reason: params.reason,
                reply: reply_tx,
            })
            .await
            .is_err()
        {
            return IpcResponse::err(
                request_id,
                codes::SUP_IO,
                format!(
                    "failed to deliver kill command to worker {}: watchdog channel closed",
                    params.worker_id
                ),
                crate::error::hint_for(codes::SUP_IO).map(ToOwned::to_owned),
            );
        }
        return match time::timeout(runtime.kill_timeout, reply_rx).await {
            Ok(Ok(Ok(summary))) => IpcResponse::ok(request_id, ResponsePayload::Killed(summary)),
            Ok(Ok(Err(err))) => IpcResponse::err(
                request_id,
                err.code(),
                err.message(),
                crate::error::hint_for(err.code()).map(ToOwned::to_owned),
            ),
            Ok(Err(_)) => IpcResponse::err(
                request_id,
                codes::SUP_IO,
                format!(
                    "worker {} watchdog closed before recording terminal state",
                    params.worker_id
                ),
                crate::error::hint_for(codes::SUP_IO).map(ToOwned::to_owned),
            ),
            Err(_) => IpcResponse::err(
                request_id,
                codes::SUP_IO,
                format!(
                    "timed out waiting for worker {} termination and durable state persistence",
                    params.worker_id
                ),
                crate::error::hint_for(codes::SUP_IO).map(ToOwned::to_owned),
            ),
        };
    }

    let fallback = {
        let guard = runtime.state.lock().expect("state lock");
        match guard.worker(&params.worker_id) {
            Some(w) if w.state.is_terminal() => match guard.flush() {
                Ok(()) => Ok(Some(Some(w.summary(0)))),
                Err(err) => Err(err),
            },
            Some(_) => Ok(Some(None)),
            None => Ok(None),
        }
    };
    match fallback {
        Ok(Some(Some(summary))) => IpcResponse::ok(request_id, ResponsePayload::Killed(summary)),
        Err(err) => IpcResponse::err(
            request_id,
            err.code(),
            err.message(),
            crate::error::hint_for(err.code()).map(ToOwned::to_owned),
        ),
        Ok(Some(None)) => IpcResponse::err(
            request_id,
            codes::SUP_IO,
            format!(
                "worker {} is still marked active but has no active watchdog channel",
                params.worker_id
            ),
            crate::error::hint_for(codes::SUP_IO).map(ToOwned::to_owned),
        ),
        Ok(None) => IpcResponse::err(
            request_id,
            codes::SUP_WORKER_NOT_FOUND,
            format!("worker {} not found", params.worker_id),
            crate::error::hint_for(codes::SUP_WORKER_NOT_FOUND).map(ToOwned::to_owned),
        ),
    }
}

async fn handle_stop(
    request_id: u64,
    params: StopParams,
    runtime: &Arc<DaemonRuntime>,
) -> (IpcResponse, bool) {
    let (active_managed, active_external) = {
        let guard = runtime.state.lock().expect("state lock");
        (guard.active_managed_worker_ids(), guard.active_counts().1)
    };
    let active_workers = active_managed.len() + active_external;

    // Passive event subscribers (e.g. Desktop UI forwarder) must NOT block an
    // explicit `if_idle=true` stop (such as during app updates); only active
    // workers keep the daemon busy for `if_idle`.
    if params.if_idle && active_workers > 0 {
        return (
            IpcResponse::ok(
                request_id,
                ResponsePayload::Stopped(StopResult {
                    draining: false,
                    active_workers,
                }),
            ),
            false,
        );
    }

    if !params.force && !active_managed.is_empty() {
        return (
            IpcResponse::err(
                request_id,
                codes::SUP_WORKERS_ACTIVE,
                format!(
                    "{} managed worker(s) still active: {}",
                    active_managed.len(),
                    active_managed.join(", ")
                ),
                crate::error::hint_for(codes::SUP_WORKERS_ACTIVE).map(ToOwned::to_owned),
            ),
            false,
        );
    }

    (
        IpcResponse::ok(
            request_id,
            ResponsePayload::Stopped(StopResult {
                draining: true,
                active_workers: active_managed.len(),
            }),
        ),
        true,
    )
}

fn handle_ack_alert(
    request_id: u64,
    params: AckAlertParams,
    runtime: &Arc<DaemonRuntime>,
) -> IpcResponse {
    let acked = {
        let mut guard = runtime.state.lock().expect("state lock");
        let ok = guard.ack_alert(params.seq);
        if ok {
            let _ = guard.flush();
        }
        ok
    };
    IpcResponse::ok(
        request_id,
        ResponsePayload::Acked {
            seq: params.seq,
            acked,
        },
    )
}

fn handle_record_event(
    request_id: u64,
    params: RecordEventParams,
    runtime: &Arc<DaemonRuntime>,
) -> IpcResponse {
    if params.severity >= EventSeverity::Error
        && let Some(ref wid) = params.worker_id
    {
        let mut guard = runtime.state.lock().expect("state lock");
        if let Some(worker) = guard.worker_mut(wid)
            && worker.state.is_active()
        {
            worker.health = WorkerHealth::Alert;
        }
    }
    let event = runtime.watchdog_ctx().emit(
        params.project_id,
        params.worker_id,
        params.task,
        params.severity,
        params.kind,
        params.code.as_deref(),
        params.summary,
        params.recommended_action,
        params.details,
    );
    IpcResponse::ok(request_id, ResponsePayload::EventRecorded(event))
}

async fn handle_complete_worker(
    request_id: u64,
    params: CompleteWorkerParams,
    runtime: &Arc<DaemonRuntime>,
) -> IpcResponse {
    let is_task_based = params.worker_id.is_none();
    let target_ids: Vec<String> = if let Some(wid) = params.worker_id {
        // Enforce project isolation boundary (§10.3 #5), matching `handle_kill`.
        let guard = runtime.state.lock().expect("state lock");
        let Some(worker) = guard.worker(&wid) else {
            return IpcResponse::err(
                request_id,
                codes::SUP_WORKER_NOT_FOUND,
                format!("worker {wid} not found"),
                crate::error::hint_for(codes::SUP_WORKER_NOT_FOUND).map(ToOwned::to_owned),
            );
        };
        if let Some(ref req_proj) = params.project_id
            && worker.project_id.as_deref() != Some(req_proj.as_str())
        {
            return IpcResponse::err(
                request_id,
                codes::SUP_SCOPE_VIOLATION,
                format!(
                    "worker {wid} belongs to another project and cannot be completed from project {req_proj}"
                ),
                crate::error::hint_for(codes::SUP_SCOPE_VIOLATION).map(ToOwned::to_owned),
            );
        }
        vec![wid]
    } else if let Some(ref task) = params.task {
        // Task-based `CompleteWorker` (invoked by `oah finish` / `oah release`) only targets
        // external checked-in workers; managed workers finish naturally when their OS process
        // exits so `oah finish` inside a managed worker never triggers premature Drop kill.
        let guard = runtime.state.lock().expect("state lock");
        guard
            .list_summaries(params.project_id.as_deref(), 0)
            .into_iter()
            .filter(|w| {
                w.origin == WorkerOrigin::External && w.state.is_active() && w.task == *task
            })
            .map(|w| w.worker_id)
            .collect()
    } else {
        Vec::new()
    };

    if target_ids.is_empty() {
        return IpcResponse::err(
            request_id,
            codes::SUP_WORKER_NOT_FOUND,
            "no matching active worker found to complete",
            crate::error::hint_for(codes::SUP_WORKER_NOT_FOUND).map(ToOwned::to_owned),
        );
    }

    let mut last_summary = None;
    for worker_id in target_ids {
        let tx = {
            runtime
                .workers
                .lock()
                .expect("workers map lock")
                .get(&worker_id)
                .cloned()
        };
        let Some(tx) = tx else {
            if is_task_based {
                continue;
            }
            return IpcResponse::err(
                request_id,
                codes::SUP_WORKER_NOT_FOUND,
                format!("no active worker with id {worker_id}"),
                crate::error::hint_for(codes::SUP_WORKER_NOT_FOUND).map(ToOwned::to_owned),
            );
        };

        let (reply_tx, reply_rx) = oneshot::channel();
        if tx
            .send(WatchdogCommand::Complete {
                summary: params.summary.clone(),
                reply: reply_tx,
            })
            .await
            .is_err()
        {
            if is_task_based {
                continue;
            }
            return IpcResponse::err(
                request_id,
                codes::SUP_WORKER_NOT_FOUND,
                format!("worker {worker_id} channel closed"),
                crate::error::hint_for(codes::SUP_WORKER_NOT_FOUND).map(ToOwned::to_owned),
            );
        }

        match time::timeout(runtime.kill_timeout, reply_rx).await {
            Ok(Ok(Ok(summary))) => last_summary = Some(summary),
            Ok(Ok(Err(err))) => {
                return IpcResponse::err(
                    request_id,
                    err.code(),
                    err.message(),
                    crate::error::hint_for(err.code()).map(ToOwned::to_owned),
                );
            }
            _ => {
                return IpcResponse::err(
                    request_id,
                    codes::SUP_IO,
                    format!("timed out completing worker {worker_id}"),
                    crate::error::hint_for(codes::SUP_IO).map(ToOwned::to_owned),
                );
            }
        }
    }

    match last_summary {
        Some(summary) => IpcResponse::ok(request_id, ResponsePayload::Completed(summary)),
        None => IpcResponse::err(
            request_id,
            codes::SUP_WORKER_NOT_FOUND,
            "no matching active worker found to complete",
            crate::error::hint_for(codes::SUP_WORKER_NOT_FOUND).map(ToOwned::to_owned),
        ),
    }
}

fn event_matches(
    ev: &SupervisorEvent,
    worker_id: Option<&str>,
    project_id: Option<&str>,
    min_severity: Option<EventSeverity>,
) -> bool {
    let min_sev = min_severity.unwrap_or(EventSeverity::Info);
    ev.severity >= min_sev
        && worker_id.is_none_or(|w| ev.worker_id.as_deref() == Some(w))
        && project_id.is_none_or(|p| ev.project_id.as_deref() == Some(p))
}

/// Clamps `requested` to never exceed `project_cap` or `AUTO_EFFORT_CAP` ("high").
fn clamp_effort(requested: &str, project_cap: &str) -> String {
    let capped_global = cap_auto_label(requested);
    let max_cap = effective_auto_cap(Some(project_cap));
    let req_rank = crate::worker_effort::rank(Some(capped_global));
    let cap_rank = crate::worker_effort::rank(Some(max_cap));
    match (req_rank, cap_rank) {
        (Some(r), Some(c)) if r > c => max_cap.to_string(),
        (Some(_), _) => capped_global.to_string(),
        (None, _) => max_cap.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supervisor::protocol::HeartbeatParams;

    fn test_runtime(dir: &Path, kill_timeout: Duration) -> Arc<DaemonRuntime> {
        let home = dir.join("oah-home");
        fs::create_dir_all(&home).unwrap();
        let mut env = Env::new(dir).unwrap();
        env.set("HOME", dir);
        env.set("OAH_HOME", &home);
        let cfg = EffectiveSupervisorConfig::resolve(&env, Some(dir), false, true).unwrap();
        let paths = StatePaths::new(cfg.state_dir.clone());
        let store = StateStore::load(paths).unwrap();
        let (events_tx, _) = broadcast::channel(32);
        let (shutdown_tx, _) = watch::channel(false);
        Arc::new(DaemonRuntime {
            env,
            cfg,
            started_at: now_rfc3339(),
            started_instant: Instant::now(),
            pid: std::process::id(),
            pid_started_at: 0,
            binary_sha256: String::from("test"),
            generation: 1,
            endpoint: String::from("test-endpoint"),
            idle_shutdown: Duration::ZERO,
            state: Arc::new(Mutex::new(store)),
            events_tx,
            activity_notify: Arc::new(Notify::new()),
            subscribers: Arc::new(AtomicUsize::new(0)),
            workers: Arc::new(Mutex::new(HashMap::new())),
            worker_seq: AtomicU64::new(0),
            shutdown_tx,
            kill_timeout,
        })
    }

    fn insert_active_worker(runtime: &Arc<DaemonRuntime>, worker_id: &str) {
        let now = now_rfc3339();
        let record = WorkerRecord {
            worker_id: worker_id.to_string(),
            origin: WorkerOrigin::Managed,
            multiplexer: String::from("oah"),
            external_id: None,
            project_id: Some(String::from("proj-test")),
            task: String::from("T-KILL"),
            engine: String::from("codex"),
            role: String::from("implementation"),
            state: WorkerState::Running,
            health: WorkerHealth::Healthy,
            pid: Some(std::process::id()),
            pid_started_at: None,
            cwd: runtime.env.cwd().display().to_string(),
            worktree: None,
            scope: vec![],
            lease_id: None,
            lease_expires_at: None,
            bundle_digest: None,
            effort: String::from("high"),
            effort_clamped_from: None,
            started_at: now.clone(),
            last_activity_at: now,
            finished_at: None,
            exit_code: None,
            last_note: None,
            alerts_count: 0,
            tail: Default::default(),
        };
        let mut guard = runtime.state.lock().expect("state lock");
        guard.insert_worker(record);
        guard.flush().unwrap();
    }

    #[tokio::test]
    async fn handle_kill_returns_error_on_timeout_channel_drop_and_closed_watchdog() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = test_runtime(dir.path(), Duration::from_millis(60));

        // 1. Timeout waiting for watchdog reply must return Error (never Killed).
        insert_active_worker(&runtime, "wrk_timeout");
        let (tx_timeout, mut rx_timeout) = mpsc::channel(4);
        runtime
            .workers
            .lock()
            .unwrap()
            .insert("wrk_timeout".into(), tx_timeout);
        let stall_task = tokio::spawn(async move {
            let _cmd = rx_timeout.recv().await;
            time::sleep(Duration::from_millis(250)).await;
        });
        let resp = handle_kill(
            1,
            KillParams {
                worker_id: "wrk_timeout".into(),
                force: true,
                reason: None,
                project_id: Some("proj-test".into()),
            },
            &runtime,
        )
        .await;
        match resp.payload {
            ResponsePayload::Error(err) => {
                assert_eq!(err.code, codes::SUP_IO);
                assert!(err.message.contains("timed out"));
            }
            other => panic!("expected Error on kill timeout, got {other:?}"),
        }
        stall_task.abort();

        // 2. Reply channel dropped without persisting terminal state must return Error.
        insert_active_worker(&runtime, "wrk_drop");
        let (tx_drop, mut rx_drop) = mpsc::channel(4);
        runtime
            .workers
            .lock()
            .unwrap()
            .insert("wrk_drop".into(), tx_drop);
        let drop_task = tokio::spawn(async move {
            let _cmd = rx_drop.recv().await;
            // Drop command (and its oneshot reply sender) without replying.
        });
        let resp = handle_kill(
            2,
            KillParams {
                worker_id: "wrk_drop".into(),
                force: true,
                reason: None,
                project_id: Some("proj-test".into()),
            },
            &runtime,
        )
        .await;
        drop_task.await.unwrap();
        match resp.payload {
            ResponsePayload::Error(err) => {
                assert_eq!(err.code, codes::SUP_IO);
                assert!(err.message.contains("closed before recording"));
            }
            other => panic!("expected Error on reply drop, got {other:?}"),
        }

        // 3. Closed command receiver (send failure) must return Error.
        insert_active_worker(&runtime, "wrk_closed");
        let (tx_closed, rx_closed) = mpsc::channel(4);
        drop(rx_closed);
        runtime
            .workers
            .lock()
            .unwrap()
            .insert("wrk_closed".into(), tx_closed);
        let resp = handle_kill(
            3,
            KillParams {
                worker_id: "wrk_closed".into(),
                force: true,
                reason: None,
                project_id: Some("proj-test".into()),
            },
            &runtime,
        )
        .await;
        match resp.payload {
            ResponsePayload::Error(err) => {
                assert_eq!(err.code, codes::SUP_IO);
                assert!(err.message.contains("channel closed"));
            }
            other => panic!("expected Error on closed command channel, got {other:?}"),
        }

        // 4. Closed heartbeat channel must return SUP_WORKER_NOT_FOUND instead of fake ack.
        let hb_resp = handle_heartbeat(
            4,
            HeartbeatParams {
                worker_id: "wrk_closed".into(),
                note: Some("still here".into()),
                lease_id: None,
                lease_expires_at: None,
            },
            &runtime,
        )
        .await;
        match hb_resp.payload {
            ResponsePayload::Error(err) => assert_eq!(err.code, codes::SUP_WORKER_NOT_FOUND),
            other => panic!("expected SUP_WORKER_NOT_FOUND on closed heartbeat, got {other:?}"),
        }
    }

    #[test]
    fn windows_detached_spawn_encoding_helpers_handle_spaces_backslashes_env_and_verbatim() {
        let to_u16 = |s: &str| -> Vec<u16> { s.encode_utf16().collect() };
        let from_u16 = |u: &[u16]| -> String { String::from_utf16_lossy(u) };

        let cmd = encode_windows_command_line(
            &to_u16(r"C:\Program Files\OAH\oah.exe"),
            &[
                to_u16("supervisor"),
                to_u16("serve"),
                to_u16("--home"),
                to_u16(r"C:\oah-test\Test User\.oah\"),
                to_u16(r#"a "quoted" arg"#),
            ],
        );
        assert_eq!(cmd.last(), Some(&0));
        assert_eq!(
            from_u16(&cmd[..cmd.len() - 1]),
            r#""C:\Program Files\OAH\oah.exe" supervisor serve --home "C:\oah-test\Test User\.oah\\" "a \"quoted\" arg""#
        );

        let env_blk = encode_windows_env_block(&[
            (to_u16("oah_home"), to_u16(r"C:\old")),
            (to_u16("SystemRoot"), to_u16(r"C:\Windows")),
            (to_u16("OAH_HOME"), to_u16(r"C:\new")),
            (to_u16("APPDATA"), to_u16(r"C:\AppData")),
        ]);
        assert!(env_blk.ends_with(&[0, 0]));
        let parts: Vec<String> = env_blk[..env_blk.len() - 2]
            .split(|&u| u == 0)
            .map(from_u16)
            .collect();
        assert_eq!(
            parts,
            vec![
                r"APPDATA=C:\AppData",
                r"OAH_HOME=C:\new",
                r"SystemRoot=C:\Windows",
            ]
        );

        assert_eq!(
            from_u16(&strip_windows_verbatim_prefix(&to_u16(
                r"\\?\C:\oah-test\home"
            ))),
            r"C:\oah-test\home"
        );
        assert_eq!(
            from_u16(&strip_windows_verbatim_prefix(&to_u16(
                r"\\?\UNC\server\share\home"
            ))),
            r"\\server\share\home"
        );
        assert_eq!(
            from_u16(&strip_windows_verbatim_prefix(&to_u16(r"C:\oah-test\home"))),
            r"C:\oah-test\home"
        );
    }

    #[test]
    fn binary_sha256_streams_multi_chunk_file_matching_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample-bin");
        let payload: Vec<u8> = (0u32..(150 * 1024)).map(|i| (i % 251) as u8).collect();
        fs::write(&path, &payload).unwrap();

        let streamed = binary_sha256(&path).unwrap();
        let expected = crate::fsx::Fingerprint::of(&payload).to_hex();
        assert_eq!(streamed, expected);
    }

    #[tokio::test]
    async fn handle_stop_defers_shutdown_signal_until_after_reply() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = test_runtime(dir.path(), Duration::from_secs(1));
        let (resp, trigger_shutdown) = handle_stop(
            7,
            StopParams {
                force: false,
                if_idle: false,
                reason: Some("unit-test".into()),
            },
            &runtime,
        )
        .await;
        assert!(trigger_shutdown);
        assert!(
            !*runtime.shutdown_tx.borrow(),
            "handle_stop must not signal shutdown_tx before handle_connection flushes the reply"
        );
        match resp.payload {
            ResponsePayload::Stopped(res) => {
                assert!(res.draining);
                assert_eq!(res.active_workers, 0);
            }
            other => panic!("expected Stopped payload, got {other:?}"),
        }
    }
}
