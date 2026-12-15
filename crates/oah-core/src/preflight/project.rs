use std::ffi::OsStr;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::app::Ctx;
use crate::intent::{python_repr, python_space};
use crate::proc::resolve::{Resolution, Rule, resolve};
use crate::proc::tree::{TreeError, TreeRun, run_tree};

use super::{Check, CheckLevel, Settings, timeout_duration};

const OUTPUT_LIMIT: usize = 1024 * 1024;

pub(super) fn check(
    ctx: &Ctx<'_>,
    root: &Path,
    settings: &Settings,
    not_proven: &mut Vec<String>,
) -> Check {
    if settings.checks.is_empty() {
        not_proven.push("project-specific rules: none are configured in [preflight].checks".into());
        return Check::new("project", CheckLevel::Info, "no project checks configured");
    }
    let environment = ctx
        .env
        .vars()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect::<Vec<_>>();
    let timeout = timeout_duration(settings.check_timeout);
    for argv in &settings.checks {
        let program = argv[0].as_str();
        let shown = argv.join(" ");
        let abort = |message: String| Check::new("project", CheckLevel::Abort, message);
        let explicit = program.contains(['/', '\\']);
        let command = if explicit {
            vec![root.join(program).into_os_string()]
        } else {
            match resolve(ctx.env, program, Rule::host()) {
                Resolution::Found(resolved) => resolved.argv,
                Resolution::Missing => {
                    return abort(format!(
                        "{program} was not found on PATH (check: {shown}); install it or fix [preflight].checks"
                    ));
                }
                Resolution::UnsupportedShim { path, reason } => {
                    return abort(batch_error(&path.to_string_lossy(), &reason));
                }
            }
        };
        let binary = command[0].to_string_lossy();
        let spelling = if explicit { program } else { &binary };
        if [".cmd", ".bat"]
            .iter()
            .any(|suffix| binary.to_ascii_lowercase().ends_with(suffix))
        {
            return abort(format!(
                "could not run {shown}: {}",
                batch_error(spelling, "batch files are never launched directly")
            ));
        }
        let timed_out = || {
            abort(format!(
                "{shown} did not finish within {} s",
                general_seconds(settings.check_timeout)
            ))
        };
        if Instant::now().checked_add(timeout).is_none() {
            return abort(format!(
                "could not run {shown}: the project check timeout exceeds the supported duration"
            ));
        }
        let args: Vec<&OsStr> = command[1..]
            .iter()
            .map(|arg| arg.as_os_str())
            .chain(argv[1..].iter().map(OsStr::new))
            .collect();
        let run = TreeRun {
            program: Path::new(&command[0]),
            args: &args,
            env: &environment,
            cwd: root,
            deadline: timeout,
            stdout_limit: OUTPUT_LIMIT,
            stderr_limit: OUTPUT_LIMIT,
            grace: Duration::ZERO,
        };
        let output = match run_tree(&run, ctx.cancel) {
            Ok(output) => output,
            Err(TreeError::Timeout) => return timed_out(),
            Err(error) => {
                let reason = match error {
                    TreeError::Spawn(error) | TreeError::Wait(error) => {
                        launch_error(&error, spelling)
                    }
                    TreeError::NotAbsolute => "the executable path is not absolute".into(),
                    TreeError::Cancelled => "the project check was cancelled".into(),
                    TreeError::TooLarge => "the project check printed more than expected".into(),
                    TreeError::Timeout => unreachable!("timeout has its own diagnostic"),
                };
                return abort(format!("could not run {shown}: {reason}"));
            }
        };
        if !output.status.success() {
            let code = output.status.code().unwrap_or_else(|| {
                #[cfg(unix)]
                {
                    use std::os::unix::process::ExitStatusExt;
                    -output.status.signal().unwrap_or_default()
                }
                #[cfg(not(unix))]
                {
                    -1
                }
            });
            let code = if cfg!(windows) {
                i64::from(code.cast_unsigned())
            } else {
                i64::from(code)
            };
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
            .replace("\r\n", "\n");
            let lines = combined
                .trim_matches(python_space)
                .split_terminator([
                    '\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}',
                    '\u{2029}',
                ])
                .collect::<Vec<_>>();
            let mut check = abort(format!("{shown} failed (exit {code}); fix what it reports"));
            check.details = lines[lines.len().saturating_sub(5)..]
                .iter()
                .map(|line| (*line).to_owned())
                .collect();
            return check;
        }
    }
    Check::new(
        "project",
        CheckLevel::Ok,
        format!("{} project check(s) passed", settings.checks.len()),
    )
}

fn batch_error(path: &str, reason: &str) -> String {
    format!(
        "OAH_UNSUPPORTED_BATCH_SHIM: {path}: {reason}. Install the tool's native executable, or configure an explicit command such as [\"node.exe\", \"<path to the script>\"] in .oah/config.toml."
    )
}

fn launch_error(error: &std::io::Error, spelling: &str) -> String {
    let Some(code) = error.raw_os_error() else {
        return error.to_string();
    };
    let raw = error.to_string();
    let message = raw
        .rsplit_once(" (os error ")
        .map_or(raw.as_str(), |(message, _)| message);
    if cfg!(windows) {
        format!(
            "[WinError {code}] {}",
            message.trim_end_matches(['.', '\r', '\n', ' '])
        )
    } else {
        format!("[Errno {code}] {message}: {}", python_repr(spelling))
    }
}

pub(super) fn general_seconds(seconds: f64) -> String {
    let scientific = format!("{seconds:.5e}");
    let Some((mantissa, exponent)) = scientific.split_once('e') else {
        return seconds.to_string();
    };
    let exponent: i32 = exponent
        .parse()
        .expect("float formatter emits a numeric exponent");
    if (-4..6).contains(&exponent) {
        let places = (5 - exponent) as usize;
        let decimal = format!("{seconds:.places$}");
        if places == 0 {
            decimal
        } else {
            decimal.trim_end_matches('0').trim_end_matches('.').into()
        }
    } else {
        let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
        format!("{mantissa}e{exponent:+03}")
    }
}
