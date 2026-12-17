use std::ffi::{OsStr, OsString};
use std::process::ExitCode;
use std::sync::LazyLock;

use clap::{Arg, ArgMatches, Command};
use fancy_regex::Regex;

use oah_core::Coded;
use oah_core::lease_document::append_lease_note;
use oah_core::paths::Env;

const OPTIONS: [&str; 3] = ["--task", "--agent", "--message"];
const EOL: &str = if cfg!(windows) { "\r\n" } else { "\n" };

pub fn command() -> Command {
    Command::new("log")
        .about("Append a note to the event log")
        .infer_long_args(true)
        .args_override_self(true)
        .arg(Arg::new("task").long("task").required(true))
        .arg(Arg::new("agent").long("agent").required(true))
        .arg(Arg::new("message").long("message").required(true))
}

pub fn normalize_args(args: &mut Vec<OsString>) {
    if args.get(1).is_none_or(|command| command != "log") {
        return;
    }
    let mut tail = args.split_off(2).into_iter().peekable();
    while let Some(mut arg) = tail.next() {
        if arg == "--" {
            args.push(arg);
            args.extend(tail);
            break;
        }
        if arg.to_str().is_some_and(|option| {
            option.starts_with("--") && OPTIONS.iter().any(|known| known.starts_with(option))
        }) && tail.peek().is_some_and(|value| dash_value(value))
        {
            arg.push("=");
            arg.push(tail.next().expect("peeked value"));
        }
        args.push(arg);
    }
}

fn dash_value(value: &OsStr) -> bool {
    static NEGATIVE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^-\.?\p{Nd}").expect("decimal prefix"));
    let Some(value) = value.to_str() else {
        return false;
    };
    let name = value.split('=').next().unwrap_or(value);
    value == "-"
        || (value.starts_with('-')
            && !value.starts_with("-h")
            && !value.starts_with("-=")
            && !OPTIONS
                .iter()
                .chain([&"--help"])
                .any(|option| option.starts_with(name))
            && (value.contains(' ') || NEGATIVE.is_match(value).unwrap_or(false)))
}

pub fn run(matches: &ArgMatches) -> ExitCode {
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            eprint!("{error}{EOL}");
            return ExitCode::from(super::ENVIRONMENT);
        }
    };
    let value = |key| matches.get_one::<String>(key).expect("required log option");
    let task = value("task");
    match append_lease_note(&env, task, value("agent"), value("message")) {
        Ok(()) => {
            print!("OAH_NOTE_LOGGED task={task}{EOL}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprint!("{error}{EOL}");
            ExitCode::from(match error.code() {
                "OAH_TASK_INVALID"
                | "OAH_AGENT_INVALID"
                | "OAH_WORKER_LEASE_REFUSED"
                | "OAH_STATE_TOO_LARGE" => super::REFUSED,
                _ => super::ENVIRONMENT,
            })
        }
    }
}
