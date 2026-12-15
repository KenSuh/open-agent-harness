use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;

use oah_core::intent::python_repr;
use oah_core::paths::Env;
use oah_core::wiki::Wiki;

const ACTIONS: [&str; 7] = [
    "new", "log", "lint", "rollover", "recover", "hygiene", "maintain",
];
const ROOT_USAGE: &str = "usage: oah [-h] [--version] <command> ...";
const WIKI_USAGE: &str = "usage: oah wiki [-h] <wiki command> ...";
const LINT_USAGE: &str = "usage: oah wiki lint [-h] [--index] [--json]";
const HYGIENE_USAGE: &str = "usage: oah wiki hygiene [-h]";
const WIKI_HELP: &str = "
positional arguments:
  <wiki command>
    new           create a note from the template and list it in index.md
    log           add a dated entry at the top of log.md
    lint          list wiki problems and warnings (reads only; exit 1 for
                  problems)
    rollover      plan (default) or --apply moving the oldest whole log
                  entries into the next numbered archive
    recover       finish or check an interrupted rollover
    hygiene       print one line of problem counts and their change since the
                  last run
    maintain      task upkeep before the final commit: log entry, index line
                  and size-based rollover, once per task id

options:
  -h, --help      show this help message and exit";
const LINT_HELP: &str = "
Links are ignored only in certainly closed top-level fences at column 0 or
unambiguous code spans that open and close on the same line. Indented code,
multiline spans and fences in a list or blockquote may leave candidates, as
may uncertain HTML/front matter or escaped backticks. Only plain paragraph
lines without indentation, container prefixes, HTML/autolinks or backticks can
have blocking links. Every candidate on any other line warns and never blocks,
even prose before HTML or beside a code span. Inspect each candidate before
editing notes.

options:
  -h, --help  show this help message and exit
  --index     check index.md for banners, over-long lines and unindexed notes
  --json";
const HYGIENE_HELP: &str = "
options:
  -h, --help  show this help message and exit";

pub fn command() -> clap::Command {
    clap::Command::new("wiki")
        .about("keep the project wiki (docs/wiki) linked, sourced and tidy")
        .subcommand_required(true)
        .subcommand(clap::Command::new("lint"))
        .subcommand(clap::Command::new("hygiene"))
}

pub fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    if args.iter().map(OsString::as_os_str).eq(["help", "wiki"]) {
        return Some(help(WIKI_USAGE, WIKI_HELP));
    }
    if args.first().is_none_or(|arg| arg != "wiki") {
        return None;
    }
    let args: Vec<_> = args
        .iter()
        .skip(1)
        .map(|arg| arg.to_string_lossy())
        .collect();
    let mut unknown = Vec::new();
    let mut terminated = false;
    for (index, arg) in args.iter().enumerate() {
        if !terminated {
            match option(arg, false) {
                OptionArg::Help => return Some(help(WIKI_USAGE, WIKI_HELP)),
                OptionArg::Invalid(message) => return Some(usage(WIKI_USAGE, "wiki", &message)),
                _ if arg == "--" => {
                    terminated = true;
                    continue;
                }
                _ if looks_like_option(arg) => {
                    unknown.push(arg.as_ref());
                    continue;
                }
                _ => {}
            }
        }
        return match arg.as_ref() {
            "lint" => Some(run_action(true, &args[index + 1..], unknown)),
            "hygiene" => Some(run_action(false, &args[index + 1..], unknown)),
            action if ACTIONS.contains(&action) => None,
            action => Some(usage(
                WIKI_USAGE,
                "wiki",
                &format!(
                    "argument <wiki command>: invalid choice: {} (choose from {})",
                    python_repr(action),
                    ACTIONS.join(", ")
                ),
            )),
        };
    }
    Some(usage(
        WIKI_USAGE,
        "wiki",
        "the following arguments are required: <wiki command>",
    ))
}

enum OptionArg {
    Help,
    Index,
    Json,
    Unknown,
    Invalid(String),
}

fn looks_like_option(arg: &str) -> bool {
    arg.strip_prefix('-').is_some_and(|rest| {
        let numeric = rest.strip_prefix('.').unwrap_or(rest);
        !rest.is_empty() && !numeric.chars().next().is_some_and(|ch| ch.is_ascii_digit())
    })
}

