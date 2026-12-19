use super::refuse;
use clap::{Arg, ArgAction, ArgMatches, Command};
use oah_core::Error;
use oah_core::agents::Status;
use oah_core::app::{self, Doctor, Session};
use oah_core::bridge;
use oah_core::dto::{AgentStatusDto, display_path};
use oah_core::fsx::scratch::{self, Report, Status as ScratchStatus};
use oah_core::paths::Env;
use oah_core::tasks::{CancelToken, NoProgress};
use std::path::PathBuf;
use std::process::ExitCode;

pub fn command() -> Command {
    Command::new("doctor")
        .about("Check that the tools OAH needs are installed")
        .arg(
            Arg::new("json")
                .long("json")
                .action(ArgAction::SetTrue)
                .help("Print the report as JSON"),
        )
        .arg(
            Arg::new("agents")
                .long("agents")
                .action(ArgAction::SetTrue)
                .conflicts_with("scratch-only")
                .conflicts_with("scratch-path")
                .help("Show whether each Desktop agent is installed and signed in"),
        )
        .arg(
            Arg::new("scratch-only")
                .long("scratch-only")
                .action(ArgAction::SetTrue)
                .conflicts_with("scratch-path")
                .help("Check only the selected private scratch folder"),
        )
        .arg(
            Arg::new("scratch-path")
                .long("scratch-path")
                .value_name("PATH")
                .value_parser(clap::value_parser!(PathBuf))
                .help("Check a private scratch candidate without creating or using it"),
        )
        .arg(
            Arg::new("use-project-commands")
                .long("use-project-commands")
                .action(ArgAction::SetTrue)
                .conflicts_with("scratch-only")
                .conflicts_with("scratch-path")
                .help("Report Desktop agents using [agents.<id>] command overrides from .oah/config.toml"),
        )
        .arg(
            Arg::new("opencode-details")
                .long("opencode-details")
                .action(ArgAction::SetTrue)
                .conflicts_with("scratch-only")
                .conflicts_with("scratch-path")
                .help("Report Desktop agents with OpenCode provider connections and the default model (may start its background service)"),
        )
}

