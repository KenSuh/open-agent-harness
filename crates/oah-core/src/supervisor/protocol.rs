// Supervisor IPC 와이어 스키마: 길이 접두사 UTF-8 JSON 프레임과 엄격한 DTO(deny_unknown_fields)를 정의한다.
//! Wire DTOs for Supervisor local IPC (4-byte little-endian length prefix + UTF-8 JSON,
//! `#[serde(deny_unknown_fields)]` per §10.2) and structured Watchdog events (§8.2).

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::collections::BTreeMap;

/// Current local IPC protocol version.
pub const PROTOCOL_VERSION: u32 = 1;
/// Hard ceiling on a single IPC request frame (256 KiB, §10.2).
pub const MAX_IPC_FRAME: u32 = 256 * 1024;
/// Hard ceiling on a single IPC response/event frame (512 KiB, §10.2).
pub const MAX_IPC_REPLY: u32 = 512 * 1024;
/// Maximum tail lines returned in a single status/inspect call.
pub const MAX_TAIL_LINES: usize = 256;

/// Envelope sent from client to Supervisor daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IpcRequest {
    pub protocol_version: u32,
    pub request_id: u64,
    pub op: RequestOp,
}

impl IpcRequest {
    pub fn new(request_id: u64, op: RequestOp) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            request_id,
            op,
        }
    }
}

/// All operations supported by the local Supervisor IPC control plane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "method",
    content = "params",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum RequestOp {
    Ping,
    Status(StatusParams),
    Spawn(SpawnParams),
    Checkin(CheckinParams),
    Heartbeat(HeartbeatParams),
    Events(EventsParams),
    Subscribe(SubscribeParams),
    Inspect(InspectParams),
    Kill(KillParams),
    Stop(StopParams),
    AckAlert(AckAlertParams),
    RecordEvent(RecordEventParams),
    CompleteWorker(CompleteWorkerParams),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusParams {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub include_tail_lines: Option<usize>,
}

/// Parameters to spawn a governed background process tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpawnParams {
    /// Absolute path to the executable (no shell invocation allowed).
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub cwd: String,
    #[serde(default)]
    pub env_overrides: BTreeMap<String, String>,
    #[serde(default)]
    pub project_id: Option<String>,
    pub task: String,
    #[serde(default = "default_engine")]
    pub engine: String,
    #[serde(default = "default_role")]
    pub role: String,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub worktree: Option<String>,
    #[serde(default)]
    pub lease_id: Option<String>,
    #[serde(default)]
    pub lease_expires_at: Option<String>,
    #[serde(default)]
    pub scope: Vec<String>,
    #[serde(default)]
    pub bundle_digest: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub stall_warn_secs: Option<u64>,
    #[serde(default)]
    pub stall_timeout_secs: Option<u64>,
}

