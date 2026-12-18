#[cfg(windows)]
use std::ffi::OsStr;
use std::{
    ffi::OsString,
    fmt,
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as JsonValue, json};
use toml_edit::{Array, DocumentMut, Item, Table, value};

#[cfg(windows)]
use crate::fsx::FileLock;
use crate::{
    Coded,
    context_mode::{self, Engine as ContextEngine},
    fsx::{self, LockOptions, RegularOpenError, links},
    paths::{self, Env},
    proc::resolve::{self, Resolution, Rule},
};

const SERVER_NAME: &str = "oah";
const ARGS: [&str; 2] = ["mcp", "serve"];

/// Supported agent MCP configuration targets for `oah mcp serve` auto-registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum McpTarget {
    ClaudeCode,
    Codex,
    Antigravity,
    Cursor,
}

impl McpTarget {
    pub const ALL: [Self; 4] = [
        Self::ClaudeCode,
        Self::Codex,
        Self::Antigravity,
        Self::Cursor,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
            Self::Cursor => "cursor",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
            Self::Cursor => "Cursor",
        }
    }

    /// Default configuration path under `home` (used when no profile override env var is active).
    pub fn config_path(self, home: &Path) -> PathBuf {
        match self {
            Self::ClaudeCode => home.join(".claude.json"),
            Self::Codex => home.join(".codex/config.toml"),
            Self::Antigravity => home.join(".gemini/config/mcp_config.json"),
            Self::Cursor => home.join(".cursor/mcp.json"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpRegisterAction {
    Created,
    Updated,
    AlreadyConfigured,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpPreviewAction {
    Create,
    Update,
    AlreadyConfigured,
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpTargetOutcome {
    pub target: McpTarget,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_path: Option<String>,
    pub action: McpRegisterAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpRegisterReport {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub targets: Vec<McpTargetOutcome>,
}

impl McpRegisterReport {
    pub fn has_failures(&self) -> bool {
        self.error.is_some()
            || self
                .targets
                .iter()
                .any(|item| item.action == McpRegisterAction::Failed)
    }

    pub fn changed_count(&self) -> usize {
        self.targets
            .iter()
            .filter(|item| {
                matches!(
                    item.action,
                    McpRegisterAction::Created | McpRegisterAction::Updated
                )
            })
            .count()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpPreviewEntry {
    pub target: McpTarget,
    pub path: Option<PathBuf>,
    pub display_path: Option<String>,
    pub action: McpPreviewAction,
    pub error: Option<String>,
    pub(crate) before_bytes: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpPreviewReport {
    pub command: Option<String>,
    pub error: Option<String>,
    pub targets: Vec<McpPreviewEntry>,
}

impl McpPreviewReport {
    pub fn planned_writes(&self) -> usize {
        self.targets
            .iter()
            .filter(|item| {
                matches!(
                    item.action,
                    McpPreviewAction::Create | McpPreviewAction::Update
                )
            })
            .count()
    }

    pub fn has_errors(&self) -> bool {
        self.error.is_some()
            || self
                .targets
                .iter()
                .any(|item| item.action == McpPreviewAction::Refused)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpRegisterError {
    pub target: McpTarget,
    pub path: PathBuf,
    pub message: String,
}

impl fmt::Display for McpRegisterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} ({}): {}",
            self.target.label(),
            self.path.display(),
            self.message
        )
    }
}

impl std::error::Error for McpRegisterError {}

/// Resolve a stable installed `oah` executable path for MCP client configs.
///
/// Prefers the maintained CLI path (`OAH_HOME/bin/oah`), then `oah` resolved on `PATH`,
/// then the current process executable only when its file name is `oah` (or `oah.exe`).
/// Every candidate must be a usable executable (on Unix, a regular file with execute permission).
pub fn resolve_oah_command(env: &Env) -> Result<String, String> {
    if let Ok(maintained) = paths::cli_bin(env)
        && is_usable_executable(&maintained)
    {
        return path_to_utf8(&maintained);
    }
    if let Resolution::Found(found) = resolve::resolve(env, SERVER_NAME, Rule::host())
        && is_usable_executable(&found.source)
    {
        return path_to_utf8(&found.source);
    }
    if let Ok(current) = std::env::current_exe()
        && is_oah_binary_name(&current)
        && is_usable_executable(&current)
    {
        return path_to_utf8(&current);
    }
    Err(String::from(
        "could not locate a usable installed oah executable; install an executable oah into OAH_HOME/bin or add it to PATH",
    ))
}

fn is_usable_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            && rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok()
    }
    #[cfg(not(unix))]
    {
        fs::metadata(path).is_ok_and(|meta| meta.is_file())
    }
}

fn is_oah_binary_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            if cfg!(windows) {
                name.eq_ignore_ascii_case("oah.exe")
            } else {
                name == "oah"
            }
        })
}

fn path_to_utf8(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| String::from("resolved oah executable path is not valid UTF-8"))
}

/// Resolve the active profile configuration path for `target`, reusing `context_mode::config_path`
/// so absolute profile overrides (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`) are honored and relative
/// overrides or missing/relative home directories are rejected cleanly.
pub fn resolve_target_path(env: &Env, target: McpTarget) -> Result<PathBuf, String> {
    match target {
        McpTarget::ClaudeCode => {
            context_mode::config_path(env, ContextEngine::Claude).map_err(|err| err.message())
        }
        McpTarget::Codex => {
            context_mode::config_path(env, ContextEngine::Codex).map_err(|err| err.message())
        }
        McpTarget::Antigravity => {
            context_mode::config_path(env, ContextEngine::Agy).map_err(|err| err.message())
        }
        McpTarget::Cursor => paths::user_home(env)
            .map(|home| home.join(".cursor/mcp.json"))
            .map_err(|err| err.message().to_owned()),
    }
}

fn entry_present(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn is_target_installed(env: &Env, target: McpTarget, config_path: &Path, home: &Path) -> bool {
    if entry_present(config_path) {
        return true;
    }
    match target {
        McpTarget::ClaudeCode => {
            if env.non_empty("CLAUDE_CONFIG_DIR").is_some() {
                config_path.parent().is_some_and(entry_present)
            } else {
                entry_present(&home.join(".claude"))
            }
        }
        McpTarget::Codex => config_path.parent().is_some_and(entry_present),
        // Do NOT infer Antigravity solely from a generic `~/.gemini` directory.
        McpTarget::Antigravity => {
            config_path.parent().is_some_and(entry_present)
                || entry_present(&home.join(".gemini/antigravity"))
                || entry_present(&home.join(".gemini/antigravity-cli"))
        }
        McpTarget::Cursor => config_path.parent().is_some_and(entry_present),
    }
}

/// Detect installed agent targets under the active profile paths.
pub fn detect_installed_targets(env: &Env) -> Vec<McpTarget> {
    let Ok(home) = paths::user_home(env) else {
        return Vec::new();
    };
    McpTarget::ALL
        .into_iter()
        .filter(|&target| {
            resolve_target_path(env, target)
                .is_ok_and(|path| is_target_installed(env, target, &path, &home))
        })
        .collect()
}

/// Preview `oah mcp serve` registration across all detected targets without modifying disk.
pub fn preview_detected(env: &Env) -> McpPreviewReport {
    let home = match paths::user_home(env) {
        Ok(home) => home,
        Err(err) => {
            return McpPreviewReport {
                command: None,
                error: Some(sanitize_message(env, err.message())),
                targets: Vec::new(),
            };
        }
    };

    let resolved_cmd = resolve_oah_command(env);
    let mut entries = Vec::new();

    for target in McpTarget::ALL {
        let path = match resolve_target_path(env, target) {
            Ok(path) => path,
            Err(err) => {
                entries.push(McpPreviewEntry {
                    target,
                    path: None,
                    display_path: None,
                    action: McpPreviewAction::Refused,
                    error: Some(sanitize_message(env, &err)),
                    before_bytes: None,
                });
                continue;
            }
        };
        if !is_target_installed(env, target, &path, &home) {
            continue;
        }
        let display = display_path(env, &path);
        match preview_target_at(target, &path, resolved_cmd.as_deref()) {
            Ok((action, before_bytes)) => entries.push(McpPreviewEntry {
                target,
                path: Some(path),
                display_path: Some(display),
                action,
                error: None,
                before_bytes,
            }),
            Err(err) => entries.push(McpPreviewEntry {
                target,
                path: Some(path),
                display_path: Some(display),
                action: McpPreviewAction::Refused,
                error: Some(sanitize_message(env, &err)),
                before_bytes: None,
            }),
        }
    }

    let command = resolved_cmd.as_ref().ok().cloned();
    let error = if !entries.is_empty() {
        resolved_cmd
            .as_ref()
            .err()
            .map(|err| sanitize_message(env, err))
    } else {
        None
    };

    McpPreviewReport {
        command,
        error,
        targets: entries,
    }
}

/// Register `oah mcp serve` for all detected installed agents, returning per-target outcomes
/// without aborting on the first bad file.
pub fn register_detected(env: &Env) -> McpRegisterReport {
    let home = match paths::user_home(env) {
        Ok(home) => home,
        Err(err) => {
            return McpRegisterReport {
                command: None,
                error: Some(sanitize_message(env, err.message())),
                targets: Vec::new(),
            };
        }
    };

    let resolved_cmd = resolve_oah_command(env);
    let mut outcomes = Vec::new();

    for target in McpTarget::ALL {
        let path = match resolve_target_path(env, target) {
            Ok(path) => path,
            Err(err) => {
                outcomes.push(McpTargetOutcome {
                    target,
                    path: None,
                    display_path: None,
                    action: McpRegisterAction::Failed,
                    error: Some(sanitize_message(env, &err)),
                });
                continue;
            }
        };
        if !is_target_installed(env, target, &path, &home) {
            continue;
        }
        let display = display_path(env, &path);
        let command = match &resolved_cmd {
            Ok(cmd) => cmd.as_str(),
            Err(err) => {
                outcomes.push(McpTargetOutcome {
                    target,
                    path: Some(path),
                    display_path: Some(display),
                    action: McpRegisterAction::Failed,
                    error: Some(sanitize_message(env, err)),
                });
                continue;
            }
        };
        match register_target_at(target, &path, command) {
            Ok(action) => outcomes.push(McpTargetOutcome {
                target,
                path: Some(path),
                display_path: Some(display),
                action,
                error: None,
            }),
            Err(err) => outcomes.push(McpTargetOutcome {
                target,
                path: Some(path),
                display_path: Some(display),
                action: McpRegisterAction::Failed,
                error: Some(sanitize_message(env, &err)),
            }),
        }
    }

    let command = resolved_cmd.as_ref().ok().cloned();
    let error = if !outcomes.is_empty() {
        resolved_cmd
            .as_ref()
            .err()
            .map(|err| sanitize_message(env, err))
    } else {
        None
    };

    McpRegisterReport {
        command,
        error,
        targets: outcomes,
    }
}

/// Apply only the exact MCP targets, paths, command, and actions that were previewed and approved.
///
/// Any target that was not in the previewed plan, or whose target path, resolved command, or
/// pre-existing file contents changed after preview, is left untouched and reported as failed
/// (pending) so the user can review a fresh plan.
pub fn apply_previewed(env: &Env, preview: &McpPreviewReport) -> McpRegisterReport {
    let home = paths::user_home(env);
    let current_cmd = resolve_oah_command(env);
    let mut outcomes = Vec::new();
    let mut report_error = preview.error.clone();

    for entry in &preview.targets {
        let display = entry
            .display_path
            .clone()
            .or_else(|| entry.path.as_deref().map(|p| display_path(env, p)));

        match entry.action {
            McpPreviewAction::Refused => {
                outcomes.push(McpTargetOutcome {
                    target: entry.target,
                    path: entry.path.clone(),
                    display_path: display,
                    action: McpRegisterAction::Failed,
                    error: entry
                        .error
                        .clone()
                        .or_else(|| Some(String::from("target was refused in preview"))),
                });
            }
            McpPreviewAction::AlreadyConfigured => {
                let Some(expected_path) = entry.path.as_deref() else {
                    outcomes.push(McpTargetOutcome {
                        target: entry.target,
                        path: None,
                        display_path: display,
                        action: McpRegisterAction::Failed,
                        error: Some(String::from(
                            "previewed target path is missing; run oah init again",
                        )),
                    });
                    continue;
                };
                let current_path = resolve_target_path(env, entry.target);
                if current_path.as_deref() != Ok(expected_path) {
                    outcomes.push(McpTargetOutcome {
                        target: entry.target,
                        path: Some(expected_path.to_path_buf()),
                        display_path: display,
                        action: McpRegisterAction::Failed,
                        error: Some(String::from(
                            "target configuration path changed after preview; run oah init again to see the new plan",
                        )),
                    });
                    continue;
                }
                let missing_cmd =
                    String::from("previewed oah executable is missing; run oah init again");
                let expected_cmd = preview.command.as_deref().ok_or(&missing_cmd);
                match preview_target_at(entry.target, expected_path, expected_cmd) {
                    Ok((McpPreviewAction::AlreadyConfigured, _)) => {
                        outcomes.push(McpTargetOutcome {
                            target: entry.target,
                            path: Some(expected_path.to_path_buf()),
                            display_path: display,
                            action: McpRegisterAction::AlreadyConfigured,
                            error: None,
                        });
                    }
                    Ok(_) => {
                        outcomes.push(McpTargetOutcome {
                            target: entry.target,
                            path: Some(expected_path.to_path_buf()),
                            display_path: display,
                            action: McpRegisterAction::Failed,
                            error: Some(String::from(
                                "configuration changed after preview; left untouched — run oah init again to see the new plan",
                            )),
                        });
                    }
                    Err(err) => {
                        outcomes.push(McpTargetOutcome {
                            target: entry.target,
                            path: Some(expected_path.to_path_buf()),
                            display_path: display,
                            action: McpRegisterAction::Failed,
                            error: Some(sanitize_message(env, &err)),
                        });
                    }
                }
            }
            McpPreviewAction::Create | McpPreviewAction::Update => {
                let Some(expected_path) = entry.path.as_deref() else {
                    outcomes.push(McpTargetOutcome {
                        target: entry.target,
                        path: None,
                        display_path: display,
                        action: McpRegisterAction::Failed,
                        error: Some(String::from(
                            "previewed target path is missing; run oah init again",
                        )),
                    });
                    continue;
                };
                if resolve_target_path(env, entry.target).as_deref() != Ok(expected_path) {
                    outcomes.push(McpTargetOutcome {
                        target: entry.target,
                        path: Some(expected_path.to_path_buf()),
                        display_path: display,
                        action: McpRegisterAction::Failed,
                        error: Some(String::from(
                            "target configuration path changed after preview; left untouched — run oah init again to see the new plan",
                        )),
                    });
                    continue;
                }
                let Some(expected_cmd) = preview.command.as_deref() else {
                    outcomes.push(McpTargetOutcome {
                        target: entry.target,
                        path: Some(expected_path.to_path_buf()),
                        display_path: display,
                        action: McpRegisterAction::Failed,
                        error: Some(String::from(
                            "previewed oah executable is unavailable; run oah init again",
                        )),
                    });
                    continue;
                };
                if current_cmd.as_deref() != Ok(expected_cmd) {
                    outcomes.push(McpTargetOutcome {
                        target: entry.target,
                        path: Some(expected_path.to_path_buf()),
                        display_path: display,
                        action: McpRegisterAction::Failed,
                        error: Some(String::from(
                            "resolved oah executable changed after preview; left untouched — run oah init again to review the new plan",
                        )),
                    });
                    continue;
                }
                let expected_write = match entry.action {
                    McpPreviewAction::Create => ExpectedWrite::Create,
                    McpPreviewAction::Update => {
                        ExpectedWrite::Update(entry.before_bytes.as_deref())
                    }
                    _ => unreachable!(),
                };
                match register_target_at_with_hooks(
                    entry.target,
                    expected_path,
                    expected_cmd,
                    expected_write,
                    || {},
                    || {},
                ) {
                    Ok(action) => outcomes.push(McpTargetOutcome {
                        target: entry.target,
                        path: Some(expected_path.to_path_buf()),
                        display_path: display,
                        action,
                        error: None,
                    }),
                    Err(err) => outcomes.push(McpTargetOutcome {
                        target: entry.target,
                        path: Some(expected_path.to_path_buf()),
                        display_path: display,
                        action: McpRegisterAction::Failed,
                        error: Some(sanitize_message(env, &err)),
                    }),
                }
            }
        }
    }

    // Never silently write targets that became available after the user confirmed the preview;
    // surface them as pending/failed so the user can review a fresh plan.
    if let Ok(home) = &home {
        for target in McpTarget::ALL {
            if preview.targets.iter().any(|entry| entry.target == target) {
                continue;
            }
            if let Ok(path) = resolve_target_path(env, target)
                && is_target_installed(env, target, &path, home)
            {
                let display = display_path(env, &path);
                outcomes.push(McpTargetOutcome {
                    target,
                    path: Some(path),
                    display_path: Some(display),
                    action: McpRegisterAction::Failed,
                    error: Some(String::from(
                        "detected after preview; left untouched — run oah init again to review the new plan",
                    )),
                });
            }
        }
    } else if preview.targets.is_empty() && report_error.is_none() {
        report_error = home.err().map(|err| sanitize_message(env, err.message()));
    }

    McpRegisterReport {
        command: preview.command.clone(),
        error: report_error,
        targets: outcomes,
    }
}

/// Format MCP preview lines for `oah init --dry-run` and pre-confirmation `oah init`.
pub fn format_preview_lines(report: &McpPreviewReport) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push("MCP servers (`oah mcp serve`):".into());
    if report.targets.is_empty() {
        if let Some(error) = &report.error {
            lines.push(format!("  refused    {error}"));
        } else {
            lines.push("  none detected".into());
        }
        return lines;
    }
    if let Some(error) = &report.error {
        lines.push(format!("  error      {error}"));
    }
    for entry in &report.targets {
        let loc = entry
            .display_path
            .as_deref()
            .map(|path| format!(" ({path})"))
            .unwrap_or_default();
        match entry.action {
            McpPreviewAction::Create => {
                lines.push(format!("  create     {}{loc}", entry.target.label()));
            }
            McpPreviewAction::Update => {
                lines.push(format!("  update     {}{loc}", entry.target.label()));
            }
            McpPreviewAction::AlreadyConfigured => {
                lines.push(format!(
                    "  unchanged  {}{loc}: already configured",
                    entry.target.label()
                ));
            }
            McpPreviewAction::Refused => {
                let reason = entry.error.as_deref().unwrap_or("cannot register");
                lines.push(format!(
                    "  refused    {}{loc}: {reason}",
                    entry.target.label()
                ));
            }
        }
    }
    lines
}

/// Format MCP apply outcome lines for `oah init`.
pub fn format_apply_lines(report: &McpRegisterReport) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push("MCP servers (`oah mcp serve`):".into());
    if report.targets.is_empty() {
        if let Some(error) = &report.error {
            lines.push(format!("  failed     {error}"));
        } else {
            lines.push("  none detected".into());
        }
        return lines;
    }
    if let Some(error) = &report.error {
        lines.push(format!("  error      {error}"));
    }
    for entry in &report.targets {
        let loc = entry
            .display_path
            .as_deref()
            .map(|path| format!(" ({path})"))
            .unwrap_or_default();
        match entry.action {
            McpRegisterAction::Created => {
                lines.push(format!("  created    {}{loc}", entry.target.label()));
            }
            McpRegisterAction::Updated => {
                lines.push(format!("  updated    {}{loc}", entry.target.label()));
            }
            McpRegisterAction::AlreadyConfigured => {
                lines.push(format!(
                    "  unchanged  {}{loc}: already configured",
                    entry.target.label()
                ));
            }
            McpRegisterAction::Failed => {
                let reason = entry.error.as_deref().unwrap_or("registration failed");
                lines.push(format!(
                    "  failed     {}{loc}: {reason}",
                    entry.target.label()
                ));
            }
        }
    }
    lines
}

