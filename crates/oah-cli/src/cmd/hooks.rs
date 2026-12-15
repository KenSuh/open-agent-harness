mod manage;
mod settings;
pub(super) use settings::has_unlazy_stop;

use clap::Command;
use oah_core::intent::python_repr;
use oah_core::paths::{Env, PathsErrorKind, canonical_folder, git_hook_path, git_worktree_root};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

const CLAUDE: [(&str, &str); 3] = [
    ("stop", "Stop"),
    ("session-start", "SessionStart"),
    ("impact-hint", "PreToolUse"),
];
const GIT: [&str; 4] = ["pre-commit", "post-commit", "post-merge", "pre-push"];
const GROUP_ABOUT: &str = "install, remove or list oah's opt-in Claude Code and git hooks";
const STATUS_ABOUT: &str = "show which hooks are installed";
const GROUP_USAGE: &str = "usage: oah hooks [-h] <action> ...";
const ROOT_USAGE: &str = "usage: oah [-h] [--version] <command> ...";
const STATUS_USAGE: &str = "usage: oah hooks status [-h] [--shared]";

pub fn command() -> Command {
    Command::new("hooks").about(GROUP_ABOUT)
}

pub fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    match args {
        [group, action, options @ ..] if group == "hooks" && action == "status" => {
            Some(status_args(options))
        }
        [group, action, options @ ..]
            if group == "hooks" && matches!(action.to_str(), Some("install" | "uninstall")) =>
        {
            Some(manage::args(action == "install", options))
        }
        [group, opt, ..] if group == "hooks" && help_option(&opt.to_string_lossy()) => {
            Some(group_help())
        }
        [help, group] if help == "help" && group == "hooks" => Some(group_help()),
        [help, group, action] if help == "help" && group == "hooks" && action == "status" => {
            Some(status_help())
        }
        [help, group, action]
            if help == "help"
                && group == "hooks"
                && matches!(action.to_str(), Some("install" | "uninstall")) =>
        {
            Some(manage::help(action == "install"))
        }
        [group] if group == "hooks" => Some(usage_error(
            GROUP_USAGE,
            "oah hooks: error: the following arguments are required: <action>",
        )),
        _ => None,
    }
}

fn help_option(arg: &str) -> bool {
    matches!(arg, "-h" | "--h" | "--he" | "--hel" | "--help")
}

fn group_help() -> ExitCode {
    emit(
        io::stdout(),
        &format!(
            "{GROUP_USAGE}\n\n\
             positional arguments:\n  <action>\n    install    add hooks (shows the change first)\n    uninstall  remove oah's hooks only\n    status     {STATUS_ABOUT}\n\n\
             options:\n  -h, --help   show this help message and exit\n"
        ),
        0,
    )
}

fn status_help() -> ExitCode {
    emit(
        io::stdout(),
        &format!(
            "{STATUS_USAGE}\n\noptions:\n  -h, --help  show this help message and exit\n  --shared    read .claude/settings.json instead\n"
        ),
        0,
    )
}

fn status_args(args: &[OsString]) -> ExitCode {
    let mut shared = false;
    let mut unknown = Vec::new();
    let mut after_separator = false;
    for arg in args {
        let arg = arg.to_string_lossy();
        let (flag, value) = arg
            .split_once('=')
            .map_or((arg.as_ref(), None), |(flag, value)| (flag, Some(value)));
        if !after_separator {
            let shared_option = flag_prefix("--shared", flag);
            if shared_option || help_option(flag) {
                if let Some(value) = value {
                    let flag = if shared_option {
                        "--shared"
                    } else {
                        "-h/--help"
                    };
                    let value = python_repr(value);
                    return usage_error(
                        STATUS_USAGE,
                        &format!(
                            "oah hooks status: error: argument {flag}: ignored explicit argument {value}"
                        ),
                    );
                }
                if !shared_option {
                    return status_help();
                }
                shared = true;
                continue;
            }
            after_separator = arg == "--";
        }
        unknown.push(arg);
    }
    if unknown.is_empty() {
        return run(shared);
    }
    usage_error(
        ROOT_USAGE,
        &format!("oah: error: unrecognized arguments: {}", unknown.join(" ")),
    )
}

fn flag_prefix(option: &str, flag: &str) -> bool {
    flag.starts_with("--") && flag.len() > 2 && option.starts_with(flag)
}