pub fn run(matches: &ArgMatches) -> ExitCode {
    let json = matches.get_flag("json");
    let use_project_commands = matches.get_flag("use-project-commands");
    let opencode_details = matches.get_flag("opencode-details");
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => return refuse(&fallback_env(), &Error::from(error), json),
    };
    let candidate = matches.get_one::<PathBuf>("scratch-path");
    if matches.get_flag("scratch-only") || candidate.is_some() {
        let report = scratch::diagnose(&env, candidate.map(PathBuf::as_path));
        print_scratch(&report, json);
        return if report.status == ScratchStatus::Ready {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if !(matches.get_flag("agents") || use_project_commands || opencode_details) {
        let (report, exit) = app::doctor_tool_report(&env, json);
        if cfg!(windows) {
            print!("{}\r\n", report.replace('\n', "\r\n"));
        } else {
            println!("{report}");
        }
        return ExitCode::from(exit);
    }
    let session = Session::new(env);
    match agent_doctor(&session, use_project_commands, opencode_details) {
        Ok(doctor) => {
            print(&doctor.agents, json);
            if !json {
                print_bridge(session.env());
            }
            ExitCode::from(u8::try_from(doctor.exit).unwrap_or(super::REFUSED))
        }
        Err(error) => refuse(session.env(), &error, json),
    }
}

fn print_scratch(report: &Report, json: bool) {
    if json {
        println!("{}", serde_json::json!(report));
        return;
    }
    let printable = |text: &str| {
        let mut line = String::with_capacity(text.len());
        for ch in text.chars() {
            if ch.is_control() {
                line.extend(ch.escape_default());
            } else {
                line.push(ch);
            }
        }
        line
    };
    println!("Scratch folder: {}", printable(&report.base));
    if let Some(path) = &report.failed_path {
        println!("Failed path: {}", printable(path));
    } else {
        println!("Checked path: {}", printable(&report.checked_path));
    }
    println!("Status: {}", report.status.as_str());
    if let Some(reason) = &report.reason {
        match report.error {
            Some(code) => println!("{code}: {}", printable(reason)),
            None => println!("{}", printable(reason)),
        }
    }
    if let Some(hint) = report.hint {
        println!("{hint}");
    }
    if !report.example_operations.is_empty() {
        println!(
            "Operations using scratch: {}",
            report.example_operations.join(", ")
        );
    }
}

fn print_bridge(env: &Env) {
    if let Some((selected, native)) = bridge::path_cli_difference(env) {
        println!(
            "Bridge on Gemini: PATH resolves oah to {}; Desktop Bridge uses {}.",
            display_path(env, &selected),
            display_path(env, &native)
        );
    }
    if !bridge::status(env).is_ok_and(|status| status.enabled) {
        return;
    }
    let needs_attention = match bridge::setup(env, bridge::SetupAction::Status) {
        Ok(setup) => {
            let status = serde_json::json!(setup);
            println!(
                "Bridge on Gemini: {}",
                status["phase"].as_str().unwrap_or_default()
            );
            if let Some(guidance) = setup.guidance {
                println!("  {guidance}");
            }
            setup.needs_attention()
        }
        Err(error) => {
            println!("Bridge on Gemini: {}", error.dto(env).message);
            true
        }
    };
    if cfg!(target_os = "macos") && needs_attention {
        println!("  1. Enable remote debugging in chrome://inspect/#remote-debugging.");
        println!(
            "  2. Grant Chrome file access to the host app. On ad-hoc signed builds (or if the Files & Folders toggle resets), add the host app in System Settings > Privacy & Security > Full Disk Access, quit the host completely (Cmd+Q), and reopen it:"
        );
        println!("     {}", bridge::MACOS_FULL_DISK_ACCESS_COMMAND);
        println!(
            "     On Developer ID signed builds, you can allow Google Chrome under Files & Folders instead:"
        );
        println!("     {}", bridge::MACOS_SETTINGS_COMMAND);
        println!(
            "  3. Use a verified session or run oah bridge workers allow in the project, then oah bridge run agy."
        );
        println!(
            "  4. Request OAH’s Chrome connection, click Allow in Chrome and check bridge_status again."
        );
    }
}

/// The probe of the app, with the project at the invocation folder open when it can be, so its stages
/// apply; `[agents.<id>] command` overrides apply only when `use_project_commands` is explicitly set.
/// A folder that cannot be opened leaves the built-in defaults.
fn agent_doctor(
    session: &Session,
    use_project_commands: bool,
    opencode_details: bool,
) -> Result<Doctor, Error> {
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let folder = session.env().cwd().to_path_buf();
    let _ = app::project_open(&ctx, &folder);
    app::doctor_with_options(&ctx, use_project_commands, opencode_details)
}

/// An environment for showing an error when the process's own cannot be read: no home, so paths stay whole.
fn fallback_env() -> Env {
    Env::new(std::env::temp_dir()).expect("the temporary folder is absolute")
}

fn print(agents: &[AgentStatusDto], json: bool) {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(agents).expect("agent statuses serialize")
        );
        return;
    }
    for agent in agents {
        println!("{}", line(agent));
    }
}

/// `Name: status (version, source); next step`, one agent per line.
fn line(agent: &AgentStatusDto) -> String {
    let status = serde_json::to_value(agent.status)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string));
    let mut text = format!("{}: {}", agent.name, status.unwrap_or_default());
    let found: Vec<&str> = [&agent.version, &agent.source]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect();
    if !found.is_empty() {
        text.push_str(&format!(" ({})", found.join(", ")));
    }
    if let Some(details) = &agent.opencode {
        if !details.checked {
            text.push_str(
                "; use --opencode-details to check saved connections and the default model",
            );
        }
        if let Some(count) = details.saved_connections {
            text.push_str(&format!("; saved provider connections: {count}"));
        }
        if let Some(model) = &details.default_model {
            text.push_str(&format!("; default model: {model}"));
        }
    }
    match (agent.status, &agent.problem) {
        (_, Some(problem)) => text.push_str(&format!("; {}: {}", problem.code, problem.message)),
        (Status::Missing, None) => text.push_str(&format!("; install: {}", agent.install_url)),
        (Status::NotSignedIn, None) => {
            text.push_str(&format!("; sign in: {}", agent.login_hint.text))
        }
        _ => {}
    }
    text.replace('\n', " ")
}