#[derive(Clone, Copy)]
enum ExpectedWrite<'a> {
    Any,
    Create,
    Update(Option<&'a [u8]>),
}

/// Register `oah mcp serve` for a specific target at `path` using `command`.
pub fn register_target_at(
    target: McpTarget,
    path: &Path,
    command: &str,
) -> Result<McpRegisterAction, String> {
    register_target_at_with_hooks(target, path, command, ExpectedWrite::Any, || {}, || {})
}

fn preview_target_at(
    target: McpTarget,
    path: &Path,
    command: Result<&str, &String>,
) -> Result<(McpPreviewAction, Option<Vec<u8>>), String> {
    let bound = match ValidatedParent::open(path, false)? {
        Some(bound) => bound,
        None => {
            command.map_err(|err| (*err).clone())?;
            return Ok((McpPreviewAction::Create, None));
        }
    };
    let existing = read_regular_at_parent(&bound)?;
    let (original_bytes, original_text) = match existing {
        Some((bytes, _)) => {
            let text = String::from_utf8(bytes.clone())
                .map_err(|_| String::from("configuration file is not valid UTF-8"))?;
            (Some(bytes), Some(text))
        }
        None => (None, None),
    };
    // Validate existing entry even if `command` is unresolved so malformed/conflicting entries
    // surface their real problem first, without claiming an unverified match.
    let expected_cmd = command.ok();
    let updated = match target {
        McpTarget::Codex => merge_toml(original_text.as_deref(), expected_cmd)?,
        McpTarget::ClaudeCode | McpTarget::Antigravity | McpTarget::Cursor => {
            merge_json(target, original_text.as_deref(), expected_cmd)?
        }
    };
    match (original_bytes, updated) {
        (bytes, None) => Ok((McpPreviewAction::AlreadyConfigured, bytes)),
        (Some(bytes), Some(_)) => {
            command.map_err(|err| (*err).clone())?;
            Ok((McpPreviewAction::Update, Some(bytes)))
        }
        (None, Some(_)) => {
            command.map_err(|err| (*err).clone())?;
            Ok((McpPreviewAction::Create, None))
        }
    }
}

