use super::{eprint_platform, print_platform};
use oah_core::{eval, paths::Env};
use std::{ffi::OsString, path::PathBuf, process::ExitCode};

const USAGE: &str = "usage: oah eval grade [-h] --oracle ORACLE [--verdicts VERDICTS] run_dir";

fn usage(message: &str) -> ExitCode {
    eprint_platform(format!("{USAGE}\noah eval grade: error: {message}\n"));
    ExitCode::from(2)
}

fn positional(arg: &str) -> bool {
    !arg.starts_with('-') || arg == "-" || arg.parse::<f64>().is_ok()
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    let (mut path, mut oracles, mut verdicts) = (None, Vec::new(), None);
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
            print_platform(format!(
                "{USAGE}\n\npositional arguments:\n  run_dir              the run folder that oah eval run printed\n\noptions:\n  -h, --help           show this help message and exit\n  --oracle ORACLE      an oracle file; repeat for each case\n  --verdicts VERDICTS  a human verdict file for unmatched findings (see\n                       docs/eval.md)\n"
            ));
            return ExitCode::SUCCESS;
        }
        let (key, attached) = arg
            .split_once('=')
            .map_or((arg, None), |(key, value)| (key, Some(value)));
        let option = (!after_sep && key.starts_with("--") && key.len() > 2)
            .then(|| {
                ["--oracle", "--verdicts"]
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
            if option == "--oracle" {
                oracles.push(PathBuf::from(value));
            } else {
                verdicts = (!value.is_empty()).then(|| PathBuf::from(value));
            }
        } else if path.is_none() && (after_sep || positional(arg)) {
            path = Some(arg);
        } else {
            extra.push(arg);
        }
    }
    match (path, oracles.is_empty()) {
        (None, true) => return usage("the following arguments are required: run_dir, --oracle"),
        (None, false) => return usage("the following arguments are required: run_dir"),
        (Some(_), true) => return usage("the following arguments are required: --oracle"),
        _ => {}
    }
    if !extra.is_empty() {
        eprint_platform(format!(
            "usage: oah [-h] [--version] <command> ...\noah: error: unrecognized arguments: {}\n",
            extra.join(" ")
        ));
        return ExitCode::from(2);
    }
    let path = path.expect("run directory is required");
    let result = Env::from_process()
        .map_err(|error| eval::Failure::environment(error.to_string()))
        .and_then(|env| eval::grade_run(&env, path.as_ref(), &oracles, verdicts.as_deref()));
    match result {
        Ok((rendered, output)) => {
            print_platform(format!(
                "{rendered}OAH_EVAL_GRADED file={}\nNext: oah eval report {path}\n",
                output.display()
            ));
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprint_platform(format!("{}\n", eval::redact(&error.to_string())));
            ExitCode::from(error.exit)
        }
    }
}
