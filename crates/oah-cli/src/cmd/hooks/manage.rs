use super::{
    CLAUDE, GIT, ROOT_USAGE, StatusError, display_path, emit, flag_prefix, git_hook, help_option,
    hook_path, relative_path, repo_root, settings, usage_error,
};
use oah_core::ci::unified_diff;
use oah_core::fsx::{FileLock, FsxError, FsxErrorKind, LockOptions, publish_new, write_atomic};
use oah_core::intent::python_repr;
use oah_core::paths::{Env, canonical_folder};
use std::ffi::OsString;
use std::fmt::Display;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::LazyLock;

const KINDS: &str =
    "stop, session-start, impact-hint, pre-commit, post-commit, post-merge, pre-push";

fn usage(install: bool) -> &'static str {
    if install {
        "usage: oah hooks install [-h] [--dry-run] [--shared] [--force] kind [kind ...]"
    } else {
        "usage: oah hooks uninstall [-h] [--dry-run] [--shared] kind [kind ...]"
    }
}

pub(super) fn help(install: bool) -> ExitCode {
    let force = if install {
        "  --force     replace a git hook oah did not write (it is backed up and\n              restored on uninstall)\n"
    } else {
        ""
    };
    emit(
        io::stdout(),
        &format!(
            "{}\n\n\
            positional arguments:\n  kind        one or more of: stop, session-start, impact-hint, pre-commit,\n              post-commit, post-merge, pre-push\n\n\
            options:\n  -h, --help  show this help message and exit\n  --dry-run   show the change without writing it\n  --shared    use .claude/settings.json (committed) instead of\n              .claude/settings.local.json\n{force}",
            usage(install),
        ),
        0,
    )
}

#[derive(Default)]
struct Options {
    install: bool,
    dry_run: bool,
    shared: bool,
    force: bool,
}

pub(super) fn args(install: bool, args: &[OsString]) -> ExitCode {
    let action = if install { "install" } else { "uninstall" };
    let action_error = |message: &str| {
        usage_error(
            usage(install),
            &format!("oah hooks {action}: error: {message}"),
        )
    };
    let mut options = Options {
        install,
        ..Options::default()
    };
    let mut kinds = Vec::new();
    let mut unknown = Vec::new();
    let mut after_separator = false;
    let mut kinds_closed = false;
    for arg in args {
        let arg = arg.to_string_lossy();
        if !after_separator && arg == "--" {
            if kinds_closed {
                unknown.push(arg);
            }
            after_separator = true;
            continue;
        }
        let (flag, value) = arg
            .split_once('=')
            .map_or((arg.as_ref(), None), |(flag, value)| (flag, Some(value)));
        let option = if help_option(flag) || flag.starts_with("-h") {
            Some(("-h/--help", None))
        } else if flag_prefix("--dry-run", flag) {
            Some(("--dry-run", Some(&mut options.dry_run)))
        } else if flag_prefix("--shared", flag) {
            Some(("--shared", Some(&mut options.shared)))
        } else if install && flag_prefix("--force", flag) {
            Some(("--force", Some(&mut options.force)))
        } else {
            None
        };
        if after_separator || (option.is_none() && !looks_like_option(&arg)) {
            if kinds_closed {
                unknown.push(arg);
            } else {
                kinds.push(arg);
            }
            continue;
        }
        kinds_closed |= !kinds.is_empty();
        let Some((label, target)) = option else {
            unknown.push(arg);
            continue;
        };
        if let Some(value) = value.filter(|_| flag == "-h" || flag.starts_with("--")) {
            return action_error(&format!(
                "argument {label}: ignored explicit argument {}",
                python_repr(value)
            ));
        }
        match target {
            Some(target) => *target = true,
            None => return help(install),
        }
    }
    if kinds.is_empty() {
        return action_error("the following arguments are required: kind");
    }
    if !unknown.is_empty() {
        return usage_error(
            ROOT_USAGE,
            &format!("oah: error: unrecognized arguments: {}", unknown.join(" ")),
        );
    }
    match run(
        options,
        &kinds.iter().map(|arg| arg.as_ref()).collect::<Vec<_>>(),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => emit(io::stderr(), &format!("{}\n", error.diagnostic), error.code),
    }
}

fn looks_like_option(arg: &str) -> bool {
    static NEGATIVE: LazyLock<fancy_regex::Regex> =
        LazyLock::new(|| fancy_regex::Regex::new(r"^-\.?\d").expect("negative argument prefix"));
    arg.starts_with('-')
        && arg != "-"
        && !arg.contains(' ')
        && !NEGATIVE.is_match(arg).unwrap_or(false)
}

