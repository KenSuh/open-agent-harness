// 순수 Rust MCP JSON-RPC 2.0 서버(oah mcp serve): 6개 정본 도구(oah_worker_spawn·status·watch·lease_status·
// rule_bundle·evidence_check)와 비동기 Watchdog notifications/message 푸시, 256 KiB 요청 상한, 안전한 EOF 종료를 구현한다.
//! Transport-agnostic Pure Rust MCP JSON-RPC 2.0 server (`oah mcp serve`, §5).
//!
//! Supports:
//! - Protocol versions `2024-11-05`, `2025-03-26`, `2025-06-18`, `2025-11-25`
//! - `initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call`
//! - Bounded request lines (`MAX_MCP_REQUEST_BYTES = 256 KiB`)
//! - Clean EOF teardown
//! - Async `notifications/message` + `notifications/oah/supervisor_event` push from Supervisor Watchdog
//! - All 6 canonical Supervisor tools with strict schemas (`additionalProperties: false`).

use super::adapters::EngineId;
use super::checkin::{resolve_project_id, spawn_governed_worker};
use super::config::EffectiveSupervisorConfig;
use super::daemon::{connect_authenticated, ensure_started_async, request_once};
use super::evidence::{EvidenceCheckRequest, check_evidence};
use super::inject::{InjectionPlanner, InjectionRequest, load_active_leases};
use super::ipc::{IO_TIMEOUT, STREAM_KEEPALIVE_INTERVAL, read_reply, write_request};
use super::protocol::{
    EventKind, EventSeverity, EventsParams, IpcRequest, IpcResponse, PROTOCOL_VERSION,
    RecordEventParams, RequestOp, ResponsePayload, StatusParams, StreamItem, SubscribeParams,
    SupervisorEvent,
};
use super::{ClientOptions, StartReason, SupervisorError};
use crate::error::{Coded, codes};
use crate::paths::Env;
use crate::scope;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time;

/// Hard ceiling on a single JSON-RPC request line on stdin (256 KiB, §5.1).
pub const MAX_MCP_REQUEST_BYTES: usize = 256 * 1024;
/// Supported MCP protocol versions negotiated on `initialize` (§5.1).
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] =
    &["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
/// Fallback protocol version when client requests an unrecognized version.
pub const DEFAULT_PROTOCOL_VERSION: &str = "2025-11-25";

/// Configuration for `oah mcp serve`.
#[derive(Debug, Clone, Default)]
pub struct McpServerConfig {
    pub project_root: Option<PathBuf>,
    pub no_auto_start: bool,
    pub read_only: bool,
    pub client_options: ClientOptions,
}

/// Runs the MCP server synchronously on process `stdin` / `stdout` (used by `oah mcp serve`).
pub fn serve_stdio(env: &Env, config: McpServerConfig) -> Result<(), SupervisorError> {
    use std::io::Write;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(SupervisorError::io)?;

    let (in_tx, mut in_rx) = mpsc::channel::<io::Result<LineRead>>(32);
    // Dedicated blocking stdin thread avoids requiring `tokio/io-std` while preserving bounded
    // line framing and clean EOF shutdown across macOS, Linux, and Windows.
    std::thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        loop {
            match read_bounded_line_sync(&mut stdin, MAX_MCP_REQUEST_BYTES) {
                Ok(LineRead::Eof) => {
                    let _ = in_tx.blocking_send(Ok(LineRead::Eof));
                    break;
                }
                Ok(item) => {
                    if in_tx.blocking_send(Ok(item)).is_err() {
                        break;
                    }
                }
                Err(err) => {
                    let _ = in_tx.blocking_send(Err(err));
                    break;
                }
            }
        }
    });

    rt.block_on(async move {
        let (out_tx, mut out_rx) = mpsc::channel::<Value>(256);
        let writer_handle: JoinHandle<io::Result<()>> = tokio::task::spawn_blocking(move || {
            let mut stdout = io::stdout().lock();
            while let Some(msg) = out_rx.blocking_recv() {
                serde_json::to_writer(&mut stdout, &msg).map_err(io::Error::other)?;
                stdout.write_all(b"\n")?;
                stdout.flush()?;
            }
            Ok(())
        });

        let (stop_tx, stop_rx) = watch::channel(false);
        let mut subscriber_handle: Option<JoinHandle<()>> = None;

        while let Some(next_item) = in_rx.recv().await {
            match next_item {
                Ok(LineRead::Eof) => break,
                Ok(LineRead::TooLong) => {
                    let err = jsonrpc_error(
                        Value::Null,
                        -32600,
                        &format!("Request exceeds {MAX_MCP_REQUEST_BYTES}-byte limit"),
                    );
                    if out_tx.send(err).await.is_err() {
                        break;
                    }
                }
                Ok(LineRead::Line(raw)) => {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let parsed: Value = match serde_json::from_str(trimmed) {
                        Ok(v) => v,
                        Err(_) => {
                            let err =
                                jsonrpc_error(Value::Null, -32700, "Parse error: invalid JSON");
                            if out_tx.send(err).await.is_err() {
                                break;
                            }
                            continue;
                        }
                    };
                    if let Some(response) = dispatch_message(
                        env,
                        &config,
                        &parsed,
                        &out_tx,
                        &stop_rx,
                        &mut subscriber_handle,
                    )
                    .await
                        && out_tx.send(response).await.is_err()
                    {
                        break;
                    }
                }
                Err(err) => {
                    let _ = stop_tx.send(true);
                    if let Some(handle) = subscriber_handle.take() {
                        handle.abort();
                    }
                    drop(out_tx);
                    let _ = writer_handle.await;
                    return Err(SupervisorError::io(err));
                }
            }
        }

        let _ = stop_tx.send(true);
        if let Some(handle) = subscriber_handle.take() {
            handle.abort();
            let _ = handle.await;
        }
        drop(out_tx);
        let _ = writer_handle.await;
        Ok(())
    })
}

