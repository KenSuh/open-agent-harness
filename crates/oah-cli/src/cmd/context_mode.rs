use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use oah_core::Coded;
use oah_core::context_mode::{
    self, ContextModeError, DEFAULT_PROBE_TIMEOUT_SECS, Engine, OptionAPolicy,
};
use oah_core::paths::Env;
use serde_json::json;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

pub fn command() -> Command {
    Command::new("context-mode")
        .about("Manage optional context-mode Option A stdio MCP registration (PreToolUse hooks OFF)")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .arg(
            Arg::new("json")
                .long("json")
                .global(true)
                .action(ArgAction::SetTrue),
        )
        .subcommand(Command::new("status").about("Inspect CLI availability and 3-engine MCP state"))
        .subcommand(
            Command::new("on")
                .about("Opt-in register context-mode Option A stdio MCP (preserves existing config, PreToolUse OFF)")
                .arg(engine_arg())
                .arg(
                    Arg::new("dry-run")
                        .long("dry-run")
                        .action(ArgAction::SetTrue)
                        .help("Show planned config edits without writing any file"),
                )
                .arg(
                    Arg::new("yes")
                        .long("yes")
                        .short('y')
                        .action(ArgAction::SetTrue)
                        .help("Confirm writing global agent MCP configuration files"),
                ),
        )
        .subcommand(
            Command::new("off")
                .about("Remove OAH-managed context-mode stdio MCP entries while preserving other servers")
                .arg(engine_arg())
                .arg(
                    Arg::new("dry-run")
                        .long("dry-run")
                        .action(ArgAction::SetTrue)
                        .help("Show planned config edits without writing any file"),
                )
                .arg(
                    Arg::new("yes")
                        .long("yes")
                        .short('y')
                        .action(ArgAction::SetTrue)
                        .help("Confirm modifying global agent MCP configuration files"),
                ),
        )
        .subcommand(
            Command::new("probe")
                .about("Run a live stdio JSON-RPC initialize + tools/list probe against context-mode")
                .arg(
                    Arg::new("engine")
                        .long("engine")
                        .default_value("codex")
                        .value_parser(["claude", "codex", "agy"])
                        .help("Agent flag to pass to `context-mode server --agent <agent>`"),
                )
                .arg(
                    Arg::new("binary")
                        .long("binary")
                        .value_parser(value_parser!(PathBuf))
                        .help("Path to the context-mode executable (defaults to PATH lookup)"),
                )
                .arg(
                    Arg::new("timeout-sec")
                        .long("timeout-sec")
                        .default_value("15")
                        .value_parser(value_parser!(u64))
                        .help("Maximum seconds to wait for initialize + tools/list"),
                ),
        )
}

fn engine_arg() -> Arg {
    Arg::new("engine")
        .long("engine")
        .default_value("all")
        .value_parser(["all", "claude", "codex", "agy"])
        .help("Target agent configuration(s)")
}

fn selected_engines(args: &ArgMatches) -> Vec<Engine> {
    match args.get_one::<String>("engine").map(String::as_str) {
        Some("claude") => vec![Engine::Claude],
        Some("codex") => vec![Engine::Codex],
        Some("agy") => vec![Engine::Agy],
        _ => Engine::ALL.to_vec(),
    }
}

pub fn run(matches: &ArgMatches) -> ExitCode {
    let Some((action, args)) = matches.subcommand() else {
        return ExitCode::from(super::USAGE);
    };
    let json_output = args.get_flag("json");
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => return super::refuse(&super::fallback_env(), &error.into(), json_output),
    };
    match action {
        "status" => run_status(&env, json_output),
        "on" => run_configure(&env, args, true, json_output),
        "off" => run_configure(&env, args, false, json_output),
        "probe" => run_probe(&env, args, json_output),
        _ => ExitCode::from(super::USAGE),
    }
}

fn run_status(env: &Env, json_output: bool) -> ExitCode {
    match context_mode::status(env) {
        Ok(status) => {
            if json_output {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&status).expect("status serializes")
                );
            } else {
                println!(
                    "context-mode: {} (package {}@{}, license {})",
                    if status.cli_found {
                        "cli-found"
                    } else {
                        "cli-missing"
                    },
                    status.package,
                    status.recommended_version,
                    status.license
                );
                if let Some(path) = &status.cli_path {
                    println!("binary: {}", path.display());
                } else {
                    println!("install: {}", status.install_command);
                }
                println!("upstream: {}", status.upstream);
                println!(
                    "option-a-policy: pre_tool_use_hooks=off url_fetch=off evidence_raw_output=preserved setup_command=forbidden"
                );
                if status.pre_tool_use_hook_detected {
                    println!(
                        "warning: Claude settings.json contains a PreToolUse hook referencing context-mode; Option A requires PreToolUse hooks OFF"
                    );
                }
                for entry in &status.engines {
                    let suffix = entry
                        .detail
                        .as_deref()
                        .map(|d| format!(" ({d})"))
                        .unwrap_or_default();
                    println!(
                        "  {}: {} [{}]{}",
                        entry.engine.display_name(),
                        entry.state.as_str(),
                        entry.config_path.display(),
                        suffix
                    );
                }
            }
            ExitCode::SUCCESS
        }
        Err(error) => print_error(&error, json_output),
    }
}

