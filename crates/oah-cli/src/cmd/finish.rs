use std::ffi::OsString;
use std::io::{self, Read};
use std::process::ExitCode;
use std::sync::LazyLock;

use clap::Command;
use fancy_regex::Regex;
use oah_core::Coded;
use oah_core::gates::guard::Outcome;
use oah_core::lease_document::{FinishCommand, FinishCommandError, run_finish};
use oah_core::paths::{Env, user_home};

const USAGE: &str = "usage: oah finish [-h] --task TASK --agent AGENT --summary SUMMARY
                  [--allow-out-of-scope] [--allow-structural]
                  [--allow-missing-wiki-maintenance] [--return FILE]";
const REQUIRED: [&str; 3] = ["--task", "--agent", "--summary"];
const SWITCHES: [&str; 3] = [
    "--allow-out-of-scope",
    "--allow-structural",
    "--allow-missing-wiki-maintenance",
];
const EOL: &str = if cfg!(windows) { "\r\n" } else { "\n" };

fn help() -> String {
    format!(
        "{USAGE}\n\n{}",
        concat!(
            "options:\n",
            "  -h, --help            show this help message and exit\n",
            "  --task TASK\n",
            "  --agent AGENT         who holds the lease, for example claude, codex or\n",
            "                        human\n",
            "  --summary SUMMARY\n",
            "  --allow-out-of-scope  finish even though files outside the scope changed\n",
            "                        (recorded)\n",
            "  --allow-structural    without unlazy, finish on the ledger's boxes alone\n",
            "                        (recorded as unverified)\n",
            "  --allow-missing-wiki-maintenance\n",
            "                        finish although oah wiki maintain was not run for this\n",
            "                        task (recorded)\n",
            "  --return FILE         your return text ('-' reads stdin); required when the\n",
            "                        lease is bound to an intent\n",
        )
    )
}

pub fn command() -> Command {
    Command::new("finish")
        .about("Check the changes against the scope and close your lease")
        .override_help(help().replace('\n', EOL))
}

fn candidates(name: &str) -> Vec<&'static str> {
    if name.starts_with("-h") {
        return vec!["--help"];
    }
    if !name.starts_with("--") || name == "--" {
        return Vec::new();
    }
    ["--help"]
        .into_iter()
        .chain(REQUIRED)
        .chain(SWITCHES)
        .chain(["--return"])
        .filter(|known| known.starts_with(name))
        .collect()
}

fn is_value(arg: &str) -> bool {
    static NEGATIVE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^-\.?\p{Nd}").expect("decimal prefix"));
    let name = arg.split_once('=').map_or(arg, |(name, _)| name);
    arg != "--"
        && candidates(name).is_empty()
        && (!arg.starts_with('-')
            || arg == "-"
            || arg.contains(' ')
            || NEGATIVE.is_match(arg).unwrap_or(false))
}

fn usage_error(message: impl std::fmt::Display) -> String {
    format!("{USAGE}\noah finish: error: {message}")
}

fn parse<'a>(args: &[&'a str]) -> Result<Option<FinishCommand<'a>>, String> {
    for arg in args.iter().take_while(|arg| **arg != "--") {
        let name = arg.split_once('=').map_or(*arg, |(name, _)| name);
        let options = candidates(name);
        if options.len() > 1 {
            return Err(usage_error(format!(
                "ambiguous option: {arg} could match {}",
                options.join(", ")
            )));
        }
    }
    let mut args = args.iter().copied().peekable();
    let mut values = [None; 3];
    let mut switches = [false; 3];
    let mut return_file = None;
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
        let options = candidates(name);
        let Some(&option) = options.first() else {
            extra.push(arg);
            continue;
        };
        let flag = SWITCHES.iter().position(|flag| *flag == option);
        if option == "--help" || flag.is_some() {
            if let Some(value) = attached {
                let label = if option == "--help" {
                    "-h/--help"
                } else {
                    option
                };
                return Err(usage_error(format!(
                    "argument {label}: ignored explicit argument {}",
                    oah_core::intent::python_repr(value)
                )));
            }
            if let Some(index) = flag {
                switches[index] = true;
                continue;
            }
            return Ok(None);
        }
        let value = attached
            .or_else(|| args.next_if(|value| is_value(value)))
            .ok_or_else(|| usage_error(format!("argument {option}: expected one argument")))?;
        if let Some(index) = REQUIRED.iter().position(|name| *name == option) {
            values[index] = Some(value);
        } else {
            return_file = Some(value);
        }
    }
    let [Some(task), Some(agent), Some(summary)] = values else {
        let missing = REQUIRED
            .into_iter()
            .zip(values)
            .filter_map(|(name, value)| value.is_none().then_some(name))
            .collect::<Vec<_>>();
        return Err(usage_error(format!(
            "the following arguments are required: {}",
            missing.join(", ")
        )));
    };
    if !extra.is_empty() {
        return Err(format!(
            "usage: oah [-h] [--version] <command> ...\noah: error: unrecognized arguments: {}",
            extra.join(" ")
        ));
    }
    let [
        allow_out_of_scope,
        allow_structural,
        allow_missing_wiki_maintenance,
    ] = switches;
    Ok(Some(FinishCommand {
        task,
        agent,
        summary,
        return_file,
        allow_out_of_scope,
        allow_structural,
        allow_missing_wiki_maintenance,
    }))
}

