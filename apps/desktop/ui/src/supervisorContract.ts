// 한국어: OAH v1.9.0 Supervisor 데스크톱 IPC 계약 DTO — crates/oah-core/src/supervisor/protocol.rs 와 1:1 대응한다.

export type SupervisorDaemonState = "running" | "stopped" | "disabled";

export type WorkerOrigin = "managed" | "external";

export type WorkerState =
  | "starting"
  | "running"
  | "succeeded"
  | "failed"
  | "killed"
  | "timed_out"
  | "detached_on_shutdown";

export type WorkerHealth = "healthy" | "stall_warn" | "stalled" | "alert" | "finished";

export type OutputStream = "stdout" | "stderr";

export interface OutputLine {
  readonly stream: OutputStream;
  readonly ts: string;
  readonly text: string;
}

export type EventSeverity = "info" | "warn" | "error" | "critical";

export type EventKind =
  | "daemon_started"
  | "daemon_draining"
  | "worker_spawned"
  | "worker_checked_in"
  | "worker_heartbeat"
  | "worker_exited"
  | "worker_killed"
  | "worker_detached"
  | "worker_stderr_trap"
  | "worker_stalled_warn"
  | "worker_stalled"
  | "worker_timeout"
  | "worker_auth_error"
  | "worker_rate_limited"
  | "lease_expiring"
  | "lease_expired"
  | "scope_violation"
  | "rules_drift"
  | "effort_clamped"
  | "policy_violation"
  | "evidence_failed"
  | "evidence_passed";

export interface DaemonInfo {
  readonly pid: number;
  readonly pid_started_at: number;
  readonly started_at: string;
  readonly uptime_secs: number;
  readonly oah_version: string;
  readonly binary_sha256: string;
  readonly generation: number;
  readonly endpoint: string;
  readonly protocol_version: number;
  readonly scope_key: string;
  readonly active_managed_workers: number;
  readonly active_checked_in_workers: number;
  readonly active_subscribers: number;
  readonly idle_shutdown_secs: number;
  readonly version_drift: boolean;
}

export interface WorkerSummary {
  readonly worker_id: string;
  readonly origin: WorkerOrigin;
  readonly multiplexer: string;
  readonly external_id: string | null;
  readonly project_id: string | null;
  readonly task: string;
  readonly engine: string;
  readonly role: string;
  readonly state: WorkerState;
  readonly health: WorkerHealth;
  readonly pid: number | null;
  readonly started_at: string;
  readonly last_activity_at: string;
  readonly finished_at: string | null;
  readonly exit_code: number | null;
  readonly lease_id: string | null;
  readonly lease_expires_at: string | null;
  readonly bundle_digest: string | null;
  readonly effort: string;
  readonly effort_clamped_from: string | null;
  readonly alerts_count: number;
  readonly tail: readonly OutputLine[];
}

export interface SupervisorEvent {
  readonly seq: number;
  readonly ts: string;
  readonly project_id: string | null;
  readonly worker_id: string | null;
  readonly task: string | null;
  readonly severity: EventSeverity;
  readonly kind: EventKind;
  readonly code: string | null;
  readonly summary: string;
  readonly recommended_action: string | null;
  readonly details: unknown;
  readonly acked: boolean;
}

export interface WorkerDetail {
  readonly summary: WorkerSummary;
  readonly cwd: string;
  readonly worktree: string | null;
  readonly scope: readonly string[];
  readonly last_note: string | null;
  readonly alerts: readonly SupervisorEvent[];
}

export interface SupervisorStatusDto {
  readonly state: SupervisorDaemonState;
  readonly disabled_code: string | null;
  readonly disabled_reason: string | null;
  readonly auto_start: boolean;
  readonly idle_shutdown_secs: number;
  readonly project_id?: string | null;
  readonly daemon: DaemonInfo | null;
  readonly workers: readonly WorkerSummary[];
  readonly recent_alerts: readonly SupervisorEvent[];
}

export interface EventsBatch {
  readonly next_seq: number;
  readonly timed_out: boolean;
  readonly events: readonly SupervisorEvent[];
}

export interface SupervisorAckDto {
  readonly seq: number;
  readonly acked: boolean;
}

export interface SupervisorStopDto {
  readonly stopped: boolean;
  readonly draining: boolean;
  readonly active_workers: number;
}

export interface SupervisorStatusReq {
  readonly project_id?: string | null;
  readonly include_tail_lines?: number | null;
}

export interface SupervisorEventsReq {
  readonly since_seq?: number | null;
  readonly limit?: number | null;
  readonly worker_id?: string | null;
  readonly project_id?: string | null;
  readonly min_severity?: EventSeverity | null;
}

export interface SupervisorInspectReq {
  readonly worker_id: string;
  readonly tail_lines?: number | null;
}

export interface SupervisorKillReq {
  readonly worker_id: string;
  readonly force?: boolean;
  readonly reason?: string | null;
  readonly project_id?: string | null;
}

export interface SupervisorAckReq {
  readonly seq: number;
}

export interface SupervisorStopReq {
  readonly force?: boolean;
  readonly if_idle?: boolean;
  readonly reason?: string | null;
}

export function isWorkerActive(state: WorkerState): boolean {
  return state === "starting" || state === "running";
}

export function isAlertSeverity(severity: EventSeverity): boolean {
  return severity === "warn" || severity === "error" || severity === "critical";
}