fn read_bounded_line_sync<R: std::io::BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<LineRead> {
    let mut buf = Vec::new();
    let mut oversized = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if buf.is_empty() && !oversized {
                return Ok(LineRead::Eof);
            }
            break;
        }
        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let chunk = &available[..nl_pos];
            if !oversized && buf.len().saturating_add(chunk.len()) <= max_bytes {
                buf.extend_from_slice(chunk);
            } else {
                oversized = true;
            }
            reader.consume(nl_pos + 1);
            break;
        } else {
            let len = available.len();
            if !oversized && buf.len().saturating_add(len) <= max_bytes {
                buf.extend_from_slice(available);
            } else {
                oversized = true;
            }
            reader.consume(len);
        }
    }
    if oversized {
        return Ok(LineRead::TooLong);
    }
    if buf.ends_with(b"\r") {
        buf.pop();
    }
    Ok(LineRead::Line(String::from_utf8_lossy(&buf).into_owned()))
}

/// Runs the async MCP JSON-RPC 2.0 server over any `AsyncBufRead` / `AsyncWrite` pair.
/// Suitable for both production stdio and deterministic in-process conformance tests.
pub async fn serve_io<R, W>(
    env: &Env,
    config: McpServerConfig,
    mut reader: R,
    mut writer: W,
) -> Result<(), SupervisorError>
where
    R: AsyncBufRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (out_tx, mut out_rx) = mpsc::channel::<Value>(256);

    // Single serialized writer task so responses and async notifications never interleave mid-line.
    let writer_handle: JoinHandle<io::Result<()>> = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            let mut bytes = serde_json::to_vec(&msg).map_err(io::Error::other)?;
            bytes.push(b'\n');
            writer.write_all(&bytes).await?;
            writer.flush().await?;
        }
        Ok(())
    });

    let (stop_tx, stop_rx) = watch::channel(false);
    let mut subscriber_handle: Option<JoinHandle<()>> = None;

    loop {
        match read_bounded_line(&mut reader, MAX_MCP_REQUEST_BYTES).await {
            Ok(LineRead::Eof) => break,
            Ok(LineRead::TooLong) => {
                let err = jsonrpc_error(
                    Value::Null,
                    -32600,
                    &format!("Request exceeds {MAX_MCP_REQUEST_BYTES}-byte limit"),
                );
                if out_tx.send(err).await.is_err() {
                    break;
                }
                continue;
            }
            Ok(LineRead::Line(raw)) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let parsed: Value = match serde_json::from_str(trimmed) {
                    Ok(v) => v,
                    Err(_) => {
                        let err = jsonrpc_error(Value::Null, -32700, "Parse error: invalid JSON");
                        if out_tx.send(err).await.is_err() {
                            break;
                        }
                        continue;
                    }
                };
                if let Some(response) = dispatch_message(
                    env,
                    &config,
                    &parsed,
                    &out_tx,
                    &stop_rx,
                    &mut subscriber_handle,
                )
                .await
                    && out_tx.send(response).await.is_err()
                {
                    break;
                }
            }
            Err(err) => {
                let _ = stop_tx.send(true);
                if let Some(handle) = subscriber_handle.take() {
                    handle.abort();
                }
                drop(out_tx);
                let _ = writer_handle.await;
                return Err(SupervisorError::io(err));
            }
        }
    }

    // Clean EOF teardown (§5.1): stop IPC subscription and drain outbound writer cleanly.
    let _ = stop_tx.send(true);
    if let Some(handle) = subscriber_handle.take() {
        handle.abort();
        let _ = handle.await;
    }
    drop(out_tx);
    let _ = writer_handle.await;
    Ok(())
}

enum LineRead {
    Line(String),
    TooLong,
    Eof,
}

