use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::LazyLock;

use fancy_regex::Regex;
use oah_core::impact_calls::{self, Request};
use oah_core::intent::python_repr;
use oah_core::paths::Env;

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
mod native;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub(super) use native::{ensure_fresh, refresh_info, show_warnings};

const ROOT_USAGE: &str = "usage: oah [-h] [--version] <command> ...";
const USAGE: &str = "usage: oah impact [-h] [--changed-since REV] [--strong-only] [--json]
                  [--ref REV] [--no-refresh] [--offline] [--no-rerank]
                  [--task TASK] [--kind KIND] [--call-sites FUNCTION]
                  [--typescript ABSOLUTE_PATH] [--top COUNT]
                  [TARGET ...]";
const HELP: &str = "
positional arguments:
  TARGET                files, folders or DB entities (db_table:NAME,
                        db_routine:NAME, db_grant:ROLE); or one of build,
                        refresh, status

options:
  -h, --help            show this help message and exit
  --changed-since, --c REV
                        add the files changed since REV and list what to re-
                        run
  --strong-only         list every pin and exec result, nothing weaker
  --json                print machine-readable JSON
  --ref REV             answer for another commit (built in memory, not
                        stored)
  --no-refresh          refuse a stale map instead of refreshing it
  --offline             do not fetch the default branch; use the last fetched
                        commit, labelled stale
  --no-rerank           do not re-rank (the brief says so)
  --task, --t TASK      use this task's lease Scope as the targets
  --kind KIND           with --task: only files of this kind; repeat for more
  --call-sites FUNCTION
                        find direct TypeScript calls to the definition in
                        TARGET
  --typescript ABSOLUTE_PATH
                        trusted lib/typescript.js outside the queried
                        repository
  --top COUNT           with --call-sites: show up to COUNT locations (default
                        40; 0 for all)";
const OPTIONS: &[(&str, &str, bool)] = &[
    ("--help", "-h/--help", false),
    ("--changed-since", "--changed-since/--c", true),
    ("--c", "--changed-since/--c", true),
    ("--strong-only", "--strong-only", false),
    ("--json", "--json", false),
    ("--ref", "--ref", true),
    ("--no-refresh", "--no-refresh", false),
    ("--offline", "--offline", false),
    ("--no-rerank", "--no-rerank", false),
    ("--task", "--task/--t", true),
    ("--t", "--task/--t", true),
    ("--kind", "--kind", true),
    ("--call-sites", "--call-sites", true),
    ("--typescript", "--typescript", true),
    ("--top", "--top", true),
];

pub fn command() -> clap::Command {
    clap::Command::new("impact")
        .about("list what to re-check when files or DB objects change")
        .arg_required_else_help(true)
        .override_help(format!("{USAGE}\n{HELP}\n"))
}