#[cfg(test)]
fn register_target_at_with_hook(
    target: McpTarget,
    path: &Path,
    command: &str,
    between_read_and_write: impl FnOnce(),
) -> Result<McpRegisterAction, String> {
    register_target_at_with_hooks(
        target,
        path,
        command,
        ExpectedWrite::Any,
        between_read_and_write,
        || {},
    )
}

fn register_target_at_with_hooks(
    target: McpTarget,
    path: &Path,
    command: &str,
    expected: ExpectedWrite<'_>,
    between_read_and_stage: impl FnOnce(),
    before_publish: impl FnOnce(),
) -> Result<McpRegisterAction, String> {
    let bound = ValidatedParent::open(path, true)?
        .ok_or_else(|| String::from("cannot bind target configuration directory"))?;
    let _lock = ParentLock::acquire(&bound, LockOptions::default())
        .map_err(|err| format!("could not lock configuration file: {}", err.kind_label()))?;
    bound.verify()?;

    let existing = read_regular_at_parent(&bound)?;
    match expected {
        ExpectedWrite::Any => {}
        ExpectedWrite::Create => {
            if existing.is_some() {
                return Err(String::from(
                    "file was created after preview; leaving it intact — run oah init again to see the new plan",
                ));
            }
        }
        ExpectedWrite::Update(expected_bytes) => match &existing {
            Some((current_bytes, _)) => {
                if expected_bytes.is_some_and(|before| before != current_bytes.as_slice()) {
                    return Err(String::from(
                        "configuration file changed after preview; leaving it intact — run oah init again to see the new plan",
                    ));
                }
            }
            None => {
                return Err(String::from(
                    "configuration file disappeared after preview; run oah init again to see the new plan",
                ));
            }
        },
    }

    let original_text = match &existing {
        Some((bytes, _)) => Some(
            std::str::from_utf8(bytes)
                .map_err(|_| String::from("configuration file is not valid UTF-8"))?,
        ),
        None => None,
    };

    let updated = match target {
        McpTarget::Codex => merge_toml(original_text, Some(command))?,
        McpTarget::ClaudeCode | McpTarget::Antigravity | McpTarget::Cursor => {
            merge_json(target, original_text, Some(command))?
        }
    };

    let Some(new_bytes) = updated else {
        return Ok(McpRegisterAction::AlreadyConfigured);
    };

    between_read_and_stage();
    bound.verify()?;

    let mut before_publish = Some(before_publish);
    let mut check_publication_parent = || -> io::Result<()> {
        if let Some(hook) = before_publish.take() {
            hook();
        }
        bound.verify_io()
    };

    match existing {
        Some((original_bytes, original_file)) => {
            publish_replace_at_parent(
                &bound,
                &new_bytes,
                (&original_bytes, original_file),
                &mut check_publication_parent,
            )
            .map_err(|err| {
                format!(
                    "could not safely replace configuration file: {}",
                    fsx_reason(&err)
                )
            })?;
            Ok(McpRegisterAction::Updated)
        }
        None => {
            publish_new_at_parent(&bound, &new_bytes, &mut check_publication_parent).map_err(
                |err| {
                    format!(
                        "could not safely create configuration file: {}",
                        fsx_reason(&err)
                    )
                },
            )?;
            Ok(McpRegisterAction::Created)
        }
    }
}

fn publish_replace_at_parent(
    bound: &ValidatedParent,
    new_bytes: &[u8],
    original: (&[u8], File),
    before_publish: &mut dyn FnMut() -> io::Result<()>,
) -> Result<fsx::WriteReceipt, fsx::FsxError> {
    #[cfg(unix)]
    {
        fsx::write_atomic_preserving_access_at_dir(
            &bound.dir,
            &bound.file_path,
            &bound.file_name,
            new_bytes,
            original,
            before_publish,
        )
    }
    #[cfg(not(unix))]
    {
        fsx::write_atomic_preserving_access_checked(
            &bound.file_path,
            new_bytes,
            original,
            before_publish,
        )
    }
}

fn publish_new_at_parent(
    bound: &ValidatedParent,
    new_bytes: &[u8],
    before_publish: &mut dyn FnMut() -> io::Result<()>,
) -> Result<fsx::WriteReceipt, fsx::FsxError> {
    #[cfg(unix)]
    {
        fsx::publish_new_private_at_dir(
            &bound.dir,
            &bound.file_path,
            &bound.file_name,
            new_bytes,
            before_publish,
        )
    }
    #[cfg(not(unix))]
    {
        fsx::publish_new_private_checked(&bound.file_path, new_bytes, before_publish)
    }
}

fn fsx_reason(err: &fsx::FsxError) -> String {
    match err.kind() {
        fsx::FsxErrorKind::Exists => {
            String::from("file was created concurrently; leaving the new file intact")
        }
        fsx::FsxErrorKind::Busy => String::from("another writer held the lock; try again"),
        fsx::FsxErrorKind::Unverified => {
            String::from("written bytes could not be verified after publication")
        }
        _ => {
            if let Some(io_err) = err.io_error() {
                let text = io_err.to_string();
                if text.contains("parent directory") {
                    return text;
                }
                match io_err.kind() {
                    io::ErrorKind::InvalidData => String::from(
                        "configuration file or its access protection changed during update",
                    ),
                    io::ErrorKind::PermissionDenied => String::from(
                        "permission denied or file access protection cannot be guaranteed",
                    ),
                    _ => io_err.kind().to_string(),
                }
            } else {
                err.code().to_owned()
            }
        }
    }
}

trait FsxKindLabel {
    fn kind_label(&self) -> &'static str;
}

impl FsxKindLabel for fsx::FsxError {
    fn kind_label(&self) -> &'static str {
        match self.kind() {
            fsx::FsxErrorKind::Busy => "another writer holds the lock",
            fsx::FsxErrorKind::Exists => "file already exists",
            fsx::FsxErrorKind::Unverified => "verification failed",
            _ => "I/O error",
        }
    }
}

fn read_regular_at_parent(bound: &ValidatedParent) -> Result<Option<(Vec<u8>, File)>, String> {
    #[cfg(unix)]
    let opened = fsx::open_regular_at(&bound.dir, &bound.file_name);
    #[cfg(windows)]
    let opened = open_regular_windows_child(bound.parent_handle(), &bound.file_name);
    #[cfg(not(any(unix, windows)))]
    let opened = fsx::open_regular(&bound.file_path);

    match opened {
        Ok((mut file, _)) => {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)
                .map_err(|_| String::from("could not read configuration file"))?;
            Ok(Some((bytes, file)))
        }
        Err(RegularOpenError::Inspect(err)) | Err(RegularOpenError::Open(err))
            if err.kind() == io::ErrorKind::NotFound =>
        {
            Ok(None)
        }
        Err(RegularOpenError::Inspect(err)) | Err(RegularOpenError::Open(err))
            if err.kind() == io::ErrorKind::InvalidData =>
        {
            Err(String::from(
                "configuration path is not a regular file (symlink or directory refused)",
            ))
        }
        Err(_) => Err(String::from("could not open configuration file")),
    }
}

#[cfg(windows)]
fn open_regular_windows_child(
    parent: &File,
    name: &OsStr,
) -> Result<(File, fs::Metadata), RegularOpenError> {
    use crate::fsx::windows_handle::{self, ChildOpenError};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_GENERIC_READ, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, SYNCHRONIZE,
    };

    let file = windows_handle::open_child(
        parent,
        name,
        FILE_GENERIC_READ | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
    )
    .map_err(|err| RegularOpenError::Open(ChildOpenError::into_io(err)))?;
    let metadata = fsx::regular_file_metadata(&file).map_err(RegularOpenError::Open)?;
    Ok((file, metadata))
}

struct ParentLock<'a> {
    #[cfg(unix)]
    dir: &'a File,
    #[cfg(unix)]
    lock_name: OsString,
    #[cfg(unix)]
    file: Option<File>,
    #[cfg(windows)]
    _lock: FileLock,
    #[cfg(windows)]
    _marker: std::marker::PhantomData<&'a File>,
    #[cfg(not(any(unix, windows)))]
    _marker: std::marker::PhantomData<&'a ()>,
}

