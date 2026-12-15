use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use oah_core::paths::Env;
use oah_core::saved_runs::{WAIT_LIMIT, wait};
use std::process::ExitCode;
use std::time::{Duration, Instant};

pub fn command() -> Command {
    Command::new("wait")
        .about("wait up to 9 minutes for a background run; call it again if needed")
        .args_override_self(true)
        .arg(Arg::new("run_id").required(true))
        .arg(
            Arg::new("timeout-seconds")
                .long("timeout-seconds")
                .allow_negative_numbers(true)
                .value_parser(value_parser!(f64))
                .default_value("540")
                .help("wait at most this long (at most 540 s)"),
        )
        .arg(
            Arg::new("json")
                .long("json")
                .action(ArgAction::SetTrue)
                .help("print the run record as JSON"),
        )
}

pub fn run(args: &ArgMatches, entered: Instant) -> ExitCode {
    let seconds = *args.get_one::<f64>("timeout-seconds").expect("default");
    let deadline =
        entered + Duration::from_secs_f64(seconds.max(0.0).min(WAIT_LIMIT.as_secs_f64()));
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(69);
        }
    };
    let id = args.get_one::<String>("run_id").expect("required");
    let report = wait(&env, id, deadline, args.get_flag("json"));
    print!("{}", report.stdout);
    eprint!("{}", report.stderr);
    ExitCode::from(report.exit_code)
}
