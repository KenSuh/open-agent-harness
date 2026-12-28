use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::LazyLock;

use clap::Command;
use fancy_regex::Regex;
use oah_core::Coded;
use oah_core::lease_document::release_lease;
use oah_core::paths::Env;

const USAGE: &str = "usage: oah release [-h] --task TASK --agent AGENT --reason REASON [--force]";
const MAIN_USAGE: &str = "usage: oah [-h] [--version] <command> ...";
const OPTIONS: [&str; 3] = ["--task", "--agent", "--reason"];

fn help() -> String {
    format!(
        "{USAGE}\n\noptions:\n  -h, --help       show this help message and exit\n  --task TASK\n  --agent AGENT    who holds the lease, for example claude, codex or human\n  --reason REASON\n  --force          release another agent's lease (recorded)\n"
    )
}

pub fn command() -> Command {
    Command::new("release")
        .about("Drop a lease without finishing it")
        .override_help(platform_text(&help()))
}

struct Options<'a> {
    task: &'a str,
    agent: &'a str,
    reason: &'a str,
    force: bool,
}

fn option_name(name: &str) -> Option<&'static str> {
    if name.starts_with("-h") {
        return Some("--help");
    }
    if !name.starts_with("--") || name == "--" {
        return None;
    }
    OPTIONS
        .into_iter()
        .chain(["--force", "--help"])
        .find(|known| known.starts_with(name))
}

fn is_value(arg: &str) -> bool {
    static NEGATIVE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^-\.?\p{Nd}").expect("decimal prefix"));

    let name = arg.split_once('=').map_or(arg, |(name, _)| name);
    arg != "--"
        && option_name(name).is_none()
        && (!arg.starts_with('-')
            || arg == "-"
            || arg.contains(' ')
            || NEGATIVE.is_match(arg).unwrap_or(false))
}

fn parse<'a>(args: &[&'a str]) -> Result<Option<Options<'a>>, String> {
    let usage_error = |message: &str| format!("{USAGE}\noah release: error: {message}");
    let mut args = args.iter().copied().peekable();
    let mut values = [None; 3];
    let mut force = false;
    let mut extra = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--" {
            extra.push(arg);
            extra.extend(args);
            break;
        }
        let (name, attached) = arg
            .split_once('=')
            .map_or((arg, None), |(name, value)| (name, Some(value)));
        match option_name(name) {
            Some(option @ ("--help" | "--force")) => {
                if let Some(value) = attached {
                    let name = if option == "--help" {
                        "-h/--help"
                    } else {
                        "--force"
                    };
                    return Err(usage_error(&format!(
                        "argument {name}: ignored explicit argument {}",
                        oah_core::intent::python_repr(value)
                    )));
                }
                if option == "--help" {
                    return Ok(None);
                }
                force = true;
            }
            Some(option) => {
                let value = attached
                    .or_else(|| args.next_if(|value| is_value(value)))
                    .ok_or_else(|| {
                        usage_error(&format!("argument {option}: expected one argument"))
                    })?;
                let index = OPTIONS.iter().position(|name| *name == option).unwrap();
                values[index] = Some(value);
            }
            None => extra.push(arg),
        }
    }
    let [Some(task), Some(agent), Some(reason)] = values else {
        let missing = OPTIONS
            .into_iter()
            .zip(values)
            .filter_map(|(name, value)| value.is_none().then_some(name))
            .collect::<Vec<_>>();
        return Err(usage_error(&format!(
            "the following arguments are required: {}",
            missing.join(", ")
        )));
    };
    if !extra.is_empty() {
        return Err(format!(
            "{MAIN_USAGE}\noah: error: unrecognized arguments: {}",
            extra.join(" ")
        ));
    }
    Ok(Some(Options {
        task,
        agent,
        reason,
        force,
    }))
}

pub fn run(args: &[OsString], no_supervisor_global: bool) -> ExitCode {
    let args = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>();
    let Some(args) = args else {
        return diagnostic(
            &format!("{USAGE}\noah release: error: arguments must be valid UTF-8"),
            super::USAGE,
        );
    };
    let mut no_supervisor = no_supervisor_global;
    let mut filtered = Vec::with_capacity(args.len());
    let mut past_sep = false;
    let mut expects_value = false;
    for arg in args {
        if past_sep {
            filtered.push(arg);
        } else if expects_value {
            expects_value = false;
            filtered.push(arg);
        } else if arg == "--" {
            past_sep = true;
            filtered.push(arg);
        } else if arg == "--no-supervisor" {
            no_supervisor = true;
        } else {
            if !arg.contains('=') && option_name(arg).is_some_and(|opt| OPTIONS.contains(&opt)) {
                expects_value = true;
            }
            filtered.push(arg);
        }
    }
    let Options {
        task,
        agent,
        reason,
        force,
    } = match parse(&filtered) {
        Ok(Some(options)) => options,
        Ok(None) => return stdout(&help()),
        Err(error) => return diagnostic(&error, super::USAGE),
    };
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => return diagnostic(&error.to_string(), super::ENVIRONMENT),
    };
    match release_lease(&env, task, agent, reason, force) {
        Ok(holder) => {
            if !no_supervisor && let Ok(project) = oah_core::paths::locate_project(&env, env.cwd())
            {
                let opts = oah_core::supervisor::ClientOptions {
                    project_root: Some(project.root.clone()),
                    no_supervisor: false,
                    ..Default::default()
                };
                oah_core::supervisor::checkin::release_lease_session(
                    &env,
                    &project.root,
                    task,
                    agent,
                    reason,
                    &opts,
                );
            }
            stdout(&format!(
                "OAH_LEASE_RELEASED task={task} holder={holder} by={agent}\n"
            ))
        }
        Err(error) => diagnostic(
            &error.to_string(),
            match error.code() {
                "OAH_TASK_INVALID"
                | "OAH_AGENT_INVALID"
                | "OAH_REASON_REQUIRED"
                | "OAH_WORKER_LEASE_REFUSED"
                | "OAH_LEASE_NOT_FOUND"
                | "OAH_LEASE_NOT_YOURS"
                | "OAH_STATE_TOO_LARGE" => super::REFUSED,
                _ => super::ENVIRONMENT,
            },
        ),
    }
}

fn diagnostic(message: &str, code: u8) -> ExitCode {
    let _ = io::stderr().write_all(platform_text(&format!("{message}\n")).as_bytes());
    ExitCode::from(code)
}

fn stdout(message: &str) -> ExitCode {
    match io::stdout().write_all(platform_text(message).as_bytes()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => diagnostic(&format!("OAH_OUTPUT_IO: {error}"), super::ENVIRONMENT),
    }
}

fn platform_text(message: &str) -> String {
    if cfg!(windows) {
        message.replace('\n', "\r\n")
    } else {
        message.to_owned()
    }
}
