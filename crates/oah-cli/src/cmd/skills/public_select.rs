use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::SystemTime;

use clap::{Arg, ArgAction, Command, value_parser};
use oah_core::paths::Env;
use oah_core::skills::task_selection;

use super::public::{emit, toolkit_context};
use crate::cmd::{ENVIRONMENT, REFUSED, USAGE, capabilities::redact, status::comparison_time};

fn command() -> Command {
    Command::new("select")
        .bin_name("oah skills select")
        .about("Choose reviewed skills for a need of a task without a design (lead only)")
        .infer_long_args(true)
        .args_override_self(true)
        .arg(
            Arg::new("needs")
                .long("needs")
                .value_name("FILE")
                .required(true)
                .value_parser(value_parser!(PathBuf))
                .help("The needs file from oah skills find --task"),
        )
        .arg(
            Arg::new("need")
                .long("need")
                .value_name("ID")
                .help("The need ID when the file holds several"),
        )
        .arg(
            Arg::new("review")
                .long("review")
                .value_name("ID")
                .required(true)
                .action(ArgAction::Append)
                .help("A stored review ID (repeatable)"),
        )
        .arg(
            Arg::new("out")
                .long("out")
                .value_name("FILE")
                .value_parser(value_parser!(PathBuf))
                .help("Also write the stored selection to this file"),
        )
        .arg(
            Arg::new("json")
                .long("json")
                .action(ArgAction::SetTrue)
                .help("Print machine-readable JSON"),
        )
}

pub(super) fn help() -> ExitCode {
    run(&["--help".into()])
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    let matches = match command()
        .try_get_matches_from(std::iter::once(OsString::from("select")).chain(args.iter().cloned()))
    {
        Ok(matches) => matches,
        Err(error) => {
            let status = if error.use_stderr() { USAGE } else { 0 };
            let _ = error.print();
            return ExitCode::from(status);
        }
    };
    if std::env::var_os("OAH_WORKER").is_some_and(|value| value == "1") {
        return failure(
            REFUSED,
            "OAH_SKILLS_WORKER_REFUSED: dispatched workers do not run oah skills select; nothing was searched, fetched or read. Skills reach a worker only through its run's managed bundle (oah skills read --run RUN --item N)",
        );
    }
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => return failure(ENVIRONMENT, error),
    };
    let (project, state, _) = match toolkit_context(&env) {
        Ok(context) => context,
        Err(error) => return failure(ENVIRONMENT, redact(&env, error)),
    };
    let state = env.cwd().join(state);
    let needs = matches
        .get_one::<PathBuf>("needs")
        .expect("required needs path");
    let review_ids: Vec<_> = matches
        .get_many::<String>("review")
        .expect("required review IDs")
        .cloned()
        .collect();
    let (task, _, record) = match task_selection::select_file(
        &env,
        &project,
        &state,
        needs,
        matches.get_one::<String>("need").map(String::as_str),
        &review_ids,
        &comparison_time(SystemTime::now()),
    ) {
        Ok(selection) => selection,
        Err(error) => {
            return failure(
                if error.is_environment() {
                    ENVIRONMENT
                } else {
                    REFUSED
                },
                redact(&env, error.to_string()),
            );
        }
    };
    if let Some(out) = matches.get_one::<PathBuf>("out")
        && let Err(error) = record.write_output(&state, &env.cwd().join(out))
    {
        return failure(
            if error.is_environment() {
                ENVIRONMENT
            } else {
                REFUSED
            },
            redact(&env, error.to_string()),
        );
    }
    let text = if matches.get_flag("json") {
        format!(
            "{}\n",
            serde_json::to_string_pretty(&record).expect("selection is serializable")
        )
    } else {
        format!(
            "OAH_SKILL_SELECTED {} task={task} need={} reviews={}\n",
            record.id(),
            &record.need_id()[7..19],
            record.review_ids().len(),
        )
    };
    emit(io::stdout(), &text);
    ExitCode::SUCCESS
}

fn failure(code: u8, error: impl std::fmt::Display) -> ExitCode {
    emit(io::stderr(), &format!("{error}\n"));
    ExitCode::from(code)
}
