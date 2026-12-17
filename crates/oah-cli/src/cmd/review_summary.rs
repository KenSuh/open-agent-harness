use std::ffi::OsString;
use std::process::ExitCode;

use clap::{Arg, ArgAction, Command};
use oah_core::{paths::Env, review_records::summary};
use serde_json::json;

fn command() -> Command {
    Command::new("summary")
        .about("print a PR-ready block from the task's review receipts")
        .arg(
            Arg::new("task")
                .long("task")
                .value_name("TASK")
                .required(true)
                .help("the task whose receipts are summarized"),
        )
        .arg(
            Arg::new("json")
                .long("json")
                .action(ArgAction::SetTrue)
                .help("print the summary as JSON (with the block as markdown)"),
        )
}

pub fn group() -> Command {
    Command::new("review")
        .about("run one Codex review round of a task's committed work and record its receipt")
        .subcommand(command())
        .after_help("Review round options: --task TASK --base BASE --extra-round --extra-attempt\n                      --decision TEXT --tier TIER --timeout-seconds SECONDS --json")
        .arg_required_else_help(true)
}

pub fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    let matches = match args {
        [review, summary, rest @ ..] if review == "review" && summary == "summary" => command()
            .bin_name("oah review summary")
            .try_get_matches_from(
                std::iter::once(OsString::from("summary")).chain(rest.iter().cloned()),
            ),
        [help, review, summary] if help == "help" && review == "review" && summary == "summary" => {
            command()
                .bin_name("oah review summary")
                .try_get_matches_from(["summary", "--help"])
        }
        [first, second]
            if (first == "review" && (second == "--help" || second == "-h"))
                || (first == "help" && second == "review") =>
        {
            group()
                .bin_name("oah review")
                .try_get_matches_from(["review", "--help"])
        }
        _ => return None,
    };
    let matches = match matches {
        Ok(matches) => matches,
        Err(error) => {
            let _ = error.print();
            return Some(ExitCode::from(error.exit_code() as u8));
        }
    };
    let task = matches.get_one::<String>("task").expect("required by cli");
    let as_json = matches.get_flag("json");
    let result = Env::from_process()
        .map_err(summary::Error::paths)
        .and_then(|env| summary::build(&env, task));
    Some(match result {
        Ok(report) => {
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).expect("summary JSON")
                );
            } else {
                print!("{}", report["markdown"].as_str().expect("summary markdown"));
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            let message = format!("{}: {}", error.code, error.message);
            eprintln!("{message}");
            if as_json {
                let data = json!({"code": error.code, "exit_code": error.exit, "message": message});
                println!(
                    "{}",
                    serde_json::to_string_pretty(&data).expect("error JSON")
                );
            }
            ExitCode::from(error.exit)
        }
    })
}
