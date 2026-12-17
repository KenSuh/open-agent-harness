// 내장 Supervisor 설정과 비활성화 우선순위: CLI 플래그·환경변수·프로젝트 설정·사용자 설정을 읽어 일관된 정책으로 합친다.
//! Supervisor configuration (`[supervisor]` in `$OAH_HOME/settings.toml` and `.oah/config.toml`),
//! instance scope key derivation, and opt-out precedence resolution.

use super::{StartReason, SupervisorError};
use crate::config::{ConfigFile, Value};
use crate::fsx::Fingerprint;
use crate::paths::{self, Env};
use crate::worker_effort::{AUTO_EFFORT_CAP, effective_auto_cap};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Hard cap on concurrent managed workers per Supervisor daemon (§10.2).
pub const HARD_MAX_CONCURRENT_WORKERS: usize = 64;
/// Default concurrent managed workers per Supervisor daemon (§12.1).
pub const DEFAULT_MAX_CONCURRENT_WORKERS: usize = 16;
/// Default idle auto-shutdown timeout in seconds (§3.4, §12.1).
pub const DEFAULT_IDLE_SHUTDOWN_SECS: u64 = 1800;
/// Default stall warning silence threshold in seconds (§12.1).
pub const DEFAULT_STALL_WARN_SECS: u64 = 225;
/// Default stall timeout silence threshold in seconds (§12.1).
pub const DEFAULT_STALL_TIMEOUT_SECS: u64 = 300;
/// Default hard worker timeout in seconds (§12.1).
pub const DEFAULT_WORKER_TIMEOUT_SECS: u64 = 1800;

/// User-level `[supervisor]` preferences from `$OAH_HOME/settings.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupervisorUserConfig {
    pub auto_start: bool,
    pub idle_shutdown_secs: u64,
    pub max_concurrent_workers: usize,
    pub default_stall_warn_secs: u64,
    pub default_stall_timeout_secs: u64,
    pub default_worker_timeout_secs: u64,
}

impl Default for SupervisorUserConfig {
    fn default() -> Self {
        Self {
            auto_start: true,
            idle_shutdown_secs: DEFAULT_IDLE_SHUTDOWN_SECS,
            max_concurrent_workers: DEFAULT_MAX_CONCURRENT_WORKERS,
            default_stall_warn_secs: DEFAULT_STALL_WARN_SECS,
            default_stall_timeout_secs: DEFAULT_STALL_TIMEOUT_SECS,
            default_worker_timeout_secs: DEFAULT_WORKER_TIMEOUT_SECS,
        }
    }
}

/// Optional multiplexer-neutral wakeup hook under `[supervisor.wakeup]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeupConfig {
    pub enabled: bool,
    pub min_severity: String,
    pub command: Vec<String>,
}

impl Default for WakeupConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            min_severity: String::from("error"),
            command: Vec::new(),
        }
    }
}

/// Declarative custom engine adapter entry under `[supervisor.engines.<id>]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomEngineConfig {
    pub command: String,
    pub spawn_args: Vec<String>,
    pub effort_flag: Option<String>,
}

/// Project-level `[supervisor]` overrides from `.oah/config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupervisorProjectConfig {
    pub enabled: bool,
    pub strict_rules: bool,
    pub strict_context_mode_option_a: bool,
    pub effort_cap: String,
    pub wakeup: WakeupConfig,
    pub engines: BTreeMap<String, CustomEngineConfig>,
}

impl Default for SupervisorProjectConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            strict_rules: false,
            strict_context_mode_option_a: true,
            effort_cap: String::from(AUTO_EFFORT_CAP),
            wakeup: WakeupConfig::default(),
            engines: BTreeMap::new(),
        }
    }
}

/// Reason a Supervisor start or invocation was opted out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptOutSource {
    /// `--no-supervisor` CLI flag (highest precedence).
    CliFlag,
    /// `OAH_NO_SUPERVISOR=1` or `OAH_SUPERVISOR=off`.
    EnvVar,
    /// Project `.oah/config.toml` `[supervisor] enabled = false`.
    ProjectConfig,
    /// User `$OAH_HOME/settings.toml` `[supervisor] auto_start = false`.
    UserAutoStartOff,
}

