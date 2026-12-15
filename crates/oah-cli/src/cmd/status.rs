use clap::{Arg, ArgAction, ArgMatches, Command};
use oah_core::dto::rfc3339_utc;
use oah_core::lease_document::lease_status_call;
use oah_core::paths::Env;
use std::io;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn command() -> Command {
    Command::new("status")
        .about("Show active and stale leases (reads only)")
        .args_override_self(true)
        .arg(
            Arg::new("json")
                .long("json")
                .action(ArgAction::SetTrue)
                .help("Print one JSON value"),
        )
}

pub fn run(matches: &ArgMatches) -> ExitCode {
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(super::ENVIRONMENT);
        }
    };
    let output = lease_status_call(
        &env,
        || comparison_time(SystemTime::now()),
        matches.get_flag("json"),
        |common_dir, state, document, entry| {
            let (verdict, reason) = entry.design_judgment(&env, common_dir, state, document);
            (verdict.into(), reason)
        },
    );
    let Some(output) = output else {
        eprintln!("OAH_STATE_UNSUPPORTED: lease status cannot represent this state");
        return ExitCode::from(super::ENVIRONMENT);
    };
    if !output.stderr.is_empty() {
        eprint!("{}", output.stderr);
    }
    if output.code == 0
        && let Err(error) = output.write_stdout(&mut io::stdout().lock())
    {
        eprintln!("OAH_OUTPUT_IO: cannot write lease status: {error}");
        return ExitCode::from(super::ENVIRONMENT);
    }
    ExitCode::from(output.code)
}

fn comparison_time(time: SystemTime) -> String {
    let micros = time
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_micros();
    let stamp = rfc3339_utc(time);
    let seconds = stamp.strip_suffix('Z').expect("UTC timestamp");
    format!("{seconds}.{micros:06}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn comparison_time_truncates_to_microseconds() {
        let time = UNIX_EPOCH + Duration::new(86_400, 123_456_999);
        assert_eq!(comparison_time(time), "1970-01-02T00:00:00.123456Z");
    }
}
