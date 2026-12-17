//! Opt-in Option A stdio MCP management for `mksglu/context-mode`.
//!
//! Option A connects `context-mode` strictly as an auxiliary stdio MCP server for
//! large-output exploration (`ctx_batch`, `ctx_search`, `ctx_execute`) while
//! enforcing three non-negotiable boundaries:
//!
//! 1. `PreToolUse` hooks stay OFF (`context-mode setup` is never executed).
//! 2. URL fetch tools are not used (web lookup stays on the browser/Aside boundary).
//! 3. Gate, test, and CLI evidence commands keep their raw output.

use crate::error::Coded;
use crate::fsx::{self, FsxError};
use crate::paths::{self, Env, PathsError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use toml_edit::{DocumentMut, Item, Table};

pub const SERVER_NAME: &str = "context-mode";
pub const PACKAGE_NAME: &str = "context-mode";
pub const RECOMMENDED_VERSION: &str = "2.2.20";
pub const UPSTREAM_URL: &str = "https://github.com/mksglu/context-mode";
pub const LICENSE: &str = "Elastic-2.0";
pub const INSTALL_COMMAND: &str = "npm install -g context-mode@2.2.20";
pub const CODEX_STARTUP_TIMEOUT_SECS: i64 = 30;
pub const DEFAULT_PROBE_TIMEOUT_SECS: u64 = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Claude,
    Codex,
    Agy,
}