fn run_configure(env: &Env, args: &ArgMatches, enable: bool, json_output: bool) -> ExitCode {
    let engines = selected_engines(args);
    let dry_run = args.get_flag("dry-run");
    let yes = args.get_flag("yes");
    let plan = if enable {
        context_mode::plan_configure(env, &engines)
    } else {
        context_mode::plan_remove(env, &engines)
    };
    let plan = match plan {
        Ok(plan) => plan,
        Err(error) => return print_error(&error, json_output),
    };

    if dry_run || plan.is_empty() {
        return print_plan(&plan, dry_run, false, json_output);
    }

    if !yes {
        if json_output || !io::stdin().is_terminal() {
            let error = ContextModeError::Refused(
                "OAH_CONTEXT_MODE_CONSENT",
                "Global MCP config changes require explicit opt-in. Review with --dry-run, then re-run with --yes.".into(),
            );
            return print_error(&error, json_output);
        }
        print_plan_text(&plan, true, false);
        print!("Apply these global MCP config changes? [y/N] ");
        let _ = io::stdout().flush();
        let mut reply = String::new();
        if io::stdin().read_line(&mut reply).is_err()
            || !matches!(reply.trim().to_ascii_lowercase().as_str(), "y" | "yes")
        {
            println!("cancelled; no files changed.");
            return ExitCode::SUCCESS;
        }
    }

    match context_mode::apply_plan(&plan) {
        Ok(()) => print_plan(&plan, false, true, json_output),
        Err(error) => print_error(&error, json_output),
    }
}

fn run_probe(env: &Env, args: &ArgMatches, json_output: bool) -> ExitCode {
    let engine = args
        .get_one::<String>("engine")
        .and_then(|value| Engine::parse(value))
        .unwrap_or(Engine::Codex);
    let timeout = Duration::from_secs(
        args.get_one::<u64>("timeout-sec")
            .copied()
            .unwrap_or(DEFAULT_PROBE_TIMEOUT_SECS),
    );
    let binary = match args.get_one::<PathBuf>("binary").cloned() {
        Some(path) => path,
        None => match context_mode::find_cli(env) {
            Some(path) => path,
            None => {
                let error = ContextModeError::Refused(
                    "OAH_CONTEXT_MODE_MISSING",
                    format!(
                        "context-mode executable not found on PATH; install with `{}` or pass --binary",
                        context_mode::INSTALL_COMMAND
                    ),
                );
                return print_error(&error, json_output);
            }
        },
    };
    match context_mode::probe_stdio(&binary, engine, timeout) {
        Ok(result) => {
            if json_output {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&result).expect("probe serializes")
                );
            } else {
                println!(
                    "probe ok: {} (engine={}, protocol={}, server={} {})",
                    result.binary.display(),
                    result.engine.as_str(),
                    result.protocol_version,
                    result.server_name,
                    result.server_version
                );
                println!(
                    "tools ({}): {}",
                    result.tools.len(),
                    result.tools.join(", ")
                );
            }
            ExitCode::SUCCESS
        }
        Err(error) => print_error(&error, json_output),
    }
}

fn print_plan(
    plan: &context_mode::Plan,
    dry_run: bool,
    applied: bool,
    json_output: bool,
) -> ExitCode {
    if json_output {
        let payload = json!({
            "mode": if plan.enable { "on" } else { "off" },
            "dry_run": dry_run,
            "applied": applied,
            "policy": OptionAPolicy::default(),
            "actions": plan.actions,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).expect("plan serializes")
        );
    } else {
        print_plan_text(plan, dry_run, applied);
    }
    ExitCode::SUCCESS
}

fn print_plan_text(plan: &context_mode::Plan, dry_run: bool, applied: bool) {
    let label = if applied {
        "applied"
    } else if dry_run {
        "dry-run"
    } else {
        "unchanged"
    };
    println!(
        "context-mode {} ({label}; PreToolUse hooks OFF, URL fetch unused):",
        if plan.enable { "on" } else { "off" }
    );
    for action in &plan.actions {
        println!(
            "  [{}] {}: {} ({})",
            action.action,
            action.engine.display_name(),
            action.path.display(),
            action.summary
        );
    }
}

fn print_error(error: &ContextModeError, json_output: bool) -> ExitCode {
    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "error": {
                    "code": error.code(),
                    "message": error.message(),
                }
            }))
            .expect("error serializes")
        );
    } else {
        eprintln!("{}: {}", error.code(), error.message().replace('\n', " "));
    }
    ExitCode::from(super::REFUSED)
}
