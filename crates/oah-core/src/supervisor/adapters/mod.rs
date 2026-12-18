// 엔진 어댑터 레지스트리: 8개 내장 코딩 에이전트(claude·codex·agy·gemini·opencode·copilot·cursor·grok)와
// .oah/config.toml 의 사용자 정의 엔진을 공통 트레이트로 통합하고 effort <= high 강제와 단일 에이전트 폴백을 제공한다.
//! Engine-neutral adapter registry (`EngineId`, `EngineExecutionAdapter`, `EngineRegistry`),
//! automatic reasoning effort clamping (`effort <= high`), and single-logged-in-agent fallback (§4).

pub mod builtin;
pub mod custom;

use super::SupervisorError;
use super::config::{CustomEngineConfig, SupervisorProjectConfig};
use super::inject::InjectionBundle;
use super::protocol::{EventKind, EventSeverity, OutputStream};
use super::watchdog;
use crate::agents::{Probe, SystemProbe};
use crate::config::AgentId;
use crate::error::codes;
use crate::paths::Env;
use crate::worker_effort::{AUTO_EFFORT_CAP, cap_auto_label, effective_auto_cap};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Superset of `oah_core::config::AgentId` supporting all 8 built-in engines plus declarative custom adapters (§4.2).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineId {
    Claude,
    Codex,
    Antigravity,
    Gemini,
    Opencode,
    Copilot,
    Cursor,
    Grok,
    Custom(String),
}

impl EngineId {
    /// All 8 built-in coding agent IDs in canonical discovery order.
    pub const BUILTINS: [Self; 8] = [
        Self::Claude,
        Self::Codex,
        Self::Antigravity,
        Self::Gemini,
        Self::Opencode,
        Self::Copilot,
        Self::Cursor,
        Self::Grok,
    ];

    /// Parses a canonical engine identifier or alias (`agy` -> `Antigravity`, `claude-code` -> `Claude`,
    /// `custom:<name>` -> `Custom(name)`).
    pub fn parse(raw: &str) -> Result<Self, SupervisorError> {
        let trimmed = raw.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            return Err(SupervisorError::invalid_request(
                "engine identifier must not be empty",
            ));
        }
        match trimmed.as_str() {
            "claude" | "claude-code" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            "antigravity" | "agy" => Ok(Self::Antigravity),
            "gemini" | "gemini-cli" => Ok(Self::Gemini),
            "opencode" => Ok(Self::Opencode),
            "copilot" | "github-copilot" => Ok(Self::Copilot),
            "cursor" => Ok(Self::Cursor),
            "grok" => Ok(Self::Grok),
            other => {
                let name = other.strip_prefix("custom:").unwrap_or(other);
                if !is_valid_custom_name(name) {
                    return Err(SupervisorError::invalid_request(format!(
                        "invalid custom engine identifier: {raw:?}"
                    )));
                }
                Ok(Self::Custom(name.to_string()))
            }
        }
    }

    pub fn as_str(&self) -> String {
        match self {
            Self::Claude => String::from("claude"),
            Self::Codex => String::from("codex"),
            Self::Antigravity => String::from("antigravity"),
            Self::Gemini => String::from("gemini"),
            Self::Opencode => String::from("opencode"),
            Self::Copilot => String::from("copilot"),
            Self::Cursor => String::from("cursor"),
            Self::Grok => String::from("grok"),
            Self::Custom(name) => format!("custom:{name}"),
        }
    }

    /// Maps built-in engines that exist in `oah_core::config::AgentId`.
    pub fn to_agent_id(&self) -> Option<AgentId> {
        match self {
            Self::Claude => Some(AgentId::Claude),
            Self::Codex => Some(AgentId::Codex),
            Self::Antigravity => Some(AgentId::Antigravity),
            Self::Gemini => Some(AgentId::Gemini),
            Self::Opencode => Some(AgentId::Opencode),
            Self::Copilot => Some(AgentId::Copilot),
            Self::Cursor => Some(AgentId::Cursor),
            Self::Grok => Some(AgentId::Grok),
            Self::Custom(_) => None,
        }
    }
}

