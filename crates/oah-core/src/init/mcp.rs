use std::{
    fmt,
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as JsonValue, json};
use toml_edit::{Array, DocumentMut, Item, Table, value};

use crate::{
    Coded,
    context_mode::{self, Engine as ContextEngine},
    fsx::{self, FileLock, LockOptions, RegularOpenError, links},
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
pub fn resolve_oah_command(env: &Env) -> Result<String, String> {
    if let Ok(maintained) = paths::cli_bin(env)
        && maintained.is_file()
    {
        return path_to_utf8(&maintained);
    }
    if let Resolution::Found(found) = resolve::resolve(env, SERVER_NAME, Rule::host())
        && found.source.is_file()
    {
        return path_to_utf8(&found.source);
    }
    if let Ok(current) = std::env::current_exe()
        && is_oah_binary_name(&current)
        && current.is_file()
    {
        return path_to_utf8(&current);
    }
    Err(String::from(
        "could not locate an installed oah executable; install oah into OAH_HOME/bin or add it to PATH",
    ))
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
                });
                continue;
            }
        };
        if !is_target_installed(env, target, &path, &home) {
            continue;
        }
        let display = display_path(env, &path);
        match preview_target_at(target, &path, resolved_cmd.as_deref()) {
            Ok(action) => entries.push(McpPreviewEntry {
                target,
                path: Some(path),
                display_path: Some(display),
                action,
                error: None,
            }),
            Err(err) => entries.push(McpPreviewEntry {
                target,
                path: Some(path),
                display_path: Some(display),
                action: McpPreviewAction::Refused,
                error: Some(sanitize_message(env, &err)),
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

/// Register `oah mcp serve` for a specific target at `path` using `command`.
pub fn register_target_at(
    target: McpTarget,
    path: &Path,
    command: &str,
) -> Result<McpRegisterAction, String> {
    register_target_at_with_hook(target, path, command, || {})
}

fn preview_target_at(
    target: McpTarget,
    path: &Path,
    command: Result<&str, &String>,
) -> Result<McpPreviewAction, String> {
    let bound = match ValidatedParent::open(path, false)? {
        Some(bound) => bound,
        None => {
            command.map_err(|err| (*err).clone())?;
            return Ok(McpPreviewAction::Create);
        }
    };
    let existing = read_regular_with_handle(&bound.file_path)?;
    let original_text = match existing {
        Some((bytes, _)) => Some(
            String::from_utf8(bytes)
                .map_err(|_| String::from("configuration file is not valid UTF-8"))?,
        ),
        None => None,
    };
    // Validate existing entry even if `command` is unresolved: already-configured entries
    // stay unchanged and conflicting/malformed entries surface their real problem first.
    let preview_cmd = command.unwrap_or(SERVER_NAME);
    let updated = match target {
        McpTarget::Codex => merge_toml(original_text.as_deref(), preview_cmd)?,
        McpTarget::ClaudeCode | McpTarget::Antigravity | McpTarget::Cursor => {
            merge_json(target, original_text.as_deref(), preview_cmd)?
        }
    };
    match (original_text.is_some(), updated) {
        (_, None) => Ok(McpPreviewAction::AlreadyConfigured),
        (true, Some(_)) => {
            command.map_err(|err| (*err).clone())?;
            Ok(McpPreviewAction::Update)
        }
        (false, Some(_)) => {
            command.map_err(|err| (*err).clone())?;
            Ok(McpPreviewAction::Create)
        }
    }
}

fn register_target_at_with_hook(
    target: McpTarget,
    path: &Path,
    command: &str,
    between_read_and_write: impl FnOnce(),
) -> Result<McpRegisterAction, String> {
    let bound = ValidatedParent::open(path, true)?
        .ok_or_else(|| String::from("cannot bind target configuration directory"))?;
    let _lock = FileLock::acquire(&bound.file_path, LockOptions::default())
        .map_err(|err| format!("could not lock configuration file: {}", err.kind_label()))?;
    bound.verify()?;

    let existing = read_regular_with_handle(&bound.file_path)?;
    let original_text = match &existing {
        Some((bytes, _)) => Some(
            std::str::from_utf8(bytes)
                .map_err(|_| String::from("configuration file is not valid UTF-8"))?,
        ),
        None => None,
    };

    let updated = match target {
        McpTarget::Codex => merge_toml(original_text, command)?,
        McpTarget::ClaudeCode | McpTarget::Antigravity | McpTarget::Cursor => {
            merge_json(target, original_text, command)?
        }
    };

    let Some(new_bytes) = updated else {
        return Ok(McpRegisterAction::AlreadyConfigured);
    };

    between_read_and_write();
    bound.verify()?;

    match existing {
        Some((original_bytes, original_file)) => {
            fsx::write_atomic_preserving_access(
                &bound.file_path,
                &new_bytes,
                (&original_bytes, original_file),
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
            fsx::publish_new_private(&bound.file_path, &new_bytes).map_err(|err| {
                format!(
                    "could not safely create configuration file: {}",
                    fsx_reason(&err)
                )
            })?;
            Ok(McpRegisterAction::Created)
        }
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
                match io_err.kind() {
                    io::ErrorKind::InvalidData => {
                        String::from("configuration file or its access protection changed during update")
                    }
                    io::ErrorKind::PermissionDenied => {
                        String::from("permission denied or file access protection cannot be preserved")
                    }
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

fn read_regular_with_handle(path: &Path) -> Result<Option<(Vec<u8>, File)>, String> {
    match fsx::open_regular(path) {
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

struct ValidatedParent {
    parent_path: PathBuf,
    file_path: PathBuf,
    #[cfg(unix)]
    _dir: File,
    #[cfg(unix)]
    identity: (u64, u64),
    #[cfg(windows)]
    _pins: Vec<File>,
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
            file_path,
            _dir: dir,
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
        }
        let pins = pin_windows_directories(&parent_path)?;
        let file_path = parent_path.join(file_name);
        Ok(Self {
            parent_path,
            file_path,
            _pins: pins,
        })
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
            let _ = pin_windows_directories(&self.parent_path)?;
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
fn pin_windows_directories(path: &Path) -> Result<Vec<File>, String> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    let mut pins = Vec::new();
    let ancestors: Vec<&Path> = path
        .ancestors()
        .take_while(|dir| dir.is_absolute())
        .collect();
    for &parent in ancestors.iter().rev() {
        let folder = fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY)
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
        pins.push(folder);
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
    let raw = path.to_string_lossy();
    let redacted = if let Ok(home) = paths::user_home(env) {
        let home_str = home.to_string_lossy();
        if !home_str.is_empty() && raw.starts_with(home_str.as_ref()) {
            let rest = &raw[home_str.len()..];
            if rest.is_empty() || rest.starts_with(['/', '\\']) {
                format!("~{rest}")
            } else {
                raw.into_owned()
            }
        } else {
            raw.into_owned()
        }
    } else {
        raw.into_owned()
    };
    sanitize_control_chars(&redacted)
}

fn sanitize_message(env: &Env, message: &str) -> String {
    let mut text = message.to_owned();
    if let Ok(home) = paths::user_home(env) {
        let home_str = home.to_string_lossy();
        if !home_str.is_empty() && text.contains(home_str.as_ref()) {
            text = text.replace(home_str.as_ref(), "~");
        }
    }
    sanitize_control_chars(&text)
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
    command: &str,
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
        if !current.is_object() {
            return Err(String::from(
                "existing 'oah' MCP server entry is malformed (expected a JSON object)",
            ));
        }
        if is_compatible_json_entry(target, current) {
            return Ok(None);
        }
        return Err(String::from(
            "existing 'oah' MCP server entry conflicts with auto-registration or is disabled; leaving configuration unchanged",
        ));
    }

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

fn is_oah_command(command: &str) -> bool {
    if command.is_empty() {
        return false;
    }
    let name = Path::new(command)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(command);
    name == SERVER_NAME || name.eq_ignore_ascii_case("oah.exe")
}

fn is_compatible_json_entry(target: McpTarget, val: &JsonValue) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    if obj.get("disabled").and_then(JsonValue::as_bool) == Some(true)
        || obj.get("enabled").and_then(JsonValue::as_bool) == Some(false)
    {
        return false;
    }
    let cmd_ok = obj
        .get("command")
        .and_then(JsonValue::as_str)
        .is_some_and(is_oah_command);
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
    let type_ok = match target {
        McpTarget::ClaudeCode => match obj.get("type") {
            None => true,
            Some(v) => v.as_str() == Some("stdio"),
        },
        McpTarget::Antigravity | McpTarget::Cursor => true,
        McpTarget::Codex => false,
    };
    cmd_ok && args_ok && type_ok
}

fn merge_toml(existing: Option<&str>, command: &str) -> Result<Option<Vec<u8>>, String> {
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
        if current.as_table_like().is_none() {
            return Err(String::from(
                "existing 'oah' MCP server entry is malformed (expected a TOML table)",
            ));
        }
        if is_compatible_toml_entry(current) {
            return Ok(None);
        }
        return Err(String::from(
            "existing 'oah' MCP server entry conflicts with auto-registration or is disabled; leaving configuration unchanged",
        ));
    }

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

fn is_compatible_toml_entry(item: &Item) -> bool {
    let Some(table) = item.as_table_like() else {
        return false;
    };
    if table.get("enabled").and_then(Item::as_bool) == Some(false)
        || table.get("disabled").and_then(Item::as_bool) == Some(true)
    {
        return false;
    }
    let cmd_ok = table
        .get("command")
        .and_then(Item::as_str)
        .is_some_and(is_oah_command);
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
    cmd_ok && args_ok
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
        fs::write(&cli_path, b"#!/bin/sh\n").unwrap();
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

        // 1. Existing Claude entry with absolute /old/oah + custom env stays byte-stable.
        let claude_path = home.join(".claude.json");
        let claude_orig = r#"{"theme":"dark","mcpServers":{"oah":{"command":"/old/oah","args":["mcp","serve"],"env":{"X":"Y"}}}}"#;
        fs::write(&claude_path, claude_orig).unwrap();
        let res = register_target_at(McpTarget::ClaudeCode, &claude_path, cmd).unwrap();
        assert_eq!(res, McpRegisterAction::AlreadyConfigured);
        assert_eq!(fs::read_to_string(&claude_path).unwrap(), claude_orig);

        // 2. Existing Codex entry with enabled = false, nested env, and comment is refused & byte-stable.
        fs::create_dir_all(home.join(".codex")).unwrap();
        let codex_path = home.join(".codex/config.toml");
        let codex_orig = "# keep\n[mcp_servers.other]\ncommand = \"other\"\n[mcp_servers.oah]\n# custom\ncommand = \"/old/oah\"\nargs = [\"mcp\", \"serve\"]\nenabled = false\n[mcp_servers.oah.env]\nX = \"Y\"\n";
        fs::write(&codex_path, codex_orig).unwrap();
        let err = register_target_at(McpTarget::Codex, &codex_path, cmd).unwrap_err();
        assert!(err.contains("conflicts") || err.contains("disabled"), "{err}");
        assert_eq!(fs::read_to_string(&codex_path).unwrap(), codex_orig);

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

        for bad in ["", "   \n\t ", "{ not valid json", "[]", r#"{"mcpServers":[]}"#] {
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
        let err = register_target_at_with_hook(
            McpTarget::Cursor,
            &cursor_path,
            "/usr/bin/oah",
            || {
                fs::write(&cursor_path, raced).unwrap();
            },
        )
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
}
