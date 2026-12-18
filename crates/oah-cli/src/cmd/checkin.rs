// `oah checkin` CLI 어댑터: Orca·tmux·VS Code·Cursor·터미널 외부 워커 체크인과 하트비트를 처리한다.
//! Thin CLI adapter for `oah checkin` and `oah checkin heartbeat` (§6.2).

use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use oah_core::paths::Env;
use oah_core::supervisor::ClientOptions;
use oah_core::supervisor::checkin::{CheckinRequest, MULTIPLEXERS, checkin, heartbeat};
use std::path::PathBuf;
use std::process::ExitCode;

pub fn command() -> Command {
    Command::new("checkin")
        .about("Check an externally-spawned worker (Orca/tmux/IDE) into OAH Supervisor governance")
        .arg(
            Arg::new("json")
                .long("json")
                .global(true)
                .action(ArgAction::SetTrue)
                .help("Print machine-readable JSON output"),
        )
        .arg(
            Arg::new("isolated")
                .long("isolated")
                .global(true)
                .action(ArgAction::SetTrue)
                .help("Use an isolated per-project Supervisor instance"),
        )
        .arg(
            Arg::new("project")
                .long("project")
                .global(true)
                .value_name("PATH")
                .value_parser(value_parser!(PathBuf))
                .help("Project root path (defaults to current directory)"),
        )
        .arg(
            Arg::new("task")
                .long("task")
                .value_name("TASK_ID")
                .help("Lease task identifier for this worker"),
        )
        .arg(
            Arg::new("engine")
                .long("engine")
                .value_name("ENGINE")
                .help("Coding agent engine (claude, codex, antigravity/agy, gemini, opencode, copilot, cursor, grok, custom:<name>)"),
        )
        .arg(
            Arg::new("role")
                .long("role")
                .value_name("ROLE")
                .default_value("implementation")
                .help("Worker role (implementation|review|correction|research|custom)"),
        )
        .arg(
            Arg::new("multiplexer")
                .long("multiplexer")
                .value_name("MUX")
                .value_parser(clap::builder::PossibleValuesParser::new(MULTIPLEXERS))
                .help("External multiplexer or IDE (orca|tmux|vscode|cursor|terminal|standalone)"),
        )
        .arg(
            Arg::new("external_id")
                .long("external-id")
                .value_name("ID")
                .help("External pane, session, or dispatch identifier"),
        )
        .arg(
            Arg::new("scope")
                .long("scope")
                .value_name("PATH")
                .action(ArgAction::Append)
                .help("Path prefix bound to this worker (repeat for multiple paths)"),
        )
        .arg(
            Arg::new("effort")
                .long("effort")
                .value_name("LEVEL")
                .help("Requested reasoning effort (automatically clamped to <= high)"),
        )
        .arg(
            Arg::new("emit_bundle")
                .long("emit-bundle")
                .action(ArgAction::SetTrue)
                .help("Emit the compiled SHA-256 discipline injection bundle header"),
        )
        .arg(
            Arg::new("no_lease")
                .long("no-lease")
                .action(ArgAction::SetTrue)
                .help("Allow check-in without an active lease (non-strict local testing)"),
        )
        .arg(
            Arg::new("heartbeat_flag")
                .long("heartbeat")
                .action(ArgAction::SetTrue)
                .help("Send a heartbeat for an already checked-in worker (requires --worker)"),
        )
        .arg(
            Arg::new("worker")
                .long("worker")
                .value_name("WORKER_ID")
                .help("Worker ID (used with --heartbeat)"),
        )
        .arg(
            Arg::new("note")
                .long("note")
                .value_name("TEXT")
                .help("Optional progress note recorded with heartbeat"),
        )
        .subcommand(
            Command::new("heartbeat")
                .about("Reset the Watchdog stall timer for an active checked-in worker")
                .arg(
                    Arg::new("worker")
                        .long("worker")
                        .required(true)
                        .value_name("WORKER_ID")
                        .help("Worker ID to heartbeat"),
                )
                .arg(
                    Arg::new("note")
                        .long("note")
                        .value_name("TEXT")
                        .help("Optional progress note"),
                ),
        )
}

