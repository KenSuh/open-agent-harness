mod mcp;

use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use oah_core::bridge::{self, BridgeStatus, SetBridge, SetupAction, WorkerAccess};
use oah_core::paths::Env;
use serde_json::json;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{ExitCode, ExitStatus};

pub fn command() -> Command {
    Command::new("bridge")
        .about("Manage the local Bridge on Gemini integration")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .arg(
            Arg::new("json")
                .long("json")
                .global(true)
                .action(ArgAction::SetTrue),
        )
        .subcommand(Command::new("status").about("Show the device setting"))
        .subcommand(
            Command::new("on")
                .about("Enable and register for agy, Claude Code and Codex")
                .arg(
                    Arg::new("checkout")
                        .long("checkout")
                        .value_parser(value_parser!(PathBuf))
                        .help("Absolute path to your compatible Bridge on Gemini installation"),
                ),
        )
        .subcommand(Command::new("off").about("Disable and remove OAH's registrations"))
        .subcommand(
            Command::new("workers")
                .about("Manage background Bridge access for the current project")
                .subcommand_required(true)
                .subcommand(Command::new("status").about("Show worker permission"))
                .subcommand(Command::new("allow").about("Allow local OAH-launched workers"))
                .subcommand(Command::new("revoke").about("Revoke worker access")),
        )
        .subcommand(
            Command::new("run")
                .about("Start an agent with this project's Bridge permission")
                .arg(
                    Arg::new("agent")
                        .required(true)
                        .value_parser(["claude", "codex", "agy"]),
                )
                .arg(
                    Arg::new("args")
                        .num_args(0..)
                        .value_parser(value_parser!(OsString))
                        .trailing_var_arg(true)
                        .allow_hyphen_values(true),
                ),
        )
        .subcommand(
            Command::new("setup")
                .about("Prepare Chrome or check Gemini sign-in")
                .arg(Arg::new("check").long("check").action(ArgAction::SetTrue))
                .arg(
                    Arg::new("status")
                        .long("status")
                        .conflicts_with("check")
                        .action(ArgAction::SetTrue),
                ),
        )
        .subcommand(
            Command::new("mcp").hide(true).arg(
                Arg::new("device")
                    .long("device")
                    .required(true)
                    .value_parser(value_parser!(PathBuf)),
            ),
        )
        .subcommand(
            Command::new("serve-local").hide(true).arg(
                Arg::new("device")
                    .long("device")
                    .required(true)
                    .value_parser(value_parser!(PathBuf)),
            ),
        )
}

pub fn run(matches: &ArgMatches) -> ExitCode {
    let Some((action, args)) = matches.subcommand() else {
        return ExitCode::from(super::USAGE);
    };
    let mut env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            return super::refuse(&super::fallback_env(), &error.into(), args.get_flag("json"));
        }
    };
    let json_output = args.get_flag("json");
    let result = match action {
        "status" => bridge::status(&env),
        "on" | "off" => match std::env::current_exe() {
            Ok(cli) => bridge::configure(
                &env,
                &cli,
                SetBridge {
                    enabled: action == "on",
                    checkout: if action == "on" {
                        args.get_one::<PathBuf>("checkout").cloned()
                    } else {
                        None
                    },
                },
            ),
            Err(error) => {
                eprintln!("OAH_BRIDGE_INVALID: {error}");
                return ExitCode::FAILURE;
            }
        },
        "workers" => {
            let action = match args.subcommand_name() {
                Some("status") => WorkerAccess::Status,
                Some("allow") => WorkerAccess::Allow,
                Some("revoke") => WorkerAccess::Revoke,
                _ => return ExitCode::from(super::USAGE),
            };
            return match bridge::worker_access(&env, action) {
                Ok(status) => {
                    println!("{}", json!(status));
                    ExitCode::SUCCESS
                }
                Err(error) => print_error(&env, error, json_output),
            };
        }
        "run" => {
            let agent = args.get_one::<String>("agent").expect("required agent");
            let child_args: Vec<_> = args
                .get_many::<OsString>("args")
                .into_iter()
                .flatten()
                .cloned()
                .collect();
            return match bridge::run_worker(&env, agent, &child_args) {
                Ok(status) => child_exit(status),
                Err(error) => print_error(&env, error, json_output),
            };
        }
        "mcp" => {
            let device = args
                .get_one::<PathBuf>("device")
                .expect("required device folder");
            if !device.is_absolute() {
                return ExitCode::FAILURE;
            }
            env.set("OAH_HOME", device);
            return if mcp::serve(&env).is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
        "serve-local" => {
            let Some(device) = args
                .get_one::<PathBuf>("device")
                .filter(|path| path.is_absolute())
            else {
                return ExitCode::FAILURE;
            };
            env.set("OAH_HOME", device);
            return match bridge::serve_local(&env) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => print_error(&env, error, json_output),
            };
        }
        "setup" => {
            let setup = if args.get_flag("status") {
                SetupAction::Status
            } else if !bridge::interactive_setup(&env) {
                return print_error(
                    &env,
                    bridge::BridgeError::Refused(
                        "OAH_BRIDGE_INTERACTIVE_REQUIRED",
                        "Open Bridge on Gemini in OAH Desktop and choose Request Chrome access, or run `oah bridge setup --check` from a supported local macOS or Windows terminal. Use `oah bridge setup --status --json` here to read the current diagnosis.".into(),
                    ),
                    json_output,
                );
            } else if args.get_flag("check") {
                SetupAction::Check
            } else {
                SetupAction::Prepare
            };
            return match bridge::setup(&env, setup) {
                Ok(status) => {
                    println!("{}", json!(status));
                    ExitCode::SUCCESS
                }
                Err(error) => print_error(&env, error, json_output),
            };
        }
        _ => return ExitCode::from(super::USAGE),
    };
    match result {
        Ok(status) => {
            if action == "on" && bridge::interactive_setup(&env) {
                return match bridge::setup(&env, SetupAction::Prepare) {
                    Ok(setup) => {
                        if json_output {
                            println!(
                                "{}",
                                json!({"enabled":status.enabled,"checkout":status.checkout,"chrome":setup})
                            );
                        } else {
                            print_status(status, false);
                            println!("{}", json!(setup));
                        }
                        ExitCode::SUCCESS
                    }
                    Err(error) => print_error(&env, error, json_output),
                };
            }
            print_status(status, json_output);
            ExitCode::SUCCESS
        }
        Err(error) => print_error(&env, error, json_output),
    }
}

fn child_exit(status: ExitStatus) -> ExitCode {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return ExitCode::from(u8::try_from(128 + signal).unwrap_or(1));
    }
    ExitCode::from(
        status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .unwrap_or(1),
    )
}

fn print_error(env: &Env, error: bridge::BridgeError, json_output: bool) -> ExitCode {
    let error = error.dto(env);
    if json_output {
        println!("{}", json!({"error": error}));
    } else {
        eprintln!("{}: {}", error.code, error.message);
    }
    ExitCode::FAILURE
}

fn print_status(status: BridgeStatus, json_output: bool) {
    if json_output {
        println!("{}", json!(status));
    } else {
        println!(
            "Bridge on Gemini is {}.",
            if status.enabled { "ON" } else { "OFF" }
        );
    }
}
