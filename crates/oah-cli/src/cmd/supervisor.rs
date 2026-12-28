// oah supervisor 하위 명령: start·status·events·watch·inspect·kill·stop 및 내부 serve 진입점을 oah-core::supervisor 에 얇게 연결한다.
//! Thin CLI adapter for `oah supervisor <start|status|events|watch|inspect|kill|stop|serve>`.

use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use oah_core::paths::{self, Env};
use oah_core::supervisor::config::EffectiveSupervisorConfig;
use oah_core::supervisor::protocol::{
    EventKind, EventSeverity, EventsParams, StreamItem, SubscribeParams,
};
use oah_core::supervisor::{self, ClientOptions, StartReason};
use serde_json::json;
use std::path::PathBuf;
use std::process::ExitCode;

pub fn command() -> Command {
    Command::new("supervisor")
        .about("Manage the built-in OAH Supervisor daemon and governed workers")
        .subcommand_required(true)
        .arg_required_else_help(true)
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
                .value_parser(value_parser!(PathBuf))
                .help("Project root path (defaults to current directory)"),
        )
        .subcommand(
            Command::new("start")
                .about("Start the Supervisor daemon (or verify it is already running)")
                .arg(
                    Arg::new("foreground")
                        .long("foreground")
                        .action(ArgAction::SetTrue)
                        .help("Run the daemon in the foreground instead of detaching"),
                )
                .arg(
                    Arg::new("idle_timeout")
                        .long("idle-timeout")
                        .value_name("SECS")
                        .value_parser(value_parser!(u64))
                        .help("Idle auto-shutdown timeout in seconds (0 disables auto-shutdown)"),
                ),
        )
        .subcommand(
            Command::new("status").about("Show Supervisor daemon health and active workers"),
        )
        .subcommand(
            Command::new("spawn")
                .about("Spawn a governed background worker with automatic rule/skill/effort injection")
                .arg(
                    Arg::new("task")
                        .long("task")
                        .required(true)
                        .value_name("TASK_ID")
                        .help("Lease task identifier"),
                )
                .arg(
                    Arg::new("engine")
                        .long("engine")
                        .value_name("ENGINE")
                        .help("Target engine (claude, codex, antigravity/agy, gemini, opencode, copilot, cursor, grok, custom:<name>, or auto)"),
                )
                .arg(
                    Arg::new("brief")
                        .long("brief")
                        .required(true)
                        .value_name("TEXT|@FILE")
                        .help("Self-contained worker assignment text (or @path to read from file)"),
                )
                .arg(
                    Arg::new("role")
                        .long("role")
                        .default_value("implementation")
                        .value_name("ROLE")
                        .help("Worker role (implementation|review|correction|research|custom)"),
                )
                .arg(
                    Arg::new("effort")
                        .long("effort")
                        .value_name("LEVEL")
                        .help("Requested reasoning effort (clamped to <= high)"),
                )
                .arg(
                    Arg::new("model")
                        .long("model")
                        .value_name("MODEL")
                        .help("Optional model identifier"),
                )
                .arg(
                    Arg::new("scope")
                        .long("scope")
                        .action(ArgAction::Append)
                        .value_name("PATH")
                        .help("Path scope bound to the worker"),
                )
                .arg(
                    Arg::new("skills")
                        .long("skills")
                        .action(ArgAction::Append)
                        .value_name("SKILL_ID")
                        .help("Explicit skill ID to include in the injection bundle"),
                )
                .arg(
                    Arg::new("timeout")
                        .long("timeout")
                        .value_name("SECS")
                        .value_parser(value_parser!(u64))
                        .help("Hard worker timeout in seconds (max 14400)"),
                )
                .arg(
                    Arg::new("stall_timeout")
                        .long("stall-timeout")
                        .value_name("SECS")
                        .value_parser(value_parser!(u64))
                        .help("Watchdog stall silence threshold in seconds"),
                )
                .arg(
                    Arg::new("no_lease")
                        .long("no-lease")
                        .action(ArgAction::SetTrue)
                        .help("Allow spawning without an active lease"),
                ),
        )
        .subcommand(
            Command::new("events")
                .about("Read or wait for Watchdog and lifecycle events")
                .arg(
                    Arg::new("wait")
                        .long("wait")
                        .action(ArgAction::SetTrue)
                        .help("Block until a matching event arrives (zero busy-wait polling)"),
                )
                .arg(
                    Arg::new("since")
                        .long("since")
                        .value_name("SEQ")
                        .value_parser(value_parser!(u64))
                        .help("Only return events with sequence number greater than SEQ"),
                )
                .arg(
                    Arg::new("limit")
                        .long("limit")
                        .value_name("N")
                        .value_parser(value_parser!(usize))
                        .help("Maximum number of events to return"),
                )
                .arg(
                    Arg::new("worker")
                        .long("worker")
                        .value_name("WORKER_ID")
                        .help("Filter events by worker ID"),
                )
                .arg(
                    Arg::new("severity")
                        .long("severity")
                        .value_name("LEVEL")
                        .value_parser(["info", "warn", "warning", "error", "critical"])
                        .help("Minimum event severity (info|warn|error|critical)"),
                )
                .arg(
                    Arg::new("timeout")
                        .long("timeout")
                        .value_name("SECS")
                        .value_parser(value_parser!(u64))
                        .help("Maximum seconds to wait when --wait is set (default 30, max 120)"),
                ),
        )
        .subcommand(
            Command::new("watch")
                .about("Stream real-time worker lifecycle and Watchdog events")
                .arg(
                    Arg::new("worker")
                        .long("worker")
                        .value_name("WORKER_ID")
                        .help("Filter events by worker ID"),
                )
                .arg(
                    Arg::new("since")
                        .long("since")
                        .value_name("SEQ")
                        .value_parser(value_parser!(u64))
                        .help("Replay events after sequence number SEQ before streaming"),
                )
                .arg(
                    Arg::new("severity")
                        .long("severity")
                        .value_name("LEVEL")
                        .value_parser(["info", "warn", "warning", "error", "critical"])
                        .help("Minimum event severity (info|warn|error|critical)"),
                )
                .arg(
                    Arg::new("until_done")
                        .long("until-done")
                        .action(ArgAction::SetTrue)
                        .help(
                            "Exit automatically once the watched worker reaches a terminal state",
                        ),
                ),
        )
        .subcommand(
            Command::new("inspect")
                .about("Inspect one worker's metadata, alerts, and output tail")
                .arg(
                    Arg::new("worker_id")
                        .required(true)
                        .help("Worker ID to inspect"),
                )
                .arg(
                    Arg::new("tail")
                        .long("tail")
                        .value_name("N")
                        .value_parser(value_parser!(usize))
                        .help("Number of recent output lines to include (default 50)"),
                ),
        )
        .subcommand(
            Command::new("kill")
                .about("Terminate a managed worker's process tree or revoke an external worker")
                .arg(
                    Arg::new("worker_id")
                        .required(true)
                        .help("Worker ID to terminate"),
                )
                .arg(
                    Arg::new("force")
                        .long("force")
                        .action(ArgAction::SetTrue)
                        .help("Force-kill immediately without graceful SIGTERM wait"),
                )
                .arg(
                    Arg::new("reason")
                        .long("reason")
                        .value_name("TEXT")
                        .help("Optional reason recorded in the audit event log"),
                ),
        )
        .subcommand(
            Command::new("stop")
                .about("Stop the running Supervisor daemon")
                .arg(
                    Arg::new("force")
                        .long("force")
                        .action(ArgAction::SetTrue)
                        .help("Terminate any active managed workers and stop the daemon"),
                ),
        )
        .subcommand(
            Command::new("serve")
                .hide(true)
                .arg(
                    Arg::new("home")
                        .long("home")
                        .required(true)
                        .value_parser(value_parser!(PathBuf)),
                )
                .arg(
                    Arg::new("idle_timeout")
                        .long("idle-timeout")
                        .value_parser(value_parser!(u64)),
                ),
        )
}

