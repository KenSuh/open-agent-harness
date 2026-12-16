use super::public::{emit, toolkit_project_state};
use crate::cmd::{ENVIRONMENT, REFUSED, USAGE, capabilities::redact, update};
use oah_core::intent::python_repr;
use oah_core::paths::Env;
use oah_core::skills::schedule::{Entry, Platform, Purpose, ScheduleError};
use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

const USAGE_TEXT: &str = "usage: oah skills schedule [-h] [--yes] {install,remove,status}\n";
const HELP: &str = "
positional arguments:
  {install,remove,status}

options:
  -h, --help            show this help message and exit
  --yes                 agree to changing the OS scheduler
";

#[derive(Clone, Copy)]
enum Action {
    Install,
    Remove,
    Status,
}

pub(super) fn help() -> ExitCode {
    emit(io::stdout(), &format!("{USAGE_TEXT}{HELP}"));
    ExitCode::SUCCESS
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    match parse(args) {
        Ok((action, yes)) => execute(action, yes),
        Err(exit) => exit,
    }
}

fn parse(args: &[OsString]) -> Result<(Action, bool), ExitCode> {
    let invalid = |message| {
        fail(
            USAGE,
            &format!("{USAGE_TEXT}oah skills schedule: error: {message}"),
        )
    };
    let mut action = None;
    let mut yes = false;
    let mut positional_only = false;
    let mut unknown = Vec::new();
    for arg in args {
        let word = arg.to_string_lossy();
        if !positional_only && word == "--" {
            positional_only = true;
        } else if !positional_only && word.starts_with('-') && word != "-" {
            if let Some(value) = word.strip_prefix("-h") {
                if value.bytes().all(|byte| byte == b'h') {
                    return Err(help());
                }
                return Err(invalid(format!(
                    "argument -h/--help: ignored explicit argument {}",
                    python_repr(value.strip_prefix('=').unwrap_or(value))
                )));
            }
            let (flag, attached) = word
                .split_once('=')
                .map_or((&*word, None), |(flag, value)| (flag, Some(value)));
            let option = ["--help", "--yes"].into_iter().find(|option| {
                flag.len() > 2 && flag.starts_with("--") && option.starts_with(flag)
            });
            if let Some(option) = option {
                if let Some(value) = attached {
                    let label = if option == "--help" {
                        "-h/--help"
                    } else {
                        option
                    };
                    return Err(invalid(format!(
                        "argument {label}: ignored explicit argument {}",
                        python_repr(value)
                    )));
                }
                if option == "--help" {
                    return Err(help());
                }
                yes = true;
            } else {
                unknown.push(word);
            }
        } else if action.is_none() {
            action = Some(match &*word {
                "install" => Action::Install,
                "remove" => Action::Remove,
                "status" => Action::Status,
                _ => {
                    return Err(invalid(format!(
                        "argument action: invalid choice: {} (choose from install, remove, status)",
                        python_repr(&word)
                    )));
                }
            });
        } else {
            unknown.push(word);
        }
    }
    let Some(action) = action else {
        return Err(invalid(
            "the following arguments are required: action".to_owned(),
        ));
    };
    if !unknown.is_empty() {
        return Err(fail(
            USAGE,
            &format!(
                "usage: oah [-h] [--version] <command> ...\noah: error: unrecognized arguments: {}",
                unknown.join(" ")
            ),
        ));
    }
    Ok((action, yes))
}

fn execute(action: Action, yes: bool) -> ExitCode {
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => return fail(ENVIRONMENT, &error.to_string()),
    };
    let (project, state) = match toolkit_project_state(&env) {
        Ok(context) => context,
        Err(error) => return fail(ENVIRONMENT, &redact(&env, error)),
    };
    let Some(home) = update::home() else {
        return fail(
            ENVIRONMENT,
            "OAH_HOME_UNAVAILABLE: cannot determine the user home",
        );
    };
    let executable = std::env::current_exe();
    #[cfg(target_os = "macos")]
    let executable = executable.and_then(|path| match action {
        Action::Install => std::fs::canonicalize(path),
        Action::Remove | Action::Status => Ok(path),
    });
    let entry = executable
        .map_err(ScheduleError::from)
        .and_then(|executable| {
            Entry::plan(
                Purpose::Skills,
                Platform::host(),
                &project.root,
                &home,
                &state,
                &executable,
            )
        });
    let entry = match entry {
        Ok(entry) => entry,
        Err(error) => return report_error(&env, error),
    };
    let result = match action {
        Action::Status => entry.installed(&env).map(|installed| {
            if installed {
                "OAH_SCHEDULE installed"
            } else {
                "OAH_SCHEDULE absent"
            }
        }),
        Action::Install | Action::Remove => {
            emit(io::stdout(), &entry.describe());
            if let Err(reason) = confirm(action, yes) {
                return fail(REFUSED, &reason);
            }
            match action {
                Action::Install => entry.install(&env).map(|()| "OAH_SCHEDULE_INSTALLED"),
                Action::Remove => entry.remove(&env).map(|removed| {
                    if removed {
                        "OAH_SCHEDULE_REMOVED"
                    } else {
                        "OAH_SCHEDULE_ABSENT"
                    }
                }),
                Action::Status => unreachable!("status is read-only"),
            }
        }
    };
    match result {
        Ok(message) => {
            emit(io::stdout(), &format!("{message} {}\n", entry.name()));
            ExitCode::SUCCESS
        }
        Err(error) => report_error(&env, error),
    }
}

fn confirm(action: Action, yes: bool) -> Result<(), String> {
    if yes {
        return Ok(());
    }
    let what = match action {
        Action::Install => "This adds an entry to your OS scheduler.",
        Action::Remove => "This removes the OS scheduler entry.",
        Action::Status => unreachable!("status never prompts"),
    };
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        return Err(format!(
            "OAH_SKILLS_CONSENT_REQUIRED: {what} Run the same command with --yes to agree."
        ));
    }
    let mut stdout = io::stdout().lock();
    emit(&mut stdout, &format!("{what} Continue? [y/N] "));
    let _ = stdout.flush();
    let mut answer = String::new();
    if stdin.read_line(&mut answer).is_ok()
        && ["y", "yes"]
            .iter()
            .any(|word| answer.trim().eq_ignore_ascii_case(word))
    {
        return Ok(());
    }
    Err("OAH_SKILLS_DECLINED: nothing was written".to_owned())
}

fn report_error(env: &Env, error: ScheduleError) -> ExitCode {
    let code = if error.is_interrupted() {
        130
    } else if error.is_environment_error() {
        ENVIRONMENT
    } else {
        REFUSED
    };
    let exit = fail(code, &redact(env, error.to_string()));
    #[cfg(target_os = "macos")]
    if let Err(error) = error.reraise_interrupt() {
        emit(
            io::stderr(),
            &format!("could not propagate SIGINT: {error}\n"),
        );
    }
    exit
}

fn fail(code: u8, text: &str) -> ExitCode {
    emit(io::stderr(), &format!("{text}\n"));
    ExitCode::from(code)
}
