// Supervisor 상태 저장소: daemon.json·state.json 을 원자적으로 기록하고 events.jsonl 을 8 MiB·2세그먼트 한도로 회전한다.
//! Atomic state persistence (`daemon.json`, `state.json`), bounded size-rotated `events.jsonl`
//! (`8 MiB`, 2 rotated segments), and `0o700` private state directory enforcement (§3.1).

use super::SupervisorError;
use super::protocol::{
    DaemonMetadata, EventKind, EventSeverity, OutputLine, SupervisorEvent, WorkerDetail,
    WorkerHealth, WorkerOrigin, WorkerState, WorkerSummary,
};
use crate::fsx;
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

/// Maximum size of active `events.jsonl` before rotating (8 MiB, §3.1).
pub const DEFAULT_EVENT_LOG_MAX_BYTES: u64 = 8 * 1024 * 1024;
/// Number of rotated segments kept alongside `events.jsonl` (`events.jsonl.1`, `events.jsonl.2`).
pub const DEFAULT_EVENT_LOG_SEGMENTS: usize = 2;
/// Maximum output lines retained in memory per worker (§8.1).
pub const WORKER_TAIL_CAPACITY: usize = 256;
/// Maximum recent events kept in memory for instant status/events queries.
pub const IN_MEMORY_EVENT_CAPACITY: usize = 2048;
/// Maximum workers retained in state (active workers are never evicted; oldest finished workers pruned).
pub const MAX_RETAINED_WORKERS: usize = 256;

/// On-disk layout of `$OAH_HOME/supervisor/` (or isolated subdir).
#[derive(Debug, Clone)]
pub struct StatePaths {
    pub dir: PathBuf,
    pub daemon_lock_target: PathBuf,
    pub start_lock_target: PathBuf,
    pub daemon_json: PathBuf,
    pub state_json: PathBuf,
    pub events_jsonl: PathBuf,
    pub daemon_log: PathBuf,
}

impl StatePaths {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            daemon_lock_target: dir.join("daemon"),
            start_lock_target: dir.join("start"),
            daemon_json: dir.join("daemon.json"),
            state_json: dir.join("state.json"),
            events_jsonl: dir.join("events.jsonl"),
            daemon_log: dir.join("daemon.log"),
            dir,
        }
    }

    /// Creates the supervisor state directory with owner-only permissions (`0o700` on Unix)
    /// and verifies it is not a symlink and belongs to the current user.
    pub fn ensure_private_dir(&self) -> Result<(), SupervisorError> {
        ensure_private_directory(&self.dir)
    }
}

/// Creates `dir` (and parents) and enforces private `0o700` owner-only permissions on Unix.
pub fn ensure_private_directory(dir: &Path) -> Result<(), SupervisorError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        if let Some(parent) = dir.parent() {
            fs::create_dir_all(parent).map_err(SupervisorError::io)?;
        }
        match fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(SupervisorError::io(err)),
        }
        let meta = fs::symlink_metadata(dir).map_err(SupervisorError::io)?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(SupervisorError::ipc_unauthenticated(format!(
                "supervisor state path {} is not a private directory",
                dir.display()
            )));
        }
        let uid = rustix::process::geteuid().as_raw();
        if meta.uid() != uid {
            return Err(SupervisorError::ipc_unauthenticated(format!(
                "supervisor state directory {} is not owned by the current user",
                dir.display()
            )));
        }
        if meta.mode() & 0o077 != 0 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
                .map_err(SupervisorError::io)?;
            let rechecked = fs::symlink_metadata(dir).map_err(SupervisorError::io)?;
            if rechecked.file_type().is_symlink()
                || !rechecked.is_dir()
                || rechecked.uid() != uid
                || rechecked.mode() & 0o077 != 0
            {
                return Err(SupervisorError::ipc_unauthenticated(format!(
                    "supervisor state directory {} failed 0700 permission verification",
                    dir.display()
                )));
            }
        }
        Ok(())
    }

    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir).map_err(SupervisorError::io)?;
        Ok(())
    }
}

