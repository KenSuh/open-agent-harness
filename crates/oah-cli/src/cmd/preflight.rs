use std::path::Path;
use std::process::ExitCode;

use clap::{Arg, ArgAction, ArgMatches, Command};
use oah_core::app::Session;
use oah_core::paths::{Env, PathsErrorKind, ProjectKind, locate_project};
use oah_core::preflight::{self, Settings};
use oah_core::tasks::{CancelToken, NoProgress};

pub fn command() -> Command {
    Command::new("preflight")
        .about("check that the base, the tree and the leases are safe to start on")
        .infer_long_args(true)
        .args_override_self(true)
        .arg(
            Arg::new("task")
                .long("task")
                .value_name("TASK")
                .help("also check this task's packet and use its Scope"),
        )
        .arg(
            Arg::new("touch")
                .long("touch")
                .value_name("PATH")
                .num_args(1..)
                .allow_negative_numbers(true)
                .action(ArgAction::Append)
                .help("paths you plan to change"),
        )
        .arg(
            Arg::new("offline")
                .long("offline")
                .action(ArgAction::SetTrue)
                .help("do not fetch; compare with the last fetched state"),
        )
}

pub fn run(args: &ArgMatches) -> ExitCode {
    let result = execute(args);
    match result {
        Ok(report) => {
            print!("{}", platform_text(report.render()));
            ExitCode::from(report.exit_code())
        }
        Err((code, error)) => {
            eprint!("{}", platform_text(format!("{error}\n")));
            ExitCode::from(code)
        }
    }
}

fn execute(args: &ArgMatches) -> Result<preflight::Report, (u8, String)> {
    let environment = |error| (super::ENVIRONMENT, error);
    let env = Env::from_process().map_err(|error| environment(error.to_string()))?;
    let not_repo = || {
        environment(format!(
            "OAH_NOT_A_REPO: {} is not inside a git repository",
            env.cwd().display()
        ))
    };
    let project = locate_project(&env, env.cwd()).map_err(|error| match error.kind() {
        PathsErrorKind::GitMissing => {
            environment("OAH_GIT_MISSING: git was not found on PATH".into())
        }
        PathsErrorKind::GitProbeFailed => not_repo(),
        _ => environment(error.to_string()),
    })?;
    let ProjectKind::Git { common_dir } = project.kind else {
        return Err(not_repo());
    };
    let settings = Settings::load(&project.root).map_err(|error| environment(error.to_string()))?;
    let state = env
        .var("OAH_STATE_DIR")
        .filter(|path| !path.is_empty())
        .map_or_else(
            || common_dir.join("oah"),
            |path| env.cwd().join(Path::new(path)),
        );
    let session = Session::new(env);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let task = args.get_one::<String>("task").map(String::as_str);
    let touch = args
        .get_many::<String>("touch")
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect::<Vec<_>>();
    preflight::run_checks(
        &ctx,
        &project.root,
        &state,
        task,
        &touch,
        args.get_flag("offline"),
        &settings,
    )
    .map_err(|error| (super::USAGE, error.to_string()))
}

fn platform_text(text: String) -> String {
    if cfg!(windows) {
        text.replace('\n', "\r\n")
    } else {
        text
    }
}