impl Engine {
    pub const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::Agy];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Agy => "Antigravity",
        }
    }

    pub fn agent_flag(self) -> &'static str {
        match self {
            Self::Claude => "claude-code",
            Self::Codex => "codex",
            Self::Agy => "gemini",
        }
    }

    pub fn expected_args(self) -> [&'static str; 3] {
        ["server", "--agent", self.agent_flag()]
    }

    pub fn is_toml(self) -> bool {
        matches!(self, Self::Codex)
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "agy" | "antigravity" | "gemini" => Some(Self::Agy),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RegistrationState {
    NotConfigured,
    Configured,
    Disabled,
    Custom,
    InvalidConfig,
}

impl RegistrationState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotConfigured => "not-configured",
            Self::Configured => "configured",
            Self::Disabled => "disabled",
            Self::Custom => "custom",
            Self::InvalidConfig => "invalid-config",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionAPolicy {
    pub pre_tool_use_hooks: bool,
    pub url_fetch_enabled: bool,
    pub preserve_evidence_raw_output: bool,
    pub setup_command_allowed: bool,
}

impl Default for OptionAPolicy {
    fn default() -> Self {
        Self {
            pre_tool_use_hooks: false,
            url_fetch_enabled: false,
            preserve_evidence_raw_output: true,
            setup_command_allowed: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineStatus {
    pub engine: Engine,
    pub config_path: PathBuf,
    pub state: RegistrationState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextModeStatus {
    pub server: String,
    pub package: String,
    pub recommended_version: String,
    pub upstream: String,
    pub license: String,
    pub install_command: String,
    pub cli_found: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cli_path: Option<PathBuf>,
    pub policy: OptionAPolicy,
    pub pre_tool_use_hook_detected: bool,
    pub engines: Vec<EngineStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedAction {
    pub engine: Engine,
    pub path: PathBuf,
    pub action: String,
    pub summary: String,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub enable: bool,
    pub actions: Vec<PlannedAction>,
    edits: Vec<Edit>,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.edits.is_empty()
    }
}

#[derive(Debug, Clone)]
struct Edit {
    path: PathBuf,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeResult {
    pub binary: PathBuf,
    pub engine: Engine,
    pub protocol_version: String,
    pub server_name: String,
    pub server_version: String,
    pub tools: Vec<String>,
}

#[derive(Debug)]
pub enum ContextModeError {
    Invalid(String),
    Refused(&'static str, String),
    Io(String),
}

impl ContextModeError {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }

    fn profile(path: &Path, reason: &str) -> Self {
        Self::Refused(
            "OAH_CONTEXT_MODE_PROFILE",
            format!("{}: {reason}", path.display()),
        )
    }

    fn io(error: io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

impl fmt::Display for ContextModeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for ContextModeError {}

impl Coded for ContextModeError {
    fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "OAH_CONTEXT_MODE_INVALID",
            Self::Refused(code, _) => code,
            Self::Io(_) => "OAH_CONTEXT_MODE_IO",
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Invalid(message) | Self::Refused(_, message) | Self::Io(message) => {
                message.clone()
            }
        }
    }
}

impl From<PathsError> for ContextModeError {
    fn from(error: PathsError) -> Self {
        Self::Invalid(error.message().to_owned())
    }
}

impl From<FsxError> for ContextModeError {
    fn from(error: FsxError) -> Self {
        Self::Refused(error.code(), error.to_string())
    }
}

pub fn config_path(env: &Env, engine: Engine) -> Result<PathBuf, ContextModeError> {
    let home = paths::user_home(env)?;
    match engine {
        Engine::Claude => {
            if let Some(dir) = env.non_empty("CLAUDE_CONFIG_DIR") {
                let path = PathBuf::from(dir);
                if !path.is_absolute() {
                    return Err(ContextModeError::invalid(
                        "CLAUDE_CONFIG_DIR must be an absolute path.",
                    ));
                }
                Ok(path.join(".claude.json"))
            } else {
                Ok(home.join(".claude.json"))
            }
        }
        Engine::Codex => {
            let dir = if let Some(dir) = env.non_empty("CODEX_HOME") {
                let path = PathBuf::from(dir);
                if !path.is_absolute() {
                    return Err(ContextModeError::invalid(
                        "CODEX_HOME must be an absolute path.",
                    ));
                }
                path
            } else {
                home.join(".codex")
            };
            Ok(dir.join("config.toml"))
        }
        Engine::Agy => Ok(home.join(".gemini/config/mcp_config.json")),
    }
}

pub fn claude_settings_path(env: &Env) -> Result<PathBuf, ContextModeError> {
    let home = paths::user_home(env)?;
    let dir = if let Some(dir) = env.non_empty("CLAUDE_CONFIG_DIR") {
        let path = PathBuf::from(dir);
        if !path.is_absolute() {
            return Err(ContextModeError::invalid(
                "CLAUDE_CONFIG_DIR must be an absolute path.",
            ));
        }
        path
    } else {
        home.join(".claude")
    };
    Ok(dir.join("settings.json"))
}

pub fn find_cli(env: &Env) -> Option<PathBuf> {
    let path_var = env.non_empty("PATH")?;
    for dir in std::env::split_paths(path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(if cfg!(windows) {
            "context-mode.cmd"
        } else {
            "context-mode"
        });
        if candidate.is_file() {
            return Some(candidate);
        }
        if cfg!(windows) {
            let exe = dir.join("context-mode.exe");
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

pub fn status(env: &Env) -> Result<ContextModeStatus, ContextModeError> {
    let cli_path = find_cli(env);
    let mut engines = Vec::with_capacity(Engine::ALL.len());
    for engine in Engine::ALL {
        let path = config_path(env, engine)?;
        let (state, detail) = inspect_engine(&path, engine)?;
        engines.push(EngineStatus {
            engine,
            config_path: path,
            state,
            detail,
        });
    }
    let settings_path = claude_settings_path(env)?;
    let pre_tool_use_hook_detected = detect_pre_tool_use_hook(&settings_path)?;
    Ok(ContextModeStatus {
        server: SERVER_NAME.into(),
        package: PACKAGE_NAME.into(),
        recommended_version: RECOMMENDED_VERSION.into(),
        upstream: UPSTREAM_URL.into(),
        license: LICENSE.into(),
        install_command: INSTALL_COMMAND.into(),
        cli_found: cli_path.is_some(),
        cli_path,
        policy: OptionAPolicy::default(),
        pre_tool_use_hook_detected,
        engines,
    })
}

pub fn plan_configure(env: &Env, engines: &[Engine]) -> Result<Plan, ContextModeError> {
    plan_internal(env, engines, true)
}

pub fn plan_remove(env: &Env, engines: &[Engine]) -> Result<Plan, ContextModeError> {
    plan_internal(env, engines, false)
}

pub fn apply_plan(plan: &Plan) -> Result<(), ContextModeError> {
    for (index, edit) in plan.edits.iter().enumerate() {
        if let Err(error) = replace(&edit.path, edit.before.as_deref(), edit.after.as_deref()) {
            let mut rollback_failed = false;
            for prior in plan.edits[..index].iter().rev() {
                rollback_failed |=
                    replace(&prior.path, prior.after.as_deref(), prior.before.as_deref()).is_err();
            }
            return if rollback_failed {
                Err(ContextModeError::Refused(
                    "OAH_CONTEXT_MODE_ROLLBACK",
                    format!(
                        "{}; some entries changed externally during rollback.",
                        error.message()
                    ),
                ))
            } else {
                Err(error)
            };
        }
    }
    Ok(())
}

/// Runs a live stdio JSON-RPC `initialize` + `tools/list` probe against `context-mode`.
/// Never runs `context-mode setup` and never modifies any configuration file.
pub fn probe_stdio(
    binary: &Path,
    engine: Engine,
    timeout: Duration,
) -> Result<ProbeResult, ContextModeError> {
    let mut child = Command::new(binary)
        .args(engine.expected_args())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            ContextModeError::Refused(
                "OAH_CONTEXT_MODE_PROBE",
                format!("failed to start {}: {error}", binary.display()),
            )
        })?;

    let mut stdin = child.stdin.take().ok_or_else(|| {
        let _ = child.kill();
        let _ = child.wait();
        ContextModeError::Refused("OAH_CONTEXT_MODE_PROBE", "missing child stdin".into())
    })?;
    let stdout = child.stdout.take().ok_or_else(|| {
        let _ = child.kill();
        let _ = child.wait();
        ContextModeError::Refused("OAH_CONTEXT_MODE_PROBE", "missing child stdout".into())
    })?;

    let (tx, rx) = mpsc::channel::<io::Result<String>>();
    let reader_handle = thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    if tx.send(Ok(line)).is_err() {
                        break;
                    }
                }
                Err(error) => {
                    let _ = tx.send(Err(error));
                    break;
                }
            }
        }
    });

    let deadline = Instant::now() + timeout;
    let outcome = (|| -> Result<ProbeResult, ContextModeError> {
        let init_req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "oah-context-mode-probe", "version": crate::VERSION}
            }
        });
        write_json_line(&mut stdin, &init_req)?;
        let init_resp = read_json_response(&rx, deadline, 1)?;
        let result = init_resp.get("result").ok_or_else(|| {
            ContextModeError::Refused(
                "OAH_CONTEXT_MODE_PROBE",
                "initialize response missing result".into(),
            )
        })?;
        let protocol_version = result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let server_info = result.get("serverInfo").and_then(Value::as_object);
        let server_name = server_info
            .and_then(|info| info.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let server_version = server_info
            .and_then(|info| info.get("version"))
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();

        let initialized = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
            "params": {}
        });
        write_json_line(&mut stdin, &initialized)?;

        let tools_req = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list",
            "params": {}
        });
        write_json_line(&mut stdin, &tools_req)?;
        let tools_resp = read_json_response(&rx, deadline, 2)?;
        let tools = tools_resp
            .get("result")
            .and_then(|r| r.get("tools"))
            .and_then(Value::as_array)
            .ok_or_else(|| {
                ContextModeError::Refused(
                    "OAH_CONTEXT_MODE_PROBE",
                    "tools/list response missing tools array".into(),
                )
            })?
            .iter()
            .filter_map(|item| item.get("name").and_then(Value::as_str).map(str::to_owned))
            .collect();

        Ok(ProbeResult {
            binary: binary.to_path_buf(),
            engine,
            protocol_version,
            server_name,
            server_version,
            tools,
        })
    })();

    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    let _ = reader_handle.join();
    outcome
}

