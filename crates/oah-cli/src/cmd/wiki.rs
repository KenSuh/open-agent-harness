use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;

use oah_core::intent::python_repr;
use oah_core::paths::Env;
use oah_core::wiki::{MaintenanceStep, NoteKind, Wiki, WikiError, parse_date};

const ACTIONS: [&str; 7] = [
    "new", "log", "lint", "rollover", "recover", "hygiene", "maintain",
];
const ROOT_USAGE: &str = "usage: oah [-h] [--version] <command> ...";
const WIKI_USAGE: &str = "usage: oah wiki [-h] <wiki command> ...";
const LINT_USAGE: &str = "usage: oah wiki lint [-h] [--index] [--json]";
const HYGIENE_USAGE: &str = "usage: oah wiki hygiene [-h]";
const NEW_USAGE: &str = "usage: oah wiki new [-h] [--kind {note,decision}] [--source SOURCE]\n                    [--tag TAG]\n                    title";
const NEW_HELP: &str = "
positional arguments:
  title

options:
  -h, --help            show this help message and exit
  --kind {note,decision}
  --source SOURCE       a file path with a commit, a URL or a packet; repeat
                        for more
  --tag TAG";
const LOG_USAGE: &str = "usage: oah wiki log [-h] [--body BODY] [--date DATE] title";
const ROLLOVER_USAGE: &str = "usage: oah wiki rollover [-h] [--apply]";
const RECOVER_USAGE: &str = "usage: oah wiki recover [-h] [--resolved]";
const MAINTAIN_USAGE: &str =
    "usage: oah wiki maintain [-h] --task TASK [--title TITLE] [--body BODY]";
const MAINTAIN_HELP: &str = "
options:
  -h, --help     show this help message and exit
  --task TASK    the task id used with oah start
  --title TITLE  log and index title (default: \"Task <task>\")
  --body BODY    the log entry text below the heading";
const LOG_HELP: &str = "
positional arguments:
  title

options:
  -h, --help   show this help message and exit
  --body BODY  the entry text below the heading
  --date DATE  YYYY-MM-DD (default: today)";
const ROLLOVER_HELP: &str = "
options:
  -h, --help  show this help message and exit
  --apply     write the plan; needs a lease whose scope covers log.md and the
              new archive";
const RECOVER_HELP: &str = "
options:
  -h, --help  show this help message and exit
  --resolved  after fixing a recovery conflict by hand: check that the log and
              archives parse and no entry appears twice, then drop the journal";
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
        .subcommand(clap::Command::new("new"))
        .subcommand(clap::Command::new("lint"))
        .subcommand(clap::Command::new("hygiene"))
        .subcommand(clap::Command::new("log"))
        .subcommand(clap::Command::new("rollover"))
        .subcommand(clap::Command::new("recover"))
        .subcommand(clap::Command::new("maintain"))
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
            "new" | "log" | "rollover" | "recover" | "maintain" => {
                Some(run_write_action(arg, &args[index + 1..], unknown))
            }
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

fn run_write_action<'a>(
    action: &str,
    args: &'a [std::borrow::Cow<'_, str>],
    mut unknown: Vec<&'a str>,
) -> ExitCode {
    let (usage_line, help_body, options): (_, _, &[_]) = match action {
        "new" => (NEW_USAGE, NEW_HELP, &["--kind", "--source", "--tag"]),
        "log" => (LOG_USAGE, LOG_HELP, &["--body", "--date"]),
        "rollover" => (ROLLOVER_USAGE, ROLLOVER_HELP, &["--apply"]),
        "recover" => (RECOVER_USAGE, RECOVER_HELP, &["--resolved"]),
        "maintain" => (
            MAINTAIN_USAGE,
            MAINTAIN_HELP,
            &["--task", "--title", "--body"],
        ),
        _ => unreachable!(),
    };
    let command = format!("wiki {action}");
    let maintain = action == "maintain";
    let titled = matches!(action, "new" | "log");
    let is_option = |arg| {
        if matches!(action, "new" | "maintain") {
            argparse_option(arg, options)
        } else {
            log_option(arg)
        }
    };
    let mut title = None;
    let mut task = None;
    let mut body = "";
    let mut date = None;
    let mut flag = false;
    let mut kind = NoteKind::Note;
    let mut sources = Vec::new();
    let mut tags = Vec::new();
    let mut terminated = false;
    let mut args = args.iter().map(|arg| arg.as_ref()).peekable();
    while let Some(arg) = args.next() {
        if !terminated {
            if matches!(action, "new" | "maintain")
                && let Some(message) = argparse_option_error(arg, options)
            {
                return usage(usage_line, &command, &message);
            }
            match option(arg, false) {
                OptionArg::Help => return help(usage_line, help_body),
                OptionArg::Invalid(message) => return usage(usage_line, &command, &message),
                _ => {}
            }
            if arg == "--" {
                terminated = true;
                if !titled || title.is_some() {
                    unknown.push(arg);
                }
                continue;
            }
            let (name, inline) = arg
                .split_once('=')
                .map_or((arg, None), |(name, value)| (name, Some(value)));
            let selected = options
                .iter()
                .copied()
                .find(|option| name.starts_with("--") && option.starts_with(name));
            match selected {
                Some(
                    option @ ("--body" | "--date" | "--task" | "--title" | "--kind" | "--source"
                    | "--tag"),
                ) => {
                    let value = inline.or_else(|| {
                        let next = *args.peek()?;
                        (!is_option(next)).then(|| args.next().unwrap())
                    });
                    let Some(value) = value else {
                        return usage(
                            usage_line,
                            &command,
                            &format!("argument {option}: expected one argument"),
                        );
                    };
                    match option {
                        "--body" => body = value,
                        "--task" => task = Some(value),
                        "--title" => title = Some(value),
                        "--source" => sources.push(value),
                        "--tag" => tags.push(value),
                        "--kind" => {
                            kind = match value {
                                "note" => NoteKind::Note,
                                "decision" => NoteKind::Decision,
                                _ => {
                                    return usage(
                                        usage_line,
                                        &command,
                                        &format!(
                                            "argument --kind: invalid choice: {} (choose from note, decision)",
                                            python_repr(value)
                                        ),
                                    );
                                }
                            };
                        }
                        _ => {
                            date = parse_date(value);
                            if date.is_none() {
                                return usage(
                                    usage_line,
                                    &command,
                                    &format!(
                                        "argument --date: {} is not a YYYY-MM-DD date",
                                        python_repr(value)
                                    ),
                                );
                            }
                        }
                    }
                    continue;
                }
                Some(option) => {
                    if let Some(value) = inline {
                        return usage(
                            usage_line,
                            &command,
                            &format!(
                                "argument {option}: ignored explicit argument {}",
                                python_repr(value)
                            ),
                        );
                    }
                    flag = true;
                    continue;
                }
                None => {}
            }
        }
        if titled && title.is_none() && (terminated || !is_option(arg)) {
            title = Some(arg);
        } else {
            unknown.push(arg);
        }
    }
    if titled && title.is_none() {
        return usage(
            usage_line,
            &command,
            "the following arguments are required: title",
        );
    }
    if maintain && task.is_none() {
        return usage(
            usage_line,
            &command,
            "the following arguments are required: --task",
        );
    }
    if !unknown.is_empty() {
        return usage(
            ROOT_USAGE,
            "",
            &format!("unrecognized arguments: {}", unknown.join(" ")),
        );
    }
    with_wiki(|wiki| {
        let line = match action {
            "new" => {
                let path = wiki.new_note(title.unwrap(), kind, &sources, &tags)?;
                emit(io::stdout(), format_args!("OAH_WIKI_NOTE_CREATED {path}\n"));
                if sources.is_empty() {
                    emit(
                        io::stdout(),
                        format_args!(
                            "Next: add a source under sources: in its frontmatter (a file path with a commit, a URL or a packet); oah wiki lint reports notes without one.\n"
                        ),
                    );
                }
                return Ok(ExitCode::SUCCESS);
            }
            "log" => {
                let entry = wiki.log(title.unwrap(), body, date)?;
                format!("OAH_WIKI_LOGGED {} {}", entry.date, entry.title)
            }
            "rollover" => wiki.rollover(flag)?.line,
            "recover" => wiki.recover(flag)?,
            "maintain" => wiki
                .maintain_task(task.unwrap(), title, body, None, &MaintenanceStep::ALL)?
                .join("\n"),
            _ => unreachable!(),
        };
        emit(io::stdout(), format_args!("{line}\n"));
        Ok(ExitCode::SUCCESS)
    })
}