fn run(options: Options, kinds: &[&str]) -> Result<(), StatusError> {
    let env = Env::from_process().map_err(|error| StatusError::environment(error.to_string()))?;
    let root = repo_root(&env)?;
    let unknown = kinds
        .iter()
        .copied()
        .filter(|kind| !GIT.contains(kind) && !CLAUDE.iter().any(|(name, _)| name == kind))
        .collect::<Vec<_>>();
    if !unknown.is_empty() {
        return Err(StatusError {
            code: crate::cmd::USAGE,
            diagnostic: format!(
                "OAH_HOOK_KIND_UNKNOWN: {}; choose from {KINDS}",
                unknown.join(", ")
            ),
        });
    }
    let display_root = canonical_folder(&root).unwrap_or_else(|_| root.clone());
    for &kind in kinds {
        if options.install && !runtime_available(kind) {
            return Err(StatusError::refused(format!(
                "OAH_HOOK_UNAVAILABLE: this oah does not provide `oah hook {kind}` yet, so the hook would fail; update oah and try again"
            )));
        }
        let event = CLAUDE
            .iter()
            .find(|(name, _)| *name == kind)
            .map(|(_, event)| *event);
        let path = if event.is_some() {
            settings::path(&root, options.shared)
        } else {
            hook_path(&env, &root, kind)?
        };
        let plan = |inspect_settings_backup| match (event, options.install) {
            (Some(event), true) => settings::install(&path, kind, event),
            (Some(event), false) => {
                settings::uninstall(&path, kind, event, inspect_settings_backup)
            }
            (None, _) => git_change(&path, kind, &options),
        };
        let mut change = plan(!options.dry_run)?;
        let preview;
        if !options.dry_run && change.action != "unchanged" {
            let parent = path.parent().expect("hook file has a parent directory");
            fs::create_dir_all(parent).map_err(|error| storage_error(&path, error))?;
            let lock_target = suffixed_path(&path, ".oah");
            let lock_path = suffixed_path(&lock_target, ".lock");
            if lock_path
                .symlink_metadata()
                .is_ok_and(|info| !info.is_file() || info.len() != 0)
            {
                return Err(storage_error(
                    &lock_path,
                    "the oah hook lock path is occupied",
                ));
            }
            let lock =
                FileLock::acquire(&lock_target, LockOptions::default()).map_err(fsx_error)?;
            change = plan(true)?;
            preview = change.diff(&path, &display_root);
            change.write(&path, kind, event.is_none())?;
            lock.release().map_err(fsx_error)?;
        } else {
            preview = change.diff(&path, &display_root);
        }
        let where_ = display_path(&path, &display_root);
        let status = if change.action == "unchanged" {
            let state = if options.install {
                "already installed"
            } else {
                "not installed"
            };
            format!("OAH_HOOK_UNCHANGED kind={kind} path={where_} ({state})")
        } else if options.dry_run {
            format!(
                "OAH_HOOK_DRY_RUN kind={kind} path={where_} action={} (nothing written)",
                change.action
            )
        } else {
            let verb = if options.install {
                "INSTALLED"
            } else {
                "REMOVED"
            };
            let backup = match &change.backup {
                Some(Backup::Save(path) | Backup::Restore(path)) => {
                    format!(" backup={}", display_path(path, &display_root))
                }
                _ => String::new(),
            };
            format!("OAH_HOOK_{verb} kind={kind} path={where_}{backup}")
        };
        if emit(io::stdout(), &format!("{preview}{status}\n"), 0) != ExitCode::SUCCESS {
            return Err(StatusError::environment(
                "OAH_HOOK_WRITE_FAILED: could not write hook result to stdout".into(),
            ));
        }
    }
    Ok(())
}

fn runtime_available(kind: &str) -> bool {
    matches!(kind, "session-start" | "pre-commit" | "pre-push" | "stop")
        || (cfg!(any(target_os = "macos", windows)) && matches!(kind, "post-commit" | "post-merge"))
}

fn git_change(path: &Path, kind: &str, options: &Options) -> Result<Change, StatusError> {
    let before = settings::read_text(path)?;
    let managed = git_hook(kind);
    let installed = before.as_deref() == Some(&managed);
    if installed == options.install {
        return Ok(Change::unchanged());
    }
    let backup = backup_path(path);
    if !options.install {
        let after = settings::read_text(&backup)?;
        let (action, backup) = if after.is_some() {
            ("restore", Some(Backup::Restore(backup)))
        } else {
            ("uninstall", None)
        };
        return Ok(Change {
            before,
            after,
            action,
            backup,
        });
    }
    let backup = if before.is_some() {
        if !options.force {
            return Err(StatusError::refused(format!(
                "OAH_HOOK_FOREIGN: {} holds a foreign or modified {kind} hook. Pass --force to replace it; oah keeps it as a backup and puts it back on oah hooks uninstall {kind}",
                path.display()
            )));
        }
        if backup.symlink_metadata().is_ok() {
            return Err(backup_exists(&backup));
        }
        Some(Backup::Save(backup))
    } else {
        None
    };
    Ok(Change {
        before,
        after: Some(managed),
        action: "install",
        backup,
    })
}

