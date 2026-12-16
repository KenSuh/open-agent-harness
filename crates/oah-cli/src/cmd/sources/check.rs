use std::borrow::Cow;
use std::fmt::Write as _;
use std::io;
use std::process::ExitCode;
use std::sync::LazyLock;

use fancy_regex::Regex;
use oah_core::design_sources::{CheckResult, NativeCheck, NativeCheckReport, SourceReader};
use oah_core::intent::python_repr;
use serde::Serialize;

use super::{ACTIONS, ROOT, SOURCES, dispatch_with_env, emit, help_sources, json_text, usage};
use crate::cmd::ROOT_COMMANDS;

const COMMAND: &str = " sources check";
const USAGE: &str = "usage: oah sources check [-h] [--scheduled] [--json] [id ...]";
const HELP: &str = "
positional arguments:
  id

options:
  -h, --help   show this help message and exit
  --scheduled  the daily OS entry's bounded pass
  --json
";

pub(super) fn help() -> ExitCode {
    emit(io::stdout(), &format!("{USAGE}\n{HELP}"));
    ExitCode::SUCCESS
}

fn invalid_choice(
    line: &str,
    command: &str,
    argument: &str,
    choices: &str,
    word: &str,
) -> ExitCode {
    let choices = choices
        .split(", ")
        .map(python_repr)
        .collect::<Vec<_>>()
        .join(", ");
    usage(
        line,
        command,
        &format!(
            "argument {argument}: invalid choice: {} (choose from {choices})",
            python_repr(word)
        ),
    )
}

enum Ids {
    Before,
    Reading,
    After,
}

pub(super) fn dispatch(args: &[Cow<'_, str>], root_separator: bool) -> Option<ExitCode> {
    if root_separator {
        return Some(invalid_choice(ROOT, "", "<command>", ROOT_COMMANDS, "--"));
    }
    // In 3.11 a parent classifies the entire remaining argv before consuming
    // its subcommand. Only ambiguity is fatal during classification.
    if let Err(message) = classify_args(args, &["--help", "--version"]) {
        return Some(usage(ROOT, "", &message));
    }
    let tokens = match classify_args(args, &["--help"]) {
        Ok(tokens) => tokens,
        Err(message) => return Some(usage(SOURCES, " sources", &message)),
    };
    let mut unknown = Vec::new();
    for (index, token) in tokens.into_iter().enumerate() {
        let word = args[index].as_ref();
        match token {
            Token::Unknown => unknown.push(word),
            Token::Flag(_, Some(value)) => {
                return Some(explicit_argument(SOURCES, " sources", "--help", value));
            }
            Token::Flag(_, None) => return Some(help_sources()),
            Token::Positional if word == "check" => return run(&args[index + 1..], unknown),
            Token::Positional | Token::Separator => {
                return Some(invalid_choice(
                    SOURCES,
                    " sources",
                    "<sources command>",
                    ACTIONS,
                    word,
                ));
            }
        }
    }
    unreachable!("the Source Check route contains a check subcommand");
}

fn run<'a>(args: &'a [Cow<'_, str>], mut unknown: Vec<&'a str>) -> Option<ExitCode> {
    let tokens = match classify_args(args, &["--help", "--scheduled", "--json"]) {
        Ok(tokens) => tokens,
        Err(message) => return Some(usage(USAGE, COMMAND, &message)),
    };
    let (mut json, mut scheduled) = (false, false);
    let mut ids = Vec::new();
    let mut position = Ids::Before;
    for (word, token) in args.iter().map(AsRef::as_ref).zip(tokens) {
        match token {
            Token::Positional | Token::Separator if matches!(position, Ids::After) => {
                unknown.push(word);
            }
            Token::Positional => {
                ids.push(word);
                position = Ids::Reading;
            }
            Token::Separator => position = Ids::Reading,
            Token::Flag(flag, Some(value)) => {
                return Some(explicit_argument(USAGE, COMMAND, flag, value));
            }
            Token::Flag("--help", None) => return Some(help()),
            Token::Flag(flag, None) => {
                scheduled |= flag == "--scheduled";
                json |= flag == "--json";
                position.close();
            }
            Token::Unknown => {
                unknown.push(word);
                position.close();
            }
        }
    }
    if !unknown.is_empty() {
        return Some(usage(
            ROOT,
            "",
            &format!("unrecognized arguments: {}", unknown.join(" ")),
        ));
    }
    let mode = if scheduled {
        NativeCheck::Scheduled(&ids)
    } else {
        NativeCheck::Manual(&ids)
    };
    dispatch_with_env(|env| {
        let sources = SourceReader::open(env)?;
        Ok(sources
            .check_native(mode, env)?
            .map(|report| render(report, json)))
    })
}

impl Ids {
    fn close(&mut self) {
        if matches!(self, Self::Reading) {
            *self = Self::After;
        }
    }
}

fn explicit_argument(line: &str, command: &str, flag: &str, value: &str) -> ExitCode {
    let label = if flag == "--help" { "-h/--help" } else { flag };
    usage(
        line,
        command,
        &format!(
            "argument {label}: ignored explicit argument {}",
            python_repr(value)
        ),
    )
}

enum Token<'a> {
    Positional,
    Separator,
    Unknown,
    Flag(&'static str, Option<&'a str>),
}