impl fmt::Display for EngineId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_str())
    }
}

fn is_valid_custom_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

/// Capabilities declared by an [`EngineExecutionAdapter`] (§4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineCapabilities {
    pub root_capable: bool,
    pub managed_spawn: bool,
    pub external_checkin: bool,
    pub mcp_stdio: bool,
    pub effort_flag_supported: bool,
}

/// Sign-in state observed during engine probing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeSignIn {
    SignedIn,
    SignedOut,
    Unknown,
}

/// Result of probing an engine's executable and sign-in state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineProbe {
    pub engine: EngineId,
    pub installed: bool,
    pub sign_in: ProbeSignIn,
    pub executable: Option<PathBuf>,
    pub version: Option<String>,
    pub detail: Option<String>,
}

impl EngineProbe {
    /// True when the engine is installed and not explicitly signed out.
    pub fn is_usable(&self) -> bool {
        self.installed && self.sign_in != ProbeSignIn::SignedOut
    }

    /// True when the engine has a verified executable path suitable for managed spawning.
    pub fn can_managed_spawn(&self) -> bool {
        self.is_usable() && self.executable.as_ref().is_some_and(|p| p.is_absolute())
    }
}

/// Non-blocking advisory emitted during engine selection (e.g. `OAH_REVIEW_NOT_INDEPENDENT`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineAdvisory {
    pub code: String,
    pub message: String,
}

/// High-level request for building a governed worker spawn specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnRequest {
    pub project_root: PathBuf,
    pub worktree: Option<PathBuf>,
    pub task: String,
    pub role: String,
    pub brief: String,
    pub requested_effort: Option<String>,
    pub effort_cap: Option<String>,
    pub model: Option<String>,
    pub scope: Vec<String>,
    pub skills: Vec<String>,
    pub timeout_secs: Option<u64>,
    pub stall_warn_secs: Option<u64>,
    pub stall_timeout_secs: Option<u64>,
}

/// Non-shell executable invocation plan returned by an [`EngineExecutionAdapter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnSpec {
    pub engine: EngineId,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub effective_effort: String,
    pub effort_clamped_from: Option<String>,
    pub model: Option<String>,
}

/// Normalized signal hint classified from an engine's stdout/stderr line (§4.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalHint {
    pub kind: EventKind,
    pub severity: EventSeverity,
    pub code: Option<&'static str>,
    pub label: &'static str,
}

impl From<watchdog::TrapSignal> for SignalHint {
    fn from(sig: watchdog::TrapSignal) -> Self {
        Self {
            kind: sig.kind,
            severity: sig.severity,
            code: sig.code,
            label: sig.label,
        }
    }
}

/// Trait implemented by every built-in and declarative custom coding agent adapter (§4.2).
pub trait EngineExecutionAdapter: Send + Sync {
    fn id(&self) -> &EngineId;
    fn display_name(&self) -> &str;
    fn capabilities(&self) -> EngineCapabilities;

    /// Resolve executable and verify sign-in using `oah_core::agents` probe seam.
    fn probe(&self, env: &Env) -> Result<EngineProbe, SupervisorError> {
        let system = SystemProbe::new(env);
        self.probe_with(env, &system)
    }

    /// Testable probe entrypoint accepting a custom `oah_core::agents::Probe`.
    fn probe_with(&self, env: &Env, probe: &dyn Probe) -> Result<EngineProbe, SupervisorError>;

    /// Build a non-shell argv + env invocation plan from an [`InjectionBundle`].
    /// Guarantees `effort <= high` and zero shell interpolation (§10.3 #4).
    fn build_spawn_spec(
        &self,
        req: &SpawnRequest,
        bundle: &InjectionBundle,
        probe: &EngineProbe,
    ) -> Result<SpawnSpec, SupervisorError>;

    /// Parse engine-specific stdout/stderr markers into normalized watchdog signals.
    fn classify_output_line(&self, stream: OutputStream, line: &str) -> Option<SignalHint> {
        watchdog::classify_output_line(stream, line).map(SignalHint::from)
    }
}

