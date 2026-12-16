use oah_core::intent::python_repr;
use oah_core::paths::{Env, PathsErrorKind, ProjectKind, locate_project};
use oah_core::toolupdate::{self, PassError, PassOutcome, PassTrigger};
use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage: oah update [-h] [{status}]";
const ROOT_USAGE: &str = "usage: oah [-h] [--version] <command> ...";
const LONG_OPTIONS: [&str; 3] = ["--help", "--after-finish", "--repo"];
const HELP: &str = "
Run the tool-update pass now: each tool's own update command, in a fixed
order, only when [updates] after_finish is on and no task or run is in flight,
every result checked by reading what is installed. Codex plugins are updated
manually. MCP servers are never changed. oah's skills keep their own daily
check (oah skills update). `oah update status` prints the last pass and runs
nothing.

positional arguments:
  {status}    status: print the last pass; runs nothing

options:
  -h, --help  show this help message and exit\n";

pub fn command() -> clap::Command {
    clap::Command::new("update").about(
        "update Claude Code, Codex and Claude Code plugins now; `status` shows the last pass",
    )
}

pub fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    if args.iter().eq(["help", "update"]) {
        return Some(emit(io::stdout(), &format!("{USAGE}\n{HELP}"), 0));
    }
    let [command, args @ ..] = args else {
        return None;
    };
    if command != "update" {
        return None;
    }
    let raw = args;
    let text: Vec<_> = raw.iter().map(|arg| arg.to_string_lossy()).collect();
    let mut args = text.iter().map(|arg| arg.as_ref()).enumerate().peekable();
    let (mut status, mut separated, mut after_action) = (false, false, false);
    let mut trigger = PassTrigger::Manual;
    let mut repo = None;
    let mut extra = Vec::new();
    while let Some((index, arg)) = args.next() {
        if !separated {
            if arg == "--" {
                separated = true;
                if status && !after_action {
                    extra.push(arg);
                }
                continue;
            }
            let (flag, value) = arg
                .split_once('=')
                .map_or((arg, None), |(flag, value)| (flag, Some(value)));
            if flag == "--" {
                let options = LONG_OPTIONS.join(", ");
                return Some(argument_error(&format!(
                    "ambiguous option: {arg} could match {options}"
                )));
            }
            let option = long_option(flag);
            let short_help = flag.starts_with("-h");
            if short_help || option == Some("--help") {
                let invalid = value.filter(|_| !short_help || flag == "-h");
                return Some(match invalid {
                    Some(value) => explicit_argument("-h/--help", value),
                    None => emit(io::stdout(), &format!("{USAGE}\n{HELP}"), 0),
                });
            }
            if option == Some("--after-finish") {
                if let Some(value) = value {
                    return Some(explicit_argument("--after-finish", value));
                }
                trigger = PassTrigger::AfterFinish;
            } else if option == Some("--repo") {
                repo = Some(match value {
                    Some(value) => inline_repo(&raw[index], flag, value),
                    None => {
                        let Some((index, _)) = args.next_if(|(_, value)| !option_like(value))
                        else {
                            return Some(argument_error("argument --repo: expected one argument"));
                        };
                        raw[index].as_os_str()
                    }
                });
            } else if option_like(arg) {
                extra.push(arg);
            } else if !status && arg != "status" {
                return Some(invalid_action(arg));
            } else if status {
                extra.push(arg);
                after_action = false;
                continue;
            } else {
                status = true;
                after_action = true;
                continue;
            }
            after_action = false;
        } else if status {
            extra.push(arg);
        } else if arg == "status" {
            status = true;
        } else {
            return Some(invalid_action(arg));
        }
    }
    if !extra.is_empty() {
        let message = format!(
            "{ROOT_USAGE}\noah: error: unrecognized arguments: {}\n",
            extra.join(" ")
        );
        return Some(emit(io::stderr(), &message, super::USAGE));
    }
    Some(if status {
        run_status()
    } else {
        run_pass(trigger, repo.map(Path::new))
    })
}

fn inline_repo<'a>(argument: &'a OsStr, flag: &str, value: &'a str) -> &'a OsStr {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        let _ = value;
        OsStr::from_bytes(&argument.as_bytes()[flag.len() + 1..])
    }
    #[cfg(not(unix))]
    {
        let _ = (argument, flag);
        value.as_ref()
    }
}

fn option_like(arg: &str) -> bool {
    let Some(tail) = arg.strip_prefix('-').filter(|tail| !tail.is_empty()) else {
        return false;
    };
    let flag = arg.split_once('=').map_or(arg, |(flag, _)| flag);
    if flag == "--" || flag.starts_with("-h") || long_option(flag).is_some() {
        return true;
    }
    let digit = tail.strip_prefix('.').unwrap_or(tail).as_bytes().first();
    !arg.contains(' ') && !digit.is_some_and(u8::is_ascii_digit)
}