fn write_json_line(stdin: &mut impl Write, payload: &Value) -> Result<(), ContextModeError> {
    let mut line = serde_json::to_string(payload).map_err(|error| {
        ContextModeError::Refused("OAH_CONTEXT_MODE_PROBE", format!("encode error: {error}"))
    })?;
    line.push('\n');
    stdin.write_all(line.as_bytes()).map_err(|error| {
        ContextModeError::Refused("OAH_CONTEXT_MODE_PROBE", format!("write error: {error}"))
    })?;
    stdin.flush().map_err(|error| {
        ContextModeError::Refused("OAH_CONTEXT_MODE_PROBE", format!("flush error: {error}"))
    })
}

fn read_json_response(
    rx: &mpsc::Receiver<io::Result<String>>,
    deadline: Instant,
    expected_id: u64,
) -> Result<Value, ContextModeError> {
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(ContextModeError::Refused(
                "OAH_CONTEXT_MODE_PROBE",
                format!("timed out waiting for JSON-RPC response id={expected_id}"),
            ));
        }
        let remaining = deadline.saturating_duration_since(now);
        match rx.recv_timeout(remaining) {
            Ok(Ok(line)) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                if value.get("id").and_then(Value::as_u64) == Some(expected_id) {
                    return Ok(value);
                }
            }
            Ok(Err(error)) => {
                return Err(ContextModeError::Refused(
                    "OAH_CONTEXT_MODE_PROBE",
                    format!("stdout read error: {error}"),
                ));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(ContextModeError::Refused(
                    "OAH_CONTEXT_MODE_PROBE",
                    format!("timed out waiting for JSON-RPC response id={expected_id}"),
                ));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(ContextModeError::Refused(
                    "OAH_CONTEXT_MODE_PROBE",
                    format!("server closed stdout before responding to id={expected_id}"),
                ));
            }
        }
    }
}