fn argparse_option(arg: &str, options: &[&str]) -> bool {
    let Some(rest) = arg.strip_prefix('-').filter(|rest| !rest.is_empty()) else {
        return false;
    };
    if !arg.contains(' ') || arg.starts_with("-h") && !arg.starts_with("--") {
        static NEGATIVE: std::sync::LazyLock<fancy_regex::Regex> =
            std::sync::LazyLock::new(|| fancy_regex::Regex::new(r"^\.?\d").unwrap());
        return !NEGATIVE
            .is_match(rest)
            .expect("the decimal regex cannot backtrack");
    }
    let name = arg.split_once('=').map_or(arg, |(name, _)| name);
    name.starts_with("--")
        && ["--help"]
            .into_iter()
            .chain(options.iter().copied())
            .any(|option| option.starts_with(name))
}

fn argparse_option_error(arg: &str, options: &[&str]) -> Option<String> {
    if let Some(tail) = arg
        .strip_prefix("-h")
        .map(|rest| rest.trim_start_matches('h'))
        && let Some(explicit) = tail
            .strip_prefix('=')
            .or_else(|| tail.starts_with('-').then_some(tail))
    {
        return Some(format!(
            "argument -h/--help: ignored explicit argument {}",
            python_repr(explicit)
        ));
    }
    let name = arg.split_once('=').map_or(arg, |(name, _)| name);
    if name.starts_with("--") && arg != "--" {
        let matches: Vec<_> = ["--help"]
            .into_iter()
            .chain(options.iter().copied())
            .filter(|option| option.starts_with(name))
            .collect();
        if matches.len() > 1 {
            return Some(format!(
                "ambiguous option: {arg} could match {}",
                matches.join(", ")
            ));
        }
    }
    None
}

fn log_option(arg: &str) -> bool {
    let Some(rest) = arg.strip_prefix('-').filter(|rest| !rest.is_empty()) else {
        return false;
    };
    let digit = |value: &str| !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
    !(digit(rest)
        || rest
            .split_once('.')
            .is_some_and(|(whole, fraction)| (whole.is_empty() || digit(whole)) && digit(fraction)))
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
    with_wiki(|wiki| {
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
    })
}

fn with_wiki(run: impl FnOnce(Wiki) -> Result<ExitCode, WikiError>) -> ExitCode {
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            emit(io::stderr(), format_args!("{error}\n"));
            return ExitCode::from(super::ENVIRONMENT);
        }
    };
    let result = Wiki::open(&env).and_then(run);
    match result {
        Ok(status) => status,
        Err(error) => {
            emit(io::stderr(), format_args!("{error}\n"));
            ExitCode::from(error.exit_code())
        }
    }
}
