// `oah mcp serve` CLI 어댑터: stdin/stdout JSON-RPC 2.0 루프를 `oah_core::supervisor::mcp::serve_stdio` 에 위임한다.
//! Thin CLI adapter for `oah mcp serve [--project <path>] [--no-auto-start] [--read-only] [--isolated]` (§5).

use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use oah_core::paths::Env;
use oah_core::supervisor::ClientOptions;
use oah_core::supervisor::mcp::{McpServerConfig, serve_stdio};
use std::path::PathBuf;
use std::process::ExitCode;

pub fn command() -> Command {
    Command::new("mcp")
        .about("Run the engine-neutral OAH Supervisor MCP server")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(
            Command::new("serve")
                .about("Serve OAH Supervisor tools over stdio JSON-RPC 2.0")
                .arg(
                    Arg::new("project")
                        .long("project")
                        .value_name("PATH")
                        .value_parser(value_parser!(PathBuf))
                        .help("Default project root path for MCP tool calls"),
                )
                .arg(
                    Arg::new("no_auto_start")
                        .long("no-auto-start")
                        .action(ArgAction::SetTrue)
                        .help("Do not auto-start the Supervisor daemon on initialize"),
                )
                .arg(
                    Arg::new("read_only")
                        .long("read-only")
                        .action(ArgAction::SetTrue)
                        .help("Disable mutating tools such as oah_worker_spawn"),
                )
                .arg(
                    Arg::new("isolated")
                        .long("isolated")
                        .action(ArgAction::SetTrue)
                        .help("Connect to an isolated per-project Supervisor instance"),
                ),
        )
}

pub fn run(matches: &ArgMatches, no_supervisor: bool) -> ExitCode {
    let Some(("serve", args)) = matches.subcommand() else {
        return ExitCode::from(super::USAGE);
    };
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            return super::refuse(&super::fallback_env(), &error.into(), false);
        }
    };
    let project_root = args.get_one::<PathBuf>("project").cloned();
    let cfg = McpServerConfig {
        project_root: project_root.clone(),
        no_auto_start: args.get_flag("no_auto_start"),
        read_only: args.get_flag("read_only"),
        client_options: ClientOptions {
            project_root,
            no_supervisor: no_supervisor || args.get_flag("no_supervisor"),
            isolated: args.get_flag("isolated"),
            idle_timeout_secs: None,
            daemon_bin: None,
        },
    };
    match serve_stdio(&env, cfg) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => super::refuse(&env, &err.into(), false),
    }
}