impl OptOutSource {
    pub fn description(&self) -> &'static str {
        match self {
            Self::CliFlag => "disabled by --no-supervisor",
            Self::EnvVar => "disabled by OAH_NO_SUPERVISOR / OAH_SUPERVISOR environment variable",
            Self::ProjectConfig => "disabled by [supervisor] enabled = false in .oah/config.toml",
            Self::UserAutoStartOff => {
                "auto-start disabled by [supervisor] auto_start = false in settings.toml"
            }
        }
    }
}

/// Instance isolation mode (§3.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstanceScope {
    /// Shared per-user Supervisor daemon keyed by canonical `OAH_HOME`.
    UserHome,
    /// Isolated per-project Supervisor daemon keyed by `OAH_HOME || '\0' || canonical_project_root`.
    Project(PathBuf),
}

/// Resolved Supervisor configuration for a single invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveSupervisorConfig {
    pub oah_home: PathBuf,
    pub project_root: Option<PathBuf>,
    pub scope: InstanceScope,
    pub instance_key: String,
    pub state_dir: PathBuf,
    pub user: SupervisorUserConfig,
    pub project: SupervisorProjectConfig,
    pub cli_no_supervisor: bool,
}

impl EffectiveSupervisorConfig {
    /// Resolves configuration from `env`, an optional explicit `project_root`, and CLI flags.
    pub fn resolve(
        env: &Env,
        project_root: Option<&Path>,
        cli_no_supervisor: bool,
        isolated: bool,
    ) -> Result<Self, SupervisorError> {
        let raw_home = paths::oah_home(env)?;
        let canonical_home = canonical_or_lexical(&raw_home);

        let user = read_user_config(&paths::settings_file(env)?)?;

        let resolved_project = match project_root {
            Some(path) => Some(canonical_or_lexical(&absolute_in(env, path))),
            None => paths::locate_project(env, env.cwd())
                .ok()
                .map(|project| canonical_or_lexical(&project.root)),
        };

        let project = match &resolved_project {
            Some(root) => read_project_config(&root.join(".oah").join("config.toml"))?,
            None => SupervisorProjectConfig::default(),
        };

        let env_isolated = env
            .var("OAH_SUPERVISOR_SCOPE")
            .and_then(|v| v.to_str())
            .is_some_and(|v| v.eq_ignore_ascii_case("project"));

        let scope = if isolated || env_isolated {
            let proj = resolved_project
                .clone()
                .unwrap_or_else(|| canonical_or_lexical(env.cwd()));
            InstanceScope::Project(proj)
        } else {
            InstanceScope::UserHome
        };

        let instance_key = derive_instance_key(&canonical_home, &scope);
        let state_dir = match &scope {
            InstanceScope::UserHome => raw_home.join("supervisor"),
            InstanceScope::Project(_) => raw_home
                .join("supervisor")
                .join("isolated")
                .join(&instance_key),
        };

        Ok(Self {
            oah_home: raw_home,
            project_root: resolved_project,
            scope,
            instance_key,
            state_dir,
            user,
            project,
            cli_no_supervisor,
        })
    }

    /// Evaluates opt-out precedence (§3.2) for the given start reason.
    ///
    /// Precedence (highest to lowest):
    /// 1. `--no-supervisor` CLI flag (blocks all starts, including explicit)
    /// 2. `OAH_NO_SUPERVISOR=1` or `OAH_SUPERVISOR=off` (blocks all starts, including explicit)
    /// 3. `.oah/config.toml` `[supervisor] enabled = false` (suppresses auto-start for that project)
    /// 4. `$OAH_HOME/settings.toml` `[supervisor] auto_start = false` (suppresses auto-start globally;
    ///    explicit `oah supervisor start` still works)
    pub fn opt_out_reason(&self, env: &Env, reason: StartReason) -> Option<OptOutSource> {
        if self.cli_no_supervisor {
            return Some(OptOutSource::CliFlag);
        }
        if env_disables_supervisor(env) {
            return Some(OptOutSource::EnvVar);
        }
        if !reason.is_explicit() {
            if !self.project.enabled {
                return Some(OptOutSource::ProjectConfig);
            }
            if !self.user.auto_start {
                return Some(OptOutSource::UserAutoStartOff);
            }
        }
        None
    }