pub fn run(args: &[OsString], no_supervisor_global: bool) -> ExitCode {
    let args = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>();
    let Some(args) = args else {
        return diagnostic(&usage_error("arguments must be valid UTF-8"), super::USAGE);
    };
    let mut no_supervisor = no_supervisor_global;
    let mut filtered = Vec::with_capacity(args.len());
    let mut past_sep = false;
    for arg in args {
        if arg == "--" {
            past_sep = true;
            filtered.push(arg);
        } else if !past_sep && arg == "--no-supervisor" {
            no_supervisor = true;
        } else {
            filtered.push(arg);
        }
    }
    let options = match parse(&filtered) {
        Ok(Some(options)) => options,
        Ok(None) => {
            print!("{}", help().replace('\n', EOL));
            return ExitCode::SUCCESS;
        }
        Err(error) => return diagnostic(&error, super::USAGE),
    };
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => return diagnostic(&error.to_string(), super::ENVIRONMENT),
    };
    let result = match run_finish(&env, options, || {
        let mut bytes = Vec::new();
        io::stdin().lock().read_to_end(&mut bytes)?;
        Ok(bytes)
    }) {
        Ok(result) => result,
        Err(error) => return diagnostic(&error.to_string(), exit_code(&error)),
    };
    let lease = result.lease;
    let gates = result.gates;

    // Best-effort Supervisor auto-start (unless opted out) and mark bound worker completed (§3.2, §6.3).
    if !no_supervisor {
        let sup_opts = oah_core::supervisor::ClientOptions {
            project_root: Some(result.root.clone()),
            no_supervisor: false,
            ..Default::default()
        };
        let _ = oah_core::supervisor::ensure_started_with(
            &env,
            oah_core::supervisor::StartReason::AutoCli,
            &sup_opts,
        );
        let project_id = oah_core::supervisor::checkin::resolve_project_id(&env, &result.root);
        let _ = oah_core::supervisor::complete_worker_if_running(
            &env,
            oah_core::supervisor::protocol::CompleteWorkerParams {
                worker_id: None,
                task: Some(lease.task.clone()),
                project_id,
                summary: Some(format!(
                    "Lease '{}' finished cleanly by '{}'.",
                    lease.task, lease.agent
                )),
            },
            &sup_opts,
        );
    }
    let mut extra = String::new();
    if !lease.out_of_scope.is_empty() {
        extra.push_str(&format!(" out_of_scope={}", lease.out_of_scope.join(",")));
    }
    if let Some(intent) = &result.intent {
        let reference = intent
            .line
            .split(' ')
            .nth(1)
            .expect("checked Intent reference");
        extra.push_str(&format!(" intent={reference}"));
    }
    print!(
        "OAH_LEASE_FINISHED task={} agent={} changed={} gates={}{extra}{EOL}",
        lease.task,
        lease.agent,
        result.changed_count,
        gates.outcome.as_str()
    );
    if !gates.handoff.is_empty() {
        print!(
            "OAH_GATES_HANDOFF_REQUIRED {}: these gates were abandoned, not met; name them in your report and hand them to the owner{EOL}",
            gates.handoff.join(",")
        );
    }
    if gates.outcome == Outcome::Structural {
        print!(
            "OAH_GATES_UNVERIFIED: finished on the ledger's boxes alone ({}); recorded as unverified{EOL}",
            gates.reason
        );
    }
    if result.wiki_override {
        print!("OAH_WIKI_MAINTENANCE_SKIPPED: finished without oah wiki maintain (recorded){EOL}");
    }
    if let Some(intent) = result.intent {
        let open: Vec<_> = intent
            .acs
            .iter()
            .filter(|(_, state)| state != "met")
            .map(|(ac, state)| format!("{ac}={state}"))
            .collect();
        if !open.is_empty() {
            print!(
                "OAH_INTENT_ACS_OPEN {}: name these conditions in your report; they are not met{EOL}",
                open.join(",")
            );
        }
    }
    if let (Ok(executable), Ok(home)) = (std::env::current_exe(), user_home(&env)) {
        oah_core::toolupdate::start_after_finish(
            &executable,
            &result.root,
            &result.state,
            &home,
            &env,
            |line| print!("{line}{EOL}"),
        );
    }
    ExitCode::SUCCESS
}

fn diagnostic(message: &str, code: u8) -> ExitCode {
    eprint!("{}{EOL}", message.replace('\n', EOL));
    ExitCode::from(code)
}

fn exit_code(error: &FinishCommandError) -> u8 {
    match error {
        FinishCommandError::Lease(error) => match error.code() {
            "OAH_NOT_A_REPO"
            | "OAH_GIT_MISSING"
            | "OAH_STATE_CORRUPT"
            | "OAH_STATE_IO"
            | "OAH_STATE_LOCK_TIMEOUT"
            | "OAH_STATE_PENDING"
            | "OAH_STATE_UNSUPPORTED"
            | "OAH_DESIGN_CORRUPT"
            | "OAH_DESIGN_JOURNAL_CORRUPT"
            | "OAH_DESIGN_RECOVERY_PENDING"
            | "OAH_DESIGN_RECOVERY_CONFLICT"
            | "OAH_DESIGN_PATH_INVALID"
            | "OAH_DESIGN_FRESHNESS_UNKNOWN" => super::ENVIRONMENT,
            _ => super::REFUSED,
        },
        FinishCommandError::Gates(error) => {
            if matches!(
                error.code,
                "OAH_CONFIG_INVALID" | "OAH_STATE_IO" | "OAH_STATE_CORRUPT" | "OAH_STATE_PENDING"
            ) || error.code.starts_with("OAH_UNLAZY_")
            {
                super::ENVIRONMENT
            } else {
                super::REFUSED
            }
        }
        FinishCommandError::Wiki(error) => error.exit_code(),
        FinishCommandError::Compatibility(_) => super::ENVIRONMENT,
        FinishCommandError::LegacyGates(_) => super::REFUSED,
    }
}