fn classify_args<'a>(
    args: &'a [Cow<'_, str>],
    flags: &[&'static str],
) -> Result<Vec<Token<'a>>, String> {
    let mut tokens = Vec::with_capacity(args.len());
    let mut separated = false;
    for word in args {
        let token = if separated {
            Token::Positional
        } else if word == "--" {
            separated = true;
            Token::Separator
        } else {
            classify(word, flags)?
        };
        tokens.push(token);
    }
    Ok(tokens)
}

fn classify<'a>(word: &'a str, flags: &[&'static str]) -> Result<Token<'a>, String> {
    if !word.starts_with('-') || word == "-" {
        return Ok(Token::Positional);
    }
    if let Some(cluster) = word.strip_prefix("-h") {
        let rest = cluster.trim_start_matches('h');
        let attached = rest
            .strip_prefix('=')
            .or_else(|| rest.starts_with('-').then_some(rest));
        return Ok(Token::Flag("--help", attached));
    }
    if word.starts_with("--") {
        let (name, attached) = word
            .split_once('=')
            .map_or((word, None), |(name, value)| (name, Some(value)));
        if let Some(&flag) = flags.iter().find(|&&flag| flag == name) {
            return Ok(Token::Flag(flag, attached));
        }
        let mut matches = flags.iter().copied().filter(|flag| flag.starts_with(name));
        if let Some(flag) = matches.next() {
            if let Some(second) = matches.next() {
                let choices = std::iter::once(flag)
                    .chain(std::iter::once(second))
                    .chain(matches)
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(format!("ambiguous option: {word} could match {choices}"));
            }
            return Ok(Token::Flag(flag, attached));
        }
    }
    Ok(if word.contains(' ') || negative_number(word) {
        Token::Positional
    } else {
        Token::Unknown
    })
}

fn negative_number(word: &str) -> bool {
    // CPython 3.11 argparse matches a complete negative integer or decimal.
    // Its \d uses Unicode 14, and its $ also accepts a single final LF.
    static NEGATIVE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A-(?:[\d&&\p{Age:14.0}]*\.)?[\d&&\p{Age:14.0}]+\n?\z")
            .expect("CPython 3.11 negative number")
    });
    NEGATIVE
        .is_match(word)
        .expect("CPython 3.11 negative number")
}

#[derive(Serialize)]
struct ManualReport<'a> {
    results: &'a [CheckResult],
}

fn render(report: NativeCheckReport, json: bool) -> (String, ExitCode) {
    let (output, failed) = match report {
        NativeCheckReport::Scheduled(report) => {
            let output = if json {
                json_text(&report)
            } else {
                format!(
                    "OAH_SOURCES_SCAN {} checked={} outstanding={}\n",
                    report.outcome,
                    report.results.len(),
                    report.outstanding.len()
                )
            };
            (output, report.outcome.starts_with("partial"))
        }
        NativeCheckReport::Manual(results) => {
            let failed = results.iter().any(|item| {
                matches!(
                    item.result,
                    "failed"
                        | "blocked"
                        | "unverified"
                        | "state-corrupt"
                        | "superseded"
                        | "skipped-rate-limited"
                        | "over-budget"
                )
            });
            let output = if json {
                json_text(&ManualReport { results: &results })
            } else {
                let mut output = String::new();
                for item in results {
                    let _ = write!(
                        output,
                        "{:24} {:16} {}",
                        item.source, item.result, item.freshness
                    );
                    if !item.problems.is_empty() {
                        output.push(' ');
                        output.push_str(&item.problems.join(", "));
                    }
                    output.push('\n');
                }
                output
            };
            (output, failed)
        }
    };
    (output, ExitCode::from(u8::from(failed)))
}