async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<LineRead> {
    let mut buf = Vec::new();
    let mut oversized = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if buf.is_empty() && !oversized {
                return Ok(LineRead::Eof);
            }
            break;
        }
        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let chunk = &available[..nl_pos];
            if !oversized && buf.len().saturating_add(chunk.len()) <= max_bytes {
                buf.extend_from_slice(chunk);
            } else {
                oversized = true;
            }
            reader.consume(nl_pos + 1);
            break;
        } else {
            let len = available.len();
            if !oversized && buf.len().saturating_add(len) <= max_bytes {
                buf.extend_from_slice(available);
            } else {
                oversized = true;
            }
            reader.consume(len);
        }
    }
    if oversized {
        return Ok(LineRead::TooLong);
    }
    if buf.ends_with(b"\r") {
        buf.pop();
    }
    Ok(LineRead::Line(String::from_utf8_lossy(&buf).into_owned()))
}

async fn dispatch_message(
    env: &Env,
    config: &McpServerConfig,
    message: &Value,
    out_tx: &mpsc::Sender<Value>,
    stop_rx: &watch::Receiver<bool>,
    subscriber_handle: &mut Option<JoinHandle<()>>,
) -> Option<Value> {
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(jsonrpc_error(
            message.get("id").cloned().unwrap_or(Value::Null),
            -32600,
            "Invalid Request: jsonrpc must be \"2.0\"",
        ));
    }
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return Some(jsonrpc_error(
            message.get("id").cloned().unwrap_or(Value::Null),
            -32600,
            "Invalid Request: method must be a string",
        ));
    };

    // Notifications have no `id` and must NOT produce a response.
    let Some(id) = message.get("id").cloned() else {
        // e.g. `notifications/initialized`, `notifications/cancelled`
        return None;
    };

    let result = match method {
        "initialize" => {
            let requested = message
                .get("params")
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let version = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
                requested
            } else {
                DEFAULT_PROTOCOL_VERSION
            };

            // Auto-start Supervisor & attach live event subscription unless `--no-auto-start` or opted out (§5.1).
            if !config.no_auto_start && !config.client_options.no_supervisor {
                let mut opts = config.client_options.clone();
                if opts.project_root.is_none() {
                    opts.project_root = config.project_root.clone();
                }
                let _ = ensure_started_async(env, StartReason::McpServe, &opts).await;
            }
            if subscriber_handle.is_none() {
                *subscriber_handle = Some(spawn_event_forwarder(
                    env.clone(),
                    config.clone(),
                    out_tx.clone(),
                    stop_rx.clone(),
                ));
            }

            json!({
                "protocolVersion": version,
                "capabilities": {
                    "tools": { "listChanged": false },
                    "logging": {},
                    "experimental": {
                        "oahSupervisorEvents": { "version": "1" }
                    }
                },
                "serverInfo": {
                    "name": "oah-supervisor",
                    "version": crate::VERSION
                }
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tool_catalog() }),
        "tools/call" => {
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            handle_tool_call(env, config, &params).await
        }
        _ => return Some(jsonrpc_error(id, -32601, "Method not found")),
    };

    Some(json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    }))
}

fn spawn_event_forwarder(
    env: Env,
    config: McpServerConfig,
    out_tx: mpsc::Sender<Value>,
    mut stop_rx: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let project_root = config
            .project_root
            .clone()
            .or_else(|| config.client_options.project_root.clone());
        let Ok(cfg) = EffectiveSupervisorConfig::resolve(
            &env,
            project_root.as_deref(),
            config.client_options.no_supervisor,
            config.client_options.isolated,
        ) else {
            return;
        };
        let project_id = project_root
            .as_deref()
            .and_then(|p| resolve_project_id(&env, p));

        // Seed `last_seq` to the current tail so we only push NEW live events after connection.
        let mut last_seq = match request_once(
            &cfg.instance_key,
            &env,
            RequestOp::Events(EventsParams {
                since_seq: Some(0),
                limit: Some(1),
                worker_id: None,
                project_id: project_id.clone(),
                min_severity: None,
                wait_secs: None,
            }),
            Duration::from_millis(500),
        )
        .await
        {
            Ok(ResponsePayload::Events(batch)) => batch.next_seq,
            _ => 0,
        };

        let Ok(mut stream) =
            connect_authenticated(&cfg.instance_key, &env, Duration::from_secs(2)).await
        else {
            return;
        };
        let req = IpcRequest::new(
            1,
            RequestOp::Subscribe(SubscribeParams {
                since_seq: Some(last_seq),
                worker_id: None,
                project_id,
                min_severity: None,
            }),
        );
        if time::timeout(IO_TIMEOUT, write_request(&mut stream, &req))
            .await
            .is_err()
        {
            return;
        }

        let read_budget = STREAM_KEEPALIVE_INTERVAL + Duration::from_secs(15);
        loop {
            tokio::select! {
                changed = stop_rx.changed() => {
                    if changed.is_err() || *stop_rx.borrow() {
                        return;
                    }
                }
                res = time::timeout(read_budget, read_reply::<_, IpcResponse>(&mut stream)) => {
                    let Ok(Ok(resp)) = res else {
                        return;
                    };
                    if resp.protocol_version != PROTOCOL_VERSION {
                        return;
                    }
                    match resp.payload {
                        ResponsePayload::StreamItem(StreamItem::Event(ev)) => {
                            if ev.seq <= last_seq {
                                continue;
                            }
                            last_seq = ev.seq;
                            let log_notif = mcp_logging_notification(&ev);
                            if out_tx.send(log_notif).await.is_err() {
                                return;
                            }
                            let sup_notif = mcp_supervisor_event_notification(&ev);
                            if out_tx.send(sup_notif).await.is_err() {
                                return;
                            }
                        }
                        ResponsePayload::StreamItem(StreamItem::Keepalive { .. }) => {}
                        ResponsePayload::StreamItem(StreamItem::End { .. })
                        | ResponsePayload::Error(_) => return,
                        _ => return,
                    }
                }
            }
        }
    })
}