/// Persisted representation of one worker inside `state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerRecord {
    pub worker_id: String,
    pub origin: WorkerOrigin,
    pub multiplexer: String,
    pub external_id: Option<String>,
    pub project_id: Option<String>,
    pub task: String,
    pub engine: String,
    pub role: String,
    pub state: WorkerState,
    pub health: WorkerHealth,
    pub pid: Option<u32>,
    pub pid_started_at: Option<u64>,
    pub cwd: String,
    pub worktree: Option<String>,
    pub scope: Vec<String>,
    pub lease_id: Option<String>,
    pub lease_expires_at: Option<String>,
    pub bundle_digest: Option<String>,
    pub effort: String,
    pub effort_clamped_from: Option<String>,
    pub started_at: String,
    pub last_activity_at: String,
    pub finished_at: Option<String>,
    pub exit_code: Option<i32>,
    pub last_note: Option<String>,
    pub alerts_count: usize,
    #[serde(default)]
    pub tail: VecDeque<OutputLine>,
}

impl WorkerRecord {
    pub fn push_output(&mut self, line: OutputLine) {
        if self.tail.len() >= WORKER_TAIL_CAPACITY {
            self.tail.pop_front();
        }
        self.tail.push_back(line);
    }

    pub fn summary(&self, tail_lines: usize) -> WorkerSummary {
        let take = tail_lines.min(self.tail.len());
        let start = self.tail.len().saturating_sub(take);
        let tail = self.tail.iter().skip(start).cloned().collect();
        WorkerSummary {
            worker_id: self.worker_id.clone(),
            origin: self.origin,
            multiplexer: self.multiplexer.clone(),
            external_id: self.external_id.clone(),
            project_id: self.project_id.clone(),
            task: self.task.clone(),
            engine: self.engine.clone(),
            role: self.role.clone(),
            state: self.state,
            health: self.health,
            pid: self.pid,
            started_at: self.started_at.clone(),
            last_activity_at: self.last_activity_at.clone(),
            finished_at: self.finished_at.clone(),
            exit_code: self.exit_code,
            lease_id: self.lease_id.clone(),
            lease_expires_at: self.lease_expires_at.clone(),
            bundle_digest: self.bundle_digest.clone(),
            effort: self.effort.clone(),
            effort_clamped_from: self.effort_clamped_from.clone(),
            alerts_count: self.alerts_count,
            tail,
        }
    }

    pub fn detail(&self, tail_lines: usize, alerts: Vec<SupervisorEvent>) -> WorkerDetail {
        WorkerDetail {
            summary: self.summary(tail_lines),
            cwd: self.cwd.clone(),
            worktree: self.worktree.clone(),
            scope: self.scope.clone(),
            last_note: self.last_note.clone(),
            alerts,
        }
    }
}

/// Snapshot persisted atomically to `$OAH_HOME/supervisor/state.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedState {
    pub version: u32,
    pub next_seq: u64,
    #[serde(default)]
    pub acked_seqs: BTreeSet<u64>,
    #[serde(default)]
    pub workers: Vec<WorkerRecord>,
}

impl Default for PersistedState {
    fn default() -> Self {
        Self {
            version: 1,
            next_seq: 1,
            acked_seqs: BTreeSet::new(),
            workers: Vec::new(),
        }
    }
}

/// Bounded append-only JSONL event log with size-based rotation (`8 MiB`, 2 rotated segments).
#[derive(Debug, Clone)]
pub struct EventLog {
    path: PathBuf,
    max_bytes: u64,
    max_segments: usize,
}

impl EventLog {
    pub fn new(path: PathBuf) -> Self {
        Self::with_limits(
            path,
            DEFAULT_EVENT_LOG_MAX_BYTES,
            DEFAULT_EVENT_LOG_SEGMENTS,
        )
    }