    /// Ensures the Supervisor is permitted for `reason`, returning `OAH_SUP_DISABLED` if opted out.
    pub fn require_enabled(&self, env: &Env, reason: StartReason) -> Result<(), SupervisorError> {
        if let Some(source) = self.opt_out_reason(env, reason) {
            return Err(SupervisorError::disabled(source.description()));
        }
        Ok(())
    }
}

/// Checks whether `OAH_NO_SUPERVISOR` or `OAH_SUPERVISOR` disables the Supervisor.
pub fn env_disables_supervisor(env: &Env) -> bool {
    if let Some(val) = env.var("OAH_NO_SUPERVISOR").and_then(|v| v.to_str()) {
        let trimmed = val.trim();
        if trimmed == "1"
            || trimmed.eq_ignore_ascii_case("true")
            || trimmed.eq_ignore_ascii_case("yes")
            || trimmed.eq_ignore_ascii_case("on")
        {
            return true;
        }
    }
    if let Some(val) = env.var("OAH_SUPERVISOR").and_then(|v| v.to_str()) {
        let trimmed = val.trim();
        if trimmed.eq_ignore_ascii_case("off")
            || trimmed == "0"
            || trimmed.eq_ignore_ascii_case("false")
            || trimmed.eq_ignore_ascii_case("no")
            || trimmed.eq_ignore_ascii_case("disabled")
        {
            return true;
        }
    }
    false
}

/// Derives `v1-<32 hex>` instance key matching `bridge/broker/service.rs` (§3.1).
pub fn derive_instance_key(canonical_oah_home: &Path, scope: &InstanceScope) -> String {
    let mut bytes = path_identity_bytes(canonical_oah_home);
    if let InstanceScope::Project(project_root) = scope {
        bytes.push(0);
        bytes.extend_from_slice(&path_identity_bytes(project_root));
    }
    let hex = Fingerprint::of(&bytes).to_hex();
    format!("v1-{}", &hex[..32])
}

#[cfg(unix)]
fn path_identity_bytes(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(windows)]
fn path_identity_bytes(path: &Path) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .flat_map(|unit| unit.to_le_bytes())
        .collect()
}

#[cfg(not(any(unix, windows)))]
fn path_identity_bytes(path: &Path) -> Vec<u8> {
    path.to_string_lossy().into_owned().into_bytes()
}

fn canonical_or_lexical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn absolute_in(env: &Env, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        env.cwd().join(path)
    }
}

/// Reads `[supervisor]` from `$OAH_HOME/settings.toml`. Missing file returns defaults.
pub fn read_user_config(path: &Path) -> Result<SupervisorUserConfig, SupervisorError> {
    let file = ConfigFile::read(path).map_err(|err| {
        SupervisorError::invalid_request(format!(
            "invalid supervisor settings in {}: {}",
            path.display(),
            err.message()
        ))
    })?;
    let mut cfg = SupervisorUserConfig::default();
    let Some(Value::Table(table)) = file.values().get("supervisor") else {
        return Ok(cfg);
    };
    if let Some(b) = get_bool(table, "auto_start") {
        cfg.auto_start = b;
    }
    if let Some(n) = get_u64(table, "idle_shutdown_secs") {
        cfg.idle_shutdown_secs = n;
    }
    if let Some(n) = get_u64(table, "max_concurrent_workers") {
        cfg.max_concurrent_workers = usize::try_from(n)
            .unwrap_or(HARD_MAX_CONCURRENT_WORKERS)
            .clamp(1, HARD_MAX_CONCURRENT_WORKERS);
    }
    if let Some(n) = get_u64(table, "default_stall_warn_secs") {
        cfg.default_stall_warn_secs = n;
    }
    if let Some(n) = get_u64(table, "default_stall_timeout_secs") {
        cfg.default_stall_timeout_secs = n;
    }
    if let Some(n) = get_u64(table, "default_worker_timeout_secs") {
        cfg.default_worker_timeout_secs = n;
    }
    Ok(cfg)
}