fn usage_error(usage: &str, problem: &str) -> ExitCode {
    emit(io::stderr(), &format!("{usage}\n{problem}\n"), super::USAGE)
}

fn emit(mut stream: impl io::Write, message: &str, code: u8) -> ExitCode {
    let result = if cfg!(windows) {
        stream.write_all(message.replace('\n', "\r\n").as_bytes())
    } else {
        stream.write_all(message.as_bytes())
    };
    ExitCode::from(if result.is_ok() {
        code
    } else {
        super::ENVIRONMENT
    })
}

struct StatusError {
    code: u8,
    diagnostic: String,
}

impl StatusError {
    fn refused(diagnostic: String) -> Self {
        Self {
            code: super::REFUSED,
            diagnostic,
        }
    }

    fn environment(diagnostic: String) -> Self {
        Self {
            code: super::ENVIRONMENT,
            diagnostic,
        }
    }
}

fn run(shared: bool) -> ExitCode {
    let report = Env::from_process()
        .map_err(|error| StatusError::environment(error.to_string()))
        .and_then(|env| inventory(&env, shared));
    match report {
        Ok(report) => emit(io::stdout(), &report, 0),
        Err(error) => emit(io::stderr(), &format!("{}\n", error.diagnostic), error.code),
    }
}

fn repo_root(env: &Env) -> Result<PathBuf, StatusError> {
    let not_a_repo = || {
        StatusError::environment(format!(
            "OAH_NOT_A_REPO: {} is not inside a git repository",
            env.cwd().display()
        ))
    };
    git_worktree_root(env, env.cwd())
        .map_err(|error| match error.kind() {
            PathsErrorKind::GitMissing => {
                StatusError::environment("OAH_GIT_MISSING: git was not found on PATH".into())
            }
            _ => not_a_repo(),
        })?
        .ok_or_else(not_a_repo)
}

fn hook_path(env: &Env, root: &Path, kind: &str) -> Result<PathBuf, StatusError> {
    git_hook_path(env, root, kind)
        .map_err(|error| StatusError::refused(format!("OAH_HOOK_GIT_FAILED: {}", error.message())))
}

fn inventory(env: &Env, shared: bool) -> Result<String, StatusError> {
    let root = repo_root(env)?;
    let settings = settings::path(&root, shared);
    let data = settings::load(&settings)?;
    let root_for_display = canonical_folder(&root).unwrap_or_else(|_| root.clone());
    let mut report = String::new();
    for (kind, event) in CLAUDE {
        let state = if data
            .as_ref()
            .is_some_and(|(_, data)| settings::installed(data, kind, event))
        {
            "installed"
        } else {
            "absent"
        };
        row(
            &mut report,
            kind,
            state,
            &display_path(&settings, &root_for_display),
        );
    }
    for kind in GIT {
        let path = hook_path(env, &root, kind)?;
        let state = match settings::read_text(&path)? {
            None => "absent",
            Some(text) if text == git_hook(kind) => "installed",
            Some(_) => "foreign",
        };
        row(
            &mut report,
            kind,
            state,
            &display_path(&path, &root_for_display),
        );
    }
    Ok(report)
}

fn row(report: &mut String, kind: &str, state: &str, path: &str) {
    let _ = writeln!(report, "{kind:14} {state:9} {path}");
}

fn display_path(path: &Path, root: &Path) -> String {
    relative_path(path, root).unwrap_or_else(|| path.display().to_string())
}

fn relative_path(path: &Path, root: &Path) -> Option<String> {
    let resolved = path.ancestors().find_map(|prefix| {
        let canonical = canonical_folder(prefix).ok()?;
        let rest = path.strip_prefix(prefix).ok()?;
        let mut resolved = canonical;
        for part in rest.components() {
            match part {
                Component::ParentDir => {
                    resolved.pop();
                }
                _ => resolved.push(part),
            }
        }
        Some(resolved)
    });
    let relative = resolved.as_deref()?.strip_prefix(root).ok()?;
    if relative.as_os_str().is_empty() {
        Some(".".into())
    } else {
        Some(
            relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/"),
        )
    }
}

fn git_hook(kind: &str) -> String {
    format!(
        "#!/bin/sh\n# oah-managed hook: runs `oah hook {kind}`. Remove it with `oah hooks uninstall {kind}`.\nexec oah hook {kind} \"$@\"\n"
    )
}
