// oah 명령줄 진입점: clap 으로 인자를 읽어 --version, doctor, sections, rules, project-tools, skills, status, 옛 hook 답을 핵심 작업에 넘기고 종료 코드를 정한다.
mod cmd;
mod wait;
mod worker_run;

use clap::{Arg, ArgAction, Command};
use std::process::ExitCode;

/// The command line (CONTRACTS C5, C15): `oah --version`, `oah doctor [--json]`, `oah sections show [--json]`,
/// `oah rules check|sync [--json]`, `oah project-tools status [--json]`,
/// `oah skills review --github OWNER/REPO --path FOLDER [--json]`, `oah status [--json]` and the hidden legacy `oah hook`.
fn cli(root_help: bool) -> Command {
    let mut command = Command::new("oah")
        .about("Open Agent Harness")
        .disable_version_flag(true)
        .arg(
            Arg::new("version")
                .long("version")
                .action(ArgAction::SetTrue)
                .exclusive(true)
                .help("Print the version"),
        )
        .arg(
            Arg::new("no_supervisor")
                .long("no-supervisor")
                .global(true)
                .action(ArgAction::SetTrue)
                .help("Disable automatic Supervisor daemon start for this invocation"),
        )
        .arg_required_else_help(true)
        .subcommand(cmd::check::command())
        .subcommand(cmd::checkin::command())
        .subcommand(cmd::ci::command())
        .subcommand(cmd::design::command())
        .subcommand(cmd::doctor::command())
        .subcommand(cmd::finish::command())
        .subcommand(cmd::impact::command())
        .subcommand(cmd::intent::command())
        .subcommand(cmd::log::command())
        .subcommand(cmd::mcp_serve::command())
        .subcommand(cmd::models::command())
        .subcommand(cmd::packet::command())
        .subcommand(cmd::preflight::command())
        .subcommand(cmd::recommend::command())
        .subcommand(cmd::release::command())
        .subcommand(cmd::renew::command())
        .subcommand(cmd::sections::command())
        .subcommand(cmd::gates::command())
        .subcommand(cmd::graph::command())
        .subcommand(cmd::rules::command())
        .subcommand(cmd::project_tools::command())
        .subcommand(cmd::bridge::command())
        .subcommand(cmd::context_mode::command())
        .subcommand(cmd::skills::command())
        .subcommand(cmd::sources::command())
        .subcommand(cmd::start::command())
        .subcommand(cmd::status::command())
        .subcommand(cmd::supervisor::command())
        .subcommand(cmd::update::command())
        .subcommand(wait::command())
        .subcommand(cmd::wiki::command())
        .subcommand(cmd::hooks::command())
        .subcommand(cmd::hook::command());
    if root_help {
        command = command
            .subcommand(cmd::capabilities::command())
            .subcommand(cmd::review_summary::group())
            .subcommand(cmd::fix::group());
        if cmd::call::NATIVE_HELP_SUPPORTED {
            command = command.subcommand(cmd::call::group());
        }
    }
    command
}

