use clap::{Arg, ArgGroup, ArgMatches, Command, value_parser};
use oah_core::intent::read::{self, ReadError, Target};
use oah_core::paths::Env;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

const HELP: &str = "usage: oah intent [-h] <action> ...

positional arguments:
  <action>
    show      print the intent's identity and binding state
    check     fail unless the intent is accepted, unchanged in identity and
              current

options:
  -h, --help  show this help message and exit
";

const ACTION_HELP: &str = "
positional arguments:
  task         the task whose packet to read

options:
  -h, --help   show this help message and exit
  --file FILE  read this packet file instead
";

pub fn command() -> Command {
    let action = |name: &'static str, about| {
        let usage = format!("oah intent {name} [-h] (--file FILE | task)");
        Command::new(name)
            .about(about)
            .infer_long_args(true)
            .allow_negative_numbers(true)
            .args_override_self(true)
            .override_help(platform_text(&format!("usage: {usage}\n{ACTION_HELP}")))
            .override_usage(usage)
            .arg(Arg::new("task").value_name("task"))
            .arg(
                Arg::new("file")
                    .long("file")
                    .value_name("FILE")
                    .value_parser(value_parser!(PathBuf)),
            )
            .group(
                ArgGroup::new("target")
                    .args(["task", "file"])
                    .required(true),
            )
    };
    Command::new("intent")
        .about("show or check a task's intent and its binding state")
        .infer_long_args(true)
        .disable_help_subcommand(true)
        .subcommand_required(true)
        .override_help(platform_text(HELP))
        .override_usage("oah intent [-h] <action> ...")
        .subcommand(action(
            "show",
            "print the intent's identity and binding state",
        ))
        .subcommand(action(
            "check",
            "fail unless the intent is accepted, unchanged in identity and current",
        ))
}

pub fn run(matches: &ArgMatches) -> ExitCode {
    let Some((action, args)) = matches.subcommand() else {
        return ExitCode::from(super::USAGE);
    };
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => return diagnostic(&error.to_string(), super::ENVIRONMENT),
    };
    let target = match args.get_one::<PathBuf>("file") {
        Some(path) => Target::File(path),
        None => Target::Task(
            args.get_one::<String>("task")
                .expect("one Intent target is required"),
        ),
    };
    match read::run(&env, target, action == "check") {
        Ok((stdout, ok)) => {
            let mut out = io::stdout().lock();
            if let Err(error) = out
                .write_all(platform_text(&stdout).as_bytes())
                .and_then(|()| out.flush())
            {
                return diagnostic(
                    &format!("OAH_OUTPUT_IO: cannot write intent: {error}"),
                    super::ENVIRONMENT,
                );
            }
            ExitCode::from(u8::from(!ok))
        }
        Err(ReadError::Target(problem)) => diagnostic(&problem.to_string(), super::REFUSED),
        Err(ReadError::Environment(message)) => diagnostic(&message, super::ENVIRONMENT),
    }
}

fn diagnostic(message: &str, status: u8) -> ExitCode {
    let _ = io::stderr().write_all(platform_text(&format!("{message}\n")).as_bytes());
    ExitCode::from(status)
}

fn platform_text(text: &str) -> String {
    if cfg!(windows) {
        text.replace('\n', "\r\n")
    } else {
        text.to_owned()
    }
}