    pub fn with_limits(path: PathBuf, max_bytes: u64, max_segments: usize) -> Self {
        Self {
            path,
            max_bytes: max_bytes.max(1024),
            max_segments,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn append(&self, event: &SupervisorEvent) -> Result<(), SupervisorError> {
        let mut line =
            serde_json::to_vec(event).map_err(|err| SupervisorError::io(io::Error::other(err)))?;
        line.push(b'\n');

        let current_len = match fs::symlink_metadata(&self.path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(SupervisorError::ipc_unauthenticated(format!(
                        "event log path {} is not a regular file",
                        self.path.display()
                    )));
                }
                meta.len()
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => 0,
            Err(err) => return Err(SupervisorError::io(err)),
        };

        if current_len > 0 && current_len.saturating_add(line.len() as u64) > self.max_bytes {
            self.rotate()?;
        }

        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = opts.open(&self.path).map_err(SupervisorError::io)?;
        file.write_all(&line).map_err(SupervisorError::io)?;
        file.flush().map_err(SupervisorError::io)?;
        Ok(())
    }

    fn rotate(&self) -> Result<(), SupervisorError> {
        if self.max_segments == 0 {
            let _ = fs::remove_file(&self.path);
            return Ok(());
        }
        let oldest = self.segment_path(self.max_segments);
        if oldest.exists() {
            let _ = fs::remove_file(&oldest);
        }
        for idx in (1..self.max_segments).rev() {
            let from = self.segment_path(idx);
            let to = self.segment_path(idx + 1);
            if from.exists() {
                fs::rename(&from, &to).map_err(SupervisorError::io)?;
            }
        }
        if self.path.exists() {
            fs::rename(&self.path, self.segment_path(1)).map_err(SupervisorError::io)?;
        }
        Ok(())
    }

    pub fn segment_path(&self, index: usize) -> PathBuf {
        let mut os = self.path.as_os_str().to_os_string();
        os.push(format!(".{index}"));
        PathBuf::from(os)
    }

    /// Reads recent events (oldest first) from rotated segments and the active log, up to `limit`.
    pub fn load_recent(&self, limit: usize) -> Vec<SupervisorEvent> {
        let mut buf = VecDeque::with_capacity(limit.min(IN_MEMORY_EVENT_CAPACITY));
        let mut paths = Vec::with_capacity(self.max_segments + 1);
        for idx in (1..=self.max_segments).rev() {
            paths.push(self.segment_path(idx));
        }
        paths.push(self.path.clone());

        for path in paths {
            let Ok((file, _)) = fsx::open_regular(&path) else {
                continue;
            };
            let reader = BufReader::new(file);
            for line in reader.lines().map_while(Result::ok) {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(event) = serde_json::from_str::<SupervisorEvent>(trimmed) {
                    if buf.len() >= limit {
                        buf.pop_front();
                    }
                    buf.push_back(event);
                }
            }
        }
        buf.into_iter().collect()
    }
}

/// Writes `daemon.json` atomically with private permissions (`0o600` on Unix).
pub fn write_daemon_metadata(path: &Path, meta: &DaemonMetadata) -> Result<(), SupervisorError> {
    let bytes = serde_json::to_vec_pretty(meta)
        .map_err(|err| SupervisorError::io(io::Error::other(err)))?;
    fsx::write_private_atomic(path, &bytes)?;
    Ok(())
}

/// Reads `daemon.json` if present and valid; returns `None` if missing or unreadable/corrupt.
pub fn read_daemon_metadata(path: &Path) -> Option<DaemonMetadata> {
    let (bytes, _) = fsx::read_regular_optional(path).ok().flatten()?;
    serde_json::from_slice(&bytes).ok()
}

/// In-memory Supervisor state synchronized with `state.json` and `events.jsonl`.
#[derive(Debug)]
pub struct StateStore {
    paths: StatePaths,
    event_log: EventLog,
    next_seq: u64,
    acked_seqs: BTreeSet<u64>,
    workers: BTreeMap<String, WorkerRecord>,
    events: VecDeque<SupervisorEvent>,
}

impl StateStore {
    pub fn load(paths: StatePaths) -> Result<Self, SupervisorError> {
        paths.ensure_private_dir()?;
        let event_log = EventLog::new(paths.events_jsonl.clone());
        let persisted = match fsx::read_regular_optional(&paths.state_json) {
            Ok(Some((bytes, _))) => {
                serde_json::from_slice::<PersistedState>(&bytes).unwrap_or_default()
            }
            _ => PersistedState::default(),
        };
        let mut events: VecDeque<SupervisorEvent> = event_log
            .load_recent(IN_MEMORY_EVENT_CAPACITY)
            .into_iter()
            .collect();
        let max_event_seq = events.back().map_or(0, |e| e.seq);
        let next_seq = persisted
            .next_seq
            .max(max_event_seq.saturating_add(1))
            .max(1);
        for event in &mut events {
            if persisted.acked_seqs.contains(&event.seq) {
                event.acked = true;
            }
        }
        let mut workers = BTreeMap::new();
        let now = now_rfc3339();
        for mut record in persisted.workers {
            // Any worker left in Starting/Running from a previous crashed daemon is no longer
            // backed by a live watchdog task in this daemon; transition it cleanly on recovery.
            if record.state.is_active() {
                match record.origin {
                    WorkerOrigin::Managed => {
                        record.state = WorkerState::Failed;
                        record.health = WorkerHealth::Finished;
                        record.finished_at = Some(now.clone());
                        record.last_note =
                            Some(String::from("Marked failed after daemon restart recovery."));
                    }
                    WorkerOrigin::External => {
                        record.state = WorkerState::DetachedOnShutdown;
                        record.health = WorkerHealth::Finished;
                        record.finished_at = Some(now.clone());
                        record.last_note =
                            Some(String::from("Detached after daemon restart recovery."));
                    }
                }
            }
            workers.insert(record.worker_id.clone(), record);
        }
        Ok(Self {
            paths,
            event_log,
            next_seq,
            acked_seqs: persisted.acked_seqs,
            workers,
            events,
        })
    }

