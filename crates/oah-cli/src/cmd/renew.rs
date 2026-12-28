use std::ffi::OsString;
use std::process::ExitCode;
use std::sync::LazyLock;

use clap::{Arg, ArgAction, ArgMatches, Command};
use fancy_regex::Regex;

use oah_core::Coded;
use oah_core::lease_document::{LeaseRenewal, renew_lease};
use oah_core::paths::Env;

const OPTIONS: [&str; 5] = ["--task", "--agent", "--ttl-hours", "--scope", "--gates"];
const EOL: &str = if cfg!(windows) { "\r\n" } else { "\n" };

pub fn command() -> Command {
    Command::new("renew")
        .about("Extend your lease, optionally with a new scope")
        .infer_long_args(true)
        .args_override_self(true)
        .arg(Arg::new("task").long("task").required(true))
        .arg(
            Arg::new("agent")
                .long("agent")
                .required(true)
                .help("Who holds the lease, for example claude, codex or human"),
        )
        .arg(
            Arg::new("ttl-hours")
                .long("ttl-hours")
                .default_value("4.0")
                .value_parser(parse_hours),
        )
        .arg(
            Arg::new("scope")
                .long("scope")
                .action(ArgAction::Append)
                .help("Replace the scope. Repeat for more paths"),
        )
        .arg(
            Arg::new("gates")
                .long("gates")
                .action(ArgAction::Append)
                .help("Replace the declared gate ledgers. Repeat for more paths"),
        )
}

pub(super) fn parse_hours(raw: &str) -> Result<f64, &'static str> {
    let text: String = raw.trim().chars().map(ascii_decimal).collect();
    let bytes = text.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'_'
            && !(index > 0
                && bytes[index - 1].is_ascii_digit()
                && bytes.get(index + 1).is_some_and(u8::is_ascii_digit))
        {
            return Err("expected a number of hours");
        }
    }
    text.replace('_', "")
        .parse()
        .map_err(|_| "expected a number of hours")
}

pub(super) fn ascii_decimal(ch: char) -> char {
    fn is_decimal(ch: char) -> bool {
        static DECIMAL: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^\p{Nd}$").expect("Unicode decimal class"));
        DECIMAL
            .is_match(ch.encode_utf8(&mut [0; 4]))
            .unwrap_or(false)
    }
    if ch.is_ascii() || !is_decimal(ch) {
        return ch;
    }
    let preceding = (0..u32::from(ch))
        .rev()
        .take_while(|code| char::from_u32(*code).is_some_and(is_decimal))
        .count();
    char::from_digit((preceding % 10) as u32, 10).expect("decimal digit")
}

pub fn normalize_args(args: &mut Vec<OsString>) {
    normalize_value_args(args, "renew", &OPTIONS, &["--no-supervisor"]);
}

pub(super) fn normalize_value_args(
    args: &mut Vec<OsString>,
    command: &str,
    options: &[&str],
    switches: &[&str],
) {
    if args.get(1).is_none_or(|arg| arg != command) {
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
            option.starts_with("--") && options.iter().any(|known| known.starts_with(option))
        }) && tail
            .peek()
            .and_then(|value| value.to_str())
            .is_some_and(|value| dash_value(value, options, switches))
        {
            arg.push("=");
            arg.push(tail.next().expect("peeked value"));
        }
        args.push(arg);
    }
}

fn dash_value(value: &str, options: &[&str], switches: &[&str]) -> bool {
    static NEGATIVE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^-\.?\p{Nd}").expect("decimal prefix"));
    let name = value.split('=').next().unwrap_or(value);
    value == "-"
        || (value.starts_with('-')
            && !value.starts_with("-h")
            && !value.starts_with("-=")
            && !options
                .iter()
                .chain(switches)
                .chain([&"--help"])
                .any(|option| option.starts_with(name))
            && (value.contains(' ') || NEGATIVE.is_match(value).unwrap_or(false)))
}

pub fn run(matches: &ArgMatches, no_supervisor: bool) -> ExitCode {
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            eprint!("{error}{EOL}");
            return ExitCode::from(super::ENVIRONMENT);
        }
    };
    let no_sup = no_supervisor || matches.get_flag("no_supervisor");
    let value = |key| {
        matches
            .get_one::<String>(key)
            .expect("required renew option")
    };
    let paths = |key| {
        matches
            .get_many::<String>(key)
            .into_iter()
            .flatten()
            .cloned()
            .collect::<Vec<_>>()
    };
    let task = value("task");
    let agent = value("agent");
    let request = LeaseRenewal {
        task,
        agent,
        ttl_hours: *matches.get_one::<f64>("ttl-hours").expect("default TTL"),
        scope: &paths("scope"),
        gates: &paths("gates"),
    };
    match renew_lease(&env, request) {
        Ok(lease) => {
            if !no_sup {
                let opts = oah_core::supervisor::ClientOptions {
                    project_root: Some(lease.root.clone()),
                    no_supervisor: false,
                    ..Default::default()
                };
                let _ = oah_core::supervisor::checkin::sync_lease_session(
                    &env,
                    &lease.root,
                    task,
                    &opts,
                );
            }
            let scope = lease.scope.join(",");
            print!(
                "OAH_LEASE_RENEWED task={task} agent={agent} scope={scope} expires={}{EOL}",
                lease.expires_at
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprint!("{error}{EOL}");
            ExitCode::from(match error.code() {
                "OAH_TASK_INVALID"
                | "OAH_AGENT_INVALID"
                | "OAH_TTL_INVALID"
                | "OAH_SCOPE_INVALID"
                | "OAH_GATES_PATH_INVALID"
                | "OAH_LEASE_NOT_FOUND"
                | "OAH_LEASE_NOT_YOURS"
                | "OAH_LEASE_EXPIRED"
                | "OAH_LEASE_CONFLICT"
                | "OAH_WORKER_LEASE_REFUSED"
                | "OAH_STATE_TOO_LARGE" => super::REFUSED,
                _ => super::ENVIRONMENT,
            })
        }
    }
}
