use clap::{Arg, ArgMatches, Command};
use std::ffi::OsString;
use std::process::ExitCode;
use std::time::Instant;

fn parse(args: &[OsString]) -> Result<ArgMatches, clap::Error> {
    Command::new("worker-run")
        .bin_name("oah worker-run")
        .about("Run a queued Orca worker")
        .args_override_self(true)
        .arg(Arg::new("run_id").required(true))
        .arg(
            Arg::new("stage")
                .long("stage")
                .required(true)
                .value_parser(["initial", "review", "correction"]),
        )
        .try_get_matches_from(args)
}

pub fn dispatch(args: &[OsString], entered: Instant) -> Option<ExitCode> {
    if args.first().is_none_or(|arg| arg != "worker-run") {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        let parsed = parse(args).ok()?;
        let env = oah_core::paths::Env::from_process().ok()?;
        oah_core::worker_run::run(
            &env,
            parsed.get_one::<String>("run_id").expect("required"),
            parsed.get_one::<String>("stage").expect("required"),
            entered,
        )
        .map(ExitCode::from)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = entered;
        None
    }
}

pub fn unsupported(args: &[OsString]) -> ExitCode {
    if let Err(error) = parse(args) {
        let code = if error.use_stderr() { 2 } else { 0 };
        let _ = error.print();
        return ExitCode::from(code);
    }
    eprintln!(
        "OAH_WORKER_COMPAT_REQUIRED: this run needs the source worker; configure OPEN_AGENT_HARNESS_PYTHON"
    );
    ExitCode::from(69)
}