fn plan_internal(env: &Env, engines: &[Engine], enable: bool) -> Result<Plan, ContextModeError> {
    if engines.is_empty() {
        return Err(ContextModeError::invalid(
            "Select at least one engine (claude, codex, or agy).",
        ));
    }
    let mut actions = Vec::new();
    let mut edits = Vec::new();
    let mut seen = Vec::new();
    for &engine in engines {
        if seen.contains(&engine) {
            continue;
        }
        seen.push(engine);
        let path = config_path(env, engine)?;
        let before = read(&path)?;
        let replacement = if before.is_some() || enable {
            if engine.is_toml() {
                toml_edit(before.as_deref(), enable)
            } else {
                json_edit(before.as_deref(), engine, enable)
            }
            .map_err(|reason| ContextModeError::profile(&path, reason))?
        } else {
            None
        };
        if let Some(bytes) = replacement {
            let action = if enable { "add" } else { "remove" };
            let summary = if enable {
                format!(
                    "register Option A stdio MCP `{SERVER_NAME}` for {} (PreToolUse hooks stay OFF)",
                    engine.display_name()
                )
            } else {
                format!(
                    "remove Option A stdio MCP `{SERVER_NAME}` from {}",
                    engine.display_name()
                )
            };
            actions.push(PlannedAction {
                engine,
                path: path.clone(),
                action: action.into(),
                summary,
            });
            edits.push(Edit {
                path,
                before,
                after: Some(bytes),
            });
        } else {
            actions.push(PlannedAction {
                engine,
                path,
                action: "unchanged".into(),
                summary: if enable {
                    format!(
                        "{} already has Option A `{SERVER_NAME}` configured",
                        engine.display_name()
                    )
                } else {
                    format!(
                        "{} has no OAH-managed `{SERVER_NAME}` entry",
                        engine.display_name()
                    )
                },
            });
        }
    }
    Ok(Plan {
        enable,
        actions,
        edits,
    })
}

