// 이벤트 기반 Tokio Watchdog: 폴링 루프 없이 프로세스 종료·파이프 출력 트랩·무응답 타이머·리스 만료를 감지하고
// 구조화된 SupervisorEvent 를 events.jsonl 과 실시간 broadcast 구독자에게 전달한다.
//! Event-driven Tokio Watchdog (zero busy-wait polling, §8).

use super::ipc;
use super::process::{CapturedLine, DEFAULT_KILL_GRACE, ManagedProcess};
use super::protocol::{
    EventKind, EventSeverity, OutputLine, OutputStream, SupervisorEvent, WorkerHealth, WorkerState,
};
use super::state::{StateStore, now_rfc3339, redact_secrets};
use crate::error::codes;
use chrono::{DateTime, Utc};
use serde_json::json;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::{self, Instant, Sleep};

/// Optional pinned sleep timer used by the event-driven watchdog.
type OptSleep = Option<Pin<Box<Sleep>>>;

/// Lead time before `lease_expires_at` when `LeaseExpiring` is emitted.
const LEASE_WARN_MARGIN: Duration = Duration::from_secs(60);
/// Minimum interval between repeated identical stderr trap alerts per worker.
const TRAP_DEDUP_WINDOW: Duration = Duration::from_secs(10);

/// Control commands delivered to a worker's event-driven watchdog task.
pub enum WatchdogCommand {
    Heartbeat {
        note: Option<String>,
        lease_expires_at: Option<String>,
    },
    Kill {
        force: bool,
        reason: Option<String>,
        reply: oneshot::Sender<()>,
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
        event
    }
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
    let mut last_trap: Option<(EventKind, Instant)> = None;
    let mut killed_by_supervisor: Option<(Option<String>, Option<oneshot::Sender<()>>)> = None;
    let mut hit_hard_timeout = false;