    pub fn flush(&self) -> Result<(), SupervisorError> {
        let snapshot = PersistedState {
            version: 1,
            next_seq: self.next_seq,
            acked_seqs: self.acked_seqs.clone(),
            workers: self.workers.values().cloned().collect(),
        };
        let bytes = serde_json::to_vec_pretty(&snapshot)
            .map_err(|err| SupervisorError::io(io::Error::other(err)))?;
        fsx::write_private_atomic(&self.paths.state_json, &bytes)?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_event(
        &mut self,
        project_id: Option<String>,
        worker_id: Option<String>,
        task: Option<String>,
        severity: EventSeverity,
        kind: EventKind,
        code: Option<&str>,
        summary: impl Into<String>,
        recommended_action: Option<String>,
        details: JsonValue,
    ) -> SupervisorEvent {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let event = SupervisorEvent {
            seq,
            ts: now_rfc3339(),
            project_id,
            worker_id: worker_id.clone(),
            task,
            severity,
            kind,
            code: code.map(ToOwned::to_owned),
            summary: redact_secrets(&summary.into()),
            recommended_action,
            details,
            acked: false,
        };
        if severity >= EventSeverity::Warn
            && let Some(ref wid) = worker_id
            && let Some(worker) = self.workers.get_mut(wid)
        {
            worker.alerts_count = worker.alerts_count.saturating_add(1);
        }
        let _ = self.event_log.append(&event);
        if self.events.len() >= IN_MEMORY_EVENT_CAPACITY {
            self.events.pop_front();
        }
        self.events.push_back(event.clone());
        event
    }

    /// Transactionally marks a worker terminal, durably flushes `state.json`, and only then
    /// records the terminal event. On `flush()` failure, all in-memory worker and sequence
    /// mutations are rolled back verbatim so the worker remains non-terminal.
    #[allow(clippy::too_many_arguments)]
    pub fn commit_worker_finish(
        &mut self,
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
        details: JsonValue,
    ) -> Result<Option<(SupervisorEvent, WorkerSummary)>, SupervisorError> {
        let Some(prev_worker) = self.workers.get(worker_id).cloned() else {
            return Ok(None);
        };
        let prev_next_seq = self.next_seq;
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);

        let event = SupervisorEvent {
            seq,
            ts: now_rfc3339(),
            project_id,
            worker_id: Some(worker_id.to_string()),
            task,
            severity,
            kind,
            code: code.map(ToOwned::to_owned),
            summary: redact_secrets(&summary.into()),
            recommended_action,
            details,
            acked: false,
        };

        if let Some(worker) = self.workers.get_mut(worker_id) {
            worker.state = final_state;
            worker.health = WorkerHealth::Finished;
            worker.finished_at = Some(finished_at);
            worker.exit_code = exit_code;
            if severity >= EventSeverity::Warn {
                worker.alerts_count = worker.alerts_count.saturating_add(1);
            }
        }

        if let Err(err) = self.flush() {
            self.workers.insert(worker_id.to_string(), prev_worker);
            self.next_seq = prev_next_seq;
            return Err(err);
        }

        let _ = self.event_log.append(&event);
        if self.events.len() >= IN_MEMORY_EVENT_CAPACITY {
            self.events.pop_front();
        }
        self.events.push_back(event.clone());
        let worker_summary = self.workers.get(worker_id).map(|w| w.summary(0));
        Ok(worker_summary.map(|ws| (event, ws)))
    }

    pub fn insert_worker(&mut self, record: WorkerRecord) {
        self.workers.insert(record.worker_id.clone(), record);
        self.prune_finished_workers();
    }

