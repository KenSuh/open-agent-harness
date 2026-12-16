//! Only a trusted terminal environment opts in. Never read the interpreter from the project or PATH.
use crate::cmd;
use std::env;
use std::ffi::OsString;
use std::io::{self, Seek, Write};
use std::path::Path;
use std::process::{Command, ExitCode};

/// None selects the existing Desktop parser. Never retry there after a Python refusal or failure.
pub fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    if cmd::design::handles(args)
        || cmd::models::route(args).is_some()
        || matches!(args, [command, ..] if command == "rules")
        || matches!(args, [prefix, command, ..] if (prefix == "--" || prefix == "help") && command == "rules")
    {
        return None;
    }
    let mut args = args.iter();
    if let Some(command) = args.next()
        && (command == "bridge"
            || command == "doctor"
            || command == "intent"
            || command == "log"
            || command == "gates"
            || (command == "help"
                && env::args_os()
                    .nth(2)
                    .is_some_and(|action| action == "gates"))
            || command == "sections"
            || command == "project-tools"
            || command == "preflight"
            || command == "release"
            || command == "renew"
            || command == "start"
            || command == "status"
            || command == "wait"
            || command == "check"
            || (command == "help"
                && args.next().is_some_and(|arg| {
                    arg == "status"
                        || arg == "wait"
                        || arg == "doctor"
                        || arg == "start"
                        || arg == "check"
                        || arg == "preflight"
                }))
            || (command == "packet"
                && args.next().is_some_and(|action| {
                    action == "check" || action == "design" || action == "new"
                })))
    {
        return None;
    }

    handoff()
}

pub fn handoff() -> Option<ExitCode> {
    handoff_with_input(None)
}

pub fn handoff_with_input(input: Option<&[u8]>) -> Option<ExitCode> {
    env::var_os("OPEN_AGENT_HARNESS_PYTHON").map(|python| transfer_to_source(python, input))
}

fn transfer_to_source(python: OsString, input: Option<&[u8]>) -> ExitCode {
    let python = Path::new(&python);
    if env::var_os("_OAH_PYTHON_HANDOFF").is_some() || !valid_target(python).unwrap_or(false) {
        diagnostic(format_args!(
            "OAH_SOURCE_PYTHON_INVALID: set OPEN_AGENT_HARNESS_PYTHON to an absolute console Python executable with oah {}",
            oah_core::VERSION
        ));
        return ExitCode::from(cmd::ENVIRONMENT);
    }

    // Keep the invocation path: resolving a venv symlink would select the base installation.
    let mut command = Command::new(python);
    command
        .args(["-s", "-B", "-c", include_str!("source_compat.py")])
        .arg(oah_core::VERSION)
        .args(env::args_os().skip(1))
        .env_remove("__PYVENV_LAUNCHER__")
        .env_remove("PYTHONEXECUTABLE")
        .env("_OAH_PYTHON_HANDOFF", "1");
    for name in [
        "PYTHONHOME",
        "PYTHONPATH",
        "PYTHONPLATLIBDIR",
        "PYTHONPYCACHEPREFIX",
        "PYTHONSAFEPATH",
    ] {
        let saved = format!("_OAH_SOURCE_{name}");
        command.env_remove(name).env_remove(&saved);
        if let Some(value) = env::var_os(name) {
            command.env(&saved, value);
        }
    }
    // Safe path keeps cwd out of imports while Python still honors its runtime environment.
    // Older interpreters ignore the setting and reach the shim's version refusal.
    command.env("PYTHONSAFEPATH", "1");
    if let Some(input) = input {
        let file = tempfile::tempfile().and_then(|mut file| {
            file.write_all(input)?;
            file.rewind()?;
            Ok(file)
        });
        match file {
            Ok(file) => {
                command.stdin(file);
            }
            Err(error) => {
                return ExitCode::from(startup_refusal(
                    "could not replay the finish return",
                    &error,
                ));
            }
        }
    }
    transfer(&mut command)
}

fn valid_target(python: &Path) -> io::Result<bool> {
    if !python.is_absolute() || !console_python_name(python) {
        return Ok(false);
    }
    let target = python.canonicalize()?;
    if !console_python_name(&target) {
        return Ok(false);
    }
    distinct_file(python, &target, &env::current_exe()?)
}

fn console_python_name(path: &Path) -> bool {
    let file_name = if cfg!(windows) {
        if !path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
        {
            return false;
        }
        path.file_stem()
    } else {
        path.file_name()
    };
    let Some(name) = file_name.and_then(std::ffi::OsStr::to_str) else {
        return false;
    };
    #[cfg(windows)]
    let name = name.to_ascii_lowercase();
    name == "python"
        || name == "python3"
        || name.strip_prefix("python3.").is_some_and(|minor| {
            !minor.is_empty() && minor.bytes().all(|byte| byte.is_ascii_digit())
        })
}

#[cfg(unix)]
fn distinct_file(_python: &Path, target: &Path, executable: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;

    let target = target.metadata()?;
    let executable = executable.metadata()?;
    Ok(target.is_file()
        && target.mode() & 0o111 != 0
        && (target.dev(), target.ino()) != (executable.dev(), executable.ino()))
}

#[cfg(unix)]
fn transfer(command: &mut Command) -> ExitCode {
    use std::os::unix::process::CommandExt;
    // A successful exec keeps the PID, terminal, streams and signal delivery, and never returns.
    ExitCode::from(startup_refusal("could not start Python", &command.exec()))
}

#[cfg(windows)]
use windows::{distinct_file, transfer};

fn startup_refusal(stage: &str, error: &io::Error) -> u8 {
    diagnostic(format_args!(
        "OAH_SOURCE_PYTHON_INVALID: {stage} ({})",
        error.kind()
    ));
    cmd::ENVIRONMENT
}

fn diagnostic(message: std::fmt::Arguments<'_>) {
    // A closed inherited stderr must not override the selected exit status.
    let _ = writeln!(io::stderr(), "{message}");
}

#[cfg(windows)]
mod windows;
