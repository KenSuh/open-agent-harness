use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;

use clap::{Arg, ArgAction, ArgMatches, Command};
use oah_core::Coded;
use oah_core::lease_document::{LeaseStart, start_lease};
use oah_core::paths::Env;

use super::renew::{ascii_decimal, normalize_value_args, parse_hours};

const OPTIONS: [&str; 10] = [
    "--task",
    "--agent",
    "--scope",
    "--packet",
    "--note",
    "--ttl-hours",
    "--gates",
    "--draft-revision",
    "--draft-digest",
    "--draft-reason",
];
const EOL: &str = if cfg!(windows) { "\r\n" } else { "\n" };

pub fn command() -> Command {
    Command::new("start")
        .about("Take a lease on paths before editing them")
        .infer_long_args(true)
        .args_override_self(true)
        .arg(Arg::new("task").long("task").required(true))
        .arg(
            Arg::new("agent")
                .long("agent")
                .required(true)
                .help("Who holds the lease"),
        )
        .arg(
            Arg::new("scope")
                .long("scope")
                .action(ArgAction::Append)
                .help("A path or 'repo'. Repeat to add paths, including to a packet's scope"),
        )
        .arg(Arg::new("packet").long("packet").help(
            "Bind an accepted packet's intent, or bind a raised revision on your existing lease",
        ))
        .arg(Arg::new("note").long("note").default_value(""))
        .arg(
            Arg::new("ttl-hours")
                .long("ttl-hours")
                .default_value("4.0")
                .value_parser(parse_hours),
        )
        .arg(
            Arg::new("gates")
                .long("gates")
                .action(ArgAction::Append)
                .help("Declare a gate ledger. Repeat for more paths"),
        )
        .arg(
            Arg::new("draft-revision")
                .long("draft-revision")
                .value_name("N")
                .value_parser(parse_draft_revision)
                .help("Acknowledge a newer Design draft with --draft-digest and --draft-reason"),
        )
        .arg(
            Arg::new("draft-digest")
                .long("draft-digest")
                .value_name("DIGEST"),
        )
        .arg(
            Arg::new("draft-reason")
                .long("draft-reason")
                .value_name("WHY"),
        )
        .arg(
            Arg::new("json")
                .long("json")
                .action(ArgAction::SetTrue)
                .help("Print the lease as JSON"),
        )
}

pub fn normalize_args(args: &mut Vec<OsString>) {
    normalize_value_args(args, "start", &OPTIONS, &["--json", "--no-supervisor"]);
}

fn parse_draft_revision(raw: &str) -> Result<i64, &'static str> {
    let revision: String = raw.trim().chars().map(ascii_decimal).collect();
    let digits = revision.strip_prefix(['+', '-']).unwrap_or(&revision);
    if !digits
        .split('_')
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err("expected a whole revision number");
    }
    Ok(revision
        .replace('_', "")
        .parse()
        .unwrap_or(if revision.starts_with('-') {
            i64::MIN
        } else {
            i64::MAX
        }))
}

pub fn run(matches: &ArgMatches, no_supervisor: bool) -> ExitCode {
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            diagnostic(&error.to_string());
            return ExitCode::from(super::ENVIRONMENT);
        }
    };
    let no_sup = no_supervisor || matches.get_flag("no_supervisor");
    let value = |key| matches.get_one::<String>(key).map(String::as_str);
    let paths = |key| {
        matches
            .get_many::<String>(key)
            .into_iter()
            .flatten()
            .cloned()
            .collect::<Vec<_>>()
    };
    let task = value("task").expect("required task");
    let request = LeaseStart {
        task,
        agent: value("agent").expect("required agent"),
        note: value("note").expect("default note"),
        ttl_hours: *matches.get_one::<f64>("ttl-hours").expect("default TTL"),
        scope: &paths("scope"),
        gates: &paths("gates"),
        packet: value("packet"),
        draft_revision: matches.get_one::<i64>("draft-revision").copied(),
        draft_digest: value("draft-digest"),
        draft_reason: value("draft-reason"),
        json: matches.get_flag("json"),
    };
    match start_lease(&env, request) {
        Ok(result) => {
            if !no_sup {
                let opts = oah_core::supervisor::ClientOptions {
                    project_root: Some(result.root.clone()),
                    no_supervisor: false,
                    ..Default::default()
                };
                let _ = oah_core::supervisor::checkin::sync_lease_session(
                    &env,
                    &result.root,
                    task,
                    &opts,
                );
            }
            for warning in result.warnings {
                diagnostic(&format!("warning {warning}"));
            }
            match io::stdout().lock().write_all(result.output.as_bytes()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(_) => ExitCode::from(super::ENVIRONMENT),
            }
        }
        Err(error) => {
            diagnostic(&error.to_string());
            ExitCode::from(match error.code() {
                "OAH_USAGE" => super::USAGE,
                "OAH_GIT_MISSING"
                | "OAH_NOT_A_REPO"
                | "OAH_DESIGN_ORIGIN_UNKNOWN"
                | "OAH_DESIGN_FRESHNESS_UNKNOWN"
                | "OAH_DESIGN_RECOVERY_PENDING" => super::ENVIRONMENT,
                code if code.starts_with("OAH_STATE_") && code != "OAH_STATE_TOO_LARGE" => {
                    super::ENVIRONMENT
                }
                _ => super::REFUSED,
            })
        }
    }
}

fn diagnostic(message: &str) {
    let message = if cfg!(windows) {
        message.replace('\n', EOL)
    } else {
        message.to_owned()
    };
    let _ = write!(io::stderr().lock(), "{message}{EOL}");
}