pub(super) fn backup_path(path: &Path) -> PathBuf {
    suffixed_path(path, ".oah.bak")
}

fn suffixed_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .expect("hook file has a name")
        .to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

pub(super) enum Backup {
    Save(PathBuf),
    Restore(PathBuf),
    Remove(PathBuf),
}

pub(super) struct Change {
    pub(super) before: Option<String>,
    pub(super) after: Option<String>,
    pub(super) action: &'static str,
    pub(super) backup: Option<Backup>,
}

impl Change {
    pub(super) fn unchanged() -> Self {
        Self {
            before: None,
            after: None,
            action: "unchanged",
            backup: None,
        }
    }

    fn diff(&self, path: &Path, root: &Path) -> String {
        let label = relative_path(path, root).unwrap_or_else(|| {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        });
        let from = self
            .before
            .as_ref()
            .map_or_else(|| "/dev/null".into(), |_| format!("a/{label}"));
        let to = self
            .after
            .as_ref()
            .map_or_else(|| "/dev/null".into(), |_| format!("b/{label}"));
        unified_diff(
            self.before.as_deref().unwrap_or_default(),
            self.after.as_deref().unwrap_or_default(),
            &from,
            &to,
        )
    }

    fn write(&self, path: &Path, kind: &str, git: bool) -> Result<(), StatusError> {
        if self.action == "unchanged" {
            return Ok(());
        }
        if let Some(Backup::Save(backup)) = &self.backup {
            let before = self.before.as_ref().expect("backup is for a replaced hook");
            match publish_new(backup, before.as_bytes()) {
                Ok(_) if git => executable(backup)?,
                Ok(_) => {}
                Err(error) if error.kind() == FsxErrorKind::Exists => {
                    if git {
                        return Err(backup_exists(backup));
                    }
                }
                Err(error) => return Err(fsx_error(error)),
            }
        }
        if let Some(after) = &self.after {
            if git && self.before.is_none() {
                publish_new(path, after.as_bytes()).map_err(|error| {
                    if error.kind() == FsxErrorKind::Exists {
                        StatusError::refused(format!("OAH_HOOK_FOREIGN: {} appeared before installing {kind}; retry to inspect it", path.display()))
                    } else {
                        fsx_error(error)
                    }
                })?;
            } else {
                write_atomic(path, after.as_bytes()).map_err(fsx_error)?;
            }
            if git {
                executable(path)?;
            }
        } else {
            unlink(path)?;
        }
        if let Some(Backup::Restore(path) | Backup::Remove(path)) = &self.backup {
            unlink(path)?;
        }
        Ok(())
    }
}

fn backup_exists(path: &Path) -> StatusError {
    StatusError::refused(format!(
        "OAH_HOOK_BACKUP_EXISTS: {} already exists; move it away first so no hook is lost",
        path.display()
    ))
}

fn fsx_error(error: FsxError) -> StatusError {
    storage_error(error.path(), &error)
}

fn storage_error(path: &Path, error: impl Display) -> StatusError {
    StatusError::environment(format!(
        "OAH_STATE_IO: cannot access {}: {error}. Check permissions and free disk space, then retry.",
        path.display()
    ))
}

fn unlink(path: &Path) -> Result<(), StatusError> {
    fs::remove_file(path).map_err(|error| storage_error(path, error))?;
    #[cfg(unix)]
    fs::File::open(path.parent().expect("hook file has a parent directory"))
        .and_then(|dir| dir.sync_all())
        .map_err(|error| storage_error(path, error))?;
    Ok(())
}

#[cfg(unix)]
fn executable(path: &Path) -> Result<(), StatusError> {
    use std::os::unix::fs::PermissionsExt;
    (|| {
        let file = fs::File::open(path)?;
        let mut permissions = file.metadata()?.permissions();
        permissions.set_mode(permissions.mode() | 0o111);
        file.set_permissions(permissions)
    })()
    .map_err(|error| storage_error(path, error))
}

#[cfg(not(unix))]
fn executable(_path: &Path) -> Result<(), StatusError> {
    Ok(())
}
