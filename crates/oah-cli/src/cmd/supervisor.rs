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
                    if until_done
                        && matches!(
                            ev.kind,
                            EventKind::WorkerExited
                                | EventKind::WorkerKilled
                                | EventKind::WorkerTimeout
                                | EventKind::WorkerDetached
                        )
                        && worker_filter
                            .as_deref()
                            .is_none_or(|w| ev.worker_id.as_deref() == Some(w))
                    {
                        return false;
                    }
                    true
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
    Some(paths::folder_id(&project.root))
}