fn inspect_engine(
    path: &Path,
    engine: Engine,
) -> Result<(RegistrationState, Option<String>), ContextModeError> {
    let Some(bytes) = read(path)? else {
        return Ok((RegistrationState::NotConfigured, None));
    };
    if engine.is_toml() {
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return Ok((
                RegistrationState::InvalidConfig,
                Some("invalid UTF-8".into()),
            ));
        };
        let Ok(doc) = text.parse::<DocumentMut>() else {
            return Ok((
                RegistrationState::InvalidConfig,
                Some("invalid TOML".into()),
            ));
        };
        let Some(servers) = doc.get("mcp_servers").and_then(Item::as_table_like) else {
            return Ok((RegistrationState::NotConfigured, None));
        };
        let Some(entry) = servers.get(SERVER_NAME) else {
            return Ok((RegistrationState::NotConfigured, None));
        };
        let Some(table) = entry.as_table_like() else {
            return Ok((
                RegistrationState::Custom,
                Some("entry is not a TOML table".into()),
            ));
        };
        if table.get("enabled").and_then(Item::as_bool) == Some(false) {
            return Ok((
                RegistrationState::Disabled,
                Some("enabled = false in config.toml".into()),
            ));
        }
        let command_ok = table
            .get("command")
            .and_then(Item::as_str)
            .is_some_and(is_context_mode_command);
        let args_ok = table
            .get("args")
            .and_then(Item::as_array)
            .is_some_and(|args| {
                let items: Vec<_> = args.iter().filter_map(toml_edit::Value::as_str).collect();
                items.len() == args.len() && is_compatible_args(engine, &items)
            });
        if command_ok && args_ok {
            Ok((RegistrationState::Configured, None))
        } else {
            Ok((
                RegistrationState::Custom,
                Some("custom context-mode entry; left unchanged".into()),
            ))
        }
    } else {
        let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
            return Ok((
                RegistrationState::InvalidConfig,
                Some("invalid JSON".into()),
            ));
        };
        let Some(servers) = doc.get("mcpServers").and_then(Value::as_object) else {
            return Ok((RegistrationState::NotConfigured, None));
        };
        let Some(entry) = servers.get(SERVER_NAME) else {
            return Ok((RegistrationState::NotConfigured, None));
        };
        let Some(object) = entry.as_object() else {
            return Ok((
                RegistrationState::Custom,
                Some("entry is not a JSON object".into()),
            ));
        };
        if object.get("disabled").and_then(Value::as_bool) == Some(true) {
            return Ok((
                RegistrationState::Disabled,
                Some("disabled = true in mcp_config.json".into()),
            ));
        }
        let command_ok = object
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(is_context_mode_command);
        let args_ok = object
            .get("args")
            .and_then(Value::as_array)
            .is_some_and(|args| {
                let items: Vec<_> = args.iter().filter_map(Value::as_str).collect();
                items.len() == args.len() && is_compatible_args(engine, &items)
            });
        let type_ok = match engine {
            Engine::Claude => matches!(
                object.get("type").and_then(Value::as_str),
                None | Some("stdio")
            ),
            Engine::Agy => true,
            Engine::Codex => unreachable!(),
        };
        if command_ok && args_ok && type_ok {
            Ok((RegistrationState::Configured, None))
        } else {
            Ok((
                RegistrationState::Custom,
                Some("custom context-mode entry; left unchanged".into()),
            ))
        }
    }
}

fn is_context_mode_command(command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed == SERVER_NAME {
        return true;
    }
    Path::new(trimmed)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem == SERVER_NAME)
}

fn is_compatible_args(engine: Engine, args: &[&str]) -> bool {
    args == ["server"] || args == engine.expected_args()
}

fn desired_json_entry(engine: Engine) -> Value {
    match engine {
        Engine::Claude => json!({
            "type": "stdio",
            "command": SERVER_NAME,
            "args": engine.expected_args(),
            "env": {}
        }),
        Engine::Agy => json!({
            "command": SERVER_NAME,
            "args": engine.expected_args(),
            "disabled": false
        }),
        Engine::Codex => unreachable!("Codex uses TOML"),
    }
}

fn json_edit(
    before: Option<&[u8]>,
    engine: Engine,
    enable: bool,
) -> Result<Option<Vec<u8>>, &'static str> {
    let mut doc: Value =
        serde_json::from_slice(before.unwrap_or(b"{}")).map_err(|_| "invalid JSON")?;
    let root = doc.as_object_mut().ok_or("expected a JSON object")?;
    if !root.contains_key("mcpServers") && !enable {
        return Ok(None);
    }
    let servers = root
        .entry("mcpServers")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or("mcpServers is not an object")?;
    let ours = desired_json_entry(engine);
    match (enable, servers.get(SERVER_NAME)) {
        (true, None) => {
            servers.insert(SERVER_NAME.into(), ours);
        }
        (true, Some(existing)) if existing == &ours => {
            return Ok(None);
        }
        (true, Some(existing)) if is_compatible_json_entry(engine, existing) => {
            return Ok(None);
        }
        (true, Some(_)) => {
            return Err("context-mode already belongs to another configuration");
        }
        (false, Some(existing)) if existing == &ours => {
            servers.remove(SERVER_NAME);
        }
        (false, Some(_)) | (false, None) => return Ok(None),
    }
    let mut bytes = serde_json::to_vec_pretty(&doc).map_err(|_| "cannot encode JSON")?;
    bytes.push(b'\n');
    Ok(Some(bytes))
}