    let exit_status = loop {
        tokio::select! {
            status = process.wait() => {
                break status;
            }
            maybe_line = line_rx.recv() => {
                let Some(captured) = maybe_line else {
                    // Both pipes closed; keep waiting for process exit without re-entering this arm.
                    // Wait directly on exit, commands, and hard timeout.
                    let status = wait_after_pipes_closed(
                        &mut process,
                        &mut cmd_rx,
                        &mut hard_timeout_sleep,
                        &mut killed_by_supervisor,
                        &mut hit_hard_timeout,
                    ).await;
                    break status;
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
                    Some(WatchdogCommand::Heartbeat { note, lease_expires_at }) => {
                        let now = now_rfc3339();
                        {
                            let mut guard = ctx.state.lock().expect("state store lock");
                            if let Some(worker) = guard.worker_mut(&worker_id) {
                                worker.last_activity_at = now;
                                if let Some(n) = note {
                                    worker.last_note = Some(redact_secrets(&n));
                                }
                                if let Some(ref exp) = lease_expires_at {
                                    worker.lease_expires_at = Some(exp.clone());
                                }
                                if matches!(worker.health, WorkerHealth::StallWarn | WorkerHealth::Stalled) {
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
                    }
                    Some(WatchdogCommand::Kill { force, reason, reply }) => {
                        let status = if force {
                            process.terminate_force().await
                        } else {
                            process.terminate_graceful(DEFAULT_KILL_GRACE).await
                        };
                        killed_by_supervisor = Some((reason, Some(reply)));
                        break status;
                    }
                    Some(WatchdogCommand::DetachOnShutdown) | None => {
                        let status = process.terminate_graceful(DEFAULT_KILL_GRACE).await;
                        killed_by_supervisor = Some((Some(String::from("daemon shutdown")), None));
                        break status;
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
                hit_hard_timeout = true;
                let status = process.terminate_graceful(DEFAULT_KILL_GRACE).await;
                break status;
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
    };

    // Drain any buffered lines already queued before exit and run trap classification on them too.
    while let Ok(captured) = line_rx.try_recv() {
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
    }

    let exit_code = exit_status.as_ref().ok().and_then(|s| s.code());
    let succeeded = exit_status.as_ref().is_ok_and(|s| s.success());
    let finished_at = now_rfc3339();

    let (final_state, severity, kind, summary) = if let Some((reason, reply)) = killed_by_supervisor
    {
        let reason_text = reason.unwrap_or_else(|| String::from("requested by operator"));
        if let Some(tx) = reply {
            let _ = tx.send(());
        }
        (
            WorkerState::Killed,
            EventSeverity::Warn,
            EventKind::WorkerKilled,
            format!("Worker {worker_id} ({engine}) was killed ({reason_text})."),
        )
    } else if hit_hard_timeout {
        let secs = timings.hard_timeout.map_or(0, |d| d.as_secs());
        (
            WorkerState::TimedOut,
            EventSeverity::Error,
            EventKind::WorkerTimeout,
            format!(
                "Worker {worker_id} ({engine}) exceeded hard timeout ({secs}s) and was terminated."
            ),
        )
    } else if succeeded {
        (
            WorkerState::Succeeded,
            EventSeverity::Info,
            EventKind::WorkerExited,
            format!("Worker {worker_id} ({engine}) exited cleanly (code 0)."),
        )
    } else {
        (
            WorkerState::Failed,
            EventSeverity::Error,
            EventKind::WorkerExited,
            format!(
                "Worker {worker_id} ({engine}) exited with non-zero status ({}).",
                exit_code.map_or_else(|| String::from("signal"), |c| c.to_string())
            ),
        )
    };

    {
        let mut guard = ctx.state.lock().expect("state store lock");
        if let Some(worker) = guard.worker_mut(&worker_id) {
            worker.state = final_state;
            worker.health = WorkerHealth::Finished;
            worker.finished_at = Some(finished_at);
            worker.exit_code = exit_code;
        }
    }

    ctx.emit(
        project_id,
        Some(worker_id.clone()),
        Some(task),
        severity,
        kind,
        None,
        summary,
        if final_state == WorkerState::Failed {
            Some(format!(
                "Inspect output via `oah supervisor inspect {worker_id}`."
            ))
        } else {
            None
        },
        json!({
            "pid": pid,
            "origin": "managed",
            "exit_code": exit_code,
            "state": final_state,
        }),
    );

    on_finish(&worker_id);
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

async fn wait_after_pipes_closed(
    process: &mut ManagedProcess,
    cmd_rx: &mut mpsc::Receiver<WatchdogCommand>,
    hard_timeout_sleep: &mut Option<Pin<Box<Sleep>>>,
    killed_by_supervisor: &mut Option<(Option<String>, Option<oneshot::Sender<()>>)>,
    hit_hard_timeout: &mut bool,
) -> std::io::Result<std::process::ExitStatus> {
    loop {
        tokio::select! {
            status = process.wait() => return status,
            maybe_cmd = cmd_rx.recv() => {
                match maybe_cmd {
                    Some(WatchdogCommand::Kill { force, reason, reply }) => {
                        let status = if force {
                            process.terminate_force().await
                        } else {
                            process.terminate_graceful(DEFAULT_KILL_GRACE).await
                        };
                        *killed_by_supervisor = Some((reason, Some(reply)));
                        return status;
                    }
                    Some(WatchdogCommand::DetachOnShutdown) | None => {
                        let status = process.terminate_graceful(DEFAULT_KILL_GRACE).await;
                        *killed_by_supervisor = Some((Some(String::from("daemon shutdown")), None));
                        return status;
                    }
                    Some(WatchdogCommand::Heartbeat { .. }) => {}
                }
            }
            _ = poll_opt_sleep(hard_timeout_sleep), if hard_timeout_sleep.is_some() => {
                *hit_hard_timeout = true;
                return process.terminate_graceful(DEFAULT_KILL_GRACE).await;
            }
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
                    Some(WatchdogCommand::Heartbeat { note, lease_expires_at }) => {
                        let now = now_rfc3339();
                        {
                            let mut guard = ctx.state.lock().expect("state store lock");
                            if let Some(worker) = guard.worker_mut(&worker_id) {
                                worker.last_activity_at = now;
                                if let Some(n) = note {
                                    worker.last_note = Some(redact_secrets(&n));
                                }
                                if let Some(ref exp) = lease_expires_at {
                                    worker.lease_expires_at = Some(exp.clone());
                                }
                                if matches!(worker.health, WorkerHealth::StallWarn | WorkerHealth::Stalled) {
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
                    }
                    Some(WatchdogCommand::Kill { reason, reply, .. }) => {
                        {
                            let mut guard = ctx.state.lock().expect("state store lock");
                            if let Some(worker) = guard.worker_mut(&worker_id) {
                                worker.state = WorkerState::Killed;
                                worker.health = WorkerHealth::Finished;
                                worker.finished_at = Some(now_rfc3339());
                            }
                        }
                        let reason_text = reason.unwrap_or_else(|| String::from("revoked by operator"));
                        ctx.emit(
                            project_id,
                            Some(worker_id.clone()),
                            Some(task),
                            EventSeverity::Warn,
                            EventKind::WorkerKilled,
                            None,
                            format!("External worker {worker_id} ({engine}) marked terminated ({reason_text})."),
                            None,
                            json!({ "pid": pid, "origin": "external" }),
                        );
                        let _ = reply.send(());
                        break;
                    }
                    Some(WatchdogCommand::DetachOnShutdown) | None => {
                        break;
                    }
                }
            }
            _ = poll_opt_sleep(&mut stall_warn_sleep), if stall_warn_sleep.is_some() && !warned_stall => {
                warned_stall = true;
                if pid > 0 && !ipc::is_process_alive(pid, pid_started_at) {
                    {
                        let mut guard = ctx.state.lock().expect("state store lock");
                        if let Some(worker) = guard.worker_mut(&worker_id) {
                            worker.state = WorkerState::DetachedOnShutdown;
                            worker.health = WorkerHealth::Finished;
                            worker.finished_at = Some(now_rfc3339());
                        }
                    }
                    ctx.emit(
                        project_id,
                        Some(worker_id.clone()),
                        Some(task),
                        EventSeverity::Info,
                        EventKind::WorkerDetached,
                        None,
                        format!("External worker {worker_id} (pid {pid}) is no longer running."),
                        None,
                        json!({ "pid": pid, "origin": "external" }),
                    );
                    break;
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

    on_finish(&worker_id);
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
}