    pub fn remove_worker(&mut self, worker_id: &str) -> Option<WorkerRecord> {
        self.workers.remove(worker_id)
    }

    pub fn find_active_for_task(
        &self,
        project_id: Option<&str>,
        task: &str,
    ) -> Option<&WorkerRecord> {
        self.workers.values().find(|w| {
            w.state.is_active() && w.project_id.as_deref() == project_id && w.task == task
        })
    }

    pub fn active_lease_placeholder_ids(
        &self,
        project_id: Option<&str>,
        task: &str,
    ) -> Vec<String> {
        self.workers
            .values()
            .filter(|w| {
                w.state.is_active()
                    && w.origin == WorkerOrigin::External
                    && w.pid.is_none()
                    && w.project_id.as_deref() == project_id
                    && w.task == task
                    && w.external_id
                        .as_deref()
                        .is_some_and(|id| id.starts_with("lease:"))
            })
            .map(|w| w.worker_id.clone())
            .collect()
    }

    pub fn worker(&self, worker_id: &str) -> Option<&WorkerRecord> {
        self.workers.get(worker_id)
    }

    pub fn worker_mut(&mut self, worker_id: &str) -> Option<&mut WorkerRecord> {
        self.workers.get_mut(worker_id)
    }

    pub fn active_counts(&self) -> (usize, usize) {
        let mut managed = 0usize;
        let mut external = 0usize;
        for w in self.workers.values() {
            if w.state.is_active() {
                match w.origin {
                    WorkerOrigin::Managed => managed += 1,
                    WorkerOrigin::External => external += 1,
                }
            }
        }
        (managed, external)
    }

    pub fn active_managed_worker_ids(&self) -> Vec<String> {
        self.workers
            .values()
            .filter(|w| w.origin == WorkerOrigin::Managed && w.state.is_active())
            .map(|w| w.worker_id.clone())
            .collect()
    }

    pub fn detach_active_external_workers(&mut self) -> Vec<String> {
        let now = now_rfc3339();
        let mut detached = Vec::new();
        for w in self.workers.values_mut() {
            if w.origin == WorkerOrigin::External && w.state.is_active() {
                w.state = WorkerState::DetachedOnShutdown;
                w.health = WorkerHealth::Finished;
                w.finished_at = Some(now.clone());
                detached.push(w.worker_id.clone());
            }
        }
        detached
    }

    pub fn list_summaries(
        &self,
        project_id: Option<&str>,
        tail_lines: usize,
    ) -> Vec<WorkerSummary> {
        self.workers
            .values()
            .filter(|w| project_id.is_none_or(|p| w.project_id.as_deref() == Some(p)))
            .map(|w| w.summary(tail_lines))
            .collect()
    }

    pub fn inspect(&self, worker_id: &str, tail_lines: usize) -> Option<WorkerDetail> {
        let worker = self.workers.get(worker_id)?;
        let alerts = self
            .events
            .iter()
            .filter(|e| {
                e.worker_id.as_deref() == Some(worker_id) && e.severity >= EventSeverity::Warn
            })
            .cloned()
            .collect();
        Some(worker.detail(tail_lines, alerts))
    }

    pub fn query_events(
        &self,
        since_seq: u64,
        limit: usize,
        worker_id: Option<&str>,
        project_id: Option<&str>,
        min_severity: Option<EventSeverity>,
    ) -> Vec<SupervisorEvent> {
        let min_sev = min_severity.unwrap_or(EventSeverity::Info);
        let matched: Vec<SupervisorEvent> = self
            .events
            .iter()
            .filter(|e| {
                e.seq > since_seq
                    && e.severity >= min_sev
                    && worker_id.is_none_or(|w| e.worker_id.as_deref() == Some(w))
                    && project_id.is_none_or(|p| e.project_id.as_deref() == Some(p))
            })
            .cloned()
            .collect();
        if matched.len() > limit {
            matched[matched.len() - limit..].to_vec()
        } else {
            matched
        }
    }

    pub fn recent_alerts(&self, project_id: Option<&str>, limit: usize) -> Vec<SupervisorEvent> {
        self.query_events(0, limit, None, project_id, Some(EventSeverity::Warn))
    }