/// Result of resolving an engine for a worker or review task.
pub struct ResolvedEngine {
    pub adapter: Arc<dyn EngineExecutionAdapter>,
    pub probe: EngineProbe,
    pub advisories: Vec<EngineAdvisory>,
    pub usable_engine_count: usize,
}

/// Registry combining all 8 built-in adapters plus declarative custom adapters from `.oah/config.toml`.
pub struct EngineRegistry {
    adapters: BTreeMap<EngineId, Arc<dyn EngineExecutionAdapter>>,
}

impl Default for EngineRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl EngineRegistry {
    /// Creates a registry populated with all 8 built-in coding agent adapters.
    pub fn new() -> Self {
        let mut adapters: BTreeMap<EngineId, Arc<dyn EngineExecutionAdapter>> = BTreeMap::new();
        for adapter in builtin::all_builtin_adapters() {
            adapters.insert(adapter.id().clone(), adapter);
        }
        Self { adapters }
    }

    /// Creates a registry with built-ins plus any declarative `[supervisor.engines.<id>]` overrides.
    pub fn from_project_config(cfg: &SupervisorProjectConfig) -> Result<Self, SupervisorError> {
        let mut registry = Self::new();
        for (name, custom_cfg) in &cfg.engines {
            registry.register_custom(name, custom_cfg.clone())?;
        }
        Ok(registry)
    }

    /// Registers (or overrides) a declarative custom engine adapter.
    pub fn register_custom(
        &mut self,
        name: &str,
        cfg: CustomEngineConfig,
    ) -> Result<(), SupervisorError> {
        let id = EngineId::parse(name)?;
        let adapter = custom::CustomEngineAdapter::new(id.clone(), name.to_string(), cfg)?;
        self.adapters.insert(id, Arc::new(adapter));
        Ok(())
    }

    /// Registers any custom [`EngineExecutionAdapter`] implementation.
    pub fn register(&mut self, adapter: Arc<dyn EngineExecutionAdapter>) {
        self.adapters.insert(adapter.id().clone(), adapter);
    }

    pub fn get(&self, id: &EngineId) -> Option<Arc<dyn EngineExecutionAdapter>> {
        self.adapters.get(id).cloned()
    }

    pub fn get_by_name(
        &self,
        name: &str,
    ) -> Result<Arc<dyn EngineExecutionAdapter>, SupervisorError> {
        let id = EngineId::parse(name)?;
        self.get(&id).ok_or_else(|| {
            SupervisorError::new(
                codes::SUP_ENGINE_UNAVAILABLE,
                format!("unknown engine adapter '{name}'"),
            )
        })
    }

    /// Lists all registered engine IDs.
    pub fn engine_ids(&self) -> Vec<EngineId> {
        self.adapters.keys().cloned().collect()
    }

    /// Probes all registered engines using the default system probe.
    pub fn probe_all(&self, env: &Env) -> Vec<EngineProbe> {
        let system = SystemProbe::new(env);
        self.probe_all_with(env, &system)
    }

    /// Probes all registered engines using a caller-supplied [`Probe`].
    pub fn probe_all_with(&self, env: &Env, probe: &dyn Probe) -> Vec<EngineProbe> {
        self.adapters
            .values()
            .filter_map(|adapter| adapter.probe_with(env, probe).ok())
            .collect()
    }

    /// Resolves the best engine for `requested` (`None` or `"auto"` selects from available engines),
    /// honoring single-logged-in-agent fallback and emitting non-blocking `OAH_REVIEW_NOT_INDEPENDENT`
    /// when a review task runs on the same engine as `prior_executor` or only one engine is available (§4.1).
    pub fn resolve_engine(
        &self,
        env: &Env,
        requested: Option<&str>,
        role: &str,
        prior_executor: Option<&str>,
    ) -> Result<ResolvedEngine, SupervisorError> {
        let system = SystemProbe::new(env);
        self.resolve_engine_with(env, &system, requested, role, prior_executor)
    }

