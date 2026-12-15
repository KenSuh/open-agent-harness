use super::{eprint_platform, print_platform};
use oah_core::{eval, paths::Env};
use std::{ffi::OsString, path::PathBuf, process::ExitCode};

const USAGE: &str = "usage: oah eval prereg [-h] --oracle ORACLE --out OUT plan";

fn usage(message: &str) -> ExitCode {
    eprint_platform(format!("{USAGE}\noah eval prereg: error: {message}\n"));
    ExitCode::from(2)
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    let (mut plan, mut out, mut oracles) = (None, None, Vec::new());
    let mut extra = Vec::new();
    let mut positional = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let Some(arg) = arg.to_str() else {
            return usage("arguments must be valid UTF-8");
        };
        if !positional && arg == "--" {
            positional = true;
            continue;
        }
        if !positional && matches!(arg, "-h" | "--help" | "--hel" | "--he" | "--h") {
            print_platform(format!(
                "{USAGE}\n\npositional arguments:\n  plan             the evaluation plan (.toml)\n\noptions:\n  -h, --help       show this help message and exit\n  --oracle ORACLE  an oracle file, outside every case folder; repeat for each\n                   case\n  --out OUT        the preregistration .json to write (and .json.sha256)\n"
            ));
            return ExitCode::SUCCESS;
        }
        let (option, attached) = arg
            .split_once('=')
            .map_or((arg, None), |(key, value)| (key, Some(value)));
        if !positional
            && matches!(
                option,
                "--o" | "--or" | "--ora" | "--orac" | "--oracl" | "--oracle" | "--ou" | "--out"
            )
        {
            if option == "--o" {
                return usage(&format!(
                    "ambiguous option: {arg} could match --oracle, --out"
                ));
            }
            let output = matches!(option, "--ou" | "--out");
            let name = if output { "--out" } else { "--oracle" };
            let value = attached.or_else(|| {
                args.next().and_then(|next| next.to_str()).filter(|next| {
                    !next.starts_with('-') || *next == "-" || next.parse::<f64>().is_ok()
                })
            });
            let Some(value) = value else {
                return usage(&format!("argument {name}: expected one argument"));
            };
            if output {
                out = Some(value);
            } else {
                oracles.push(PathBuf::from(value));
            }
        } else if (positional || !arg.starts_with('-') || arg == "-" || arg.parse::<f64>().is_ok())
            && plan.is_none()
        {
            plan = Some(PathBuf::from(arg));
        } else {
            extra.push(arg);
        }
    }
    let missing: Vec<_> = [
        (plan.is_none(), "plan"),
        (oracles.is_empty(), "--oracle"),
        (out.is_none(), "--out"),
    ]
    .into_iter()
    .filter_map(|(missing, name)| missing.then_some(name))
    .collect();
    if !missing.is_empty() {
        return usage(&format!(
            "the following arguments are required: {}",
            missing.join(", ")
        ));
    }
    if !extra.is_empty() {
        return usage(&format!("unrecognized arguments: {}", extra.join(" ")));
    }
    let (Some(plan), Some(out)) = (plan, out) else {
        unreachable!("required arguments were checked")
    };
    let result = Env::from_process()
        .map_err(|error| eval::Failure::environment(error.to_string()))
        .and_then(|env| eval::preregister(&env, &plan, &oracles, out.as_ref()));
    match result {
        Ok((digest, path)) => {
            print_platform(format!(
                "OAH_EVAL_PREREG_WRITTEN sha256={digest} file={}\nRecord this hash somewhere the agents cannot change. Next: oah eval run {out}\n",
                path.display()
            ));
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprint_platform(format!("{}\n", eval::redact(&error.to_string())));
            ExitCode::from(error.exit)
        }
    }
}