/// Parameters for an externally-spawned worker (Orca/tmux/IDE) checking in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckinParams {
    #[serde(default)]
    pub project_id: Option<String>,
    pub task: String,
    #[serde(default = "default_engine")]
    pub engine: String,
    #[serde(default = "default_role")]
    pub role: String,
    #[serde(default = "default_multiplexer")]
    pub multiplexer: String,
    #[serde(default)]
    pub external_id: Option<String>,
    pub pid: u32,
    #[serde(default)]
    pub pid_started_at: Option<u64>,
    pub cwd: String,
    #[serde(default)]
    pub worktree: Option<String>,
    #[serde(default)]
    pub lease_id: Option<String>,
    #[serde(default)]
    pub lease_expires_at: Option<String>,
    #[serde(default)]
    pub scope: Vec<String>,
    #[serde(default)]
    pub bundle_digest: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub stall_warn_secs: Option<u64>,
    #[serde(default)]
    pub stall_timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeartbeatParams {
    pub worker_id: String,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_id: Option<String>,
    #[serde(default)]
    pub lease_expires_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventsParams {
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
    /// If set and > 0, block up to `wait_secs` (clamped to 120s) until a matching event arrives.
    #[serde(default)]
    pub wait_secs: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscribeParams {
    #[serde(default)]
    pub since_seq: Option<u64>,
    #[serde(default)]
    pub worker_id: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub min_severity: Option<EventSeverity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectParams {
    pub worker_id: String,
    #[serde(default)]
    pub tail_lines: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KillParams {
    pub worker_id: String,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StopParams {
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub if_idle: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AckAlertParams {
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordEventParams {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub worker_id: Option<String>,
    #[serde(default)]
    pub task: Option<String>,
    pub severity: EventSeverity,
    pub kind: EventKind,
    #[serde(default)]
    pub code: Option<String>,
    pub summary: String,
    #[serde(default)]
    pub recommended_action: Option<String>,
    #[serde(default)]
    pub details: JsonValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompleteWorkerParams {
    #[serde(default)]
    pub worker_id: Option<String>,
    #[serde(default)]
    pub task: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
}

fn default_engine() -> String {
    String::from("custom")
}

fn default_role() -> String {
    String::from("implementation")
}

fn default_multiplexer() -> String {
    String::from("standalone")
}

/// Envelope sent from Supervisor daemon back to client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IpcResponse {
    pub protocol_version: u32,
    pub request_id: u64,
    pub payload: ResponsePayload,
}

impl IpcResponse {
    pub fn ok(request_id: u64, payload: ResponsePayload) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            request_id,
            payload,
        }
    }

    pub fn err(
        request_id: u64,
        code: impl Into<String>,
        message: impl Into<String>,
        hint: Option<String>,
    ) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            request_id,
            payload: ResponsePayload::Error(IpcError {
                code: code.into(),
                message: message.into(),
                hint,
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum ResponsePayload {
    Pong(DaemonInfo),
    Status(StatusSnapshot),
    Spawned(WorkerSummary),
    CheckedIn(WorkerSummary),
    HeartbeatAck {
        worker_id: String,
        last_activity_at: String,
    },
    Events(EventsBatch),
    StreamItem(StreamItem),
    Inspect(WorkerDetail),
    Killed(WorkerSummary),
    Stopped(StopResult),
    Acked {
        seq: u64,
        acked: bool,
    },
    EventRecorded(SupervisorEvent),
    Completed(WorkerSummary),
    Error(IpcError),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "item",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum StreamItem {
    Event(SupervisorEvent),
    Keepalive { ts: String, last_seq: u64 },
    End { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IpcError {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub hint: Option<String>,
}

/// Runtime metadata persisted to `$OAH_HOME/supervisor/daemon.json` and returned by `Ping`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonMetadata {
    pub pid: u32,
    pub pid_started_at: u64,
    pub started_at: String,
    pub oah_version: String,
    pub binary_sha256: String,
    pub generation: u64,
    pub endpoint: String,
    pub protocol_version: u32,
    pub scope_key: String,
}

/// Summary of the running daemon returned by `Ping` and `Status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonInfo {
    pub pid: u32,
    pub pid_started_at: u64,
    pub started_at: String,
    pub uptime_secs: u64,
    pub oah_version: String,
    pub binary_sha256: String,
    pub generation: u64,
    pub endpoint: String,
    pub protocol_version: u32,
    pub scope_key: String,
    pub active_managed_workers: usize,
    pub active_checked_in_workers: usize,
    pub active_subscribers: usize,
    pub idle_shutdown_secs: u64,
    #[serde(default)]
    pub version_drift: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusSnapshot {
    pub daemon: DaemonInfo,
    pub workers: Vec<WorkerSummary>,
    pub recent_alerts: Vec<SupervisorEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StopResult {
    pub draining: bool,
    pub active_workers: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventsBatch {
    pub next_seq: u64,
    pub timed_out: bool,
    pub events: Vec<SupervisorEvent>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerOrigin {
    Managed,
    External,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerState {
    Starting,
    Running,
    Succeeded,
    Failed,
    Killed,
    TimedOut,
    DetachedOnShutdown,
}

impl WorkerState {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Starting | Self::Running)
    }

    pub fn is_terminal(self) -> bool {
        !self.is_active()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerHealth {
    Healthy,
    StallWarn,
    Stalled,
    Alert,
    Finished,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputStream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputLine {
    pub stream: OutputStream,
    pub ts: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerSummary {
    pub worker_id: String,
    pub origin: WorkerOrigin,
    pub multiplexer: String,
    #[serde(default)]
    pub external_id: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    pub task: String,
    pub engine: String,
    pub role: String,
    pub state: WorkerState,
    pub health: WorkerHealth,
    pub pid: Option<u32>,
    pub started_at: String,
    pub last_activity_at: String,
    #[serde(default)]
    pub finished_at: Option<String>,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub lease_id: Option<String>,
    #[serde(default)]
    pub lease_expires_at: Option<String>,
    #[serde(default)]
    pub bundle_digest: Option<String>,
    pub effort: String,
    #[serde(default)]
    pub effort_clamped_from: Option<String>,
    pub alerts_count: usize,
    #[serde(default)]
    pub tail: Vec<OutputLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerDetail {
    pub summary: WorkerSummary,
    pub cwd: String,
    #[serde(default)]
    pub worktree: Option<String>,
    #[serde(default)]
    pub scope: Vec<String>,
    #[serde(default)]
    pub last_note: Option<String>,
    pub alerts: Vec<SupervisorEvent>,
}

/// Severity levels for structured Supervisor/Watchdog events (§8.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventSeverity {
    Info,
    Warn,
    Error,
    Critical,
}

impl EventSeverity {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "info" => Some(Self::Info),
            "warn" | "warning" => Some(Self::Warn),
            "error" => Some(Self::Error),
            "critical" => Some(Self::Critical),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
            Self::Critical => "critical",
        }
    }
}

/// Canonical `EventKind` values (§8.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    // Lifecycle
    DaemonStarted,
    DaemonDraining,
    WorkerSpawned,
    WorkerCheckedIn,
    WorkerHeartbeat,
    WorkerExited,
    WorkerKilled,
    WorkerDetached,
    // Health & Traps
    WorkerStderrTrap,
    WorkerStalledWarn,
    WorkerStalled,
    WorkerTimeout,
    WorkerAuthError,
    WorkerRateLimited,
    // Governance
    LeaseExpiring,
    LeaseExpired,
    ScopeViolation,
    RulesDrift,
    EffortClamped,
    PolicyViolation,
    EvidenceFailed,
    EvidencePassed,
}

/// Structured Watchdog / Supervisor event appended to `events.jsonl` and pushed to live subscribers (§8.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupervisorEvent {
    pub seq: u64,
    pub ts: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub worker_id: Option<String>,
    #[serde(default)]
    pub task: Option<String>,
    pub severity: EventSeverity,
    pub kind: EventKind,
    #[serde(default)]
    pub code: Option<String>,
    pub summary: String,
    #[serde(default)]
    pub recommended_action: Option<String>,
    #[serde(default)]
    pub details: JsonValue,
    #[serde(default)]
    pub acked: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_fields_are_rejected_by_ipc_request() {
        let raw = r#"{"protocol_version":1,"request_id":1,"op":{"method":"ping"},"extra":true}"#;
        assert!(serde_json::from_str::<IpcRequest>(raw).is_err());
    }

    #[test]
    fn roundtrip_ping_and_events_requests() {
        let req = IpcRequest::new(7, RequestOp::Ping);
        let bytes = serde_json::to_vec(&req).unwrap();
        let decoded: IpcRequest = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded, req);

        let ev = IpcRequest::new(
            8,
            RequestOp::Events(EventsParams {
                since_seq: Some(4),
                limit: Some(10),
                worker_id: Some("wrk_1".into()),
                project_id: None,
                min_severity: Some(EventSeverity::Warn),
                wait_secs: Some(5),
            }),
        );
        let bytes = serde_json::to_vec(&ev).unwrap();
        let decoded: IpcRequest = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded, ev);
    }

    #[test]
    fn severity_ordering_matches_escalation() {
        assert!(EventSeverity::Info < EventSeverity::Warn);
        assert!(EventSeverity::Warn < EventSeverity::Error);
        assert!(EventSeverity::Error < EventSeverity::Critical);
    }
}