    /// Testable variant of [`Self::resolve_engine`] accepting an explicit [`Probe`].
    pub fn resolve_engine_with(
        &self,
        env: &Env,
        probe: &dyn Probe,
        requested: Option<&str>,
        role: &str,
        prior_executor: Option<&str>,
    ) -> Result<ResolvedEngine, SupervisorError> {
        let is_review = role.eq_ignore_ascii_case("review");
        let prior_id = prior_executor.and_then(|raw| EngineId::parse(raw).ok());

        let auto_select = requested
            .map(|r| r.trim().is_empty() || r.trim().eq_ignore_ascii_case("auto"))
            .unwrap_or(true);

        if !auto_select {
            let name = requested.unwrap_or_default();
            let adapter = self.get_by_name(name)?;
            let probed = adapter.probe_with(env, probe)?;
            if !probed.is_usable() {
                return Err(SupervisorError::new(
                    codes::SUP_ENGINE_UNAVAILABLE,
                    format!(
                        "engine '{}' is unavailable ({})",
                        adapter.id(),
                        probed
                            .detail
                            .as_deref()
                            .unwrap_or("not installed or signed out")
                    ),
                ));
            }
            let mut advisories = Vec::new();
            if is_review && prior_id.as_ref() == Some(adapter.id()) {
                advisories.push(non_independent_advisory(adapter.id()));
            }
            return Ok(ResolvedEngine {
                adapter,
                probe: probed,
                advisories,
                usable_engine_count: 1,
            });
        }

        // Auto-selection: probe all registered adapters, collect usable ones.
        let mut usable: Vec<(Arc<dyn EngineExecutionAdapter>, EngineProbe)> = Vec::new();
        for adapter in self.adapters.values() {
            if let Ok(probed) = adapter.probe_with(env, probe)
                && probed.is_usable()
            {
                usable.push((Arc::clone(adapter), probed));
            }
        }

        if usable.is_empty() {
            return Err(SupervisorError::new(
                codes::SUP_ENGINE_UNAVAILABLE,
                "no installed and signed-in coding agent engine was detected",
            ));
        }

        let usable_count = usable.len();
        // Prefer an engine that can managed-spawn, and for reviews prefer one different from prior_executor.
        let chosen_idx = if is_review {
            usable
                .iter()
                .position(|(a, p)| p.can_managed_spawn() && prior_id.as_ref() != Some(a.id()))
                .or_else(|| {
                    usable
                        .iter()
                        .position(|(a, _)| prior_id.as_ref() != Some(a.id()))
                })
                .or_else(|| usable.iter().position(|(_, p)| p.can_managed_spawn()))
                .unwrap_or(0)
        } else {
            usable
                .iter()
                .position(|(_, p)| p.can_managed_spawn())
                .unwrap_or(0)
        };

        let (adapter, probed) = usable.swap_remove(chosen_idx);
        let mut advisories = Vec::new();
        if is_review && (usable_count == 1 || prior_id.as_ref() == Some(adapter.id())) {
            advisories.push(non_independent_advisory(adapter.id()));
        }

        Ok(ResolvedEngine {
            adapter,
            probe: probed,
            advisories,
            usable_engine_count: usable_count,
        })
    }
}

fn non_independent_advisory(engine: &EngineId) -> EngineAdvisory {
    EngineAdvisory {
        code: codes::REVIEW_NOT_INDEPENDENT.to_string(),
        message: format!(
            "Review is running on engine '{}' without an independent second engine; continuing in single-agent mode (non-blocking).",
            engine
        ),
    }
}