fn main() -> ExitCode {
    let entered = std::time::Instant::now();
    let mut args: Vec<_> = std::env::args_os().collect();
    if let Some(status) = cmd::eval::dispatch(&args[1..]) {
        return status;
    }
    if args.get(1).is_some_and(|arg| arg == "recommend") {
        return cmd::recommend::run(&args[2..]);
    }
    if args.iter().skip(1).eq(["help", "recommend"]) {
        return cmd::recommend::run(&["--help".into()]);
    }
    if args.get(1).is_some_and(|arg| arg == "help")
        && args.get(2).is_some_and(|arg| arg == "models")
        && matches!(
            args.get(3).and_then(|arg| arg.to_str()),
            None | Some("report" | "export")
        )
        && args.len() <= 4
    {
        let mut help = args[2..].to_vec();
        help.push("--help".into());
        let (action, placement) = cmd::models::route(&help).expect("models help");
        return cmd::models::run(action, placement, &help[1..]);
    }
    if let Some(status) = cmd::capabilities::dispatch(&args[1..]) {
        return status;
    }
    if let Some(status) = cmd::impact::dispatch(&args[1..]) {
        return status;
    }
    if let Some(status) = cmd::wiki::dispatch(&args[1..]) {
        return status;
    }
    if let Some(status) = cmd::sources::dispatch(&args[1..]) {
        return status;
    }
    if let Some(status) = cmd::graph::dispatch(&args[1..]) {
        std::process::exit(status);
    }
    if let Some(status) = cmd::ci::dispatch(&args[1..]) {
        return status;
    }
    if let Some(status) = cmd::init::dispatch(&args[1..]) {
        return status;
    }
    if let Some(status) = cmd::update::dispatch(&args[1..]) {
        return status;
    }
    if let Some(status) = cmd::skills::dispatch_public(&args[1..]) {
        return status;
    }
    if let Some(status) = cmd::packet::group_help(&args[1..]) {
        return status;
    }
    if let Some(status) = cmd::hook::dispatch(&args[1..]) {
        return status;
    }
    if let Some(status) = cmd::hooks::dispatch(&args[1..]) {
        return status;
    }
    if let Some(status) = cmd::review_summary::dispatch(&args[1..]) {
        return status;
    }
    if args.get(1).is_some_and(|arg| arg == "finish") {
        return cmd::finish::run(&args[2..], false);
    }
    if args.get(1).is_some_and(|arg| arg == "--no-supervisor")
        && args.get(2).is_some_and(|arg| arg == "finish")
    {
        return cmd::finish::run(&args[3..], true);
    }
    if let Some(status) = cmd::fix::dispatch(&args[1..]) {
        return status;
    }
    if let Some(status) = cmd::call::dispatch(&args[1..]) {
        return status;
    }
    if let Some(status) = worker_run::dispatch(&args[1..], entered) {
        return status;
    }
    if let Some(status) = cmd::call::help(&args[1..]) {
        return status;
    }
    if args.get(1).is_some_and(|arg| arg == "worker-run") {
        return worker_run::unsupported(&args[1..]);
    }
    if let Some(status) = cmd::rules::dispatch(&args[1..]) {
        return status;
    }
    if let Some(status) = cmd::design::dispatch(&args[1..]) {
        return status;
    }
    if let Some((action, placement)) = cmd::models::route(&args[1..]) {
        return cmd::models::run(action, placement, &args[2..]);
    }
    if args.get(1).is_some_and(|arg| arg == "release") {
        return cmd::release::run(&args[2..], false);
    }
    if args.get(1).is_some_and(|arg| arg == "--no-supervisor")
        && args.get(2).is_some_and(|arg| arg == "release")
    {
        return cmd::release::run(&args[3..], true);
    }
    cmd::check::normalize_args(&mut args);
    cmd::log::normalize_args(&mut args);
    cmd::renew::normalize_args(&mut args);
    cmd::start::normalize_args(&mut args);
    let is_status = args.get(1).is_some_and(|arg| arg == "status");
    let root_help = args.len() == 2 && matches!(args[1].to_str(), Some("-h" | "--help" | "help"));
    let matches = match cli(root_help).try_get_matches_from(&args) {
        // Clap consumes a trailing separator even though status has no positionals.
        Ok(_) if is_status && args.last().is_some_and(|arg| arg == "--") => {
            return cmd::status::reject_separator();
        }
        Ok(matches) if matches.get_flag("version") && matches.subcommand().is_some() => {
            let mut cmd = cli(false);
            let err = cmd.error(
                clap::error::ErrorKind::ArgumentConflict,
                "the argument '--version' cannot be used with a subcommand",
            );
            let _ = err.print();
            return ExitCode::from(cmd::USAGE);
        }
        Ok(matches) => matches,
        Err(error) => {
            if error.use_stderr() && args.get(1).is_some_and(|arg| arg == "check") {
                cmd::check::diagnostic(&error.to_string());
            } else if cfg!(windows)
                && (is_status
                    || args.get(1).is_some_and(|arg| arg == "help")
                        && args.get(2).is_some_and(|arg| arg == "status")
                    || matches!(&args[1..], [packet, action, ..] if packet == "packet" && action == "new"))
            {
                cmd::status::print_parser_message(&error);
            } else {
                let _ = error.print();
            }
            return ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(cmd::USAGE));
        }
    };
    match matches.subcommand() {
        Some(("check", matches)) => cmd::check::run(matches),
        Some(("checkin", sub)) => cmd::checkin::run(sub, matches.get_flag("no_supervisor")),
        Some(("doctor", matches)) => cmd::doctor::run(matches),
        Some(("intent", matches)) => cmd::intent::run(matches),
        Some(("log", matches)) => cmd::log::run(matches),
        Some(("mcp", sub)) => cmd::mcp_serve::run(sub, matches.get_flag("no_supervisor")),
        Some(("packet", matches)) => cmd::packet::run(matches),
        Some(("preflight", matches)) => cmd::preflight::run(matches),
        Some(("renew", sub)) => cmd::renew::run(sub, matches.get_flag("no_supervisor")),
        Some(("sections", matches)) => cmd::sections::run(matches),
        Some(("gates", matches)) => cmd::gates::run(matches, matches.get_flag("no_supervisor")),
        Some(("rules", matches)) => cmd::rules::run(matches),
        Some(("project-tools", matches)) => cmd::project_tools::run(matches),
        Some(("bridge", matches)) => cmd::bridge::run(matches),
        Some(("context-mode", matches)) => cmd::context_mode::run(matches),
        Some(("skills", matches)) => cmd::skills::run(matches),
        Some(("start", sub)) => cmd::start::run(sub, matches.get_flag("no_supervisor")),
        Some(("status", matches)) => cmd::status::run(matches),
        Some(("supervisor", sub)) => cmd::supervisor::run(sub, matches.get_flag("no_supervisor")),
        Some(("wait", matches)) => wait::run(matches, entered),
        Some(("hook", matches)) => cmd::hook::run(matches),
        _ if matches.get_flag("version") => {
            println!("oah {}", oah_core::VERSION);
            ExitCode::SUCCESS
        }
        _ => {
            let mut cmd = cli(false);
            let err = cmd.error(
                clap::error::ErrorKind::MissingSubcommand,
                "a subcommand is required",
            );
            let _ = err.print();
            ExitCode::from(cmd::USAGE)
        }
    }
}