impl<'a> ParentLock<'a> {
    fn acquire(bound: &'a ValidatedParent, options: LockOptions) -> Result<Self, fsx::FsxError> {
        #[cfg(unix)]
        {
            use rustix::fs::{self as rx, AtFlags, Mode, OFlags};
            use rustix::io::Errno;
            use std::fs::TryLockError;
            use std::time::Instant;

            let mut lock_name = bound.file_name.clone();
            lock_name.push(".lock");
            let deadline = Instant::now() + options.wait;
            let flags = OFlags::RDWR
                | OFlags::CREATE
                | OFlags::NOFOLLOW
                | OFlags::CLOEXEC
                | OFlags::NONBLOCK;
            let busy = || {
                fsx::FsxError::new(
                    fsx::FsxErrorKind::Busy,
                    &bound.file_path,
                    format!(
                        "another writer held the lock for {} ms; try again",
                        options.wait.as_millis()
                    ),
                )
            };
            loop {
                let file = match rx::openat(&bound.dir, &lock_name, flags, Mode::RUSR | Mode::WUSR)
                {
                    Ok(fd) => File::from(fd),
                    Err(Errno::NOENT) => {
                        if Instant::now() >= deadline {
                            return Err(busy());
                        }
                        continue;
                    }
                    Err(err) => {
                        return Err(fsx::FsxError::io(
                            fsx::FsxErrorKind::Io,
                            &bound.file_path,
                            "cannot take the lock",
                            err.into(),
                        ));
                    }
                };
                let held = rx::fstat(&file).map_err(|err| {
                    fsx::FsxError::io(
                        fsx::FsxErrorKind::Io,
                        &bound.file_path,
                        "cannot inspect lock file",
                        err.into(),
                    )
                })?;
                if held.st_nlink == 0 {
                    if Instant::now() >= deadline {
                        return Err(busy());
                    }
                    continue;
                }
                if rx::FileType::from_raw_mode(held.st_mode) != rx::FileType::RegularFile
                    || held.st_nlink != 1
                {
                    return Err(fsx::FsxError::io(
                        fsx::FsxErrorKind::Io,
                        &bound.file_path,
                        "lock entry is not a regular file",
                        io::Error::new(io::ErrorKind::InvalidData, "lock entry is not regular"),
                    ));
                }
                match file.try_lock() {
                    Ok(()) => {
                        let same =
                            match rx::statat(&bound.dir, &lock_name, AtFlags::SYMLINK_NOFOLLOW) {
                                Ok(stat) => {
                                    (stat.st_dev, stat.st_ino) == (held.st_dev, held.st_ino)
                                }
                                Err(Errno::NOENT) => false,
                                Err(err) => {
                                    return Err(fsx::FsxError::io(
                                        fsx::FsxErrorKind::Io,
                                        &bound.file_path,
                                        "cannot verify lock entry",
                                        err.into(),
                                    ));
                                }
                            };
                        if same {
                            return Ok(Self {
                                dir: &bound.dir,
                                lock_name,
                                file: Some(file),
                            });
                        }
                        if Instant::now() >= deadline {
                            return Err(busy());
                        }
                    }
                    Err(TryLockError::WouldBlock) => {
                        if Instant::now() >= deadline {
                            return Err(busy());
                        }
                        std::thread::sleep(options.poll);
                    }
                    Err(TryLockError::Error(err)) => {
                        return Err(fsx::FsxError::io(
                            fsx::FsxErrorKind::Io,
                            &bound.file_path,
                            "cannot take the lock",
                            err,
                        ));
                    }
                }
            }
        }
        #[cfg(windows)]
        {
            let lock = FileLock::acquire(&bound.file_path, options)?;
            Ok(Self {
                _lock: lock,
                _marker: std::marker::PhantomData,
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (bound, options);
            Err(fsx::FsxError::io(
                fsx::FsxErrorKind::Io,
                &bound.file_path,
                "cannot take the lock",
                io::ErrorKind::Unsupported.into(),
            ))
        }
    }
}

#[cfg(unix)]
impl Drop for ParentLock<'_> {
    fn drop(&mut self) {
        use rustix::fs::{self as rx, AtFlags};

        if let Some(file) = self.file.take() {
            if let Ok(held) = rx::fstat(&file)
                && let Ok(stat) = rx::statat(self.dir, &self.lock_name, AtFlags::SYMLINK_NOFOLLOW)
                && (stat.st_dev, stat.st_ino) == (held.st_dev, held.st_ino)
            {
                let _ = rx::unlinkat(self.dir, &self.lock_name, AtFlags::empty());
            }
            drop(file);
        }
    }
}

struct ValidatedParent {
    parent_path: PathBuf,
    file_name: OsString,
    file_path: PathBuf,
    #[cfg(unix)]
    dir: File,
    #[cfg(unix)]
    identity: (u64, u64),
    #[cfg(windows)]
    pins: Vec<File>,
    #[cfg(windows)]
    parent_identity: fsx::FileIdentity,
}

impl ValidatedParent {
    fn open(target_path: &Path, create: bool) -> Result<Option<Self>, String> {
        if !target_path.is_absolute() {
            return Err(String::from("configuration path must be absolute"));
        }
        if target_path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
        {
            return Err(String::from(
                "configuration path must not contain parent directory components",
            ));
        }
        let parent = target_path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .ok_or_else(|| String::from("configuration path has no parent directory"))?;
        let file_name = target_path
            .file_name()
            .ok_or_else(|| String::from("configuration path has no file name"))?;

        // Check every existing ancestor for symlinks or junctions before touching disk.
        let ancestors: Vec<&Path> = parent
            .ancestors()
            .take_while(|dir| dir.is_absolute())
            .collect();
        let mut missing_suffix: Vec<&std::ffi::OsStr> = Vec::new();
        let mut deepest_existing: Option<&Path> = None;

        for &ancestor in ancestors.iter().rev() {
            if deepest_existing.is_some() && !missing_suffix.is_empty() {
                missing_suffix.push(
                    ancestor
                        .file_name()
                        .ok_or_else(|| String::from("invalid parent directory component"))?,
                );
                continue;
            }
            match links::inspect(ancestor) {
                Ok(links::Entry::Directory) => {
                    deepest_existing = Some(ancestor);
                }
                Ok(links::Entry::Missing) => {
                    if !create {
                        return Ok(None);
                    }
                    missing_suffix.push(
                        ancestor
                            .file_name()
                            .ok_or_else(|| String::from("invalid parent directory component"))?,
                    );
                }
                Ok(links::Entry::Symlink { .. }) if is_macos_system_link(ancestor) => {
                    deepest_existing = Some(ancestor);
                }
                Ok(links::Entry::Symlink { .. } | links::Entry::Junction { .. }) => {
                    return Err(String::from(
                        "parent directory is or traverses a symbolic link or junction",
                    ));
                }
                Ok(links::Entry::File | links::Entry::Other) => {
                    return Err(String::from(
                        "parent path component is not a real directory",
                    ));
                }
                Err(_) => {
                    return Err(String::from("could not inspect parent directory"));
                }
            }
        }

        let deepest = deepest_existing
            .ok_or_else(|| String::from("could not resolve an existing parent directory"))?;

        #[cfg(unix)]
        {
            Self::open_unix(deepest, &missing_suffix, file_name, create).map(Some)
        }
        #[cfg(windows)]
        {
            Self::open_windows(deepest, &missing_suffix, file_name, create).map(Some)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (deepest, missing_suffix, file_name, create);
            Err(String::from(
                "safe directory binding is unsupported on this platform",
            ))
        }
    }

    #[cfg(unix)]
    fn open_unix(
        deepest: &Path,
        missing_suffix: &[&std::ffi::OsStr],
        file_name: &std::ffi::OsStr,
        create: bool,
    ) -> Result<Self, String> {
        use rustix::fs::{self as rx, Mode, OFlags};
        use rustix::io::Errno;
        use std::os::unix::fs::MetadataExt;

        let canonical_base = fs::canonicalize(deepest)
            .map_err(|_| String::from("could not canonicalize parent directory"))?;
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut dir = rx::open("/", flags, Mode::empty())
            .map(File::from)
            .map_err(|_| String::from("could not open filesystem root"))?;
        let rel = canonical_base
            .strip_prefix("/")
            .map_err(|_| String::from("parent directory is not rooted"))?;
        for component in rel.components() {
            let Component::Normal(part) = component else {
                return Err(String::from("invalid parent directory component"));
            };
            dir = rx::openat(&dir, part, flags, Mode::empty())
                .map(File::from)
                .map_err(map_unix_dir_err)?;
        }

        let mut parent_path = canonical_base;
        for part in missing_suffix {
            if !create {
                return Err(String::from("parent directory does not exist"));
            }
            match rx::mkdirat(&dir, *part, Mode::RUSR | Mode::WUSR | Mode::XUSR) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(_) => return Err(String::from("could not create parent directory")),
            }
            dir = rx::openat(&dir, *part, flags, Mode::empty())
                .map(File::from)
                .map_err(map_unix_dir_err)?;
            parent_path.push(part);
        }

        let meta = dir
            .metadata()
            .map_err(|_| String::from("could not inspect bound parent directory"))?;
        let identity = (meta.dev(), meta.ino());
        let file_path = parent_path.join(file_name);
        Ok(Self {
            parent_path,
            file_name: file_name.to_os_string(),
            file_path,
            dir,
            identity,
        })
    }

    #[cfg(windows)]
    fn open_windows(
        deepest: &Path,
        missing_suffix: &[&std::ffi::OsStr],
        file_name: &std::ffi::OsStr,
        create: bool,
    ) -> Result<Self, String> {
        let mut pins = pin_windows_directories(deepest)?;
        let mut parent_path = deepest.to_path_buf();
        for part in missing_suffix {
            if !create {
                return Err(String::from("parent directory does not exist"));
            }
            parent_path.push(part);
            match fs::create_dir(&parent_path) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                Err(_) => return Err(String::from("could not create parent directory")),
            }
            let pin = pin_single_windows_directory(&parent_path)?;
            pins.push(pin);
        }
        let parent_handle = pins
            .last()
            .ok_or_else(|| String::from("could not inspect bound parent directory"))?;
        let parent_identity = fsx::file_identity(parent_handle)
            .map_err(|_| String::from("could not inspect bound parent directory"))?;
        let file_path = parent_path.join(file_name);
        Ok(Self {
            parent_path,
            file_name: file_name.to_os_string(),
            file_path,
            pins,
            parent_identity,
        })
    }

    #[cfg(windows)]
    fn parent_handle(&self) -> &File {
        self.pins
            .last()
            .expect("ValidatedParent always pins at least one directory")
    }

    fn verify_io(&self) -> io::Result<()> {
        self.verify()
            .map_err(|msg| io::Error::new(io::ErrorKind::InvalidData, msg))
    }

    fn verify(&self) -> Result<(), String> {
        #[cfg(unix)]
        {
            use rustix::fs::{self as rx, Mode, OFlags};
            use std::os::unix::fs::MetadataExt;

            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let mut dir = rx::open("/", flags, Mode::empty())
                .map(File::from)
                .map_err(|_| String::from("could not re-verify filesystem root"))?;
            let rel = self
                .parent_path
                .strip_prefix("/")
                .map_err(|_| String::from("parent directory is not rooted"))?;
            for component in rel.components() {
                let Component::Normal(part) = component else {
                    return Err(String::from("invalid parent directory component"));
                };
                dir = rx::openat(&dir, part, flags, Mode::empty())
                    .map(File::from)
                    .map_err(map_unix_dir_err)?;
            }
            let meta = dir
                .metadata()
                .map_err(|_| String::from("could not inspect parent directory"))?;
            if (meta.dev(), meta.ino()) != self.identity {
                return Err(String::from(
                    "parent directory changed during registration; aborting safely",
                ));
            }
            Ok(())
        }
        #[cfg(windows)]
        {
            let pins = pin_windows_directories(&self.parent_path)?;
            let current = pins
                .last()
                .ok_or_else(|| String::from("could not inspect parent directory"))?;
            let identity = fsx::file_identity(current)
                .map_err(|_| String::from("could not inspect parent directory"))?;
            if identity != self.parent_identity {
                return Err(String::from(
                    "parent directory changed during registration; aborting safely",
                ));
            }
            Ok(())
        }
        #[cfg(not(any(unix, windows)))]
        {
            Err(String::from(
                "safe directory verification is unsupported on this platform",
            ))
        }
    }
}

#[cfg(unix)]
fn map_unix_dir_err(err: rustix::io::Errno) -> String {
    match err {
        rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR => {
            String::from("parent directory is or traverses a symbolic link or non-directory")
        }
        rustix::io::Errno::ACCESS => String::from("permission denied opening parent directory"),
        _ => String::from("could not open parent directory safely"),
    }
}