/// Reads `[supervisor]` from `<project>/.oah/config.toml`. Missing file returns defaults.
pub fn read_project_config(path: &Path) -> Result<SupervisorProjectConfig, SupervisorError> {
    let file = ConfigFile::read(path).map_err(|err| {
        SupervisorError::invalid_request(format!(
            "invalid supervisor project config in {}: {}",
            path.display(),
            err.message()
        ))
    })?;
    let mut cfg = SupervisorProjectConfig::default();
    let Some(Value::Table(table)) = file.values().get("supervisor") else {
        return Ok(cfg);
    };
    if let Some(b) = get_bool(table, "enabled") {
        cfg.enabled = b;
    }
    if let Some(b) = get_bool(table, "strict_rules") {
        cfg.strict_rules = b;
    }
    if let Some(b) = get_bool(table, "strict_context_mode_option_a") {
        cfg.strict_context_mode_option_a = b;
    }
    if let Some(cap) = get_str(table, "effort_cap") {
        // Effort cap can never exceed AUTO_EFFORT_CAP ("high") (§7.2, §12.1).
        cfg.effort_cap = effective_auto_cap(Some(cap)).to_string();
    }
    if let Some(Value::Table(wakeup)) = table.get("wakeup") {
        if let Some(b) = get_bool(wakeup, "enabled") {
            cfg.wakeup.enabled = b;
        }
        if let Some(sev) = get_str(wakeup, "min_severity") {
            cfg.wakeup.min_severity = sev.to_ascii_lowercase();
        }
        if let Some(cmd) = get_string_array(wakeup, "command") {
            cfg.wakeup.command = cmd;
        }
    }
    if let Some(Value::Table(engines)) = table.get("engines") {
        for (name, val) in engines.iter() {
            let Value::Table(engine_table) = val else {
                continue;
            };
            let Some(command) = get_str(engine_table, "command") else {
                continue;
            };
            if command.trim().is_empty() {
                continue;
            }
            let spawn_args = get_string_array(engine_table, "spawn_args").unwrap_or_default();
            let effort_flag = get_str(engine_table, "effort_flag").map(ToOwned::to_owned);
            cfg.engines.insert(
                name.to_string(),
                CustomEngineConfig {
                    command: command.to_string(),
                    spawn_args,
                    effort_flag,
                },
            );
        }
    }
    Ok(cfg)
}

fn get_bool(table: &crate::config::Table, key: &str) -> Option<bool> {
    match table.get(key) {
        Some(Value::Boolean(v)) => Some(*v),
        _ => None,
    }
}

fn get_u64(table: &crate::config::Table, key: &str) -> Option<u64> {
    match table.get(key) {
        Some(Value::Integer(v)) => u64::try_from(*v).ok(),
        _ => None,
    }
}

fn get_str<'a>(table: &'a crate::config::Table, key: &str) -> Option<&'a str> {
    match table.get(key) {
        Some(Value::String(s)) => Some(s.as_str()),
        _ => None,
    }
}