/// Converts a [`SupervisorEvent`] into a standard MCP `notifications/message` (RFC-5424 levels, §5.1).
pub fn mcp_logging_notification(ev: &SupervisorEvent) -> Value {
    let level = match ev.severity {
        EventSeverity::Info => "info",
        EventSeverity::Warn => "warning",
        EventSeverity::Error => "error",
        EventSeverity::Critical => "critical",
    };
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/message",
        "params": {
            "level": level,
            "logger": "oah.supervisor",
            "data": ev
        }
    })
}

/// Converts a [`SupervisorEvent`] into the structured `notifications/oah/supervisor_event` notification (§5.1).
pub fn mcp_supervisor_event_notification(ev: &SupervisorEvent) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/oah/supervisor_event",
        "params": ev
    })
}

/// Canonical catalog of all 6 OAH Supervisor MCP tools with strict JSON Schemas (§5.2).
pub fn tool_catalog() -> Value {
    json!([
        {
            "name": "oah_worker_spawn",
            "description": "Spawn a governed background worker under the OAH Supervisor daemon with automatic project rules, SKILL.md skills, context-mode Option A guard, effort <= high clamping, and lease scope binding.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string", "description": "Project root path (defaults to server --project or cwd)." },
                    "engine": { "type": "string", "description": "Target coding agent engine (claude, codex, antigravity/agy, gemini, opencode, copilot, cursor, grok, custom:<name>, or auto)." },
                    "task": { "type": "string", "minLength": 1, "description": "Lease task identifier." },
                    "brief": { "type": "string", "minLength": 1, "maxLength": 65536, "description": "Self-contained worker assignment." },
                    "worktree": { "type": "string", "description": "Optional worktree directory." },
                    "role": { "type": "string", "enum": ["implementation", "review", "correction", "research", "custom"] },
                    "effort": { "type": "string", "description": "Requested reasoning effort (low|medium|high; higher automatic values are clamped to high)." },
                    "model": { "type": "string", "description": "Optional model override." },
                    "scope": { "type": "array", "items": { "type": "string" } },
                    "skills": { "type": "array", "items": { "type": "string" } },
                    "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 14400 },
                    "stall_timeout_secs": { "type": "integer", "minimum": 0, "maximum": 14400 },
                    "prior_executor": { "type": "string", "description": "Optional prior executor engine for review independence check." }
                },
                "required": ["task", "brief"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false
            }
        },
        {
            "name": "oah_worker_status",
            "description": "Query live Supervisor daemon health, managed and external checked-in workers, lease bindings, output tails, and recent watchdog alerts.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "worker_id": { "type": "string" },
                    "include_tail_lines": { "type": "integer", "minimum": 0, "maximum": 200 },
                    "include_alerts": { "type": "boolean" }
                },
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true
            }
        },
        {
            "name": "oah_worker_watch",
            "description": "Event-driven long-poll wait for worker lifecycle transitions, completion, or watchdog alerts without busy-wait polling.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "worker_id": { "type": "string" },
                    "project": { "type": "string" },
                    "since_seq": { "type": "integer", "minimum": 0 },
                    "wait_secs": { "type": "integer", "minimum": 0, "maximum": 120 },
                    "until_terminal": { "type": "boolean" }
                },
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true
            }
        },
        {
            "name": "oah_lease_status",
            "description": "Inspect active project leases, scope ownership, remaining TTL, intent status, bound Supervisor workers, and optional path collision checks.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "task": { "type": "string" },
                    "check_paths": { "type": "array", "items": { "type": "string" } }
                },
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true
            }
        },
        {
            "name": "oah_rule_bundle",
            "description": "Compile and return the authoritative SHA-256-pinned Discipline & Capability Injection Bundle (rules, drift, SKILL.md hashes, context-mode Option A, effort cap <= high, raw-evidence commands).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "engine": { "type": "string", "minLength": 1 },
                    "task": { "type": "string" },
                    "role": { "type": "string" },
                    "include_body": { "type": "boolean" }
                },
                "required": ["engine"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true
            }
        },
        {
            "name": "oah_evidence_check",
            "description": "Deterministically verify lease scope compliance, rules drift, context-mode Option A invariants, and gate ledger raw-evidence completeness before commit or finish.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string" },
                    "task": { "type": "string", "minLength": 1 },
                    "worker_id": { "type": "string" },
                    "strict": { "type": "boolean" }
                },
                "required": ["task"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": true
            }
        }
    ])
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerSpawnArgs {
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    engine: Option<String>,
    task: String,
    brief: String,
    #[serde(default)]
    worktree: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    scope: Vec<String>,
    #[serde(default)]
    skills: Vec<String>,
    #[serde(default)]
    timeout_secs: Option<u64>,
    #[serde(default)]
    stall_timeout_secs: Option<u64>,
    #[serde(default)]
    prior_executor: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerStatusArgs {
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    worker_id: Option<String>,
    #[serde(default)]
    include_tail_lines: Option<usize>,
    #[serde(default)]
    include_alerts: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerWatchArgs {
    #[serde(default)]
    worker_id: Option<String>,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    since_seq: Option<u64>,
    #[serde(default)]
    wait_secs: Option<u64>,
    #[serde(default)]
    until_terminal: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LeaseStatusArgs {
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    task: Option<String>,
    #[serde(default)]
    check_paths: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleBundleArgs {
    #[serde(default)]
    project: Option<String>,
    engine: String,
    #[serde(default)]
    task: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    include_body: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EvidenceCheckArgs {
    #[serde(default)]
    project: Option<String>,
    task: String,
    #[serde(default)]
    worker_id: Option<String>,
    #[serde(default)]
    strict: Option<bool>,
}

async fn handle_tool_call(env: &Env, config: &McpServerConfig, params: &Value) -> Value {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return tool_error(
            codes::SUP_INVALID_REQUEST,
            "tools/call requires a string tool name",
        );
    };
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    match name {
        "oah_worker_spawn" => {
            if config.read_only {
                return tool_error(
                    codes::SUP_DISABLED,
                    "oah_worker_spawn is disabled in --read-only MCP mode",
                );
            }
            let parsed: WorkerSpawnArgs = match serde_json::from_value(args) {
                Ok(v) => v,
                Err(err) => {
                    return tool_error(
                        codes::SUP_INVALID_REQUEST,
                        &format!("invalid oah_worker_spawn arguments: {err}"),
                    );
                }
            };
            call_worker_spawn(env, config, parsed).await
        }
        "oah_worker_status" => {
            let parsed: WorkerStatusArgs = match serde_json::from_value(args) {
                Ok(v) => v,
                Err(err) => {
                    return tool_error(
                        codes::SUP_INVALID_REQUEST,
                        &format!("invalid oah_worker_status arguments: {err}"),
                    );
                }
            };
            call_worker_status(env, config, parsed).await
        }
        "oah_worker_watch" => {
            let parsed: WorkerWatchArgs = match serde_json::from_value(args) {
                Ok(v) => v,
                Err(err) => {
                    return tool_error(
                        codes::SUP_INVALID_REQUEST,
                        &format!("invalid oah_worker_watch arguments: {err}"),
                    );
                }
            };
            call_worker_watch(env, config, parsed).await
        }
        "oah_lease_status" => {
            let parsed: LeaseStatusArgs = match serde_json::from_value(args) {
                Ok(v) => v,
                Err(err) => {
                    return tool_error(
                        codes::SUP_INVALID_REQUEST,
                        &format!("invalid oah_lease_status arguments: {err}"),
                    );
                }
            };
            call_lease_status(env, config, parsed).await
        }
        "oah_rule_bundle" => {
            let parsed: RuleBundleArgs = match serde_json::from_value(args) {
                Ok(v) => v,
                Err(err) => {
                    return tool_error(
                        codes::SUP_INVALID_REQUEST,
                        &format!("invalid oah_rule_bundle arguments: {err}"),
                    );
                }
            };
            call_rule_bundle(env, config, parsed)
        }
        "oah_evidence_check" => {
            let parsed: EvidenceCheckArgs = match serde_json::from_value(args) {
                Ok(v) => v,
                Err(err) => {
                    return tool_error(
                        codes::SUP_INVALID_REQUEST,
                        &format!("invalid oah_evidence_check arguments: {err}"),
                    );
                }
            };
            call_evidence_check(env, config, parsed).await
        }
        other => tool_error(
            codes::SUP_INVALID_REQUEST,
            &format!("unknown OAH Supervisor MCP tool '{other}'"),
        ),
    }
}

fn resolve_project_root(env: &Env, config: &McpServerConfig, arg: Option<&str>) -> PathBuf {
    if let Some(p) = arg.filter(|s| !s.trim().is_empty()) {
        let pb = PathBuf::from(p);
        if pb.is_absolute() {
            return pb;
        }
        return env.cwd().join(pb);
    }
    if let Some(ref root) = config.project_root {
        return root.clone();
    }
    if let Some(ref root) = config.client_options.project_root {
        return root.clone();
    }
    env.cwd().to_path_buf()
}

fn scoped_project_id(
    env: &Env,
    config: &McpServerConfig,
    arg: Option<&str>,
    resolved_root: &Path,
) -> Option<String> {
    let has_scoped_project = arg.is_some_and(|s| !s.trim().is_empty())
        || config.project_root.is_some()
        || config.client_options.project_root.is_some();
    has_scoped_project
        .then(|| resolve_project_id(env, resolved_root))
        .flatten()
}

fn client_opts_for(config: &McpServerConfig, project_root: &Path) -> ClientOptions {
    let mut opts = config.client_options.clone();
    opts.project_root = Some(project_root.to_path_buf());
    opts
}

async fn call_worker_spawn(env: &Env, config: &McpServerConfig, args: WorkerSpawnArgs) -> Value {
    let project_root = resolve_project_root(env, config, args.project.as_deref());
    let opts = client_opts_for(config, &project_root);
    let env_clone = env.clone();
    let role = args.role.unwrap_or_else(|| String::from("implementation"));
    let worktree = args.worktree.map(PathBuf::from);
    let timeout_secs = args.timeout_secs.map(|v| v.min(14_400));

    let res = tokio::task::spawn_blocking(move || {
        spawn_governed_worker(
            &env_clone,
            &project_root,
            args.engine.as_deref(),
            args.task,
            args.brief,
            role,
            args.effort,
            args.model,
            worktree,
            args.scope,
            args.skills,
            timeout_secs,
            None,
            args.stall_timeout_secs,
            args.prior_executor.as_deref(),
            true,
            &opts,
        )
    })
    .await;

    match res {
        Ok(Ok(outcome)) => tool_ok(&json!({
            "worker_id": outcome.worker.worker_id,
            "pid": outcome.worker.pid,
            "engine": outcome.worker.engine,
            "model": outcome.model,
            "effective_effort": outcome.worker.effort,
            "effort_clamped_from": outcome.worker.effort_clamped_from,
            "lease_id": outcome.worker.lease_id,
            "bundle_digest": outcome.bundle.bundle_digest,
            "state": outcome.worker.state,
            "started_at": outcome.worker.started_at,
            "advisories": outcome.advisories,
        })),
        Ok(Err(err)) => tool_error(err.code(), &err.message()),
        Err(err) => tool_error(codes::SUP_IO, &format!("spawn task failed: {err}")),
    }
}

async fn call_worker_status(env: &Env, config: &McpServerConfig, args: WorkerStatusArgs) -> Value {
    let project_root = resolve_project_root(env, config, args.project.as_deref());
    let opts = client_opts_for(config, &project_root);
    let cfg = match EffectiveSupervisorConfig::resolve(
        env,
        Some(&project_root),
        opts.no_supervisor,
        opts.isolated,
    ) {
        Ok(c) => c,
        Err(err) => return tool_error(err.code(), &err.message()),
    };

    let tail = args.include_tail_lines.unwrap_or(20).min(200);
    let include_alerts = args.include_alerts.unwrap_or(true);
    let project_id = scoped_project_id(env, config, args.project.as_deref(), &project_root);

    if project_id.is_some() {
        let _ = super::checkin::reconcile_project_leases_async(env, &project_root, &opts).await;
    }

    let resp = match request_once(
        &cfg.instance_key,
        env,
        RequestOp::Status(StatusParams {
            project_id,
            include_tail_lines: Some(tail),
        }),
        IO_TIMEOUT,
    )
    .await
    {
        Ok(ResponsePayload::Status(snapshot)) => snapshot,
        Ok(ResponsePayload::Error(err)) => return tool_error(&err.code, &err.message),
        Ok(_) => return tool_error(codes::SUP_IO, "unexpected status reply"),
        Err(err) => return tool_error(err.code(), &err.message()),
    };

    let workers: Vec<_> = if let Some(ref wid) = args.worker_id {
        let filtered: Vec<_> = resp
            .workers
            .into_iter()
            .filter(|w| w.worker_id == *wid)
            .collect();
        if filtered.is_empty() {
            return tool_error(
                codes::SUP_WORKER_NOT_FOUND,
                &format!("worker {wid} not found"),
            );
        }
        filtered
    } else {
        resp.workers
    };

    let alerts = if include_alerts {
        if let Some(ref wid) = args.worker_id {
            resp.recent_alerts
                .into_iter()
                .filter(|a| a.worker_id.as_deref() == Some(wid.as_str()))
                .collect()
        } else {
            resp.recent_alerts
        }
    } else {
        Vec::new()
    };

    tool_ok(&json!({
        "daemon": {
            "pid": resp.daemon.pid,
            "uptime_secs": resp.daemon.uptime_secs,
            "version": resp.daemon.oah_version,
            "active_managed_workers": resp.daemon.active_managed_workers,
            "active_checked_in_workers": resp.daemon.active_checked_in_workers,
        },
        "workers": workers,
        "alerts": alerts,
    }))
}

async fn call_worker_watch(env: &Env, config: &McpServerConfig, args: WorkerWatchArgs) -> Value {
    let project_root = resolve_project_root(env, config, args.project.as_deref());
    let opts = client_opts_for(config, &project_root);
    let cfg = match EffectiveSupervisorConfig::resolve(
        env,
        Some(&project_root),
        opts.no_supervisor,
        opts.isolated,
    ) {
        Ok(c) => c,
        Err(err) => return tool_error(err.code(), &err.message()),
    };

    let mut since_seq = args.since_seq.unwrap_or(0);
    let wait_secs = args.wait_secs.unwrap_or(30).min(120);
    let until_terminal = args.until_terminal.unwrap_or(false);
    let project_id = scoped_project_id(env, config, args.project.as_deref(), &project_root);

    let deadline = Instant::now() + Duration::from_secs(wait_secs);
    let mut collected = Vec::new();
    let mut timed_out;

    loop {
        let remaining_secs = deadline.saturating_duration_since(Instant::now()).as_secs();
        let req_wait = if wait_secs == 0 {
            Some(0)
        } else {
            Some(remaining_secs.max(1))
        };
        let timeout_budget = Duration::from_secs(req_wait.unwrap_or(0) + 5).max(IO_TIMEOUT);

        let batch = match request_once(
            &cfg.instance_key,
            env,
            RequestOp::Events(EventsParams {
                since_seq: Some(since_seq),
                limit: Some(100),
                worker_id: args.worker_id.clone(),
                project_id: project_id.clone(),
                min_severity: None,
                wait_secs: req_wait,
            }),
            timeout_budget,
        )
        .await
        {
            Ok(ResponsePayload::Events(batch)) => batch,
            Ok(ResponsePayload::Error(err)) => return tool_error(&err.code, &err.message),
            Ok(_) => return tool_error(codes::SUP_IO, "unexpected events reply"),
            Err(err) => return tool_error(err.code(), &err.message()),
        };

        since_seq = since_seq.max(batch.next_seq);
        let saw_stop_event = batch.events.iter().any(|ev| {
            ev.severity >= EventSeverity::Warn
                || matches!(
                    ev.kind,
                    EventKind::WorkerExited
                        | EventKind::WorkerKilled
                        | EventKind::WorkerTimeout
                        | EventKind::WorkerDetached
                )
        });
        collected.extend(batch.events);
        timed_out = batch.timed_out;

        if !until_terminal
            || saw_stop_event
            || timed_out
            || Instant::now() >= deadline
            || wait_secs == 0
        {
            break;
        }
    }

    let workers = match request_once(
        &cfg.instance_key,
        env,
        RequestOp::Status(StatusParams {
            project_id,
            include_tail_lines: Some(0),
        }),
        IO_TIMEOUT,
    )
    .await
    {
        Ok(ResponsePayload::Status(s)) => {
            if let Some(ref wid) = args.worker_id {
                s.workers
                    .into_iter()
                    .filter(|w| w.worker_id == *wid)
                    .collect()
            } else {
                s.workers
            }
        }
        _ => Vec::new(),
    };

    tool_ok(&json!({
        "next_seq": since_seq,
        "timed_out": timed_out,
        "events": collected,
        "workers": workers,
    }))
}

async fn call_lease_status(env: &Env, config: &McpServerConfig, args: LeaseStatusArgs) -> Value {
    let project_root = resolve_project_root(env, config, args.project.as_deref());
    let opts = client_opts_for(config, &project_root);
    let project_id_opt = resolve_project_id(env, &project_root);
    let project_id = project_id_opt.clone().unwrap_or_default();

    let all_leases = match load_active_leases(env, &project_root) {
        Ok(l) => l,
        Err(err) => return tool_error(err.code(), &err.message()),
    };

    // Reconcile active leases before querying Supervisor so `bound_worker_ids` is populated
    // even when `oah_lease_status` is called before `oah_worker_status`.
    let _ = super::checkin::reconcile_project_leases_async(env, &project_root, &opts).await;

    // Query active workers from Supervisor (best-effort if daemon is running) to populate `bound_worker_ids`.
    let active_workers = match EffectiveSupervisorConfig::resolve(
        env,
        Some(&project_root),
        opts.no_supervisor,
        opts.isolated,
    ) {
        Ok(cfg) => match request_once(
            &cfg.instance_key,
            env,
            RequestOp::Status(StatusParams {
                project_id: project_id_opt.clone(),
                include_tail_lines: Some(0),
            }),
            Duration::from_millis(500),
        )
        .await
        {
            Ok(ResponsePayload::Status(s)) => s.workers,
            _ => Vec::new(),
        },
        Err(_) => Vec::new(),
    };

    let filtered: Vec<_> = all_leases
        .iter()
        .filter(|l| args.task.as_deref().is_none_or(|t| l.task == t))
        .collect();

    let leases_json: Vec<Value> = filtered
        .iter()
        .map(|l| {
            let bound_worker_ids: Vec<String> = active_workers
                .iter()
                .filter(|w| {
                    w.state.is_active()
                        && w.task == l.task
                        && project_id_opt
                            .as_deref()
                            .is_none_or(|pid| w.project_id.as_deref() == Some(pid))
                })
                .map(|w| w.worker_id.clone())
                .collect();
            json!({
                "task": l.task,
                "lease_id": l.lease_id,
                "agent": l.agent,
                "scope": l.scope,
                "worktree": l.worktree,
                "expires_at": l.expires_at,
                "remaining_secs": l.remaining_secs,
                "stale": l.stale,
                "intent_status": l.intent_status,
                "bound_worker_ids": bound_worker_ids,
            })
        })
        .collect();

    // Check optional path collisions against all active non-stale leases.
    let mut conflicts = Vec::new();
    if !args.check_paths.is_empty() {
        let check_refs: Vec<&str> = args.check_paths.iter().map(String::as_str).collect();
        let normalized_check = scope::normalize(&check_refs, &project_root)
            .unwrap_or_else(|_| args.check_paths.clone());
        let norm_refs: Vec<&str> = normalized_check.iter().map(String::as_str).collect();
        for lease in &all_leases {
            if lease.stale {
                continue;
            }
            if args.task.as_deref() == Some(lease.task.as_str()) {
                continue;
            }
            let lease_refs: Vec<&str> = lease.scope.iter().map(String::as_str).collect();
            if scope::overlaps(&norm_refs, &lease_refs) {
                conflicts.push(json!({
                    "task": lease.task,
                    "agent": lease.agent,
                    "lease_id": lease.lease_id,
                    "scope": lease.scope,
                    "requested_paths": normalized_check,
                }));
            }
        }
    }

    tool_ok(&json!({
        "project_id": project_id,
        "leases": leases_json,
        "conflicts": conflicts,
    }))
}

fn call_rule_bundle(env: &Env, config: &McpServerConfig, args: RuleBundleArgs) -> Value {
    let project_root = resolve_project_root(env, config, args.project.as_deref());
    let opts = client_opts_for(config, &project_root);
    let cfg = match EffectiveSupervisorConfig::resolve(
        env,
        Some(&project_root),
        opts.no_supervisor,
        opts.isolated,
    ) {
        Ok(c) => c,
        Err(err) => return tool_error(err.code(), &err.message()),
    };
    let engine = match EngineId::parse(&args.engine) {
        Ok(id) => id,
        Err(err) => return tool_error(err.code(), &err.message()),
    };
    let mut req = InjectionRequest::new(project_root, engine);
    req.task = args.task;
    if let Some(role) = args.role {
        req.role = role;
    }
    req.include_body = args.include_body.unwrap_or(true);

    match InjectionPlanner::build(env, &cfg.project, &req) {
        Ok(bundle) => tool_ok(&json!(bundle)),
        Err(err) => tool_error(err.code(), &err.message()),
    }
}

async fn call_evidence_check(
    env: &Env,
    config: &McpServerConfig,
    args: EvidenceCheckArgs,
) -> Value {
    let project_root = resolve_project_root(env, config, args.project.as_deref());
    let opts = client_opts_for(config, &project_root);
    let req = EvidenceCheckRequest {
        project_root: project_root.clone(),
        task: args.task.clone(),
        worker_id: args.worker_id.clone(),
        strict: args.strict.unwrap_or(false),
    };
    let report = match check_evidence(env, &req) {
        Ok(r) => r,
        Err(err) => return tool_error(err.code(), &err.message()),
    };

    // Best-effort notify running Supervisor daemon of evidence check outcome.
    if let Ok(cfg) = EffectiveSupervisorConfig::resolve(
        env,
        Some(&project_root),
        opts.no_supervisor,
        opts.isolated,
    ) {
        let project_id = resolve_project_id(env, &project_root);
        let (severity, kind, code, summary) = if report.passed {
            (
                EventSeverity::Info,
                EventKind::EvidencePassed,
                None,
                format!("Evidence check passed for task '{}'.", args.task),
            )
        } else {
            (
                EventSeverity::Error,
                EventKind::EvidenceFailed,
                report.code.clone(),
                format!("Evidence check failed for task '{}'.", args.task),
            )
        };
        let _ = request_once(
            &cfg.instance_key,
            env,
            RequestOp::RecordEvent(RecordEventParams {
                project_id,
                worker_id: args.worker_id,
                task: Some(args.task),
                severity,
                kind,
                code,
                summary,
                recommended_action: (!report.passed).then(|| {
                    String::from("Resolve failed checks in oah_evidence_check before finishing.")
                }),
                details: json!({
                    "passed": report.passed,
                    "out_of_scope_files": report.out_of_scope_files,
                    "missing_gates": report.missing_gates,
                }),
            }),
            Duration::from_millis(500),
        )
        .await;
    }

    let text = serde_json::to_string(&report).unwrap_or_else(|_| String::from("{}"));
    json!({
        "isError": !report.passed,
        "content": [{ "type": "text", "text": text }]
    })
}

fn tool_ok(payload: &Value) -> Value {
    let text = serde_json::to_string(payload).unwrap_or_else(|_| String::from("{}"));
    json!({
        "isError": false,
        "content": [{ "type": "text", "text": text }]
    })
}

fn tool_error(code: &str, message: &str) -> Value {
    let payload = json!({
        "error": {
            "code": code,
            "message": message,
            "hint": crate::error::hint_for(code),
        }
    });
    json!({
        "isError": true,
        "content": [{ "type": "text", "text": payload.to_string() }]
    })
}

fn jsonrpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}