#[cfg(windows)]
fn pin_single_windows_directory(parent: &Path) -> Result<File, String> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FILE_TRAVERSE,
    };

    let folder = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY | FILE_TRAVERSE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(parent)
        .map_err(|_| String::from("could not open parent directory safely"))?;
    let metadata = folder
        .metadata()
        .map_err(|_| String::from("could not inspect parent directory"))?;
    if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(String::from(
            "parent directory is or traverses a symbolic link or junction",
        ));
    }
    Ok(folder)
}

#[cfg(windows)]
fn pin_windows_directories(path: &Path) -> Result<Vec<File>, String> {
    let mut pins = Vec::new();
    let ancestors: Vec<&Path> = path
        .ancestors()
        .take_while(|dir| dir.is_absolute())
        .collect();
    for &parent in ancestors.iter().rev() {
        pins.push(pin_single_windows_directory(parent)?);
    }
    Ok(pins)
}

fn is_macos_system_link(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        path == Path::new("/var") || path == Path::new("/tmp")
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        false
    }
}

fn display_path(env: &Env, path: &Path) -> String {
    sanitize_control_chars(&crate::dto::display_path(env, path))
}

fn sanitize_message(env: &Env, message: &str) -> String {
    sanitize_control_chars(&crate::dto::display_text(env, message))
}

