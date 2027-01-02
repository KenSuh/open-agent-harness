// 이벤트 기반 Tokio Watchdog: 폴링 루프 없이 프로세스 종료·파이프 출력 트랩·무응답 타이머·리스 만료를 감지하고
// 구조화된 SupervisorEvent 를 events.jsonl 과 실시간 broadcast 구독자에게 전달한다.
//! Event-driven Tokio Watchdog (zero busy-wait polling, §8).

use super::SupervisorError;
use super::config::WakeupConfig;
use super::ipc;
use super::process::{CapturedLine, DEFAULT_KILL_GRACE, ManagedProcess};
use super::protocol::{
    EventKind, EventSeverity, OutputLine, OutputStream, SupervisorEvent, WorkerHealth, WorkerState,
    WorkerSummary,
};
use super::state::{StateStore, now_rfc3339, redact_secrets};
use crate::error::codes;
use crate::paths::Env;
use chrono::{DateTime, Utc};
use serde_json::json;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::{self, Instant, Sleep};

/// Bounded timeout for optional `[supervisor.wakeup]` command hook execution (§8.3).
const WAKEUP_HOOK_TIMEOUT: Duration = Duration::from_secs(3);
/// Sanitized env allowlist inherited by `[supervisor.wakeup]` command hooks.
const WAKEUP_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "PATHEXT",
    "HOME",
    "USERPROFILE",
    "LOCALAPPDATA",
    "APPDATA",
    "SystemRoot",
    "WINDIR",
    "TMPDIR",
    "TEMP",
    "TMP",
    "OAH_HOME",
];

/// Optional pinned sleep timer used by the event-driven watchdog.
type OptSleep = Option<Pin<Box<Sleep>>>;
/// Oneshot channel returning the persisted terminal worker summary (or error) for a Kill command.
pub type KillReplyTx = oneshot::Sender<Result<WorkerSummary, SupervisorError>>;

/// Lead time before `lease_expires_at` when `LeaseExpiring` is emitted.
const LEASE_WARN_MARGIN: Duration = Duration::from_secs(60);
/// Minimum interval between repeated identical stderr trap alerts per worker.
const TRAP_DEDUP_WINDOW: Duration = Duration::from_secs(10);

/// Control commands delivered to a worker's event-driven watchdog task.
pub enum WatchdogCommand {
    Heartbeat {
        note: Option<String>,
        lease_id: Option<String>,
        lease_expires_at: Option<String>,
        reply: oneshot::Sender<String>,
    },
    Kill {
        force: bool,
        reason: Option<String>,
        reply: KillReplyTx,
    },
    Complete {
        summary: Option<String>,
        reply: KillReplyTx,
    },
    DetachOnShutdown,
}

/// Configuration for one worker's event-driven watchdog timers.
#[derive(Debug, Clone)]
pub struct WatchdogTimings {
    pub stall_warn: Option<Duration>,
    pub stall_timeout: Option<Duration>,
    pub hard_timeout: Option<Duration>,
    pub lease_expires_at: Option<String>,
}

/// Normalized trap signal classified from a worker's stdout/stderr line (§8.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrapSignal {
    pub kind: EventKind,
    pub severity: EventSeverity,
    pub code: Option<&'static str>,
    pub label: &'static str,
}

/// Classifies one line of stdout/stderr output into a normalized Watchdog trap signal.
pub fn classify_output_line(stream: OutputStream, line: &str) -> Option<TrapSignal> {
    let lower = line.to_ascii_lowercase();
    if lower.contains("429")
        || lower.contains("rate limit")
        || lower.contains("rate_limit")
        || lower.contains("too many requests")
        || lower.contains("quota exceeded")
    {
        return Some(TrapSignal {
            kind: EventKind::WorkerRateLimited,
            severity: EventSeverity::Warn,
            code: None,
            label: "rate limit",
        });
    }
    if lower.contains("401 unauthorized")
        || lower.contains("authentication failed")
        || lower.contains("invalid api key")
        || lower.contains("invalid_api_key")
        || lower.contains("token expired")
        || lower.contains("not logged in")
        || lower.contains("please log in")
    {
        return Some(TrapSignal {
            kind: EventKind::WorkerAuthError,
            severity: EventSeverity::Error,
            code: None,
            label: "authentication failure",
        });
    }
    if stream == OutputStream::Stderr
        && (lower.contains("panicked at")
            || lower.contains("fatal error")
            || lower.contains("fatal:")
            || lower.contains("out of memory")
            || lower.contains("segmentation fault")
            || lower.contains("traceback (most recent call last)")
            || lower.contains("unhandled rejection")
            || lower.contains("uncaught exception"))
    {
        return Some(TrapSignal {
            kind: EventKind::WorkerStderrTrap,
            severity: EventSeverity::Error,
            code: None,
            label: "stderr fatal trap",
        });
    }
    None
}

/// Shared runtime state passed into each worker watchdog task.
pub struct WatchdogContext {
    pub state: Arc<Mutex<StateStore>>,
    pub events_tx: broadcast::Sender<SupervisorEvent>,
    pub activity_notify: Arc<tokio::sync::Notify>,
    pub wakeup: Option<WakeupConfig>,
    pub wakeup_env: Option<Env>,
    pub wakeup_cwd: Option<PathBuf>,
}