fn get_string_array(table: &crate::config::Table, key: &str) -> Option<Vec<String>> {
    match table.get(key) {
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                if let Value::String(s) = item {
                    out.push(s.clone());
                }
            }
            Some(out)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn opt_out_precedence_is_strictly_ordered() {
        let dir = tempfile::tempdir().unwrap();
        let oah_home = dir.path().join("oah-home");
        let proj = dir.path().join("proj");
        fs::create_dir_all(proj.join(".oah")).unwrap();
        fs::create_dir_all(&oah_home).unwrap();

        fs::write(
            oah_home.join("settings.toml"),
            "[supervisor]\nauto_start = false\nidle_shutdown_secs = 42\nmax_concurrent_workers = 999\n",
        )
        .unwrap();
        fs::write(
            proj.join(".oah/config.toml"),
            "[supervisor]\nenabled = false\neffort_cap = \"max\"\n",
        )
        .unwrap();

        let env = Env::new(&proj)
            .unwrap()
            .with("OAH_HOME", &oah_home)
            .with("HOME", dir.path());

        // 1. User settings parsed and clamped
        let cfg = EffectiveSupervisorConfig::resolve(&env, Some(&proj), false, false).unwrap();
        assert!(!cfg.user.auto_start);
        assert_eq!(cfg.user.idle_shutdown_secs, 42);
        assert_eq!(cfg.user.max_concurrent_workers, HARD_MAX_CONCURRENT_WORKERS);
        assert!(!cfg.project.enabled);
        assert_eq!(cfg.project.effort_cap, "high");

        // Auto start blocked by project config (level 3 beats level 4)
        assert_eq!(
            cfg.opt_out_reason(&env, StartReason::AutoCli),
            Some(OptOutSource::ProjectConfig)
        );
        // Explicit CLI start allowed when only project/user auto_start are off
        assert_eq!(cfg.opt_out_reason(&env, StartReason::ExplicitCli), None);

        // Env var blocks even explicit start
        let env_off = env.clone().with("OAH_NO_SUPERVISOR", "1");
        assert_eq!(
            cfg.opt_out_reason(&env_off, StartReason::ExplicitCli),
            Some(OptOutSource::EnvVar)
        );

        let env_sup_off = env.clone().with("OAH_SUPERVISOR", "off");
        assert_eq!(
            cfg.opt_out_reason(&env_sup_off, StartReason::ExplicitCli),
            Some(OptOutSource::EnvVar)
        );

        // CLI flag beats env var
        let cfg_flag =
            EffectiveSupervisorConfig::resolve(&env_off, Some(&proj), true, false).unwrap();
        assert_eq!(
            cfg_flag.opt_out_reason(&env_off, StartReason::ExplicitCli),
            Some(OptOutSource::CliFlag)
        );
    }

    #[test]
    fn user_auto_start_false_blocks_auto_but_not_explicit() {
        let dir = tempfile::tempdir().unwrap();
        let oah_home = dir.path().join("oah-home");
        fs::create_dir_all(&oah_home).unwrap();
        fs::write(
            oah_home.join("settings.toml"),
            "[supervisor]\nauto_start = false\n",
        )
        .unwrap();
        let env = Env::new(dir.path())
            .unwrap()
            .with("OAH_HOME", &oah_home)
            .with("HOME", dir.path());
        let cfg = EffectiveSupervisorConfig::resolve(&env, Some(dir.path()), false, false).unwrap();
        assert_eq!(
            cfg.opt_out_reason(&env, StartReason::AutoCli),
            Some(OptOutSource::UserAutoStartOff)
        );
        assert_eq!(cfg.opt_out_reason(&env, StartReason::ExplicitCli), None);
    }

    #[test]
    fn isolated_scope_derives_distinct_key_and_state_dir() {
        let dir = tempfile::tempdir().unwrap();
        let oah_home = dir.path().join("home");
        let p1 = dir.path().join("p1");
        let p2 = dir.path().join("p2");
        fs::create_dir_all(&oah_home).unwrap();
        fs::create_dir_all(&p1).unwrap();
        fs::create_dir_all(&p2).unwrap();
        let env = Env::new(&p1).unwrap().with("OAH_HOME", &oah_home);
        let shared = EffectiveSupervisorConfig::resolve(&env, Some(&p1), false, false).unwrap();
        let iso1 = EffectiveSupervisorConfig::resolve(&env, Some(&p1), false, true).unwrap();
        let iso2 = EffectiveSupervisorConfig::resolve(&env, Some(&p2), false, true).unwrap();
        assert_ne!(shared.instance_key, iso1.instance_key);
        assert_ne!(iso1.instance_key, iso2.instance_key);
        assert!(
            iso1.state_dir
                .starts_with(oah_home.join("supervisor/isolated"))
        );
    }
}