/// Clamps an automatic reasoning effort request unconditionally so it never exceeds
/// `project_cap` or `AUTO_EFFORT_CAP` (`"high"`), returning `(effective, clamped_from)`.
pub fn clamp_auto_effort(
    requested: Option<&str>,
    project_cap: Option<&str>,
) -> (String, Option<String>) {
    let raw = requested.unwrap_or(AUTO_EFFORT_CAP).trim();
    let normalized = if raw.is_empty() {
        AUTO_EFFORT_CAP.to_string()
    } else {
        raw.to_ascii_lowercase()
    };
    let capped_global = cap_auto_label(&normalized);
    let max_cap = effective_auto_cap(project_cap);
    let req_rank = crate::worker_effort::rank(Some(capped_global));
    let cap_rank = crate::worker_effort::rank(Some(max_cap));
    let effective = match (req_rank, cap_rank) {
        (Some(r), Some(c)) if r > c => max_cap.to_string(),
        (Some(_), _) => capped_global.to_string(),
        (None, _) => max_cap.to_string(),
    };
    let clamped_from = (effective != normalized).then_some(normalized);
    (effective, clamped_from)
}

/// Builds the common non-secret OAH supervisor environment variables attached to every managed spawn.
pub fn common_worker_env(
    engine: &EngineId,
    req: &SpawnRequest,
    bundle: &InjectionBundle,
    effective_effort: &str,
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert(String::from("OAH_WORKER"), String::from("1"));
    env.insert(String::from("OAH_SUPERVISOR_ENGINE"), engine.as_str());
    env.insert(String::from("OAH_SUPERVISOR_TASK"), req.task.clone());
    env.insert(String::from("OAH_SUPERVISOR_ROLE"), req.role.clone());
    env.insert(
        String::from("OAH_SUPERVISOR_EFFORT"),
        effective_effort.to_string(),
    );
    env.insert(
        String::from("OAH_SUPERVISOR_BUNDLE_DIGEST"),
        bundle.bundle_digest.clone(),
    );
    if !req.scope.is_empty() {
        env.insert(String::from("OAH_SUPERVISOR_SCOPE"), req.scope.join(","));
    }
    env
}

/// Builds the combined worker prompt consisting of the bounded discipline injection header + brief.
pub fn compose_worker_prompt(req: &SpawnRequest, bundle: &InjectionBundle) -> String {
    let header = bundle.render_prompt_header();
    if header.is_empty() {
        req.brief.clone()
    } else {
        format!("{header}\n\n---\n\n{}", req.brief)
    }
}

/// Validates an executable path & argv against shell wrappers and forbidden control characters (§10.3 #4).
pub fn validate_non_shell_invocation(
    program: &Path,
    args: &[String],
) -> Result<(), SupervisorError> {
    if !program.is_absolute() {
        return Err(SupervisorError::invalid_request(format!(
            "engine executable must be an absolute path: {}",
            program.display()
        )));
    }
    let prog_text = program.to_string_lossy();
    if prog_text.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(SupervisorError::invalid_request(
            "engine executable contains forbidden control characters",
        ));
    }
    let file_name = program
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(
        file_name.as_str(),
        "sh" | "bash"
            | "zsh"
            | "dash"
            | "cmd"
            | "cmd.exe"
            | "powershell"
            | "powershell.exe"
            | "pwsh"
    ) && args
        .iter()
        .any(|a| matches!(a.to_ascii_lowercase().as_str(), "-c" | "/c" | "-command"))
    {
        return Err(SupervisorError::invalid_request(format!(
            "shell wrapper invocation ({file_name}) is forbidden for Supervisor engine adapters"
        )));
    }
    for arg in args {
        if arg.contains('\0') {
            return Err(SupervisorError::invalid_request(
                "engine argument contains an embedded NUL byte",
            ));
        }
    }
    Ok(())
}

/// Resolves a command name against `env`'s `PATH` (or accepts an existing absolute path).
pub fn find_executable_in_env(env: &Env, command: &str) -> Option<PathBuf> {
    let trimmed = command.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    let direct = Path::new(trimmed);
    if direct.is_absolute() {
        return direct.is_file().then(|| direct.to_path_buf());
    }
    let path_var = env.non_empty("PATH")?;
    for dir in std::env::split_paths(path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(trimmed);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            for ext in [".exe", ".cmd", ".bat"] {
                let win_cand = dir.join(format!("{trimmed}{ext}"));
                if win_cand.is_file() {
                    return Some(win_cand);
                }
            }
        }
    }
    None
}