pub fn run(matches: &ArgMatches, no_supervisor: bool) -> ExitCode {
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            return super::refuse(
                &super::fallback_env(),
                &error.into(),
                matches.get_flag("json"),
            );
        }
    };

    if let Some(("heartbeat", sub)) = matches.subcommand() {
        let json_output = sub.get_flag("json") || matches.get_flag("json");
        let options = ClientOptions {
            project_root: sub
                .get_one::<PathBuf>("project")
                .or_else(|| matches.get_one::<PathBuf>("project"))
                .cloned(),
            no_supervisor: no_supervisor || sub.get_flag("no_supervisor"),
            isolated: sub.get_flag("isolated") || matches.get_flag("isolated"),
            idle_timeout_secs: None,
            daemon_bin: None,
        };
        let worker_id = sub
            .get_one::<String>("worker")
            .expect("required worker")
            .clone();
        let note = sub.get_one::<String>("note").cloned();
        return run_heartbeat(&env, worker_id, note, &options, json_output);
    }

    let json_output = matches.get_flag("json");
    let options = ClientOptions {
        project_root: matches.get_one::<PathBuf>("project").cloned(),
        no_supervisor: no_supervisor || matches.get_flag("no_supervisor"),
        isolated: matches.get_flag("isolated"),
        idle_timeout_secs: None,
        daemon_bin: None,
    };

    if matches.get_flag("heartbeat_flag") {
        let Some(worker_id) = matches.get_one::<String>("worker").cloned() else {
            eprintln!("oah checkin: --heartbeat requires --worker <WORKER_ID>");
            return ExitCode::from(super::USAGE);
        };
        let note = matches.get_one::<String>("note").cloned();
        return run_heartbeat(&env, worker_id, note, &options, json_output);
    }

    let Some(task) = matches.get_one::<String>("task").cloned() else {
        eprintln!("oah checkin: --task <TASK_ID> is required");
        return ExitCode::from(super::USAGE);
    };
    let Some(engine) = matches.get_one::<String>("engine").cloned() else {
        eprintln!("oah checkin: --engine <ENGINE> is required");
        return ExitCode::from(super::USAGE);
    };

    let scope: Vec<String> = matches
        .get_many::<String>("scope")
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    let req = CheckinRequest {
        project_root: options.project_root.clone(),
        task,
        engine,
        role: matches
            .get_one::<String>("role")
            .cloned()
            .unwrap_or_else(|| String::from("implementation")),
        multiplexer: matches.get_one::<String>("multiplexer").cloned(),
        external_id: matches.get_one::<String>("external_id").cloned(),
        scope,
        effort: matches.get_one::<String>("effort").cloned(),
        emit_bundle: matches.get_flag("emit_bundle"),
        require_lease: !matches.get_flag("no_lease"),
        pid: None,
        stall_warn_secs: None,
        stall_timeout_secs: None,
    };

    match checkin(&env, req, &options) {
        Ok(outcome) => {
            if json_output {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&outcome).unwrap_or_default()
                );
            } else {
                println!(
                    "Checked in worker {} (task={}, engine={}, multiplexer={}, effort={}, bundle={}).",
                    outcome.worker.worker_id,
                    outcome.worker.task,
                    outcome.worker.engine,
                    outcome.worker.multiplexer,
                    outcome.worker.effort,
                    outcome.bundle.bundle_digest
                );
                if let Some(ref header) = outcome.bundle_header {
                    println!("{header}");
                }
            }
            ExitCode::SUCCESS
        }
        Err(error) => super::refuse(&env, &error.into(), json_output),
    }
}

fn run_heartbeat(
    env: &Env,
    worker_id: String,
    note: Option<String>,
    options: &ClientOptions,
    json_output: bool,
) -> ExitCode {
    match heartbeat(env, worker_id, note, options) {
        Ok(outcome) => {
            if json_output {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&outcome).unwrap_or_default()
                );
            } else {
                println!(
                    "Heartbeat recorded for {} at {}.",
                    outcome.worker_id, outcome.last_activity_at
                );
            }
            ExitCode::SUCCESS
        }
        Err(error) => super::refuse(env, &error.into(), json_output),
    }
}