fn option(arg: &str, lint: bool) -> OptionArg {
    if let Some(value) = arg.strip_prefix("-h=") {
        return OptionArg::Invalid(format!(
            "argument -h/--help: ignored explicit argument {}",
            python_repr(value)
        ));
    }
    if arg.starts_with("-h") && !arg.starts_with("--") {
        return OptionArg::Help;
    }
    let (name, explicit) = arg
        .split_once('=')
        .map_or((arg, None), |(name, value)| (name, Some(value)));
    let selected = if name.starts_with("--") && name.len() > 2 {
        [
            ("--help", "-h/--help", OptionArg::Help),
            ("--index", "--index", OptionArg::Index),
            ("--json", "--json", OptionArg::Json),
        ]
        .into_iter()
        .take(if lint { 3 } else { 1 })
        .find(|(long, _, _)| long.starts_with(name))
    } else {
        None
    };
    match (selected, explicit) {
        (Some((_, label, _)), Some(value)) => OptionArg::Invalid(format!(
            "argument {label}: ignored explicit argument {}",
            python_repr(value)
        )),
        (Some((_, _, flag)), None) => flag,
        _ => OptionArg::Unknown,
    }
}

fn help(usage: &str, body: &str) -> ExitCode {
    emit(io::stdout(), format_args!("{usage}\n{body}\n"));
    ExitCode::SUCCESS
}

fn usage(usage: &str, command: &str, message: &str) -> ExitCode {
    let suffix = if command.is_empty() {
        String::new()
    } else {
        format!(" {command}")
    };
    emit(
        io::stderr(),
        format_args!("{usage}\noah{suffix}: error: {message}\n"),
    );
    ExitCode::from(super::USAGE)
}

fn emit(mut stream: impl Write, args: std::fmt::Arguments<'_>) {
    if cfg!(windows) {
        let _ = stream.write_all(args.to_string().replace('\n', "\r\n").as_bytes());
    } else {
        let _ = stream.write_fmt(args);
    }
}

fn run_action<'a>(
    lint: bool,
    args: &'a [std::borrow::Cow<'_, str>],
    mut unknown: Vec<&'a str>,
) -> ExitCode {
    let (usage_line, help_body, command) = if lint {
        (LINT_USAGE, LINT_HELP, "wiki lint")
    } else {
        (HYGIENE_USAGE, HYGIENE_HELP, "wiki hygiene")
    };
    let (mut index, mut json, mut terminated) = (false, false, false);
    for arg in args {
        match if terminated {
            OptionArg::Unknown
        } else {
            option(arg, lint)
        } {
            OptionArg::Help => return help(usage_line, help_body),
            OptionArg::Invalid(message) => return usage(usage_line, command, &message),
            OptionArg::Index => index = true,
            OptionArg::Json => json = true,
            OptionArg::Unknown => {
                terminated |= arg == "--";
                unknown.push(arg.as_ref());
            }
        }
    }
    if !unknown.is_empty() {
        return usage(
            ROOT_USAGE,
            "",
            &format!("unrecognized arguments: {}", unknown.join(" ")),
        );
    }
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            emit(io::stderr(), format_args!("{error}\n"));
            return ExitCode::from(super::ENVIRONMENT);
        }
    };
    let result = Wiki::open(&env).and_then(|wiki| {
        if !lint {
            emit(io::stdout(), format_args!("{}\n", wiki.hygiene()?));
            return Ok(ExitCode::SUCCESS);
        }
        let report = wiki.lint(index)?;
        if json {
            let json = serde_json::to_string_pretty(&report)
                .expect("wiki report contains only JSON values");
            emit(io::stdout(), format_args!("{json}\n"));
        } else {
            for (items, label) in [(&report.warnings, "warning: "), (&report.problems, "")] {
                for item in items {
                    let path = if wiki.relative_dir() == "." {
                        item.path.clone()
                    } else {
                        format!("{}/{}", wiki.relative_dir(), item.path)
                    };
                    emit(
                        io::stdout(),
                        format_args!(
                            "{path}:{}: {label}{}: {}; {}\n",
                            item.line,
                            item.kind.label(),
                            item.detail,
                            item.kind.hint()
                        ),
                    );
                }
            }
            emit(io::stdout(), format_args!("{}\n", report.summary()));
            if index {
                emit(
                    io::stdout(),
                    format_args!("candidates: {}\n", wiki.candidates_path().display()),
                );
            }
        }
        Ok(ExitCode::from(u8::from(!report.problems.is_empty())))
    });
    match result {
        Ok(status) => status,
        Err(error) => {
            emit(io::stderr(), format_args!("{error}\n"));
            ExitCode::from(error.exit_code())
        }
    }
}