fn long_option(flag: &str) -> Option<&'static str> {
    LONG_OPTIONS
        .into_iter()
        .find(|option| flag.starts_with("--") && option.starts_with(flag))
}

fn invalid_action(arg: &str) -> ExitCode {
    argument_error(&format!(
        "argument action: invalid choice: {} (choose from status)",
        python_repr(arg)
    ))
}

fn explicit_argument(flag: &str, value: &str) -> ExitCode {
    argument_error(&format!(
        "argument {flag}: ignored explicit argument {}",
        python_repr(value)
    ))
}

fn argument_error(message: &str) -> ExitCode {
    emit(
        io::stderr(),
        &format!("{USAGE}\noah update: error: {message}\n"),
        super::USAGE,
    )
}

fn run_status() -> ExitCode {
    let Some(home) = home() else {
        return emit(
            io::stderr(),
            "OAH_HOME_UNAVAILABLE: cannot determine the user home\n",
            super::ENVIRONMENT,
        );
    };
    let codex = std::env::var_os("CODEX_HOME").filter(|value| !value.is_empty());
    let mut lines = toolupdate::status_lines(&home, codex.as_deref().map(Path::new)).join("\n");
    lines.push('\n');
    emit(io::stdout(), &lines, 0)
}

pub(super) fn home() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            return Some(profile.into());
        }
        let mut drive = std::env::var_os("HOMEDRIVE").unwrap_or_default();
        drive.push(std::env::var_os("HOMEPATH")?);
        Some(drive.into())
    }
    #[cfg(not(windows))]
    {
        std::env::home_dir().map(|home| {
            if home.as_os_str().is_empty() {
                "/".into()
            } else {
                home
            }
        })
    }
}

fn run_pass(trigger: PassTrigger, repo: Option<&Path>) -> ExitCode {
    let quiet = trigger == PassTrigger::AfterFinish;
    let repository_error = |class, message: String| {
        if quiet {
            background_error(class)
        } else {
            emit(
                io::stderr(),
                &format!("{message}. Run oah update inside your project's git repository\n"),
                super::ENVIRONMENT,
            )
        }
    };
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(_) if quiet => return background_error("OSError"),
        Err(error) => return emit(io::stderr(), &format!("{error}\n"), super::ENVIRONMENT),
    };
    let folder = if quiet {
        repo.filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
    } else {
        env.cwd()
    };
    let not_repo = || {
        repository_error(
            "NotARepo",
            format!(
                "OAH_NOT_A_REPO: {} is not inside a git repository",
                folder.display()
            ),
        )
    };
    let project = match locate_project(&env, folder) {
        Ok(project) if matches!(project.kind, ProjectKind::Git { .. }) => project,
        Err(error) if error.kind() == PathsErrorKind::GitMissing => {
            return repository_error(
                "GitMissing",
                "OAH_GIT_MISSING: git was not found on PATH".into(),
            );
        }
        _ => return not_repo(),
    };
    let Some(home) = home() else {
        return if quiet {
            background_error("RuntimeError")
        } else {
            emit(
                io::stderr(),
                "OAH_HOME_UNAVAILABLE: cannot determine the user home\n",
                super::ENVIRONMENT,
            )
        };
    };
    let state = project
        .state_dir
        .parent()
        .expect("Git project state includes v1");
    let mut stdout = io::stdout().lock();
    let outcome = toolupdate::run_pass(&project.root, state, &home, &env, trigger, |line| {
        let eol = if cfg!(windows) { "\r\n" } else { "\n" };
        stdout.write_all(line.as_bytes())?;
        stdout.write_all(eol.as_bytes())?;
        stdout.flush()
    });
    drop(stdout);
    match outcome {
        Err(error) if quiet => background_error(error.exception_name()),
        Ok(_) if quiet => ExitCode::SUCCESS,
        Ok(PassOutcome::Complete) => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(error @ PassError::InvalidRecord(_)) => emit(io::stderr(), &format!("{error}\n"), 1),
        Err(error) => emit(io::stderr(), &format!("{error}\n"), super::ENVIRONMENT),
    }
}

fn background_error(class: &str) -> ExitCode {
    let _ = emit(
        io::stdout(),
        &format!(
            "OAH_UPDATE_SKIPPED: the background pass stopped ({class}); run oah update to see why\n"
        ),
        0,
    );
    ExitCode::SUCCESS
}

fn emit(mut stream: impl Write, message: &str, code: u8) -> ExitCode {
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