fn is_compatible_json_entry(engine: Engine, value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    if object.get("disabled").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    let command_ok = object
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(is_context_mode_command);
    let args_ok = object
        .get("args")
        .and_then(Value::as_array)
        .is_some_and(|args| {
            let items: Vec<_> = args.iter().filter_map(Value::as_str).collect();
            items.len() == args.len() && is_compatible_args(engine, &items)
        });
    let type_ok = match engine {
        Engine::Claude => matches!(
            object.get("type").and_then(Value::as_str),
            None | Some("stdio")
        ),
        Engine::Agy => true,
        Engine::Codex => false,
    };
    command_ok && args_ok && type_ok
}

fn toml_edit(before: Option<&[u8]>, enable: bool) -> Result<Option<Vec<u8>>, &'static str> {
    let text = std::str::from_utf8(before.unwrap_or_default()).map_err(|_| "invalid UTF-8")?;
    let mut doc: DocumentMut = text.parse().map_err(|_| "invalid TOML")?;
    let root = doc.as_table_mut();
    if !root.contains_key("mcp_servers") && !enable {
        return Ok(None);
    }
    let servers = root
        .entry("mcp_servers")
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or("mcp_servers is not a table")?;

    let is_ours = servers
        .get(SERVER_NAME)
        .and_then(Item::as_table_like)
        .is_some_and(|item| {
            item.len() == 3
                && item.get("command").and_then(Item::as_str) == Some(SERVER_NAME)
                && item.get("startup_timeout_sec").and_then(Item::as_integer)
                    == Some(CODEX_STARTUP_TIMEOUT_SECS)
                && item
                    .get("args")
                    .and_then(Item::as_array)
                    .is_some_and(|args| {
                        args.iter()
                            .map(toml_edit::Value::as_str)
                            .eq(Engine::Codex.expected_args().into_iter().map(Some))
                    })
        });

    let is_compatible = servers
        .get(SERVER_NAME)
        .and_then(Item::as_table_like)
        .is_some_and(|item| {
            item.get("enabled").and_then(Item::as_bool) != Some(false)
                && item
                    .get("command")
                    .and_then(Item::as_str)
                    .is_some_and(is_context_mode_command)
                && item
                    .get("args")
                    .and_then(Item::as_array)
                    .is_some_and(|args| {
                        let items: Vec<_> =
                            args.iter().filter_map(toml_edit::Value::as_str).collect();
                        items.len() == args.len() && is_compatible_args(Engine::Codex, &items)
                    })
        });

    match (
        enable,
        servers.contains_key(SERVER_NAME),
        is_ours,
        is_compatible,
    ) {
        (true, false, _, _) => {
            let mut row = Table::new();
            row.insert("command", toml_edit::value(SERVER_NAME));
            row.insert(
                "args",
                toml_edit::value(
                    Engine::Codex
                        .expected_args()
                        .into_iter()
                        .collect::<toml_edit::Array>(),
                ),
            );
            row.insert(
                "startup_timeout_sec",
                toml_edit::value(CODEX_STARTUP_TIMEOUT_SECS),
            );
            servers.insert(SERVER_NAME, Item::Table(row));
        }
        (true, true, true, _) | (true, true, false, true) => {
            return Ok(None);
        }
        (true, true, false, false) => {
            return Err("context-mode already belongs to another configuration");
        }
        (false, true, true, _) => {
            servers.remove(SERVER_NAME);
        }
        _ => return Ok(None),
    }
    Ok(Some(doc.to_string().into_bytes()))
}

fn detect_pre_tool_use_hook(settings_path: &Path) -> Result<bool, ContextModeError> {
    let Some(bytes) = read(settings_path)? else {
        return Ok(false);
    };
    let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(false);
    };
    let Some(pre_tool_use) = doc
        .get("hooks")
        .and_then(|hooks| hooks.get("PreToolUse"))
        .and_then(Value::as_array)
    else {
        return Ok(false);
    };
    Ok(pre_tool_use
        .iter()
        .any(|entry| entry.to_string().to_ascii_lowercase().contains(SERVER_NAME)))
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, ContextModeError> {
    Ok(fsx::read_regular_optional(path)?.map(|(bytes, _)| bytes))
}