fn sanitize_control_chars(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_control() {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn merge_json(
    target: McpTarget,
    existing: Option<&str>,
    command: Option<&str>,
) -> Result<Option<Vec<u8>>, String> {
    // Only absence (`None`) creates a fresh JSON root. Present empty/whitespace files are invalid JSON.
    let mut root: Map<String, JsonValue> = match existing {
        Some(text) => serde_json::from_str::<JsonValue>(text)
            .map_err(|_| String::from("malformed JSON configuration"))?
            .as_object()
            .cloned()
            .ok_or_else(|| String::from("top-level JSON value must be an object"))?,
        None => Map::new(),
    };

    let servers_val = root
        .entry(String::from("mcpServers"))
        .or_insert_with(|| JsonValue::Object(Map::new()));
    let servers = servers_val
        .as_object_mut()
        .ok_or_else(|| String::from("mcpServers must be a JSON object"))?;

    if let Some(current) = servers.get(SERVER_NAME) {
        validate_existing_json_entry(target, current, command)?;
        return Ok(None);
    }

    let Some(command) = command else {
        // Previewing without a resolved command: indicate a write would be needed so the caller
        // surfaces the unresolved-executable error instead of claiming AlreadyConfigured.
        return Ok(Some(Vec::new()));
    };

    let entry = match target {
        McpTarget::ClaudeCode => json!({
            "type": "stdio",
            "command": command,
            "args": ARGS,
            "env": {},
        }),
        McpTarget::Antigravity | McpTarget::Cursor => json!({
            "command": command,
            "args": ARGS,
        }),
        McpTarget::Codex => unreachable!("Codex uses TOML"),
    };

    servers.insert(String::from(SERVER_NAME), entry);
    let mut out = serde_json::to_vec_pretty(&JsonValue::Object(root))
        .map_err(|_| String::from("failed to serialize JSON configuration"))?;
    out.push(b'\n');
    Ok(Some(out))
}

fn is_oah_basename(command: &str) -> bool {
    if command.is_empty() {
        return false;
    }
    let name = Path::new(command)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(command);
    name == SERVER_NAME || name.eq_ignore_ascii_case("oah.exe")
}

fn validate_existing_command(
    existing_command: Option<&str>,
    expected_command: Option<&str>,
) -> Result<(), String> {
    let Some(existing_cmd) = existing_command.filter(|cmd| !cmd.is_empty()) else {
        return Err(String::from(
            "existing 'oah' MCP server entry is missing a valid string 'command'; leaving configuration unchanged",
        ));
    };
    let Some(expected) = expected_command else {
        return Err(String::from(
            "cannot verify existing 'oah' MCP server command without a usable oah executable; leaving configuration unchanged",
        ));
    };
    if commands_match(existing_cmd, expected) {
        return Ok(());
    }
    if is_oah_basename(existing_cmd) {
        return Err(String::from(
            "existing 'oah' MCP server entry points to a different or unverified custom executable path; leaving configuration unchanged",
        ));
    }
    Err(String::from(
        "existing 'oah' MCP server entry conflicts with auto-registration; leaving configuration unchanged",
    ))
}

fn commands_match(existing: &str, expected: &str) -> bool {
    if existing == expected {
        return true;
    }
    let existing_path = Path::new(existing);
    let expected_path = Path::new(expected);
    if existing_path.is_absolute()
        && expected_path.is_absolute()
        && let (Ok(a), Ok(b)) = (
            fs::canonicalize(existing_path),
            fs::canonicalize(expected_path),
        )
    {
        return a == b;
    }
    false
}

fn validate_existing_json_entry(
    target: McpTarget,
    val: &JsonValue,
    expected_command: Option<&str>,
) -> Result<(), String> {
    let Some(obj) = val.as_object() else {
        return Err(String::from(
            "existing 'oah' MCP server entry is malformed (expected a JSON object)",
        ));
    };
    if let Some(disabled) = obj.get("disabled") {
        match disabled.as_bool() {
            Some(false) => {}
            Some(true) => {
                return Err(String::from(
                    "existing 'oah' MCP server entry is disabled; leaving configuration unchanged",
                ));
            }
            None => {
                return Err(String::from(
                    "existing 'oah' MCP server entry has a malformed non-boolean 'disabled' field; leaving configuration unchanged",
                ));
            }
        }
    }
    if let Some(enabled) = obj.get("enabled") {
        match enabled.as_bool() {
            Some(true) => {}
            Some(false) => {
                return Err(String::from(
                    "existing 'oah' MCP server entry is disabled; leaving configuration unchanged",
                ));
            }
            None => {
                return Err(String::from(
                    "existing 'oah' MCP server entry has a malformed non-boolean 'enabled' field; leaving configuration unchanged",
                ));
            }
        }
    }
    if target == McpTarget::ClaudeCode
        && let Some(kind) = obj.get("type")
        && kind.as_str() != Some("stdio")
    {
        return Err(String::from(
            "existing 'oah' MCP server entry has an unsupported or malformed 'type' field; leaving configuration unchanged",
        ));
    }
    let args_ok = obj
        .get("args")
        .and_then(JsonValue::as_array)
        .is_some_and(|arr| {
            arr.len() == ARGS.len()
                && arr
                    .iter()
                    .map(JsonValue::as_str)
                    .eq(ARGS.into_iter().map(Some))
        });
    if !args_ok {
        return Err(String::from(
            "existing 'oah' MCP server entry conflicts with auto-registration; leaving configuration unchanged",
        ));
    }
    validate_existing_command(
        obj.get("command").and_then(JsonValue::as_str),
        expected_command,
    )
}

fn merge_toml(existing: Option<&str>, command: Option<&str>) -> Result<Option<Vec<u8>>, String> {
    // Empty TOML is a valid empty document.
    let mut doc: DocumentMut = match existing {
        Some(text) => text
            .parse::<DocumentMut>()
            .map_err(|_| String::from("malformed TOML configuration"))?,
        None => DocumentMut::new(),
    };

    let root = doc.as_table_mut();
    let servers_item = root
        .entry("mcp_servers")
        .or_insert_with(|| Item::Table(Table::new()));
    let servers = servers_item
        .as_table_like_mut()
        .ok_or_else(|| String::from("mcp_servers must be a TOML table"))?;

    if let Some(current) = servers.get(SERVER_NAME) {
        validate_existing_toml_entry(current, command)?;
        return Ok(None);
    }

    let Some(command) = command else {
        return Ok(Some(Vec::new()));
    };

    let mut entry = Table::new();
    entry.insert("command", value(command));
    let mut args = Array::new();
    args.push(ARGS[0]);
    args.push(ARGS[1]);
    entry.insert("args", value(args));

    servers.insert(SERVER_NAME, Item::Table(entry));
    let mut out = doc.to_string().into_bytes();
    if !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    Ok(Some(out))
}

fn validate_existing_toml_entry(item: &Item, expected_command: Option<&str>) -> Result<(), String> {
    let Some(table) = item.as_table_like() else {
        return Err(String::from(
            "existing 'oah' MCP server entry is malformed (expected a TOML table)",
        ));
    };
    if let Some(enabled) = table.get("enabled") {
        match enabled.as_bool() {
            Some(true) => {}
            Some(false) => {
                return Err(String::from(
                    "existing 'oah' MCP server entry is disabled; leaving configuration unchanged",
                ));
            }
            None => {
                return Err(String::from(
                    "existing 'oah' MCP server entry has a malformed non-boolean 'enabled' field; leaving configuration unchanged",
                ));
            }
        }
    }
    if let Some(disabled) = table.get("disabled") {
        match disabled.as_bool() {
            Some(false) => {}
            Some(true) => {
                return Err(String::from(
                    "existing 'oah' MCP server entry is disabled; leaving configuration unchanged",
                ));
            }
            None => {
                return Err(String::from(
                    "existing 'oah' MCP server entry has a malformed non-boolean 'disabled' field; leaving configuration unchanged",
                ));
            }
        }
    }
    let args_ok = table
        .get("args")
        .and_then(Item::as_array)
        .is_some_and(|arr| {
            arr.len() == ARGS.len()
                && arr
                    .iter()
                    .map(toml_edit::Value::as_str)
                    .eq(ARGS.into_iter().map(Some))
        });
    if !args_ok {
        return Err(String::from(
            "existing 'oah' MCP server entry conflicts with auto-registration; leaving configuration unchanged",
        ));
    }
    validate_existing_command(
        table.get("command").and_then(Item::as_str),
        expected_command,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn test_env_with_oah(root: &Path) -> (Env, PathBuf) {
        let oah_home = root.join(".oah");
        let bin_dir = oah_home.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let bin_name = if cfg!(windows) { "oah.exe" } else { "oah" };
        let cli_path = bin_dir.join(bin_name);
        fs::write(&cli_path, b"#!/bin/sh\necho ok\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&cli_path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let env = Env::new(root)
            .unwrap()
            .with("HOME", root)
            .with("USERPROFILE", root)
            .with("OAH_HOME", &oah_home)
            .with("PATH", "");
        (env, cli_path)
    }

    #[test]
    fn creates_and_merges_json_configs_preserving_existing_servers() {
        let dir = tempdir().unwrap();
        let home = dir.path();
        let (env, cli_path) = test_env_with_oah(home);

        fs::write(
            home.join(".claude.json"),
            r#"{"theme":"dark","mcpServers":{"aside":{"type":"stdio","command":"aside","args":["mcp"]}}}"#,
        )
        .unwrap();
        fs::create_dir_all(home.join(".cursor")).unwrap();

        let report = register_detected(&env);
        assert!(!report.has_failures(), "{report:?}");
        assert_eq!(report.command.as_deref(), Some(cli_path.to_str().unwrap()));

        let claude = report
            .targets
            .iter()
            .find(|t| t.target == McpTarget::ClaudeCode)
            .unwrap();
        assert_eq!(claude.action, McpRegisterAction::Updated);

        let cursor = report
            .targets
            .iter()
            .find(|t| t.target == McpTarget::Cursor)
            .unwrap();
        assert_eq!(cursor.action, McpRegisterAction::Created);

        let claude_json: JsonValue =
            serde_json::from_str(&fs::read_to_string(home.join(".claude.json")).unwrap()).unwrap();
        assert_eq!(claude_json["theme"], "dark");
        assert_eq!(claude_json["mcpServers"]["aside"]["command"], "aside");
        assert_eq!(
            claude_json["mcpServers"]["oah"]["command"],
            cli_path.to_str().unwrap()
        );
        assert_eq!(
            claude_json["mcpServers"]["oah"]["args"],
            json!(["mcp", "serve"])
        );

        // Idempotent re-run is byte-stable.
        let before = fs::read(home.join(".claude.json")).unwrap();
        let report_again = register_detected(&env);
        assert!(!report_again.has_failures());
        assert_eq!(report_again.changed_count(), 0);
        assert_eq!(fs::read(home.join(".claude.json")).unwrap(), before);
    }

    #[test]
    fn merges_codex_toml_preserving_comments_inline_and_dotted_tables() {
        let dir = tempdir().unwrap();
        let home = dir.path();
        let (env, cli_path) = test_env_with_oah(home);
        fs::create_dir_all(home.join(".codex")).unwrap();

        // Standard TOML with comments and other server.
        fs::write(
            home.join(".codex/config.toml"),
            "# user comment\nmodel = \"gpt-5.4\"\n\n[mcp_servers.aside]\ncommand = \"aside\"\nargs = [\"mcp\"]\n",
        )
        .unwrap();
        let report = register_detected(&env);
        assert!(!report.has_failures(), "{report:?}");
        let text = fs::read_to_string(home.join(".codex/config.toml")).unwrap();
        assert!(text.contains("# user comment"));
        assert!(text.contains("[mcp_servers.aside]"));
        let doc: DocumentMut = text.parse().unwrap();
        assert_eq!(
            doc["mcp_servers"]["oah"]["command"].as_str(),
            Some(cli_path.to_str().unwrap())
        );

        // Empty TOML is valid.
        fs::write(home.join(".codex/config.toml"), "").unwrap();
        let empty_res = register_target_at(
            McpTarget::Codex,
            &home.join(".codex/config.toml"),
            cli_path.to_str().unwrap(),
        )
        .unwrap();
        assert_eq!(empty_res, McpRegisterAction::Updated);

        // Inline table round-trips cleanly.
        fs::write(
            home.join(".codex/config.toml"),
            "mcp_servers = { other = { command = \"other\" } }\n",
        )
        .unwrap();
        register_target_at(
            McpTarget::Codex,
            &home.join(".codex/config.toml"),
            cli_path.to_str().unwrap(),
        )
        .unwrap();
        let inline_doc: DocumentMut = fs::read_to_string(home.join(".codex/config.toml"))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            inline_doc["mcp_servers"]["other"]["command"].as_str(),
            Some("other")
        );
        assert_eq!(
            inline_doc["mcp_servers"]["oah"]["command"].as_str(),
            Some(cli_path.to_str().unwrap())
        );

        // Dotted table round-trips cleanly.
        fs::write(
            home.join(".codex/config.toml"),
            "mcp_servers.other.command = \"other\"\n",
        )
        .unwrap();
        register_target_at(
            McpTarget::Codex,
            &home.join(".codex/config.toml"),
            cli_path.to_str().unwrap(),
        )
        .unwrap();
        let dotted_doc: DocumentMut = fs::read_to_string(home.join(".codex/config.toml"))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            dotted_doc["mcp_servers"]["other"]["command"].as_str(),
            Some("other")
        );
        assert_eq!(
            dotted_doc["mcp_servers"]["oah"]["command"].as_str(),
            Some(cli_path.to_str().unwrap())
        );
    }

    #[test]
    fn l4_c3_preserves_existing_policy_and_refuses_conflicting_or_malformed_entries() {
        let dir = tempdir().unwrap();
        let home = dir.path();
        let (_env, cli_path) = test_env_with_oah(home);
        let cmd = cli_path.to_str().unwrap();

        // 1. Existing Claude entry matching resolved command + custom env stays byte-stable.
        let claude_path = home.join(".claude.json");
        let claude_matching = serde_json::to_string(&json!({
            "theme": "dark",
            "mcpServers": {
                "oah": {
                    "command": cmd,
                    "args": ["mcp", "serve"],
                    "env": {"X": "Y"}
                }
            }
        }))
        .unwrap();
        fs::write(&claude_path, &claude_matching).unwrap();
        let res = register_target_at(McpTarget::ClaudeCode, &claude_path, cmd).unwrap();
        assert_eq!(res, McpRegisterAction::AlreadyConfigured);
        assert_eq!(fs::read_to_string(&claude_path).unwrap(), claude_matching);

        // 1b. Existing Codex entry matching resolved command + custom env + comment stays byte-stable.
        fs::create_dir_all(home.join(".codex")).unwrap();
        let codex_path = home.join(".codex/config.toml");
        let escaped_cmd = cmd.replace('\\', "\\\\");
        let codex_matching = format!(
            "# keep\n[mcp_servers.oah]\n# custom\ncommand = \"{escaped_cmd}\"\nargs = [\"mcp\", \"serve\"]\nenabled = true\n[mcp_servers.oah.env]\nX = \"Y\"\n"
        );
        fs::write(&codex_path, &codex_matching).unwrap();
        let res = register_target_at(McpTarget::Codex, &codex_path, cmd).unwrap();
        assert_eq!(res, McpRegisterAction::AlreadyConfigured);
        assert_eq!(fs::read_to_string(&codex_path).unwrap(), codex_matching);

        // 1c. Different executable path with the same basename (`oah`) or bare `oah` must NOT be
        //     treated as an already-verified match, and must leave user config byte-stable.
        let claude_other_oah = r#"{"theme":"dark","mcpServers":{"oah":{"command":"/old/oah","args":["mcp","serve"],"env":{"X":"Y"}}}}"#;
        fs::write(&claude_path, claude_other_oah).unwrap();
        let err = register_target_at(McpTarget::ClaudeCode, &claude_path, cmd).unwrap_err();
        assert!(
            err.contains("different") || err.contains("unverified"),
            "{err}"
        );
        assert_eq!(fs::read_to_string(&claude_path).unwrap(), claude_other_oah);
        assert!(preview_target_at(McpTarget::ClaudeCode, &claude_path, Ok(cmd)).is_err());

        let claude_bare_oah = r#"{"mcpServers":{"oah":{"command":"oah","args":["mcp","serve"]}}}"#;
        fs::write(&claude_path, claude_bare_oah).unwrap();
        let err = register_target_at(McpTarget::ClaudeCode, &claude_path, cmd).unwrap_err();
        assert!(
            err.contains("different") || err.contains("unverified"),
            "{err}"
        );
        assert_eq!(fs::read_to_string(&claude_path).unwrap(), claude_bare_oah);

        let codex_other_oah =
            "[mcp_servers.oah]\ncommand = \"/old/oah\"\nargs = [\"mcp\", \"serve\"]\n";
        fs::write(&codex_path, codex_other_oah).unwrap();
        let err = register_target_at(McpTarget::Codex, &codex_path, cmd).unwrap_err();
        assert!(
            err.contains("different") || err.contains("unverified"),
            "{err}"
        );
        assert_eq!(fs::read_to_string(&codex_path).unwrap(), codex_other_oah);

        // 2. Existing Codex entry with enabled = false (even with matching command), nested env,
        //    and comment is refused & byte-stable.
        let codex_disabled = format!(
            "# keep\n[mcp_servers.other]\ncommand = \"other\"\n[mcp_servers.oah]\n# custom\ncommand = \"{escaped_cmd}\"\nargs = [\"mcp\", \"serve\"]\nenabled = false\n[mcp_servers.oah.env]\nX = \"Y\"\n"
        );
        fs::write(&codex_path, &codex_disabled).unwrap();
        let err = register_target_at(McpTarget::Codex, &codex_path, cmd).unwrap_err();
        assert!(err.contains("disabled"), "{err}");
        assert_eq!(fs::read_to_string(&codex_path).unwrap(), codex_disabled);

        // 2b. Non-boolean policy flags (`"disabled": "true"`, `enabled = "false"`, numeric/null)
        //     must be refused in BOTH preview and apply, never treated as absent.
        for bad_flag in [
            json!({"command": cmd, "args": ["mcp", "serve"], "disabled": "true"}),
            json!({"command": cmd, "args": ["mcp", "serve"], "disabled": 1}),
            json!({"command": cmd, "args": ["mcp", "serve"], "enabled": "false"}),
            json!({"command": cmd, "args": ["mcp", "serve"], "enabled": null}),
        ] {
            let text = serde_json::to_string(&json!({"mcpServers": {"oah": bad_flag}})).unwrap();
            fs::write(&claude_path, &text).unwrap();
            let prev_err =
                preview_target_at(McpTarget::ClaudeCode, &claude_path, Ok(cmd)).unwrap_err();
            assert!(prev_err.contains("non-boolean"), "{prev_err}");
            let apply_err =
                register_target_at(McpTarget::ClaudeCode, &claude_path, cmd).unwrap_err();
            assert!(apply_err.contains("non-boolean"), "{apply_err}");
            assert_eq!(fs::read_to_string(&claude_path).unwrap(), text);
        }

        for bad_toml in [
            format!(
                "[mcp_servers.oah]\ncommand = \"{escaped_cmd}\"\nargs = [\"mcp\", \"serve\"]\nenabled = \"false\"\n"
            ),
            format!(
                "[mcp_servers.oah]\ncommand = \"{escaped_cmd}\"\nargs = [\"mcp\", \"serve\"]\ndisabled = \"true\"\n"
            ),
            format!(
                "[mcp_servers.oah]\ncommand = \"{escaped_cmd}\"\nargs = [\"mcp\", \"serve\"]\nenabled = 0\n"
            ),
        ] {
            fs::write(&codex_path, &bad_toml).unwrap();
            let prev_err = preview_target_at(McpTarget::Codex, &codex_path, Ok(cmd)).unwrap_err();
            assert!(prev_err.contains("non-boolean"), "{prev_err}");
            let apply_err = register_target_at(McpTarget::Codex, &codex_path, cmd).unwrap_err();
            assert!(apply_err.contains("non-boolean"), "{apply_err}");
            assert_eq!(fs::read_to_string(&codex_path).unwrap(), bad_toml);
        }

        // 3. Scalar / array oah entries in JSON and TOML are refused & untouched.
        let scalar_json = r#"{"mcpServers":{"oah":"not-an-object"}}"#;
        fs::write(&claude_path, scalar_json).unwrap();
        let err = register_target_at(McpTarget::ClaudeCode, &claude_path, cmd).unwrap_err();
        assert!(err.contains("malformed"), "{err}");
        assert_eq!(fs::read_to_string(&claude_path).unwrap(), scalar_json);

        let array_json = r#"{"mcpServers":{"oah":[]}}"#;
        fs::write(&claude_path, array_json).unwrap();
        let err = register_target_at(McpTarget::ClaudeCode, &claude_path, cmd).unwrap_err();
        assert!(err.contains("malformed"), "{err}");
        assert_eq!(fs::read_to_string(&claude_path).unwrap(), array_json);

        let scalar_toml = "[mcp_servers]\noah = \"custom\"\n";
        fs::write(&codex_path, scalar_toml).unwrap();
        let err = register_target_at(McpTarget::Codex, &codex_path, cmd).unwrap_err();
        assert!(err.contains("malformed"), "{err}");
        assert_eq!(fs::read_to_string(&codex_path).unwrap(), scalar_toml);

        // 4. Conflicting command/args are refused & untouched.
        let conflict_json =
            r#"{"mcpServers":{"oah":{"command":"custom-wrapper","args":["--custom"]}}}"#;
        fs::write(&claude_path, conflict_json).unwrap();
        let err = register_target_at(McpTarget::ClaudeCode, &claude_path, cmd).unwrap_err();
        assert!(err.contains("conflicts"), "{err}");
        assert_eq!(fs::read_to_string(&claude_path).unwrap(), conflict_json);
    }

    #[test]
    fn l4_c8_rejects_blank_and_malformed_json_without_overwriting() {
        let dir = tempdir().unwrap();
        let home = dir.path();
        let claude_path = home.join(".claude.json");

        for bad in [
            "",
            "   \n\t ",
            "{ not valid json",
            "[]",
            r#"{"mcpServers":[]}"#,
        ] {
            fs::write(&claude_path, bad).unwrap();
            let err = register_target_at(McpTarget::ClaudeCode, &claude_path, "/usr/bin/oah")
                .unwrap_err();
            assert!(!err.is_empty());
            assert_eq!(
                fs::read_to_string(&claude_path).unwrap(),
                bad,
                "must preserve bytes for input {bad:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn l4_c1_preserves_0600_mode_and_creates_new_files_privately() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir().unwrap();
        let home = dir.path();
        let (env, _) = test_env_with_oah(home);

        let claude_path = home.join(".claude.json");
        fs::write(&claude_path, r#"{"theme":"dark"}"#).unwrap();
        fs::set_permissions(&claude_path, fs::Permissions::from_mode(0o600)).unwrap();

        fs::create_dir_all(home.join(".codex")).unwrap();
        let codex_path = home.join(".codex/config.toml");
        fs::write(&codex_path, "model = \"gpt-5.4\"\n").unwrap();
        fs::set_permissions(&codex_path, fs::Permissions::from_mode(0o600)).unwrap();

        fs::create_dir_all(home.join(".cursor")).unwrap();

        let report = register_detected(&env);
        assert!(!report.has_failures(), "{report:?}");

        assert_eq!(
            fs::metadata(&claude_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&codex_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(home.join(".cursor/mcp.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    #[test]
    fn l4_c2_refuses_intervening_edits_and_competing_creates() {
        let dir = tempdir().unwrap();
        let home = dir.path();

        // 1. Intervening edit on existing file is refused and external edit stays intact.
        let claude_path = home.join(".claude.json");
        fs::write(&claude_path, r#"{"theme":"dark"}"#).unwrap();
        let external = r#"{"theme":"light","concurrent":true}"#;
        let err = register_target_at_with_hook(
            McpTarget::ClaudeCode,
            &claude_path,
            "/usr/bin/oah",
            || {
                fs::write(&claude_path, external).unwrap();
            },
        )
        .unwrap_err();
        assert!(err.contains("changed"), "{err}");
        assert_eq!(fs::read_to_string(&claude_path).unwrap(), external);

        // 2. Competing create after absent read is refused and external file stays intact.
        fs::create_dir_all(home.join(".cursor")).unwrap();
        let cursor_path = home.join(".cursor/mcp.json");
        let raced = r#"{"mcpServers":{"other":{"command":"other"}}}"#;
        let err =
            register_target_at_with_hook(McpTarget::Cursor, &cursor_path, "/usr/bin/oah", || {
                fs::write(&cursor_path, raced).unwrap();
            })
            .unwrap_err();
        assert!(err.contains("concurrently"), "{err}");
        assert_eq!(fs::read_to_string(&cursor_path).unwrap(), raced);
    }

    #[cfg(unix)]
    #[test]
    fn l4_c2_refuses_symlinked_parent_directories_and_final_symlinks() {
        use std::os::unix::fs::symlink;

        let dir = tempdir().unwrap();
        let home = dir.path();
        let outside = tempdir().unwrap();
        let outside_dir = outside.path().join("real-codex");
        fs::create_dir_all(&outside_dir).unwrap();
        fs::write(outside_dir.join("config.toml"), "model = \"gpt-5.4\"\n").unwrap();

        // Symlinked parent directory (.codex -> outside_dir).
        symlink(&outside_dir, home.join(".codex")).unwrap();
        let err = register_target_at(
            McpTarget::Codex,
            &home.join(".codex/config.toml"),
            "/usr/bin/oah",
        )
        .unwrap_err();
        assert!(err.contains("symbolic link"), "{err}");
        assert_eq!(
            fs::read_to_string(outside_dir.join("config.toml")).unwrap(),
            "model = \"gpt-5.4\"\n"
        );

        // Final symlink (.claude.json -> outside file).
        let outside_file = outside.path().join("claude.json");
        fs::write(&outside_file, r#"{"theme":"dark"}"#).unwrap();
        symlink(&outside_file, home.join(".claude.json")).unwrap();
        let err = register_target_at(
            McpTarget::ClaudeCode,
            &home.join(".claude.json"),
            "/usr/bin/oah",
        )
        .unwrap_err();
        assert!(err.contains("not a regular file"), "{err}");
        assert_eq!(
            fs::read_to_string(&outside_file).unwrap(),
            r#"{"theme":"dark"}"#
        );
    }

    #[test]
    fn l4_c4_honors_profile_overrides_rejects_relative_and_ignores_generic_gemini() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        let profile = dir.path().join("profile");
        fs::create_dir_all(home.join(".codex")).unwrap();
        fs::create_dir_all(home.join(".gemini")).unwrap(); // Generic Gemini dir only!
        fs::create_dir_all(&profile).unwrap();
        fs::write(home.join(".claude.json"), r#"{"default":true}"#).unwrap();
        fs::write(home.join(".codex/config.toml"), "default = true\n").unwrap();

        let (base_env, _) = test_env_with_oah(&home);
        let override_env = base_env
            .clone()
            .with("CLAUDE_CONFIG_DIR", &profile)
            .with("CODEX_HOME", &profile);

        // Detection & preview must NOT detect Antigravity from bare `~/.gemini`.
        let detected = detect_installed_targets(&override_env);
        assert!(detected.contains(&McpTarget::ClaudeCode));
        assert!(detected.contains(&McpTarget::Codex));
        assert!(!detected.contains(&McpTarget::Antigravity));

        let report = register_detected(&override_env);
        assert!(!report.has_failures(), "{report:?}");
        // Override profile got the writes; default home configs were untouched.
        assert!(profile.join(".claude.json").is_file());
        assert!(profile.join("config.toml").is_file());
        assert_eq!(
            fs::read_to_string(home.join(".claude.json")).unwrap(),
            r#"{"default":true}"#
        );
        assert_eq!(
            fs::read_to_string(home.join(".codex/config.toml")).unwrap(),
            "default = true\n"
        );
        assert!(!home.join(".gemini/config/mcp_config.json").exists());

        // Relative override is refused per-target without stopping other valid targets.
        let rel_env = base_env
            .clone()
            .with("CLAUDE_CONFIG_DIR", "relative/claude")
            .with("CODEX_HOME", &profile);
        let rel_report = register_detected(&rel_env);
        assert!(rel_report.has_failures());
        let claude_res = rel_report
            .targets
            .iter()
            .find(|t| t.target == McpTarget::ClaudeCode)
            .unwrap();
        assert_eq!(claude_res.action, McpRegisterAction::Failed);
        assert!(
            claude_res
                .error
                .as_deref()
                .unwrap()
                .contains("absolute path")
        );
        let codex_res = rel_report
            .targets
            .iter()
            .find(|t| t.target == McpTarget::Codex)
            .unwrap();
        assert_eq!(codex_res.action, McpRegisterAction::AlreadyConfigured);

        // Relative HOME surfaces an explicit error instead of silently returning 0 targets.
        let bad_home_env = Env::new(&home)
            .unwrap()
            .with("HOME", "relative/home")
            .with("USERPROFILE", "relative/home");
        let bad_home_report = register_detected(&bad_home_env);
        assert!(bad_home_report.has_failures());
        assert!(bad_home_report.error.is_some());
    }

    #[test]
    fn l4_c7_partial_failure_does_not_abort_other_targets() {
        let dir = tempdir().unwrap();
        let home = dir.path();
        let (env, _) = test_env_with_oah(home);

        fs::write(home.join(".claude.json"), "[]").unwrap(); // Invalid root!
        fs::create_dir_all(home.join(".codex")).unwrap();
        fs::write(home.join(".codex/config.toml"), "model = \"gpt-5.4\"\n").unwrap();
        fs::create_dir_all(home.join(".cursor")).unwrap();

        let report = register_detected(&env);
        assert!(report.has_failures());
        assert_eq!(report.targets.len(), 3);
        let claude = report
            .targets
            .iter()
            .find(|t| t.target == McpTarget::ClaudeCode)
            .unwrap();
        let codex = report
            .targets
            .iter()
            .find(|t| t.target == McpTarget::Codex)
            .unwrap();
        let cursor = report
            .targets
            .iter()
            .find(|t| t.target == McpTarget::Cursor)
            .unwrap();
        assert_eq!(claude.action, McpRegisterAction::Failed);
        assert_eq!(codex.action, McpRegisterAction::Updated);
        assert_eq!(cursor.action, McpRegisterAction::Created);
        assert_eq!(fs::read_to_string(home.join(".claude.json")).unwrap(), "[]");
    }

    #[test]
    fn l4_c10_surfaces_unresolved_executable_when_absent_from_oah_home_and_path() {
        let dir = tempdir().unwrap();
        let home = dir.path();
        fs::create_dir_all(home.join(".cursor")).unwrap();
        let env = Env::new(home)
            .unwrap()
            .with("HOME", home)
            .with("USERPROFILE", home)
            .with("OAH_HOME", home.join(".oah"))
            .with("PATH", "");

        let err = resolve_oah_command(&env).unwrap_err();
        assert!(err.contains("oah executable"), "{err}");

        let report = register_detected(&env);
        assert!(report.has_failures());
        assert!(report.error.is_some());
        assert!(!home.join(".cursor/mcp.json").exists());
    }

    #[cfg(unix)]
    #[test]
    fn l4_c10_skips_non_executable_maintained_file_and_runs_stored_command() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir().unwrap();
        let home = dir.path();
        let oah_home = home.join(".oah");
        let maintained_dir = oah_home.join("bin");
        fs::create_dir_all(&maintained_dir).unwrap();
        let non_exec = maintained_dir.join("oah");
        fs::write(&non_exec, b"#!/bin/sh\necho bad\n").unwrap();
        fs::set_permissions(&non_exec, fs::Permissions::from_mode(0o600)).unwrap();
        fs::create_dir_all(home.join(".cursor")).unwrap();

        // 1. Non-executable 0600 maintained file alone must be rejected.
        let env_none = Env::new(home)
            .unwrap()
            .with("HOME", home)
            .with("USERPROFILE", home)
            .with("OAH_HOME", &oah_home)
            .with("PATH", "");
        let err = resolve_oah_command(&env_none).unwrap_err();
        assert!(err.contains("usable"), "{err}");
        let report_none = register_detected(&env_none);
        assert!(report_none.has_failures());
        assert!(!home.join(".cursor/mcp.json").exists());

        // 2. With a usable executable on PATH, non-executable maintained file is skipped in its favor.
        let alt_bin = home.join("alt-bin");
        fs::create_dir_all(&alt_bin).unwrap();
        let fallback_exec = alt_bin.join("oah");
        fs::write(&fallback_exec, b"#!/bin/sh\nprintf ok\n").unwrap();
        fs::set_permissions(&fallback_exec, fs::Permissions::from_mode(0o755)).unwrap();

        let env_fallback = env_none.with("PATH", &alt_bin);
        assert_eq!(
            resolve_oah_command(&env_fallback).unwrap(),
            fallback_exec.to_str().unwrap()
        );
        let report = register_detected(&env_fallback);
        assert!(!report.has_failures(), "{report:?}");
        let cursor_json: JsonValue =
            serde_json::from_str(&fs::read_to_string(home.join(".cursor/mcp.json")).unwrap())
                .unwrap();
        let stored_cmd = cursor_json["mcpServers"]["oah"]["command"]
            .as_str()
            .unwrap();
        assert_eq!(stored_cmd, fallback_exec.to_str().unwrap());

        // Verify the stored command is actually executable.
        let output = std::process::Command::new(stored_cmd).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), "ok");
    }

    #[test]
    fn l4_c7_redacts_trailing_slash_home_and_sanitizes_control_chars() {
        let dir = tempdir().unwrap();
        let home = dir.path();
        let (base_env, _) = test_env_with_oah(home);
        let trailing_home = format!("{}{}", home.display(), std::path::MAIN_SEPARATOR);
        let env = base_env
            .with("HOME", &trailing_home)
            .with("USERPROFILE", &trailing_home);

        fs::write(home.join(".claude.json"), r#"{"theme":"dark"}"#).unwrap();
        fs::create_dir_all(home.join(".cursor")).unwrap();

        let raw_home = home.display().to_string();
        let preview = preview_detected(&env);
        assert!(!preview.has_errors(), "{preview:?}");
        for entry in &preview.targets {
            let shown = entry.display_path.as_deref().unwrap();
            assert!(
                shown.starts_with('~') && !shown.contains(&raw_home),
                "preview display_path exposed raw home: {shown:?}"
            );
        }

        let applied = register_detected(&env);
        assert!(!applied.has_failures(), "{applied:?}");
        for entry in &applied.targets {
            let shown = entry.display_path.as_deref().unwrap();
            assert!(
                shown.starts_with('~') && !shown.contains(&raw_home),
                "apply display_path exposed raw home: {shown:?}"
            );
        }

        let sanitized = sanitize_message(&env, &format!("failed at {raw_home}/x\n\t\r\x07boom"));
        assert!(!sanitized.contains(&raw_home), "{sanitized:?}");
        assert!(sanitized.contains("~/x"), "{sanitized:?}");
        assert!(!sanitized.chars().any(char::is_control), "{sanitized:?}");
    }

    #[cfg(unix)]
    #[test]
    fn l4_c2_refuses_parent_swap_through_publication_boundary() {
        use std::os::unix::fs::symlink;

        // 1. Replacement path: swap parent directory AFTER staging, right before renameat.
        let dir = tempdir().unwrap();
        let home = dir.path();
        let codex_dir = home.join(".codex");
        let moved_dir = home.join(".codex-moved");
        let outside_dir = dir.path().join("outside");
        fs::create_dir_all(&codex_dir).unwrap();
        fs::create_dir_all(&outside_dir).unwrap();
        let orig_toml = "model = \"gpt-5.4\"\n";
        let outside_toml = "model = \"outside\"\n";
        fs::write(codex_dir.join("config.toml"), orig_toml).unwrap();
        fs::write(outside_dir.join("config.toml"), outside_toml).unwrap();

        let err = register_target_at_with_hooks(
            McpTarget::Codex,
            &codex_dir.join("config.toml"),
            "/usr/bin/oah",
            ExpectedWrite::Any,
            || {},
            || {
                fs::rename(&codex_dir, &moved_dir).unwrap();
                symlink(&outside_dir, &codex_dir).unwrap();
            },
        )
        .unwrap_err();
        assert!(
            err.contains("parent directory") || err.contains("symbolic link"),
            "{err}"
        );
        assert_eq!(
            fs::read_to_string(moved_dir.join("config.toml")).unwrap(),
            orig_toml
        );
        assert_eq!(
            fs::read_to_string(outside_dir.join("config.toml")).unwrap(),
            outside_toml
        );
        // No leaked staged temp files in the moved original directory (only config.toml).
        let remaining: Vec<_> = fs::read_dir(&moved_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .filter(|name| name != "config.toml.lock")
            .collect();
        assert_eq!(remaining, vec![OsString::from("config.toml")]);

        // 2. New-file creation path: swap parent directory AFTER staging, right before renameat_with.
        let cursor_dir = home.join(".cursor");
        let cursor_moved = home.join(".cursor-moved");
        let cursor_replacement = home.join(".cursor-new");
        fs::create_dir_all(&cursor_dir).unwrap();
        fs::create_dir_all(&cursor_replacement).unwrap();
        let err = register_target_at_with_hooks(
            McpTarget::Cursor,
            &cursor_dir.join("mcp.json"),
            "/usr/bin/oah",
            ExpectedWrite::Create,
            || {},
            || {
                fs::rename(&cursor_dir, &cursor_moved).unwrap();
                fs::rename(&cursor_replacement, &cursor_dir).unwrap();
            },
        )
        .unwrap_err();
        assert!(err.contains("parent directory"), "{err}");
        assert!(!cursor_moved.join("mcp.json").exists());
        assert!(!cursor_dir.join("mcp.json").exists());
        let moved_entries: Vec<_> = fs::read_dir(&cursor_moved)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .filter(|name| name != "mcp.json.lock")
            .collect();
        assert!(moved_entries.is_empty(), "{moved_entries:?}");
    }

    #[cfg(windows)]
    #[test]
    fn l4_c2_refuses_windows_junction_parent() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        let outside = dir.path().join("outside-codex");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let outside_cfg = outside.join("config.toml");
        fs::write(&outside_cfg, "model = \"gpt-5.4\"\n").unwrap();

        let junction_parent = home.join(".codex");
        junction::create(&outside, &junction_parent).unwrap();

        let target = junction_parent.join("config.toml");
        let prev_err =
            preview_target_at(McpTarget::Codex, &target, Ok("C:\\oah\\oah.exe")).unwrap_err();
        assert!(
            prev_err.contains("junction") || prev_err.contains("symbolic link"),
            "{prev_err}"
        );

        let apply_err =
            register_target_at(McpTarget::Codex, &target, "C:\\oah\\oah.exe").unwrap_err();
        assert!(
            apply_err.contains("junction") || apply_err.contains("symbolic link"),
            "{apply_err}"
        );
        assert_eq!(
            fs::read_to_string(&outside_cfg).unwrap(),
            "model = \"gpt-5.4\"\n"
        );
    }

    #[test]
    fn l4_c9_apply_previewed_never_writes_unpreviewed_target_or_changed_file() {
        let dir = tempdir().unwrap();
        let home = dir.path();
        let (env, _) = test_env_with_oah(home);

        // Preview sees only Cursor (create) and Codex (update).
        fs::create_dir_all(home.join(".cursor")).unwrap();
        fs::create_dir_all(home.join(".codex")).unwrap();
        let codex_path = home.join(".codex/config.toml");
        fs::write(&codex_path, "model = \"gpt-5.4\"\n").unwrap();

        let preview = preview_detected(&env);
        assert_eq!(preview.targets.len(), 2);

        // While waiting for confirmation:
        // 1) Claude profile appears (was NOT in preview!)
        // 2) Codex config is edited externally
        let claude_path = home.join(".claude.json");
        let claude_orig = r#"{"theme":"dark"}"#;
        fs::write(&claude_path, claude_orig).unwrap();
        let codex_edited = "model = \"gpt-5.4\"\n# external edit\n";
        fs::write(&codex_path, codex_edited).unwrap();

        let report = apply_previewed(&env, &preview);
        assert!(report.has_failures(), "{report:?}");

        // Confirmed Cursor was created cleanly.
        assert!(home.join(".cursor/mcp.json").is_file());
        let cursor = report
            .targets
            .iter()
            .find(|t| t.target == McpTarget::Cursor)
            .unwrap();
        assert_eq!(cursor.action, McpRegisterAction::Created);

        // Unpreviewed Claude was NOT modified and is reported failed/pending.
        assert_eq!(fs::read_to_string(&claude_path).unwrap(), claude_orig);
        let claude = report
            .targets
            .iter()
            .find(|t| t.target == McpTarget::ClaudeCode)
            .unwrap();
        assert_eq!(claude.action, McpRegisterAction::Failed);
        assert!(
            claude
                .error
                .as_deref()
                .unwrap()
                .contains("detected after preview"),
            "{claude:?}"
        );

        // Externally edited Codex was NOT overwritten and is reported failed/pending.
        assert_eq!(fs::read_to_string(&codex_path).unwrap(), codex_edited);
        let codex = report
            .targets
            .iter()
            .find(|t| t.target == McpTarget::Codex)
            .unwrap();
        assert_eq!(codex.action, McpRegisterAction::Failed);
        assert!(
            codex
                .error
                .as_deref()
                .unwrap()
                .contains("changed after preview"),
            "{codex:?}"
        );
    }
}
