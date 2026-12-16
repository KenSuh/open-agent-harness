use std::ffi::OsString;
use std::io;
use std::process::ExitCode;
use std::sync::LazyLock;

use fancy_regex::Regex;
use oah_core::{intent::python_repr, lease_document::read_task_design, paths::Env};

const USAGE: &str = "usage: oah design task [-h] [--json] [--check] [--run RUN]
                       [--evidence-plan EVIDENCE_PLAN] [--blob BLOB]
                       [--offset OFFSET] [--length LENGTH]
                       [--transport-cleanup] [--expect-origin EXPECT_ORIGIN]
                       [--expect-record EXPECT_RECORD]
                       [--expect-task-basis EXPECT_TASK_BASIS]
                       [--settle {failed,aborted}] [--retain] [--gate-history]
                       [--page PAGE] [--restore-gate-history PAGE]
                       [--expect-current EXPECT_CURRENT]
                       task";
const HELP: &str = "
positional arguments:
  task

options:
  -h, --help            show this help message and exit
  --json                print the state and the design text as JSON
  --check               exit 1 unless the task's design permits work
  --run RUN             one run of the task: its design transport origin,
                        history and the actions it is eligible for (reads
                        only, unless --transport-cleanup)
  --evidence-plan EVIDENCE_PLAN
                        with --run: the run's read plan (its manifest sha256
                        hex)
  --blob BLOB           with --run and --evidence-plan: print one exact chunk
                        of this DATA file as ReadChunkV1 JSON (reads only)
  --offset OFFSET       the chunk's byte offset (default 0)
  --length LENGTH       the chunk's byte length (at most 32768)
  --transport-cleanup   with --run: remove the run's exact unchanged design
                        data, or with --retain record it as retained; needs
                        the exact --expect-* values a --run readout prints
  --expect-origin EXPECT_ORIGIN
                        the origin sha256 the readout printed
  --expect-record EXPECT_RECORD
                        the latest record SEQUENCE:DIGEST the readout printed
  --expect-task-basis EXPECT_TASK_BASIS
                        the task basis digest the readout printed
  --settle {failed,aborted}
                        how a run without a recorded exit is settled (needs a
                        qualified changed-boot profile)
  --retain              acknowledge the data as retained instead of removing
                        it
  --gate-history        the task's gate evidence history: the live recent
                        page, or one archive page (reads only)
  --page PAGE           with --gate-history: an archive page's sha256 hex
  --restore-gate-history PAGE
                        rebuild a lost or damaged live gate binding file from
                        this exact archive page
  --expect-current EXPECT_CURRENT
                        with --restore-gate-history: the live file's sha256
                        hex now, or 'absent'\n";

pub(super) enum Route {
    Help,
    Legacy,
    Usage(String),
    Unknown(Vec<String>),
    Read {
        name: String,
        json: bool,
        check: bool,
    },
}

const OPTIONS: &[&str] = &[
    "--help",
    "--json",
    "--check",
    "--run",
    "--evidence-plan",
    "--blob",
    "--offset",
    "--length",
    "--transport-cleanup",
    "--expect-origin",
    "--expect-record",
    "--expect-task-basis",
    "--settle",
    "--retain",
    "--gate-history",
    "--page",
    "--restore-gate-history",
    "--expect-current",
];

fn option_like(value: &str) -> bool {
    static NEGATIVE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^-(?:\d+|\d*\.\d+)$").expect("negative number"));
    value.starts_with('-')
        && value.len() > 1
        && !value.contains(' ')
        && !NEGATIVE.is_match(value).expect("negative number match")
}