    pub fn ack_alert(&mut self, seq: u64) -> bool {
        let mut found = false;
        for event in &mut self.events {
            if event.seq == seq {
                event.acked = true;
                found = true;
                break;
            }
        }
        if found {
            self.acked_seqs.insert(seq);
            while self.acked_seqs.len() > IN_MEMORY_EVENT_CAPACITY {
                if let Some(&first) = self.acked_seqs.first() {
                    self.acked_seqs.remove(&first);
                } else {
                    break;
                }
            }
        }
        found
    }

    pub fn last_seq(&self) -> u64 {
        self.next_seq.saturating_sub(1)
    }

    fn prune_finished_workers(&mut self) {
        if self.workers.len() <= MAX_RETAINED_WORKERS {
            return;
        }
        let mut finished: Vec<(String, String)> = self
            .workers
            .values()
            .filter(|w| w.state.is_terminal())
            .map(|w| (w.started_at.clone(), w.worker_id.clone()))
            .collect();
        finished.sort();
        let excess = self.workers.len().saturating_sub(MAX_RETAINED_WORKERS);
        for (_, id) in finished.into_iter().take(excess) {
            self.workers.remove(&id);
        }
    }
}

/// Formats current UTC timestamp as RFC-3339 (`2026-12-18T00:00:00Z`).
pub fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Redacts common secret/token shapes before text is written to `events.jsonl` or `daemon.log` (§10.3 #4).
pub fn redact_secrets(input: &str) -> String {
    use regex::Regex;
    use std::sync::LazyLock;

    static PATTERNS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
        vec![
            (
                Regex::new(r"(?i)(bearer\s+)[A-Za-z0-9._~+/=-]{8,}").expect("bearer regex"),
                "${1}[REDACTED]",
            ),
            (
                Regex::new(r"\b(sk-[A-Za-z0-9_-]{12,}|AIza[0-9A-Za-z_-]{20,}|gh[pousr]_[A-Za-z0-9]{16,})\b")
                    .expect("token prefix regex"),
                "[REDACTED]",
            ),
            (
                Regex::new(r"(?i)\b([A-Z0-9_]*(?:API_KEY|SECRET|TOKEN|PASSWORD)\s*=\s*)([^\s'&;]+)")
                    .expect("kv secret regex"),
                "${1}[REDACTED]",
            ),
        ]
    });

    let mut out = input.to_string();
    for (regex, replacement) in PATTERNS.iter() {
        out = regex.replace_all(&out, *replacement).into_owned();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_log_rotates_and_keeps_two_segments() {
        let dir = tempfile::tempdir().unwrap();
        let log = EventLog::with_limits(dir.path().join("events.jsonl"), 1024, 2);
        for seq in 1..=40u64 {
            let ev = SupervisorEvent {
                seq,
                ts: now_rfc3339(),
                project_id: Some("proj1".into()),
                worker_id: Some("wrk_1".into()),
                task: Some("T1".into()),
                severity: EventSeverity::Info,
                kind: EventKind::WorkerHeartbeat,
                code: None,
                summary: format!("heartbeat payload {:0>80}", seq),
                recommended_action: None,
                details: JsonValue::Null,
                acked: false,
            };
            log.append(&ev).unwrap();
        }
        assert!(log.path().exists());
        assert!(log.segment_path(1).exists());
        assert!(log.segment_path(2).exists());
        assert!(!log.segment_path(3).exists());

        let loaded = log.load_recent(100);
        assert!(!loaded.is_empty());
        assert_eq!(loaded.last().unwrap().seq, 40);
    }

    #[cfg(unix)]
    #[test]
    fn state_directory_enforces_0700_permissions() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let sup_dir = dir.path().join("supervisor");
        ensure_private_directory(&sup_dir).unwrap();
        let mode = fs::symlink_metadata(&sup_dir).unwrap().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn secret_redaction_strips_tokens_and_keys() {
        // Assemble synthetic test tokens from fragments so static privacy scanners never see a literal key shape.
        let fake_bearer = format!("{}1234567890", "abcdef");
        let fake_token = format!("{}-{}{}", "sk", "1234567890", "abcdef1234");
        let env_name = format!("SAMPLE_{}{}", "API_", "KEY");
        let input = format!("Authorization: Bearer {fake_bearer} {env_name}={fake_token}");
        let redacted = redact_secrets(&input);
        assert!(!redacted.contains(&fake_bearer));
        assert!(!redacted.contains(&fake_token));
        assert!(redacted.contains("[REDACTED]"));
    }
}
