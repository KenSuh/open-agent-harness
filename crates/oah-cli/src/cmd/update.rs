use oah_core::intent::python_repr;
use oah_core::toolupdate;
use std::ffi::OsString;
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

pub fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    let [command, args @ ..] = args else {
        return None;
    };
    if command != "update" {
        return None;
    }
    let args: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let mut args = args.iter().map(|arg| arg.as_ref()).peekable();
    let (mut status, mut separated, mut after_action) = (false, false, false);
    let mut extra = Vec::new();
    while let Some(arg) = args.next() {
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
            } else if option == Some("--repo") {
                if value.is_none() && args.next_if(|value| !option_like(value)).is_none() {
                    return Some(argument_error("argument --repo: expected one argument"));
                }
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
    status.then(run_status)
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

fn home() -> Option<PathBuf> {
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