pub fn run(matches: &ArgMatches, no_supervisor: bool) -> ExitCode {
    let Some((action, args)) = matches.subcommand() else {
        return ExitCode::from(super::USAGE);
    };
    let json_output = args.get_flag("json");
    let mut env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            return super::refuse(&super::fallback_env(), &error.into(), json_output);
        }
    };

    let options = ClientOptions {
        project_root: args.get_one::<PathBuf>("project").cloned(),
        no_supervisor: no_supervisor || args.get_flag("no_supervisor"),
        isolated: args.get_flag("isolated"),
        idle_timeout_secs: if matches!(action, "start" | "serve") {
            args.get_one::<u64>("idle_timeout").copied()
        } else {
            None
        },
        daemon_bin: None,
    };

    match action {
        "serve" => {
            let Some(home) = args
                .get_one::<PathBuf>("home")
                .filter(|path| path.is_absolute())
            else {
                return ExitCode::from(super::USAGE);
            };
            env.set("OAH_HOME", home);
            match supervisor::serve_foreground(&env, &options, false) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => super::refuse(&env, &error.into(), json_output),
            }
        }
        "start" => {
            if args.get_flag("foreground") {
                return match supervisor::serve_foreground(&env, &options, true) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(error) => super::refuse(&env, &error.into(), json_output),
                };
            }
            match supervisor::ensure_started_with(&env, StartReason::ExplicitCli, &options) {
                Ok(info) => {
                    if json_output {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&info).unwrap_or_default()
                        );
                    } else {
                        println!(
                            "Supervisor running (pid {}, version {}, endpoint {}).",
                            info.pid, info.oah_version, info.endpoint
                        );
                    }
                    ExitCode::SUCCESS
                }
                Err(error) => super::refuse(&env, &error.into(), json_output),
            }
        }
        "status" => {
            let cfg = match EffectiveSupervisorConfig::resolve(
                &env,
                options.project_root.as_deref(),
                options.no_supervisor,
                options.isolated,
            ) {
                Ok(cfg) => cfg,
                Err(error) => return super::refuse(&env, &error.into(), json_output),
            };
            let opt_out = cfg.opt_out_reason(&env, StartReason::AutoCli);
            let project_id = resolve_project_id(&env, options.project_root.as_deref());
            if let Some(ref root) = cfg.project_root {
                let _ = supervisor::checkin::reconcile_project_leases(&env, root, &options);
            }
            match supervisor::status_if_running(&env, project_id, Some(0), &options) {
                Ok(Some(snapshot)) => {
                    if json_output {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&json!({
                                "running": true,
                                "opted_out": opt_out.as_ref().map(|o| o.description()),
                                "daemon": snapshot.daemon,
                                "workers": snapshot.workers,
                                "recent_alerts": snapshot.recent_alerts,
                            }))
                            .unwrap_or_default()
                        );
                    } else {
                        println!(
                            "Supervisor running (pid {}, uptime {}s, managed {}, external {}, alerts {}).",
                            snapshot.daemon.pid,
                            snapshot.daemon.uptime_secs,
                            snapshot.daemon.active_managed_workers,
                            snapshot.daemon.active_checked_in_workers,
                            snapshot.recent_alerts.len()
                        );
                        for worker in &snapshot.workers {
                            println!(
                                "  {}  {:?}  {}  {}  {:?}/{:?}",
                                worker.worker_id,
                                worker.origin,
                                worker.engine,
                                worker.task,
                                worker.state,
                                worker.health
                            );
                        }
                    }
                    ExitCode::SUCCESS
                }
                Ok(None) => {
                    let endpoint = supervisor::ipc::endpoint_for(&cfg.instance_key, &env);
                    if json_output {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&json!({
                                "running": false,
                                "opted_out": opt_out.as_ref().map(|o| o.description()),
                                "endpoint": endpoint,
                                "workers": [],
                                "recent_alerts": [],
                            }))
                            .unwrap_or_default()
                        );
                    } else if let Some(source) = opt_out {
                        println!("Supervisor is stopped ({}).", source.description());
                    } else {
                        println!("Supervisor is stopped.");
                    }
                    ExitCode::SUCCESS
                }
                Err(error) => super::refuse(&env, &error.into(), json_output),
            }
        }
        "spawn" => {
            let project_root = options
                .project_root
                .clone()
                .unwrap_or_else(|| env.cwd().to_path_buf());
            let task = args
                .get_one::<String>("task")
                .expect("required task")
                .clone();
            let raw_brief = args
                .get_one::<String>("brief")
                .expect("required brief")
                .as_str();
            let brief = if let Some(path) = raw_brief.strip_prefix('@') {
                match std::fs::read_to_string(path) {
                    Ok(content) => content,
                    Err(err) => {
                        let sup_err = supervisor::SupervisorError::io(err);
                        return super::refuse(&env, &sup_err.into(), json_output);
                    }
                }
            } else {
                raw_brief.to_string()
            };
            let role = args
                .get_one::<String>("role")
                .cloned()
                .unwrap_or_else(|| String::from("implementation"));
            let scope: Vec<String> = args
                .get_many::<String>("scope")
                .into_iter()
                .flatten()
                .cloned()
                .collect();
            let skills: Vec<String> = args
                .get_many::<String>("skills")
                .into_iter()
                .flatten()
                .cloned()
                .collect();
            match supervisor::checkin::spawn_governed_worker(
                &env,
                &project_root,
                args.get_one::<String>("engine").map(String::as_str),
                task,
                brief,
                role,
                args.get_one::<String>("effort").cloned(),
                args.get_one::<String>("model").cloned(),
                None,
                scope,
                skills,
                args.get_one::<u64>("timeout")
                    .copied()
                    .map(|v| v.min(14_400)),
                None,
                args.get_one::<u64>("stall_timeout").copied(),
                None,
                !args.get_flag("no_lease"),
                &options,
            ) {
                Ok(outcome) => {
                    if json_output {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&outcome).unwrap_or_default()
                        );
                    } else {
                        println!(
                            "Spawned worker {} (engine={}, task={}, pid={}, effort={}, bundle={}).",
                            outcome.worker.worker_id,
                            outcome.worker.engine,
                            outcome.worker.task,
                            outcome
                                .worker
                                .pid
                                .map_or_else(|| String::from("-"), |p| p.to_string()),
                            outcome.worker.effort,
                            outcome.bundle.bundle_digest
                        );
                    }
                    ExitCode::SUCCESS
                }
                Err(error) => super::refuse(&env, &error.into(), json_output),
            }
        }
        "events" => {
            if let Err(error) =
                supervisor::ensure_started_with(&env, StartReason::AutoCli, &options)
            {
                return super::refuse(&env, &error.into(), json_output);
            }
            let wait = args.get_flag("wait");
            let wait_secs = if wait {
                Some(args.get_one::<u64>("timeout").copied().unwrap_or(30))
            } else {
                None
            };
            let min_severity = args
                .get_one::<String>("severity")
                .and_then(|s| EventSeverity::parse(s));
            let params = EventsParams {
                since_seq: args.get_one::<u64>("since").copied(),
                limit: args.get_one::<usize>("limit").copied(),
                worker_id: args.get_one::<String>("worker").cloned(),
                project_id: args
                    .get_one::<PathBuf>("project")
                    .and_then(|p| resolve_project_id(&env, Some(p.as_path()))),
                min_severity,
                wait_secs,
            };
            match supervisor::events(&env, params, &options) {
                Ok(batch) => {
                    if json_output {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&batch).unwrap_or_default()
                        );
                    } else if batch.events.is_empty() {
                        println!("No matching events (next_seq={}).", batch.next_seq);
                    } else {
                        for ev in &batch.events {
                            println!(
                                "[{}] {} {:?} {}",
                                ev.seq,
                                ev.severity.as_str(),
                                ev.kind,
                                ev.summary
                            );
                        }
                    }
                    ExitCode::SUCCESS
                }
                Err(error) => super::refuse(&env, &error.into(), json_output),
            }
        }
        "watch" => {
            if let Err(error) =
                supervisor::ensure_started_with(&env, StartReason::AutoCli, &options)
            {
                return super::refuse(&env, &error.into(), json_output);
            }
            let worker_filter = args.get_one::<String>("worker").cloned();
            let until_done = args.get_flag("until_done");
            let min_severity = args
                .get_one::<String>("severity")
                .and_then(|s| EventSeverity::parse(s));
            let params = SubscribeParams {
                since_seq: args.get_one::<u64>("since").copied(),
                worker_id: worker_filter.clone(),
                project_id: args
                    .get_one::<PathBuf>("project")
                    .and_then(|p| resolve_project_id(&env, Some(p.as_path()))),
                min_severity,
            };
            let res = supervisor::watch_events(&env, params, &options, |item| match item {
                StreamItem::Event(ev) => {
                    if json_output {
                        if let Ok(line) = serde_json::to_string(&ev) {
                            println!("{line}");
                        }
                    } else {
                        println!(
                            "[{}] {} {:?} {}",
                            ev.seq,
                            ev.severity.as_str(),
                            ev.kind,
                            ev.summary
                        );
                    }
                    !(until_done
                        && matches!(
                            ev.kind,
                            EventKind::WorkerExited
                                | EventKind::WorkerKilled
                                | EventKind::WorkerTimeout
                                | EventKind::WorkerDetached
                        )
                        && worker_filter
                            .as_deref()
                            .is_none_or(|w| ev.worker_id.as_deref() == Some(w)))
                }
                StreamItem::Keepalive { .. } => true,
                StreamItem::End { .. } => false,
            });
            match res {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => super::refuse(&env, &error.into(), json_output),
            }
        }
        "inspect" => {
            if let Err(error) =
                supervisor::ensure_started_with(&env, StartReason::AutoCli, &options)
            {
                return super::refuse(&env, &error.into(), json_output);
            }
            let worker_id = args
                .get_one::<String>("worker_id")
                .expect("required worker_id")
                .clone();
            let tail = args.get_one::<usize>("tail").copied();
            match supervisor::inspect_worker(&env, worker_id, tail, &options) {
                Ok(detail) => {
                    if json_output {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&detail).unwrap_or_default()
                        );
                    } else {
                        let s = &detail.summary;
                        println!(
                            "Worker {} ({:?}, engine={}, task={}, state={:?}, health={:?}, effort={})",
                            s.worker_id, s.origin, s.engine, s.task, s.state, s.health, s.effort
                        );
                        if !s.tail.is_empty() {
                            println!("--- tail ({} lines) ---", s.tail.len());
                            for line in &s.tail {
                                println!("[{:?}] {}", line.stream, line.text);
                            }
                        }
                    }
                    ExitCode::SUCCESS
                }
                Err(error) => super::refuse(&env, &error.into(), json_output),
            }
        }
        "kill" => {
            if let Err(error) =
                supervisor::ensure_started_with(&env, StartReason::AutoCli, &options)
            {
                return super::refuse(&env, &error.into(), json_output);
            }
            let worker_id = args
                .get_one::<String>("worker_id")
                .expect("required worker_id")
                .clone();
            let force = args.get_flag("force");
            let reason = args.get_one::<String>("reason").cloned();
            let project_id = args
                .get_one::<PathBuf>("project")
                .and_then(|p| resolve_project_id(&env, Some(p.as_path())));
            match supervisor::kill_worker(&env, worker_id, force, reason, project_id, &options) {
                Ok(summary) => {
                    if json_output {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&summary).unwrap_or_default()
                        );
                    } else {
                        println!(
                            "Worker {} terminated ({:?}).",
                            summary.worker_id, summary.state
                        );
                    }
                    ExitCode::SUCCESS
                }
                Err(error) => super::refuse(&env, &error.into(), json_output),
            }
        }
        "stop" => {
            let force = args.get_flag("force");
            match supervisor::stop_daemon(&env, force, false, None, &options) {
                Ok(Some(res)) => {
                    if json_output {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                    } else {
                        println!("Supervisor stopping.");
                    }
                    ExitCode::SUCCESS
                }
                Ok(None) => {
                    if json_output {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&json!({
                                "draining": false,
                                "running": false,
                                "active_workers": 0,
                            }))
                            .unwrap_or_default()
                        );
                    } else {
                        println!("Supervisor is not running.");
                    }
                    ExitCode::SUCCESS
                }
                Err(error) => super::refuse(&env, &error.into(), json_output),
            }
        }
        _ => ExitCode::from(super::USAGE),
    }
}

fn resolve_project_id(env: &Env, explicit_root: Option<&std::path::Path>) -> Option<String> {
    let target = explicit_root.unwrap_or_else(|| env.cwd());
    let project = paths::locate_project(env, target).ok()?;
    supervisor::checkin::resolve_project_id(env, &project.root)
}