impl WatchdogContext {
    #[allow(clippy::too_many_arguments)]
    pub fn emit(
        &self,
        project_id: Option<String>,
        worker_id: Option<String>,
        task: Option<String>,
        severity: EventSeverity,
        kind: EventKind,
        code: Option<&str>,
        summary: impl Into<String>,
        recommended_action: Option<String>,
        details: serde_json::Value,
    ) -> SupervisorEvent {
        let event = {
            let mut guard = self.state.lock().expect("state store lock");
            let event = guard.record_event(
                project_id,
                worker_id,
                task,
                severity,
                kind,
                code,
                summary,
                recommended_action,
                details,
            );
            let _ = guard.flush();
            event
        };
        let _ = self.events_tx.send(event.clone());
        self.activity_notify.notify_one();
        self.maybe_fire_wakeup(&event);
        event
    }

    /// Transactionally updates a worker's terminal state, durably flushes `state.json`, and
    /// broadcasts the terminal event ONLY after persistence succeeds. On flush failure, in-memory
    /// worker state is rolled back to its prior non-terminal value.
    #[allow(clippy::too_many_arguments)]
    pub fn finish_worker_and_emit(
        &self,
        project_id: Option<String>,
        worker_id: &str,
        task: Option<String>,
        final_state: WorkerState,
        finished_at: String,
        exit_code: Option<i32>,
        severity: EventSeverity,
        kind: EventKind,
        code: Option<&str>,
        summary: impl Into<String>,
        recommended_action: Option<String>,
        details: serde_json::Value,
    ) -> Result<Option<WorkerSummary>, SupervisorError> {
        let committed = {
            let mut guard = self.state.lock().expect("state store lock");
            guard.commit_worker_finish(
                project_id,
                worker_id,
                task,
                final_state,
                finished_at,
                exit_code,
                severity,
                kind,
                code,
                summary,
                recommended_action,
                details,
            )?
        };
        let Some((event, worker_summary)) = committed else {
            return Ok(None);
        };
        let _ = self.events_tx.send(event.clone());
        self.activity_notify.notify_one();
        self.maybe_fire_wakeup(&event);
        Ok(Some(worker_summary))
    }

    fn maybe_fire_wakeup(&self, event: &SupervisorEvent) {
        let Some(ref wakeup) = self.wakeup else {
            return;
        };
        if !wakeup.enabled || wakeup.command.is_empty() {
            return;
        }
        let min_sev = EventSeverity::parse(&wakeup.min_severity).unwrap_or(EventSeverity::Error);
        if event.severity < min_sev {
            return;
        }
        let command = wakeup.command.clone();
        let event_clone = event.clone();
        let env_clone = self.wakeup_env.clone();
        let cwd_clone = self.wakeup_cwd.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = run_wakeup_command(
                    &command,
                    &event_clone,
                    env_clone.as_ref(),
                    cwd_clone.as_deref(),
                )
                .await;
            });
        }
    }
}

/// Executes an optional `[supervisor.wakeup]` command hook without a shell, with sanitized env
/// and a strict 3-second timeout (§8.3).
pub async fn run_wakeup_command(
    command: &[String],
    event: &SupervisorEvent,
    env: Option<&Env>,
    cwd: Option<&std::path::Path>,
) -> std::io::Result<()> {
    let Some((program, args)) = command.split_first() else {
        return Ok(());
    };
    if program.trim().is_empty() || program.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Ok(());
    }
    if args.iter().any(|a| a.contains('\0')) {
        return Ok(());
    }

    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_clear();

    if let Some(env) = env {
        for name in WAKEUP_ENV_ALLOWLIST {
            if let Some(val) = env.var(name) {
                cmd.env(name, val);
            }
        }
    } else {
        for name in WAKEUP_ENV_ALLOWLIST {
            if let Some(val) = std::env::var_os(name) {
                cmd.env(name, val);
            }
        }
    }
    if let Some(dir) = cwd.filter(|d| d.is_dir()) {
        cmd.current_dir(dir);
    }

    cmd.env("OAH_WAKEUP_SEQ", event.seq.to_string());
    cmd.env("OAH_WAKEUP_SEVERITY", event.severity.as_str());
    cmd.env(
        "OAH_WAKEUP_KIND",
        serde_json::to_string(&event.kind)
            .unwrap_or_default()
            .trim_matches('"'),
    );
    if let Some(ref code) = event.code {
        cmd.env("OAH_WAKEUP_CODE", code);
    }
    if let Some(ref worker_id) = event.worker_id {
        cmd.env("OAH_WAKEUP_WORKER_ID", worker_id);
    }
    if let Some(ref task) = event.task {
        cmd.env("OAH_WAKEUP_TASK", task);
    }
    cmd.env("OAH_WAKEUP_SUMMARY", &event.summary);
    if let Ok(payload) = serde_json::to_string(event) {
        cmd.env("OAH_WAKEUP_EVENT_JSON", payload);
    }

    let mut child = cmd.spawn()?;
    if time::timeout(WAKEUP_HOOK_TIMEOUT, child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
    }
    Ok(())
}

