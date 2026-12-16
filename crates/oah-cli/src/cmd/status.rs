// status 명령: 읽기 전용으로 리스 상태를 조회해 표준 출력과 오류를 분리한다.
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
        .infer_long_args(true)
        .args_override_self(true)
        .arg(
            Arg::new("json")
                .long("json")
                .action(ArgAction::SetTrue)
                .help("Print one JSON value"),
        )
}

pub fn reject_separator() -> ExitCode {
    diagnostic(
        "usage: oah [-h] [--version] <command> ...\noah: error: unrecognized arguments: --\n",
    );
    ExitCode::from(super::USAGE)
}

pub fn print_parser_message(error: &clap::Error) {
    let message = error.to_string();
    if error.use_stderr() {
        diagnostic(&message);
    } else {
        write_message(io::stdout(), &message);
    }
}

fn diagnostic(message: &str) {
    write_message(io::stderr(), message);
}

fn write_message(mut stream: impl io::Write, message: &str) {
    if cfg!(windows) {
        let _ = stream.write_all(message.replace('\n', "\r\n").as_bytes());
    } else {
        let _ = stream.write_all(message.as_bytes());
    }
}

pub fn run(matches: &ArgMatches) -> ExitCode {
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            diagnostic(&format!("{error}\n"));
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
        diagnostic("OAH_STATE_UNSUPPORTED: lease status cannot represent this state\n");
        return ExitCode::from(super::ENVIRONMENT);
    };
    if !output.stderr.is_empty() {
        eprint!("{}", output.stderr);
    }
    if output.code == 0
        && let Err(error) = output.write_stdout(&mut io::stdout().lock())
    {
        diagnostic(&format!(
            "OAH_OUTPUT_IO: cannot write lease status: {error}\n"
        ));
        return ExitCode::from(super::ENVIRONMENT);
    }
    ExitCode::from(output.code)
}

pub(super) fn comparison_time(time: SystemTime) -> String {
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