fn replace(path: &Path, from: Option<&[u8]>, to: Option<&[u8]>) -> Result<(), ContextModeError> {
    let parent = path.parent().expect("config path has parent");
    if to.is_some() {
        fs::create_dir_all(parent).map_err(ContextModeError::io)?;
    }
    let _lock = fsx::FileLock::acquire(path, fsx::LockOptions::default())?;
    if read(path)?.as_deref() != from {
        return Err(ContextModeError::profile(
            path,
            "changed during the update; retry after reviewing your config",
        ));
    }
    match (from, to) {
        (None, Some(bytes)) => {
            fsx::publish_new(path, bytes)?;
        }
        (Some(original), Some(bytes)) => {
            let file = fsx::open_regular(path)
                .map_err(|_| {
                    ContextModeError::profile(path, "cannot open the existing configuration")
                })?
                .0;
            fsx::write_atomic_preserving_access(path, bytes, (original, file))?;
        }
        (Some(_), None) => {
            fs::remove_file(path).map_err(ContextModeError::io)?;
        }
        (None, None) => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_env(root: &Path) -> Env {
        Env::new(root)
            .unwrap()
            .with("HOME", root)
            .with("USERPROFILE", root)
    }

    #[test]
    fn opt_in_configure_preserves_existing_servers_and_never_installs_pre_tool_use_hooks() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let env = test_env(root);

        // Seed existing personal settings for all three engines.
        fs::write(
            root.join(".claude.json"),
            r#"{"theme":"dark","mcpServers":{"aside":{"type":"stdio","command":"aside","args":["mcp"],"env":{}}}}"#,
        )
        .unwrap();
        fs::create_dir_all(root.join(".codex")).unwrap();
        fs::write(
            root.join(".codex/config.toml"),
            "# personal comment\nmodel = \"gpt-5.4\"\n\n[mcp_servers.aside]\ncommand = \"aside\"\nargs = [\"mcp\"]\n",
        )
        .unwrap();
        fs::create_dir_all(root.join(".gemini/config")).unwrap();
        fs::write(
            root.join(".gemini/config/mcp_config.json"),
            r#"{"mcpServers":{"aside":{"command":"aside","args":["mcp"],"disabled":false}}}"#,
        )
        .unwrap();

        let before = status(&env).unwrap();
        assert!(!before.policy.pre_tool_use_hooks);
        assert!(!before.policy.url_fetch_enabled);
        assert!(before.policy.preserve_evidence_raw_output);
        assert!(!before.pre_tool_use_hook_detected);
        assert!(
            before
                .engines
                .iter()
                .all(|e| e.state == RegistrationState::NotConfigured)
        );

        let plan = plan_configure(&env, &Engine::ALL).unwrap();
        assert!(!plan.is_empty());
        assert_eq!(plan.actions.len(), 3);
        apply_plan(&plan).unwrap();

        // Verify all 3 engines are now configured with exact Option A specs.
        let claude: Value =
            serde_json::from_str(&fs::read_to_string(root.join(".claude.json")).unwrap()).unwrap();
        assert_eq!(claude["theme"], "dark");
        assert_eq!(claude["mcpServers"]["aside"]["command"], "aside");
        assert_eq!(
            claude["mcpServers"]["context-mode"],
            json!({
                "type": "stdio",
                "command": "context-mode",
                "args": ["server", "--agent", "claude-code"],
                "env": {}
            })
        );

        let codex_text = fs::read_to_string(root.join(".codex/config.toml")).unwrap();
        assert!(codex_text.contains("# personal comment"));
        assert!(codex_text.contains("[mcp_servers.aside]"));
        let codex_doc: DocumentMut = codex_text.parse().unwrap();
        let cm = codex_doc["mcp_servers"]["context-mode"]
            .as_table_like()
            .unwrap();
        assert_eq!(
            cm.get("command").and_then(Item::as_str),
            Some("context-mode")
        );
        assert_eq!(
            cm.get("startup_timeout_sec").and_then(Item::as_integer),
            Some(30)
        );
        let args: Vec<_> = cm
            .get("args")
            .and_then(Item::as_array)
            .unwrap()
            .iter()
            .filter_map(toml_edit::Value::as_str)
            .collect();
        assert_eq!(args, vec!["server", "--agent", "codex"]);

        let agy: Value = serde_json::from_str(
            &fs::read_to_string(root.join(".gemini/config/mcp_config.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(agy["mcpServers"]["aside"]["command"], "aside");
        assert_eq!(
            agy["mcpServers"]["context-mode"],
            json!({
                "command": "context-mode",
                "args": ["server", "--agent", "gemini"],
                "disabled": false
            })
        );

        // PreToolUse hooks must NEVER be created or modified.
        assert!(!root.join(".claude/settings.json").exists());
        assert!(!root.join(".claude/settings.local.json").exists());

        let after = status(&env).unwrap();
        assert!(!after.pre_tool_use_hook_detected);
        assert!(
            after
                .engines
                .iter()
                .all(|e| e.state == RegistrationState::Configured)
        );

        // Second configure is idempotent (no edits).
        assert!(plan_configure(&env, &Engine::ALL).unwrap().is_empty());

        // Remove cleanly removes ONLY context-mode and keeps aside + personal settings.
        let remove_plan = plan_remove(&env, &Engine::ALL).unwrap();
        assert!(!remove_plan.is_empty());
        apply_plan(&remove_plan).unwrap();

        let claude_after: Value =
            serde_json::from_str(&fs::read_to_string(root.join(".claude.json")).unwrap()).unwrap();
        assert!(claude_after["mcpServers"].get("context-mode").is_none());
        assert_eq!(claude_after["mcpServers"]["aside"]["command"], "aside");
        assert_eq!(claude_after["theme"], "dark");

        let codex_after = fs::read_to_string(root.join(".codex/config.toml")).unwrap();
        assert!(!codex_after.contains("context-mode"));
        assert!(codex_after.contains("[mcp_servers.aside]"));

        let agy_after: Value = serde_json::from_str(
            &fs::read_to_string(root.join(".gemini/config/mcp_config.json")).unwrap(),
        )
        .unwrap();
        assert!(agy_after["mcpServers"].get("context-mode").is_none());
        assert_eq!(agy_after["mcpServers"]["aside"]["command"], "aside");
    }

    #[test]
    fn compatible_server_only_args_are_detected_and_custom_entries_are_refused() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let env = test_env(root);

        fs::write(
            root.join(".claude.json"),
            r#"{"mcpServers":{"context-mode":{"type":"stdio","command":"/opt/homebrew/bin/context-mode","args":["server"],"env":{}}}}"#,
        )
        .unwrap();
        fs::create_dir_all(root.join(".codex")).unwrap();
        fs::write(
            root.join(".codex/config.toml"),
            "[mcp_servers.context-mode]\ncommand = \"custom-wrapper\"\nargs = [\"--custom\"]\n",
        )
        .unwrap();

        let current = status(&env).unwrap();
        let claude = current
            .engines
            .iter()
            .find(|e| e.engine == Engine::Claude)
            .unwrap();
        let codex = current
            .engines
            .iter()
            .find(|e| e.engine == Engine::Codex)
            .unwrap();
        assert_eq!(claude.state, RegistrationState::Configured);
        assert_eq!(codex.state, RegistrationState::Custom);

        // Claude is compatible -> idempotent no-op.
        assert!(plan_configure(&env, &[Engine::Claude]).unwrap().is_empty());
        // Codex has a custom entry -> refused, never overwritten.
        let err = plan_configure(&env, &[Engine::Codex]).unwrap_err();
        assert_eq!(err.code(), "OAH_CONTEXT_MODE_PROFILE");
    }

    #[test]
    fn detects_external_pre_tool_use_hook_without_modifying_settings() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let env = test_env(root);
        fs::create_dir_all(root.join(".claude")).unwrap();
        let settings = root.join(".claude/settings.json");
        fs::write(
            &settings,
            r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"context-mode hook"}]}]}}"#,
        )
        .unwrap();

        let current = status(&env).unwrap();
        assert!(current.pre_tool_use_hook_detected);
    }
}