/// Event-driven watchdog loop for an OAH-managed worker process tree.
/// Uses `tokio::select!` over OS child exit, async pipe lines, control commands, and O(1) timers.
#[allow(clippy::too_many_arguments)]
pub async fn run_managed_worker_watchdog(
    worker_id: String,
    project_id: Option<String>,
    task: String,
    engine: String,
    mut process: ManagedProcess,
    mut line_rx: mpsc::Receiver<CapturedLine>,
    mut cmd_rx: mpsc::Receiver<WatchdogCommand>,
    timings: WatchdogTimings,
    ctx: Arc<WatchdogContext>,
    on_finish: impl FnOnce(&str) + Send + 'static,
) {
    let pid = process.pid();

    let mut stall_warn_sleep = make_opt_sleep(timings.stall_warn);
    let mut stall_timeout_sleep = make_opt_sleep(timings.stall_timeout);
    let mut hard_timeout_sleep = make_opt_sleep(timings.hard_timeout);
    let (mut lease_warn_sleep, mut lease_expiry_sleep) =
        schedule_lease_timers(timings.lease_expires_at.as_deref());

    let mut warned_stall = false;
    let mut timed_out_stall = false;
    let mut warned_lease = false;
    let mut expired_lease = false;
    let mut pipes_open = true;
    let mut leader_wait_failed = false;
    let mut last_trap: Option<(EventKind, Instant)> = None;

    loop {
        tokio::select! {
            status_res = process.wait_leader(), if !process.is_reaped() && !leader_wait_failed => {
                match status_res {
                    Ok(status) => {
                        if process.cleanup_after_leader_exit().await.is_err() {
                            // Descendant cleanup could not be confirmed: keep worker non-terminal
                            // and retain watchdog entry so a subsequent kill can retry.
                            disarm_timers(
                                &mut stall_warn_sleep,
                                &mut stall_timeout_sleep,
                                &mut hard_timeout_sleep,
                                &mut lease_warn_sleep,
                                &mut lease_expiry_sleep,
                            );
                            continue;
                        }
                        pipes_open = false;
                        drain_buffered_lines(
                            &mut line_rx,
                            &worker_id,
                            &project_id,
                            &task,
                            &engine,
                            pid,
                            &ctx,
                            &mut last_trap,
                        );
                        let exit_code = status.code();
                        let (final_state, severity, summary, recommended_action) =
                            if status.success() {
                                (
                                    WorkerState::Succeeded,
                                    EventSeverity::Info,
                                    format!("Worker {worker_id} ({engine}) exited cleanly (code 0)."),
                                    None,
                                )
                            } else {
                                (
                                    WorkerState::Failed,
                                    EventSeverity::Error,
                                    format!(
                                        "Worker {worker_id} ({engine}) exited with non-zero status ({}).",
                                        exit_code.map_or_else(
                                            || String::from("signal"),
                                            |c| c.to_string(),
                                        )
                                    ),
                                    Some(format!(
                                        "Inspect output via `oah supervisor inspect {worker_id}`."
                                    )),
                                )
                            };
                        if ctx
                            .finish_worker_and_emit(
                                project_id.clone(),
                                &worker_id,
                                Some(task.clone()),
                                final_state,
                                now_rfc3339(),
                                exit_code,
                                severity,
                                EventKind::WorkerExited,
                                None,
                                summary,
                                recommended_action,
                                json!({
                                    "pid": pid,
                                    "origin": "managed",
                                    "exit_code": exit_code,
                                    "state": final_state,
                                }),
                            )
                            .is_ok()
                        {
                            on_finish(&worker_id);
                            return;
                        }
                        // Flush failed: in-memory state was rolled back to non-terminal; keep
                        // watchdog registered so retry/kill never falsely sees terminal state.
                        disarm_timers(
                            &mut stall_warn_sleep,
                            &mut stall_timeout_sleep,
                            &mut hard_timeout_sleep,
                            &mut lease_warn_sleep,
                            &mut lease_expiry_sleep,
                        );
                    }
                    Err(_) => {
                        // Process wait failed: keep worker non-terminal and retain watchdog entry;
                        // disarm wait_leader so `select!` does not busy-spin on a broken wait.
                        leader_wait_failed = true;
                    }
                }
            }
            maybe_line = line_rx.recv(), if pipes_open => {
                let Some(captured) = maybe_line else {
                    // Both stdout/stderr pipes hit EOF while the worker process may still be alive.
                    // Disable only the pipe branch so stall/lease timers and heartbeats stay active.
                    pipes_open = false;
                    continue;
                };
                handle_captured_line(
                    captured,
                    &worker_id,
                    &project_id,
                    &task,
                    &engine,
                    pid,
                    &ctx,
                    &mut last_trap,
                );
                // Reset stall timers on live output (zero polling).
                warned_stall = false;
                timed_out_stall = false;
                reset_opt_sleep(&mut stall_warn_sleep, timings.stall_warn);
                reset_opt_sleep(&mut stall_timeout_sleep, timings.stall_timeout);
            }
            maybe_cmd = cmd_rx.recv() => {
                match maybe_cmd {
                    Some(WatchdogCommand::Heartbeat { note, lease_id, lease_expires_at, reply }) => {
                        let now = now_rfc3339();
                        {
                            let mut guard = ctx.state.lock().expect("state store lock");
                            if let Some(worker) = guard.worker_mut(&worker_id) {
                                worker.last_activity_at = now.clone();
                                if let Some(n) = note {
                                    worker.last_note = Some(redact_secrets(&n));
                                }
                                if let Some(ref lid) = lease_id {
                                    worker.lease_id = Some(lid.clone());
                                }
                                if let Some(ref exp) = lease_expires_at {
                                    worker.lease_expires_at = Some(exp.clone());
                                }
                                if matches!(worker.health, WorkerHealth::StallWarn | WorkerHealth::Stalled)
                                    || ((lease_expires_at.is_some() || lease_id.is_some())
                                        && expired_lease
                                        && worker.health == WorkerHealth::Alert)
                                {
                                    worker.health = WorkerHealth::Healthy;
                                }
                            }
                            let _ = guard.flush();
                        }
                        warned_stall = false;
                        timed_out_stall = false;
                        reset_opt_sleep(&mut stall_warn_sleep, timings.stall_warn);
                        reset_opt_sleep(&mut stall_timeout_sleep, timings.stall_timeout);
                        if let Some(exp) = lease_expires_at {
                            let (lw, le) = schedule_lease_timers(Some(exp.as_str()));
                            lease_warn_sleep = lw;
                            lease_expiry_sleep = le;
                            warned_lease = false;
                            expired_lease = false;
                        }
                        let _ = reply.send(now);
                    }
                    Some(WatchdogCommand::Kill { force, reason, reply }) => {
                        let term_res = if force {
                            process.terminate_force().await
                        } else {
                            process.terminate_graceful(DEFAULT_KILL_GRACE).await
                        };
                        let status = match term_res {
                            Ok(status) => status,
                            Err(err) => {
                                // Termination or wait failed: do NOT commit terminal state and
                                // do NOT remove the watchdog entry so retries can recover.
                                if process.is_reaped() {
                                    disarm_timers(
                                        &mut stall_warn_sleep,
                                        &mut stall_timeout_sleep,
                                        &mut hard_timeout_sleep,
                                        &mut lease_warn_sleep,
                                        &mut lease_expiry_sleep,
                                    );
                                }
                                let _ = reply.send(Err(SupervisorError::io(err)));
                                continue;
                            }
                        };
                        pipes_open = false;
                        drain_buffered_lines(
                            &mut line_rx,
                            &worker_id,
                            &project_id,
                            &task,
                            &engine,
                            pid,
                            &ctx,
                            &mut last_trap,
                        );
                        let reason_text =
                            reason.unwrap_or_else(|| String::from("requested by operator"));
                        let exit_code = status.code();
                        let persist_result = ctx.finish_worker_and_emit(
                            project_id.clone(),
                            &worker_id,
                            Some(task.clone()),
                            WorkerState::Killed,
                            now_rfc3339(),
                            exit_code,
                            EventSeverity::Warn,
                            EventKind::WorkerKilled,
                            None,
                            format!("Worker {worker_id} ({engine}) was killed ({reason_text})."),
                            None,
                            json!({
                                "pid": pid,
                                "origin": "managed",
                                "exit_code": exit_code,
                                "state": WorkerState::Killed,
                            }),
                        );
                        match persist_result {
                            Ok(Some(summary)) => {
                                on_finish(&worker_id);
                                let _ = reply.send(Ok(summary));
                                return;
                            }
                            Ok(None) => {
                                on_finish(&worker_id);
                                let _ = reply.send(Err(SupervisorError::new(
                                    codes::SUP_WORKER_NOT_FOUND,
                                    format!("worker {worker_id} missing from state store"),
                                )));
                                return;
                            }
                            Err(err) => {
                                // Flush failed: in-memory state was rolled back to non-terminal
                                // and the watchdog entry stays registered so a retry will not
                                // falsely report `Killed` while `state.json` remains unwritable.
                                disarm_timers(
                                    &mut stall_warn_sleep,
                                    &mut stall_timeout_sleep,
                                    &mut hard_timeout_sleep,
                                    &mut lease_warn_sleep,
                                    &mut lease_expiry_sleep,
                                );
                                let _ = reply.send(Err(err));
                                continue;
                            }
                        }
                    }
                    Some(WatchdogCommand::Complete { summary, reply }) => {
                        // Never mark a managed worker terminal or return early here:
                        // returning would drop `ManagedProcess` while `tree_terminated=false`,
                        // triggering `Drop` SIGKILL / `TerminateJobObject` mid-`oah finish`
                        // before `OAH_LEASE_FINISHED` is printed. Record `finish_signaled`
                        // and let the managed worker exit naturally via `wait_leader()`.
                        let now = now_rfc3339();
                        let note_text = summary.unwrap_or_else(|| {
                            format!(
                                "finish_signaled: worker {worker_id} ({engine}) completed lease."
                            )
                        });
                        let current_summary = {
                            let mut guard = ctx.state.lock().expect("state store lock");
                            if let Some(worker) = guard.worker_mut(&worker_id) {
                                worker.last_activity_at = now;
                                worker.last_note = Some(redact_secrets(&note_text));
                                if matches!(
                                    worker.health,
                                    WorkerHealth::StallWarn | WorkerHealth::Stalled
                                ) {
                                    worker.health = WorkerHealth::Healthy;
                                }
                                let ws = worker.summary(0);
                                let _ = guard.flush();
                                Some(ws)
                            } else {
                                None
                            }
                        };
                        lease_warn_sleep = None;
                        lease_expiry_sleep = None;
                        warned_stall = false;
                        timed_out_stall = false;
                        reset_opt_sleep(&mut stall_warn_sleep, timings.stall_warn);
                        reset_opt_sleep(&mut stall_timeout_sleep, timings.stall_timeout);
                        match current_summary {
                            Some(ws) => {
                                let _ = reply.send(Ok(ws));
                            }
                            None => {
                                let _ = reply.send(Err(SupervisorError::new(
                                    codes::SUP_WORKER_NOT_FOUND,
                                    format!("worker {worker_id} missing from state store"),
                                )));
                            }
                        }
                        continue;
                    }
                    Some(WatchdogCommand::DetachOnShutdown) | None => {
                        if let Ok(status) = process.terminate_graceful(DEFAULT_KILL_GRACE).await {
                            drain_buffered_lines(
                                &mut line_rx,
                                &worker_id,
                                &project_id,
                                &task,
                                &engine,
                                pid,
                                &ctx,
                                &mut last_trap,
                            );
                            let exit_code = status.code();
                            if ctx
                                .finish_worker_and_emit(
                                    project_id.clone(),
                                    &worker_id,
                                    Some(task.clone()),
                                    WorkerState::Killed,
                                    now_rfc3339(),
                                    exit_code,
                                    EventSeverity::Warn,
                                    EventKind::WorkerKilled,
                                    None,
                                    format!(
                                        "Worker {worker_id} ({engine}) was killed (daemon shutdown)."
                                    ),
                                    None,
                                    json!({
                                        "pid": pid,
                                        "origin": "managed",
                                        "exit_code": exit_code,
                                        "state": WorkerState::Killed,
                                    }),
                                )
                                .is_ok()
                            {
                                on_finish(&worker_id);
                            }
                        }
                        return;
                    }
                }
            }
            _ = poll_opt_sleep(&mut stall_warn_sleep), if stall_warn_sleep.is_some() && !warned_stall => {
                warned_stall = true;
                {
                    let mut guard = ctx.state.lock().expect("state store lock");
                    if let Some(worker) = guard.worker_mut(&worker_id)
                        && worker.health == WorkerHealth::Healthy
                    {
                        worker.health = WorkerHealth::StallWarn;
                    }
                }
                let secs = timings.stall_warn.map_or(0, |d| d.as_secs());
                ctx.emit(
                    project_id.clone(),
                    Some(worker_id.clone()),
                    Some(task.clone()),
                    EventSeverity::Warn,
                    EventKind::WorkerStalledWarn,
                    None,
                    format!("Worker {worker_id} ({engine}) has been silent for {secs}s."),
                    Some(format!("Check progress with `oah supervisor inspect {worker_id}`.")),
                    json!({ "silent_secs": secs, "pid": pid, "origin": "managed" }),
                );
            }
            _ = poll_opt_sleep(&mut stall_timeout_sleep), if stall_timeout_sleep.is_some() && !timed_out_stall => {
                timed_out_stall = true;
                {
                    let mut guard = ctx.state.lock().expect("state store lock");
                    if let Some(worker) = guard.worker_mut(&worker_id) {
                        worker.health = WorkerHealth::Stalled;
                    }
                }
                let secs = timings.stall_timeout.map_or(0, |d| d.as_secs());
                ctx.emit(
                    project_id.clone(),
                    Some(worker_id.clone()),
                    Some(task.clone()),
                    EventSeverity::Warn,
                    EventKind::WorkerStalled,
                    Some(codes::SUP_WORKER_STALLED),
                    format!("Worker {worker_id} ({engine}) produced no output or heartbeat for {secs}s."),
                    Some(format!("Inspect tail via `oah supervisor inspect {worker_id}` or stop with `oah supervisor kill {worker_id}`.")),
                    json!({ "silent_secs": secs, "pid": pid, "origin": "managed" }),
                );
            }
            _ = poll_opt_sleep(&mut hard_timeout_sleep), if hard_timeout_sleep.is_some() => {
                hard_timeout_sleep = None;
                let Ok(status) = process.terminate_graceful(DEFAULT_KILL_GRACE).await else {
                    if process.is_reaped() {
                        disarm_timers(
                            &mut stall_warn_sleep,
                            &mut stall_timeout_sleep,
                            &mut hard_timeout_sleep,
                            &mut lease_warn_sleep,
                            &mut lease_expiry_sleep,
                        );
                    }
                    continue;
                };
                pipes_open = false;
                drain_buffered_lines(
                    &mut line_rx,
                    &worker_id,
                    &project_id,
                    &task,
                    &engine,
                    pid,
                    &ctx,
                    &mut last_trap,
                );
                let exit_code = status.code();
                let secs = timings.hard_timeout.map_or(0, |d| d.as_secs());
                if ctx
                    .finish_worker_and_emit(
                        project_id.clone(),
                        &worker_id,
                        Some(task.clone()),
                        WorkerState::TimedOut,
                        now_rfc3339(),
                        exit_code,
                        EventSeverity::Error,
                        EventKind::WorkerTimeout,
                        None,
                        format!(
                            "Worker {worker_id} ({engine}) exceeded hard timeout ({secs}s) and was terminated."
                        ),
                        None,
                        json!({
                            "pid": pid,
                            "origin": "managed",
                            "exit_code": exit_code,
                            "state": WorkerState::TimedOut,
                        }),
                    )
                    .is_ok()
                {
                    on_finish(&worker_id);
                    return;
                }
                disarm_timers(
                    &mut stall_warn_sleep,
                    &mut stall_timeout_sleep,
                    &mut hard_timeout_sleep,
                    &mut lease_warn_sleep,
                    &mut lease_expiry_sleep,
                );
            }
            _ = poll_opt_sleep(&mut lease_warn_sleep), if lease_warn_sleep.is_some() && !warned_lease => {
                warned_lease = true;
                ctx.emit(
                    project_id.clone(),
                    Some(worker_id.clone()),
                    Some(task.clone()),
                    EventSeverity::Warn,
                    EventKind::LeaseExpiring,
                    None,
                    format!("Lease for worker {worker_id} ({task}) is expiring soon."),
                    Some(format!("Renew with `oah renew --task {task}`.")),
                    json!({ "pid": pid, "origin": "managed" }),
                );
            }
            _ = poll_opt_sleep(&mut lease_expiry_sleep), if lease_expiry_sleep.is_some() && !expired_lease => {
                expired_lease = true;
                {
                    let mut guard = ctx.state.lock().expect("state store lock");
                    if let Some(worker) = guard.worker_mut(&worker_id) {
                        worker.health = WorkerHealth::Alert;
                    }
                }
                ctx.emit(
                    project_id.clone(),
                    Some(worker_id.clone()),
                    Some(task.clone()),
                    EventSeverity::Error,
                    EventKind::LeaseExpired,
                    Some(codes::SUP_LEASE_MISSING),
                    format!("Lease for worker {worker_id} ({task}) has expired."),
                    Some(format!("Renew the lease or stop worker via `oah supervisor kill {worker_id}`.")),
                    json!({ "pid": pid, "origin": "managed" }),
                );
            }
        }
    }
}