pub(super) fn parse(options: &[OsString], direct_help: bool) -> Route {
    if direct_help && options.is_empty() {
        return Route::Help;
    }
    let mut args = options.iter().map(|arg| arg.to_string_lossy()).peekable();
    let mut name = None;
    let mut json = false;
    let mut check = false;
    let mut legacy = false;
    let mut terminated = false;
    let mut just_read_task = false;
    let mut unknown = Vec::new();
    while let Some(arg) = args.next() {
        let follows_task = std::mem::take(&mut just_read_task);
        if !terminated && arg == "--" {
            if name.is_some() && !follows_task {
                unknown.push(arg.into_owned());
            }
            terminated = true;
            continue;
        }
        if terminated || !option_like(&arg) {
            if name.is_none() {
                name = Some(arg.into_owned());
                just_read_task = true;
            } else {
                unknown.push(arg.into_owned());
            }
            continue;
        }
        let (spelling, inline) = arg
            .split_once('=')
            .map_or((arg.as_ref(), None), |(key, value)| (key, Some(value)));
        let (key, inline) = if let Some(rest) = spelling.strip_prefix("-h") {
            let rest = rest.trim_start_matches('h');
            (
                "--help",
                if rest.starts_with('-') {
                    Some(rest)
                } else if rest.is_empty() {
                    inline
                } else {
                    None
                },
            )
        } else if OPTIONS.contains(&spelling) {
            (spelling, inline)
        } else if spelling.starts_with("--") {
            let mut matches = OPTIONS
                .iter()
                .copied()
                .filter(|option| option.starts_with(spelling));
            match (matches.next(), matches.next()) {
                (Some(_), Some(_)) => {
                    let choices = OPTIONS
                        .iter()
                        .copied()
                        .filter(|option| option.starts_with(spelling))
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Route::Usage(format!("ambiguous option: {arg} could match {choices}"));
                }
                (Some(key), None) => (key, inline),
                _ => {
                    unknown.push(arg.into_owned());
                    continue;
                }
            }
        } else {
            unknown.push(arg.into_owned());
            continue;
        };
        if matches!(
            key,
            "--help" | "--json" | "--check" | "--transport-cleanup" | "--retain" | "--gate-history"
        ) {
            if let Some(value) = inline {
                let option = if key == "--help" { "-h/--help" } else { key };
                return Route::Usage(format!(
                    "argument {option}: ignored explicit argument {}",
                    python_repr(value)
                ));
            }
            match key {
                "--help" => return Route::Help,
                "--json" => json = true,
                "--check" => check = true,
                "--gate-history" => legacy = true,
                _ => (),
            }
            continue;
        }
        let value = if let Some(value) = inline {
            value.into()
        } else if args.peek().is_some_and(|value| !option_like(value)) {
            args.next().expect("peeked value")
        } else {
            return Route::Usage(format!("argument {key}: expected one argument"));
        };
        if matches!(key, "--offset" | "--length")
            && let Err(error) = super::parse_revision(&value)
        {
            return Route::Usage(format!("argument {key}: {error}"));
        }
        if key == "--settle" && !matches!(value.as_ref(), "failed" | "aborted") {
            return Route::Usage(format!(
                "argument --settle: invalid choice: {} (choose from failed, aborted)",
                python_repr(&value)
            ));
        }
        legacy |= matches!(key, "--run" | "--restore-gate-history");
    }
    let Some(name) = name else {
        return Route::Usage("the following arguments are required: task".into());
    };
    if !unknown.is_empty() {
        return Route::Unknown(unknown);
    }
    if legacy {
        Route::Legacy
    } else {
        Route::Read { name, json, check }
    }
}

pub(super) fn dispatch(args: &[OsString], direct_help: bool) -> Option<ExitCode> {
    let code = match parse(args, direct_help) {
        Route::Legacy => return None,
        Route::Help => {
            super::emit(io::stdout(), &format!("{USAGE}\n{HELP}"));
            ExitCode::SUCCESS
        }
        Route::Usage(error) => super::argument_error(USAGE, "oah design task", &error),
        Route::Unknown(values) => super::argument_error(
            super::ROOT_USAGE,
            "oah",
            &format!("unrecognized arguments: {}", values.join(" ")),
        ),
        Route::Read { name, json, check } => {
            let result = Env::from_process()
                .map_err(|error| (69, error.to_string()))
                .and_then(|env| {
                    let project = super::git_project(&env)?;
                    read_task_design(&env, &project, &name, json, check)
                });
            match result {
                Ok((code, output)) => {
                    super::emit(io::stdout(), &output);
                    ExitCode::from(code)
                }
                Err((code, error)) => {
                    super::emit(io::stderr(), &format!("{error}\n"));
                    ExitCode::from(code)
                }
            }
        }
    };
    Some(code)
}
