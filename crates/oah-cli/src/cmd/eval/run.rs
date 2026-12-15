use super::{eprint_platform, print_platform};
use oah_core::{eval, paths::Env};
use std::{ffi::OsString, path::Path, process::ExitCode};

const USAGE: &str = "usage: oah eval run [-h] [--expect-sha256 EXPECT_SHA256] [--runs-dir RUNS_DIR]\n                    [--timeout-seconds TIMEOUT_SECONDS]\n                    source";
const HELP: &str = "\n\npositional arguments:\n  source                a preregistration .json, or a plan .toml (holdout\n                        cases need a .json)\n\noptions:\n  -h, --help            show this help message and exit\n  --expect-sha256 EXPECT_SHA256\n                        the preregistration hash you recorded; default: the\n                        .sha256 file\n  --runs-dir RUNS_DIR   where run folders go (default: <oah state>/eval/runs)\n  --timeout-seconds TIMEOUT_SECONDS\n                        per-variant time limit when the plan sets none\n";

fn usage(message: &str) -> ExitCode {
    eprint_platform(format!("{USAGE}\noah eval run: error: {message}\n"));
    ExitCode::from(2)
}

fn positional(arg: &str) -> bool {
    if !arg.starts_with('-') || arg == "-" {
        return true;
    }
    let number = &arg[1..];
    number.bytes().any(|b| b.is_ascii_digit())
        && number.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && number.matches('.').count() <= 1
}

pub(super) fn command(args: &[OsString]) -> ExitCode {
    let (mut source, mut expected, mut runs_dir, mut timeout) = (None, None, None, None);
    let (mut after_sep, mut extra) = (false, Vec::new());
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let Some(arg) = arg.to_str() else {
            return usage("arguments must be valid UTF-8");
        };
        if !after_sep && arg == "--" {
            after_sep = true;
            continue;
        }
        if !after_sep && matches!(arg, "-h" | "--h" | "--he" | "--hel" | "--help") {
            print_platform(format!("{USAGE}{HELP}"));
            return ExitCode::SUCCESS;
        }
        let (key, attached) = arg
            .split_once('=')
            .map_or((arg, None), |(key, value)| (key, Some(value)));
        let option = (!after_sep && key.starts_with("--") && key.len() > 2)
            .then(|| {
                ["--expect-sha256", "--runs-dir", "--timeout-seconds"]
                    .into_iter()
                    .find(|name| name.starts_with(key))
            })
            .flatten();
        if let Some(option) = option {
            let value = attached.or_else(|| {
                args.next()
                    .and_then(|arg| arg.to_str())
                    .filter(|arg| positional(arg))
            });
            let Some(value) = value else {
                return usage(&format!("argument {option}: expected one argument"));
            };
            match option {
                "--expect-sha256" => expected = Some(value),
                "--runs-dir" => runs_dir = (!value.is_empty()).then(|| Path::new(value)),
                _ => match value.trim().parse::<f64>() {
                    Ok(value) => timeout = Some(value),
                    Err(_) => {
                        return usage(&format!(
                            "argument {option}: invalid float value: {}",
                            oah_core::intent::python_repr(value)
                        ));
                    }
                },
            }
        } else if source.is_none() && (after_sep || positional(arg)) {
            source = Some(Path::new(arg));
        } else {
            extra.push(arg);
        }
    }
    let Some(source) = source else {
        return usage("the following arguments are required: source");
    };
    if !extra.is_empty() {
        eprint_platform(format!(
            "usage: oah [-h] [--version] <command> ...\noah: error: unrecognized arguments: {}\n",
            extra.join(" ")
        ));
        return ExitCode::from(2);
    }
    let result = Env::from_process()
        .map_err(|error| eval::Failure::environment(error.to_string()))
        .and_then(|env| eval::run_eval(&env, source, expected, runs_dir, timeout));
    match result {
        Ok(rendered) => {
            print_platform(rendered);
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprint_platform(format!("{}\n", eval::redact(&error.to_string())));
            ExitCode::from(error.exit)
        }
    }
}