fn disarm_timers(
    stall_warn: &mut OptSleep,
    stall_timeout: &mut OptSleep,
    hard_timeout: &mut OptSleep,
    lease_warn: &mut OptSleep,
    lease_expiry: &mut OptSleep,
) {
    *stall_warn = None;
    *stall_timeout = None;
    *hard_timeout = None;
    *lease_warn = None;
    *lease_expiry = None;
}

#[allow(clippy::too_many_arguments)]
fn drain_buffered_lines(
    line_rx: &mut mpsc::Receiver<CapturedLine>,
    worker_id: &str,
    project_id: &Option<String>,
    task: &str,
    engine: &str,
    pid: u32,
    ctx: &Arc<WatchdogContext>,
    last_trap: &mut Option<(EventKind, Instant)>,
) {
    while let Ok(captured) = line_rx.try_recv() {
        handle_captured_line(
            captured, worker_id, project_id, task, engine, pid, ctx, last_trap,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_captured_line(
    captured: CapturedLine,
    worker_id: &str,
    project_id: &Option<String>,
    task: &str,
    engine: &str,
    pid: u32,
    ctx: &Arc<WatchdogContext>,
    last_trap: &mut Option<(EventKind, Instant)>,
) {
    let now = now_rfc3339();
    let sanitized = redact_secrets(&captured.text);
    {
        let mut guard = ctx.state.lock().expect("state store lock");
        if let Some(worker) = guard.worker_mut(worker_id) {
            worker.last_activity_at = now.clone();
            if matches!(
                worker.health,
                WorkerHealth::StallWarn | WorkerHealth::Stalled
            ) {
                worker.health = WorkerHealth::Healthy;
            }
            worker.push_output(OutputLine {
                stream: captured.stream,
                ts: now,
                text: sanitized.clone(),
            });
        }
    }
    if let Some(trap) = classify_output_line(captured.stream, &captured.text) {
        let should_emit = !matches!(
            *last_trap,
            Some((prev_kind, at)) if prev_kind == trap.kind && at.elapsed() < TRAP_DEDUP_WINDOW
        );
        if should_emit {
            *last_trap = Some((trap.kind, Instant::now()));
            {
                let mut guard = ctx.state.lock().expect("state store lock");
                if let Some(worker) = guard.worker_mut(worker_id) {
                    worker.health = WorkerHealth::Alert;
                }
            }
            ctx.emit(
                project_id.clone(),
                Some(worker_id.to_string()),
                Some(task.to_string()),
                trap.severity,
                trap.kind,
                trap.code,
                format!(
                    "Worker {worker_id} ({engine}) triggered {}: {}",
                    trap.label,
                    truncate_summary(&sanitized, 180)
                ),
                Some(format!(
                    "Inspect tail via `oah supervisor inspect {worker_id}`."
                )),
                json!({
                    "pid": pid,
                    "origin": "managed",
                    "stream": match captured.stream {
                        OutputStream::Stdout => "stdout",
                        OutputStream::Stderr => "stderr",
                    },
                    "line": truncate_summary(&sanitized, 400),
                }),
            );
        }
    }
}

/// Event-driven watchdog loop for an externally checked-in worker (Orca / tmux / IDE).
/// Zero polling while healthy; probes OS liveness lazily only on stall warning (§8.1).
#[allow(clippy::too_many_arguments)]
pub async fn run_external_worker_watchdog(
    worker_id: String,
    project_id: Option<String>,
    task: String,
    engine: String,
    pid: u32,
    pid_started_at: u64,
    mut cmd_rx: mpsc::Receiver<WatchdogCommand>,
    timings: WatchdogTimings,
    ctx: Arc<WatchdogContext>,
    on_finish: impl FnOnce(&str) + Send + 'static,
) {
    let mut stall_warn_sleep = make_opt_sleep(timings.stall_warn);
    let mut stall_timeout_sleep = make_opt_sleep(timings.stall_timeout);
    let (mut lease_warn_sleep, mut lease_expiry_sleep) =
        schedule_lease_timers(timings.lease_expires_at.as_deref());

    let mut warned_stall = false;
    let mut timed_out_stall = false;
    let mut warned_lease = false;
    let mut expired_lease = false;

    loop {
        tokio::select! {
            maybe_cmd = cmd_rx.recv() => {
                match maybe_cmd {
                    Some(WatchdogCommand::Heartbeat { note, lease_id, lease_expires_at, reply }) => {
                        let now = now_rfc3339();
                        {
                            let mut guard = ctx.state.lock().expect("state store lock");
                            if let Some(worker) = guard.worker_mut(&worker_id) {
                                worker.last_activity_at = now.clone();
                                if let Some(n) = note {
                                    worker.last_note = Some(redact_secrets(&n));
                                }
                                if let Some(ref lid) = lease_id {
                                    worker.lease_id = Some(lid.clone());
                                }
                                if let Some(ref exp) = lease_expires_at {
                                    worker.lease_expires_at = Some(exp.clone());
                                }
                                if matches!(worker.health, WorkerHealth::StallWarn | WorkerHealth::Stalled)
                                    || ((lease_expires_at.is_some() || lease_id.is_some())
                                        && expired_lease
                                        && worker.health == WorkerHealth::Alert)
                                {
                                    worker.health = WorkerHealth::Healthy;
                                }
                            }
                            let _ = guard.flush();
                        }
                        warned_stall = false;
                        timed_out_stall = false;
                        reset_opt_sleep(&mut stall_warn_sleep, timings.stall_warn);
                        reset_opt_sleep(&mut stall_timeout_sleep, timings.stall_timeout);
                        if let Some(exp) = lease_expires_at {
                            let (lw, le) = schedule_lease_timers(Some(exp.as_str()));
                            lease_warn_sleep = lw;
                            lease_expiry_sleep = le;
                            warned_lease = false;
                            expired_lease = false;
                        }
                        let _ = reply.send(now);
                    }
                    Some(WatchdogCommand::Kill { reason, reply, .. }) => {
                        let reason_text =
                            reason.unwrap_or_else(|| String::from("revoked by operator"));
                        let persist_result = ctx.finish_worker_and_emit(
                            project_id.clone(),
                            &worker_id,
                            Some(task.clone()),
                            WorkerState::Killed,
                            now_rfc3339(),
                            None,
                            EventSeverity::Warn,
                            EventKind::WorkerKilled,
                            None,
                            format!(
                                "External worker {worker_id} ({engine}) marked terminated ({reason_text})."
                            ),
                            None,
                            json!({ "pid": pid, "origin": "external" }),
                        );
                        match persist_result {
                            Ok(Some(summary)) => {
                                on_finish(&worker_id);
                                let _ = reply.send(Ok(summary));
                                return;
                            }
                            Ok(None) => {
                                on_finish(&worker_id);
                                let _ = reply.send(Err(SupervisorError::new(
                                    codes::SUP_WORKER_NOT_FOUND,
                                    format!("worker {worker_id} missing from state store"),
                                )));
                                return;
                            }
                            Err(err) => {
                                // Flush failed: in-memory state was rolled back to non-terminal
                                // and the watchdog entry stays registered so retry fails honestly.
                                let _ = reply.send(Err(err));
                                continue;
                            }
                        }
                    }
                    Some(WatchdogCommand::Complete { summary, reply }) => {
                        let summary_text = summary.unwrap_or_else(|| {
                            format!("External worker {worker_id} ({engine}) completed cleanly.")
                        });
                        match ctx.finish_worker_and_emit(
                            project_id.clone(),
                            &worker_id,
                            Some(task.clone()),
                            WorkerState::Succeeded,
                            now_rfc3339(),
                            Some(0),
                            EventSeverity::Info,
                            EventKind::WorkerExited,
                            None,
                            summary_text,
                            None,
                            json!({ "pid": pid, "origin": "external", "state": WorkerState::Succeeded }),
                        ) {
                            Ok(Some(ws)) => {
                                on_finish(&worker_id);
                                let _ = reply.send(Ok(ws));
                                return;
                            }
                            Ok(None) => {
                                on_finish(&worker_id);
                                let _ = reply.send(Err(SupervisorError::new(
                                    codes::SUP_WORKER_NOT_FOUND,
                                    format!("worker {worker_id} missing from state store"),
                                )));
                                return;
                            }
                            Err(err) => {
                                let _ = reply.send(Err(err));
                                continue;
                            }
                        }
                    }
                    Some(WatchdogCommand::DetachOnShutdown) | None => {
                        on_finish(&worker_id);
                        return;
                    }
                }
            }
            _ = poll_opt_sleep(&mut stall_warn_sleep), if stall_warn_sleep.is_some() && !warned_stall => {
                warned_stall = true;
                if pid > 0 && !ipc::is_process_alive(pid, pid_started_at) {
                    if ctx
                        .finish_worker_and_emit(
                            project_id.clone(),
                            &worker_id,
                            Some(task.clone()),
                            WorkerState::DetachedOnShutdown,
                            now_rfc3339(),
                            None,
                            EventSeverity::Info,
                            EventKind::WorkerDetached,
                            None,
                            format!("External worker {worker_id} (pid {pid}) is no longer running."),
                            None,
                            json!({ "pid": pid, "origin": "external" }),
                        )
                        .is_ok()
                    {
                        on_finish(&worker_id);
                        return;
                    }
                    continue;
                }
                {
                    let mut guard = ctx.state.lock().expect("state store lock");
                    if let Some(worker) = guard.worker_mut(&worker_id)
                        && worker.health == WorkerHealth::Healthy
                    {
                        worker.health = WorkerHealth::StallWarn;
                    }
                }
                let secs = timings.stall_warn.map_or(0, |d| d.as_secs());
                ctx.emit(
                    project_id.clone(),
                    Some(worker_id.clone()),
                    Some(task.clone()),
                    EventSeverity::Warn,
                    EventKind::WorkerStalledWarn,
                    None,
                    format!("External worker {worker_id} ({engine}) has sent no heartbeat for {secs}s."),
                    Some(format!("Check the external pane or send `oah checkin --worker {worker_id} --heartbeat`.")),
                    json!({ "silent_secs": secs, "pid": pid, "origin": "external" }),
                );
            }
            _ = poll_opt_sleep(&mut stall_timeout_sleep), if stall_timeout_sleep.is_some() && !timed_out_stall => {
                timed_out_stall = true;
                {
                    let mut guard = ctx.state.lock().expect("state store lock");
                    if let Some(worker) = guard.worker_mut(&worker_id) {
                        worker.health = WorkerHealth::Stalled;
                    }
                }
                let secs = timings.stall_timeout.map_or(0, |d| d.as_secs());
                ctx.emit(
                    project_id.clone(),
                    Some(worker_id.clone()),
                    Some(task.clone()),
                    EventSeverity::Warn,
                    EventKind::WorkerStalled,
                    Some(codes::SUP_WORKER_STALLED),
                    format!("External worker {worker_id} ({engine}) exceeded heartbeat silence threshold ({secs}s)."),
                    Some(format!("Inspect via `oah supervisor inspect {worker_id}` or revoke with `oah supervisor kill {worker_id}`.")),
                    json!({ "silent_secs": secs, "pid": pid, "origin": "external" }),
                );
            }
            _ = poll_opt_sleep(&mut lease_warn_sleep), if lease_warn_sleep.is_some() && !warned_lease => {
                warned_lease = true;
                ctx.emit(
                    project_id.clone(),
                    Some(worker_id.clone()),
                    Some(task.clone()),
                    EventSeverity::Warn,
                    EventKind::LeaseExpiring,
                    None,
                    format!("Lease for external worker {worker_id} ({task}) is expiring soon."),
                    Some(format!("Renew with `oah renew --task {task}`.")),
                    json!({ "pid": pid, "origin": "external" }),
                );
            }
            _ = poll_opt_sleep(&mut lease_expiry_sleep), if lease_expiry_sleep.is_some() && !expired_lease => {
                expired_lease = true;
                {
                    let mut guard = ctx.state.lock().expect("state store lock");
                    if let Some(worker) = guard.worker_mut(&worker_id) {
                        worker.health = WorkerHealth::Alert;
                    }
                }
                ctx.emit(
                    project_id.clone(),
                    Some(worker_id.clone()),
                    Some(task.clone()),
                    EventSeverity::Error,
                    EventKind::LeaseExpired,
                    Some(codes::SUP_LEASE_MISSING),
                    format!("Lease for external worker {worker_id} ({task}) has expired."),
                    Some(format!("Renew the lease or revoke worker via `oah supervisor kill {worker_id}`.")),
                    json!({ "pid": pid, "origin": "external" }),
                );
            }
        }
    }
}

fn make_opt_sleep(dur: Option<Duration>) -> OptSleep {
    dur.filter(|d| !d.is_zero())
        .map(|d| Box::pin(time::sleep(d)))
}

fn reset_opt_sleep(slot: &mut OptSleep, dur: Option<Duration>) {
    if let (Some(sleep), Some(d)) = (slot.as_mut(), dur.filter(|d| !d.is_zero())) {
        sleep.as_mut().reset(Instant::now() + d);
    }
}

async fn poll_opt_sleep(slot: &mut OptSleep) {
    if let Some(sleep) = slot.as_mut() {
        sleep.as_mut().await;
    } else {
        std::future::pending::<()>().await;
    }
}

fn schedule_lease_timers(lease_expires_at: Option<&str>) -> (OptSleep, OptSleep) {
    let Some(raw) = lease_expires_at else {
        return (None, None);
    };
    let Ok(expiry) = DateTime::parse_from_rfc3339(raw) else {
        return (None, None);
    };
    let expiry_utc = expiry.with_timezone(&Utc);
    let now = Utc::now();
    let remaining = (expiry_utc - now)
        .to_std()
        .unwrap_or(Duration::from_millis(1));
    let warn = remaining
        .checked_sub(LEASE_WARN_MARGIN)
        .filter(|d| !d.is_zero())
        .map(|d| Box::pin(time::sleep(d)));
    let expire = Some(Box::pin(time::sleep(remaining)));
    (warn, expire)
}

fn truncate_summary(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max_chars).collect();
        out.push_str("...");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_rate_limit_auth_and_stderr_traps() {
        assert_eq!(
            classify_output_line(OutputStream::Stderr, "HTTP 429 Too Many Requests")
                .unwrap()
                .kind,
            EventKind::WorkerRateLimited
        );
        assert_eq!(
            classify_output_line(OutputStream::Stdout, "Error: invalid API key provided")
                .unwrap()
                .kind,
            EventKind::WorkerAuthError
        );
        assert_eq!(
            classify_output_line(
                OutputStream::Stderr,
                "thread 'main' panicked at src/main.rs:10"
            )
            .unwrap()
            .kind,
            EventKind::WorkerStderrTrap
        );
        assert!(classify_output_line(OutputStream::Stdout, "compiling crate oah-core").is_none());
    }

    #[test]
    fn watchdog_tasks_are_send_for_tokio_spawn() {
        fn assert_future_send<F: std::future::Future + Send>(_: F) {}

        #[allow(clippy::too_many_arguments)]
        fn check_managed(
            worker_id: String,
            project_id: Option<String>,
            task: String,
            engine: String,
            process: ManagedProcess,
            line_rx: mpsc::Receiver<CapturedLine>,
            cmd_rx: mpsc::Receiver<WatchdogCommand>,
            timings: WatchdogTimings,
            ctx: Arc<WatchdogContext>,
        ) {
            assert_future_send(run_managed_worker_watchdog(
                worker_id,
                project_id,
                task,
                engine,
                process,
                line_rx,
                cmd_rx,
                timings,
                ctx,
                |_| {},
            ));
        }

        #[allow(clippy::too_many_arguments)]
        fn check_external(
            worker_id: String,
            project_id: Option<String>,
            task: String,
            engine: String,
            pid: u32,
            pid_started_at: u64,
            cmd_rx: mpsc::Receiver<WatchdogCommand>,
            timings: WatchdogTimings,
            ctx: Arc<WatchdogContext>,
        ) {
            assert_future_send(run_external_worker_watchdog(
                worker_id,
                project_id,
                task,
                engine,
                pid,
                pid_started_at,
                cmd_rx,
                timings,
                ctx,
                |_| {},
            ));
        }

        let _ = check_managed as fn(_, _, _, _, _, _, _, _, _);
        let _ = check_external as fn(_, _, _, _, _, _, _, _, _);
    }
}