pub fn dispatch(argv: &[OsString]) -> Option<ExitCode> {
    if argv.iter().eq(["help", "impact"]) {
        return Some(help());
    }
    let (command, args) = argv.split_first()?;
    if command != "impact" {
        return None;
    }
    let decoded: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let mut args = args
        .iter()
        .zip(&decoded)
        .map(|(raw, decoded)| (raw.as_os_str(), decoded.as_ref()))
        .peekable();
    let mut targets = Vec::new();
    let mut extras = Vec::new();
    let mut targets_closed = false;
    let mut json = false;
    let mut call_sites = None;
    let mut revision = None;
    let mut typescript = None;
    let mut top = None;
    let mut changed_since = None;
    let mut strong_only = false;
    let mut no_refresh = false;
    let mut offline = false;
    let mut no_rerank = false;
    let mut task = None;
    let mut kinds = Vec::new();
    while let Some((raw, arg)) = args.next() {
        if arg == "--" {
            if targets_closed {
                extras.push(arg);
                extras.extend(args.map(|(_, arg)| arg));
            } else {
                targets.extend(args.map(|(raw, _)| raw));
            }
            break;
        }
        if !looks_like_option(arg) {
            if targets_closed {
                extras.push(arg);
            } else {
                targets.push(raw);
            }
            continue;
        }
        targets_closed |= !targets.is_empty();
        let (name, attached) = arg
            .split_once('=')
            .map_or((arg, None), |(name, value)| (name, Some(value)));
        let short_help = name.starts_with("-h");
        let selected = if short_help {
            Some(OPTIONS[0])
        } else if let Some(exact) = OPTIONS.iter().find(|option| option.0 == name) {
            Some(*exact)
        } else {
            let mut matches = OPTIONS.iter().filter(|option| option.0.starts_with(name));
            let first = matches.next();
            if let Some(second) = matches.next() {
                let choices = first
                    .into_iter()
                    .chain([second])
                    .chain(matches)
                    .map(|option| option.0)
                    .collect::<Vec<_>>();
                return Some(usage(&format!(
                    "ambiguous option: {arg} could match {}",
                    choices.join(", ")
                )));
            }
            first.copied()
        };
        let Some((flag, label, takes_value)) = selected else {
            extras.push(arg);
            continue;
        };
        if takes_value {
            let value = attached
                .map(|value| {
                    let bytes = &raw.as_encoded_bytes()[name.len() + 1..];
                    // SAFETY: A recognized ASCII option followed by '=' ends at an encoding boundary.
                    (unsafe { OsStr::from_encoded_bytes_unchecked(bytes) }, value)
                })
                .or_else(|| args.next_if(|(_, next)| !looks_like_option(next)));
            let Some((raw_value, value)) = value else {
                return Some(usage(&format!("argument {label}: expected one argument")));
            };
            match flag {
                "--call-sites" => call_sites = Some(value),
                "--ref" => revision = Some(value),
                "--typescript" => typescript = Some(Path::new(raw_value)),
                "--top" => {
                    let Some(count) = parse_top(value) else {
                        return Some(usage(&format!(
                            "argument --top: invalid int value: {}",
                            python_repr(value)
                        )));
                    };
                    top = Some(count);
                }
                "--changed-since" | "--c" => changed_since = Some(value),
                "--task" | "--t" => task = Some(value),
                "--kind" => kinds.push(value),
                _ => unreachable!("unexpected impact option taking a value"),
            }
        } else {
            if let Some(value) = attached.filter(|_| !short_help || name == "-h") {
                return Some(usage(&format!(
                    "argument {label}: ignored explicit argument {}",
                    python_repr(value)
                )));
            }
            if flag == "--help" {
                return Some(help());
            }
            match flag {
                "--json" => json = true,
                "--strong-only" => strong_only = true,
                "--no-refresh" => no_refresh = true,
                "--offline" => offline = true,
                "--no-rerank" => no_rerank = true,
                _ => unreachable!("unexpected impact flag"),
            }
        }
    }
    if !extras.is_empty() {
        emit(
            io::stderr(),
            format_args!(
                "{ROOT_USAGE}\noah: error: unrecognized arguments: {}\n",
                extras.join(" ")
            ),
        );
        return Some(ExitCode::from(super::USAGE));
    }
    if let Some(name) = call_sites {
        let request = Request {
            targets: &targets,
            name,
            revision,
            typescript,
            top,
            changed_since,
            strong_only,
            no_refresh,
            offline,
            no_rerank,
            task,
            kinds: &kinds,
        };
        let env = match Env::from_process() {
            Ok(env) => env,
            Err(error) => {
                emit(
                    io::stderr(),
                    format_args!("{}: {}\n", error.code(), error.message()),
                );
                return Some(ExitCode::from(super::ENVIRONMENT));
            }
        };
        let output = impact_calls::run(&env, &request, json);
        emit(io::stdout(), format_args!("{}", output.stdout));
        emit(io::stderr(), format_args!("{}", output.stderr));
        return Some(ExitCode::from(output.exit_code));
    }
    if typescript.is_some() || top.is_some() {
        emit(
            io::stderr(),
            format_args!("OAH_IMPACT_CALL_USAGE: --typescript and --top require --call-sites\n"),
        );
        return Some(ExitCode::from(super::REFUSED));
    }
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    {
        if let [action] = targets.as_slice()
            && let Some(action @ ("status" | "build" | "refresh")) = action.to_str()
        {
            return Some(native::run(action, json));
        }
        Some(native::query(native::Args {
            targets: &targets,
            revision,
            changed_since,
            strong_only,
            no_refresh,
            offline,
            no_rerank,
            task,
            kinds: &kinds,
            json,
        }))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        if argv.len() == 1 {
            return None;
        }
        Some(crate::source_compat::dispatch(argv).unwrap_or_else(|| {
            let (code, message) = oah_core::project_tools::NATIVE_IMPACT_UNAVAILABLE;
            emit(io::stderr(), format_args!("{code}: {message}\n"));
            ExitCode::from(super::ENVIRONMENT)
        }))
    }
}

fn looks_like_option(arg: &str) -> bool {
    if !arg.starts_with('-') || arg == "-" {
        return false;
    }
    let name = arg.split_once('=').map_or(arg, |(name, _)| name);
    if arg.starts_with("-h") || OPTIONS.iter().any(|option| option.0.starts_with(name)) {
        return true;
    }
    static NEGATIVE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^-[.]?\d").expect("negative argument prefix"));
    !arg.contains(' ') && !NEGATIVE.is_match(arg).unwrap_or(false)
}

fn parse_top(value: &str) -> Option<i64> {
    const PYTHON_DEFAULT_INT_DIGITS: usize = 4_300;
    static INTEGER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[+-]?\d(?:_?\d)*$").expect("integer argument"));
    let value = value.trim();
    if !INTEGER.is_match(value).unwrap_or(false) {
        return None;
    }
    let digits = value.trim_start_matches(['+', '-']).replace('_', "");
    if digits.chars().count() > PYTHON_DEFAULT_INT_DIGITS {
        return None;
    }
    // A count beyond i64::MAX still displays every call in the bounded snapshot.
    let count = digits.chars().fold(0i64, |count, ch| {
        count.saturating_mul(10).saturating_add(decimal_digit(ch))
    });
    Some(if value.starts_with('-') {
        -count
    } else {
        count
    })
}

pub(super) fn decimal_digit(ch: char) -> i64 {
    if let Some(digit) = ch.to_digit(10) {
        return digit.into();
    }
    static DIGIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d$").expect("decimal digit"));
    // Unicode decimal digits are ordered in runs of ten, including adjacent sets.
    let n = u32::from(ch);
    let mut zero = n;
    while char::from_u32(zero - 1).is_some_and(|prev| {
        DIGIT
            .is_match(prev.encode_utf8(&mut [0; 4]))
            .unwrap_or(false)
    }) {
        zero -= 1;
    }
    i64::from((n - zero) % 10)
}

fn help() -> ExitCode {
    emit(io::stdout(), format_args!("{USAGE}\n{HELP}\n"));
    ExitCode::SUCCESS
}

fn usage(message: &str) -> ExitCode {
    emit(
        io::stderr(),
        format_args!("{USAGE}\noah impact: error: {message}\n"),
    );
    ExitCode::from(super::USAGE)
}

pub(super) fn emit(mut stream: impl Write, output: std::fmt::Arguments<'_>) {
    if cfg!(windows) {
        let _ = stream.write_all(output.to_string().replace('\n', "\r\n").as_bytes());
    } else {
        let _ = stream.write_fmt(output);
    }
}
