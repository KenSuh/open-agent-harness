mod check;
mod materials;
mod mutation;
mod proposals;
mod schedule;

use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::LazyLock;

use fancy_regex::Regex;
use oah_core::design_sources::{ReadError, SourceReader, escape_diff_text};
use oah_core::intent::python_repr;
use oah_core::paths::Env;
use serde::Serialize;
use serde_json::Value;

const ROOT: &str = "usage: oah [-h] [--version] <command> ...";
const SOURCES: &str = "usage: oah sources [-h] <sources command> ...";
const LIST: &str = "usage: oah sources list [-h] [--json]";
const SHOW: &str = "usage: oah sources show [-h] [--json] source_id";
const DIFF: &str = "usage: oah sources diff [-h] --from SNAPSHOT --to SNAPSHOT [--json] source_id";
const DIFF_FLAGS: [&str; 4] = ["--help", "--from", "--to", "--json"];
const DIFF_HELP: &str = "
positional arguments:
  source_id

options:
  -h, --help       show this help message and exit
  --from SNAPSHOT
  --to SNAPSHOT
  --json
";
const ACTIONS: &str =
    "register, remove, list, show, check, diff, proposals, dismiss, materials, schedule";

const SOURCES_HELP: &str = "
Sources live in this clone's oah state folder; nothing here is committed. A
design changes only through oah design save.

positional arguments:
  <sources command>
    register         follow a GitHub repository or an https documentation page
    remove           stop following a source; its stored evidence stays
    list             every registered source with its freshness (reads only)
    show             one source: registration, head and observation times
                     (reads only)
    check            check sources now, or one bounded fair pass with
                     --scheduled
    diff             compare two stored snapshots of one source, offline
    proposals        source changes a design could review (reads only)
    dismiss          hide one proposal, with a reason
    materials        render or check a design's materials part
    schedule         add, remove or inspect the daily OS entry for source
                     checks

options:
  -h, --help         show this help message and exit
";
const READ_OPTIONS: &str = "
options:
  -h, --help  show this help message and exit
  --json
";

pub fn command() -> clap::Command {
    clap::Command::new("sources")
        .about("follow public upstreams a design's materials come from")
        .subcommand_required(true)
        .subcommand(clap::Command::new("register"))
        .subcommand(clap::Command::new("remove"))
        .subcommand(clap::Command::new("list"))
        .subcommand(clap::Command::new("show"))
        .subcommand(clap::Command::new("diff"))
        .subcommand(clap::Command::new("dismiss"))
        .subcommand(materials::command())
        .subcommand(clap::Command::new("proposals"))
}

pub fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    match args {
        [help, sources] if help == "help" && sources == "sources" => return Some(help_sources()),
        [help, sources, action] if help == "help" && sources == "sources" => {
            return match action.to_str() {
                Some("register") => Some(mutation::help(true)),
                Some("remove") => Some(mutation::help(false)),
                Some("list") => Some(help_read(false)),
                Some("show") => Some(help_read(true)),
                Some("check") => Some(check::help()),
                Some("diff") => Some(help_diff()),
                Some("dismiss") => Some(mutation::help_dismiss()),
                Some("materials") => Some(materials::help(None)),
                Some("proposals") => Some(proposals::help()),
                Some("schedule") => Some(schedule::help()),
                _ => None,
            };
        }
        [help, sources, group, action]
            if help == "help" && sources == "sources" && group == "materials" =>
        {
            return materials::help_action(action.to_str()?);
        }
        _ => {}
    }
    let (tail, root_separator) = match args {
        [sources, tail @ ..] if sources == "sources" => (tail, false),
        [separator, sources, tail @ ..] if separator == "--" && sources == "sources" => {
            (tail, true)
        }
        _ => return None,
    };
    let args: Vec<_> = tail.iter().map(|word| word.to_string_lossy()).collect();
    let first_bare_word = args.iter().find(|word| !word.starts_with('-'));
    if first_bare_word.is_some_and(|word| word == "check") {
        return check::dispatch(&args, root_separator);
    }
    let mut unknown = Vec::new();
    let mut separated = false;
    for (index, word) in args.iter().enumerate() {
        if !separated {
            if let Some(flag) = flag(word, false) {
                return Some(match flag {
                    Ok(_) => help_sources(),
                    Err(message) => usage(SOURCES, " sources", &message),
                });
            }
            if word == "--" {
                separated = true;
                continue;
            }
            if looks_like_option(word) {
                unknown.push(word.as_ref());
                continue;
            }
        }
        return match word.as_ref() {
            "register" | "remove" => Some(mutation::run(
                word == "register",
                &args[index + 1..],
                unknown,
            )),
            "list" | "show" => Some(read(word == "show", &args[index + 1..], unknown)),
            "diff" => Some(diff(&args[index + 1..], unknown)),
            "dismiss" => Some(mutation::dismiss(&args[index + 1..], unknown)),
            "materials" => Some(materials::dispatch(&args[index + 1..], unknown)),
            "proposals" => proposals::dispatch(&args[index + 1..], unknown),
            "schedule" => schedule::dispatch(&args[index + 1..], unknown),
            _ => Some(usage(
                SOURCES,
                " sources",
                &format!(
                    "argument <sources command>: invalid choice: {} (choose from {ACTIONS})",
                    python_repr(word)
                ),
            )),
        };
    }
    Some(usage(
        SOURCES,
        " sources",
        "the following arguments are required: <sources command>",
    ))
}

fn looks_like_option(word: &str) -> bool {
    word.len() > 1 && word.starts_with('-') && word.parse::<f64>().is_err()
}

enum Flag {
    Help,
    Json,
}

fn flag(word: &str, read: bool) -> Option<Result<Flag, String>> {
    let (name, explicit) = word
        .split_once('=')
        .map_or((word, None), |(name, value)| (name, Some(value)));
    let long_prefix =
        |option: &str| name.starts_with("--") && name.len() > 2 && option.starts_with(name);
    let (flag, label) = if name.starts_with("-h") || long_prefix("--help") {
        (Flag::Help, "-h/--help")
    } else if read && long_prefix("--json") {
        (Flag::Json, "--json")
    } else {
        return None;
    };
    Some(if let Some(value) = explicit {
        if !name.starts_with("-h") || name == "-h" {
            Err(format!(
                "argument {label}: ignored explicit argument {}",
                python_repr(value)
            ))
        } else {
            Ok(flag)
        }
    } else {
        Ok(flag)
    })
}

fn read<'a>(
    show: bool,
    args: &'a [std::borrow::Cow<'_, str>],
    mut unknown: Vec<&'a str>,
) -> ExitCode {
    let (line, command) = if show {
        (SHOW, " sources show")
    } else {
        (LIST, " sources list")
    };
    let mut separated = false;
    let mut json = false;
    let mut id = None;
    for word in args.iter().map(|word| word.as_ref()) {
        if !separated {
            match flag(word, true) {
                Some(Ok(Flag::Help)) => return help_read(show),
                Some(Ok(Flag::Json)) => {
                    json = true;
                    continue;
                }
                Some(Err(message)) => return usage(line, command, &message),
                None => {}
            }
            if word == "--" {
                separated = true;
                if !show || id.is_some() {
                    unknown.push(word);
                }
                continue;
            }
        }
        if show && id.is_none() && (separated || !looks_like_option(word)) {
            id = Some(word);
        } else {
            unknown.push(word);
        }
    }
    if show && id.is_none() {
        return usage(
            line,
            command,
            "the following arguments are required: source_id",
        );
    }
    if !unknown.is_empty() {
        return usage(
            ROOT,
            "",
            &format!("unrecognized arguments: {}", unknown.join(" ")),
        );
    }
    run_read(|registry| {
        if let Some(id) = id {
            registry.show(id).map(|detail| {
                if json {
                    return json_text(&detail);
                }
                let status = detail.status;
                let source = status.source;
                let head = status.head.unwrap_or(Value::Null);
                let mut output = format!(
                    "{}: {} ({}) {}\n  spec {}, registration {}\n",
                    source.id,
                    source.locator(),
                    source.track(),
                    status.freshness,
                    source.spec_digest,
                    source.registration
                );
                for (key, label) in [
                    ("attempted_at", "attempted at"),
                    ("confirmed_at", "confirmed at"),
                    ("outcome", "outcome"),
                ] {
                    writeln!(output, "  {label}: {}", text(&head[key])).unwrap();
                }
                let pointer = &head["verified"];
                writeln!(
                    output,
                    "  verified snapshot: {} at {}",
                    text(&pointer["snapshot"]),
                    text(&pointer["at"])
                )
                .unwrap();
                for record in detail.observations {
                    writeln!(
                        output,
                        "  observation {}: {} confirmed {}",
                        text(&record["digest"]),
                        text(&record["outcome"]),
                        text(&record["confirmed_at"])
                    )
                    .unwrap();
                }
                output
            })
        } else {
            registry.list().map(|list| {
                if json {
                    return json_text(&list);
                }
                let mut output = String::new();
                for row in list.sources {
                    let source = row.source;
                    let confirmed = row
                        .head
                        .as_ref()
                        .map_or("-", |head| text(&head["confirmed_at"]));
                    writeln!(
                        output,
                        "{:24} {:12} {:8} {}  confirmed {confirmed}",
                        source.id,
                        row.freshness,
                        source.track(),
                        source.locator()
                    )
                    .unwrap();
                }
                for key in list.unreadable {
                    writeln!(
                        output,
                        "{key:24} unreadable   the registry entry cannot be read"
                    )
                    .unwrap();
                }
                output
            })
        }
        .map(|output| (output, ExitCode::SUCCESS))
    })
}

fn diff<'a>(args: &'a [std::borrow::Cow<'_, str>], mut unknown: Vec<&'a str>) -> ExitCode {
    let diff_usage = |message: &str| usage(DIFF, " sources diff", message);
    let (mut id, mut from, mut to) = (None, None, None);
    let mut json = false;
    let mut separated = false;
    let mut args = args.iter().map(|word| word.as_ref()).peekable();
    while let Some(word) = args.next() {
        if !separated {
            match flag(word, true) {
                Some(Ok(Flag::Help)) => return help_diff(),
                Some(Ok(Flag::Json)) => {
                    json = true;
                    continue;
                }
                Some(Err(message)) => return diff_usage(&message),
                None => {}
            }
            let (name, inline) = word
                .split_once('=')
                .map_or((word, None), |(k, v)| (k, Some(v)));
            if name == "--" && inline.is_some() {
                return diff_usage(&format!(
                    "ambiguous option: {word} could match {}",
                    DIFF_FLAGS.join(", ")
                ));
            }
            if name.starts_with("--")
                && name.len() > 2
                && let Some((option, slot)) = [("--from", &mut from), ("--to", &mut to)]
                    .into_iter()
                    .find(|(option, _)| option.starts_with(name))
            {
                *slot = inline.or_else(|| {
                    args.next_if(|word| *word != "--" && !token_is_option(word, &DIFF_FLAGS))
                });
                if slot.is_none() {
                    return diff_usage(&format!("argument {option}: expected one argument"));
                }
                continue;
            }
            if word == "--" {
                separated = true;
                if id.is_some() {
                    unknown.push(word);
                }
                continue;
            }
        }
        if id.is_none() && (separated || !token_is_option(word, &DIFF_FLAGS)) {
            id = Some(word);
        } else {
            unknown.push(word);
        }
    }
    let (Some(id), Some(from), Some(to)) = (id, from, to) else {
        let missing: Vec<_> = [(id, "source_id"), (from, "--from"), (to, "--to")]
            .into_iter()
            .filter_map(|(value, name)| value.is_none().then_some(name))
            .collect();
        return diff_usage(&format!(
            "the following arguments are required: {}",
            missing.join(", ")
        ));
    };
    if !unknown.is_empty() {
        return usage(
            ROOT,
            "",
            &format!("unrecognized arguments: {}", unknown.join(" ")),
        );
    }
    run_read(|registry| {
        let report = registry.diff(id, from, to)?;
        let status = if report["completeness"] == "complete" {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(super::REFUSED)
        };
        let output = if json {
            json_text(&report)
        } else {
            human_diff(id, from, to, &report)
        };
        Ok((output, status))
    })
}

fn token_is_option(word: &str, flags: &[&str]) -> bool {
    static NEGATIVE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-\.?\d").unwrap());
    let name = word.split_once('=').map_or(word, |(name, _)| name);
    word.starts_with('-')
        && word.len() > 1
        && (word.starts_with("-h")
            || (name.starts_with("--") && flags.iter().any(|option| option.starts_with(name)))
            || (!word.contains(' ') && !NEGATIVE.is_match(word).unwrap_or(false)))
}

fn human_diff(id: &str, from: &str, to: &str, report: &Value) -> String {
    let mut output = format!("{id}: {} {from} -> {to}\n", text(&report["completeness"]));
    let paths = &report["paths"];
    if let Some(counts) = paths["counts"].as_object() {
        writeln!(
            output,
            "  paths: added {}, removed {}, changed {}, unchanged {}",
            counts["added"], counts["removed"], counts["changed"], counts["unchanged"]
        )
        .unwrap();
    }
    let limit = paths["display_limit"].as_u64().unwrap_or(0) as usize;
    for entry in array(&paths["entries"]).iter().take(limit) {
        writeln!(
            output,
            "  {:8} {}",
            text(&entry["change"]),
            escape_diff_text(entry["path"].as_str().unwrap())
        )
        .unwrap();
    }
    let beyond = array(&paths["beyond_display_limit"]).len();
    if beyond != 0 {
        writeln!(
            output,
            "  ... {beyond} more (display limit {limit}; --json lists all)"
        )
        .unwrap();
    }
    for item in array(&report["text_diffs"]) {
        writeln!(
            output,
            "  --- {} ({}; external data)",
            escape_diff_text(text(&item["item"])),
            text(&item["status"])
        )
        .unwrap();
        for line in array(&item["lines"]) {
            writeln!(output, "  | {}", text(line)).unwrap();
        }
    }
    for problem in array(&report["problems"]) {
        writeln!(output, "  problem: {}", text(problem)).unwrap();
    }
    output
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn run_read(read: impl FnOnce(SourceReader) -> Result<(String, ExitCode), ReadError>) -> ExitCode {
    run_with_env(|env| SourceReader::open(env).and_then(read))
}

fn run_with_env(run: impl FnOnce(&Env) -> Result<(String, ExitCode), ReadError>) -> ExitCode {
    dispatch_with_env(|env| run(env).map(Some)).unwrap_or(ExitCode::from(super::ENVIRONMENT))
}

fn dispatch_with_env(
    run: impl FnOnce(&Env) -> Result<Option<(String, ExitCode)>, ReadError>,
) -> Option<ExitCode> {
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            emit(io::stderr(), &format!("{error}\n"));
            return Some(ExitCode::from(super::ENVIRONMENT));
        }
    };
    match run(&env) {
        Ok(Some((output, status))) => {
            emit(io::stdout(), &output);
            Some(status)
        }
        Ok(None) => None,
        Err(error) => {
            let message = redact_error(&env, error.to_string());
            emit(io::stderr(), &format!("{message}\n"));
            Some(ExitCode::from(if error.is_refusal() {
                super::REFUSED
            } else {
                super::ENVIRONMENT
            }))
        }
    }
}

fn text(value: &Value) -> &str {
    value
        .as_str()
        .filter(|text| !text.is_empty())
        .unwrap_or("-")
}

fn json_text(value: &impl Serialize) -> String {
    let mut output = serde_json::to_string_pretty(value).expect("serializable source status");
    output.push('\n');
    output
}

fn redact_error(env: &Env, mut message: String) -> String {
    let mut needles = Vec::new();
    for (name, value) in env.vars() {
        if !["_KEY", "_TOKEN", "_PASSWORD", "_SECRET"]
            .iter()
            .any(|suffix| {
                name.to_string_lossy()
                    .to_ascii_uppercase()
                    .ends_with(suffix)
            })
        {
            continue;
        }
        let value = value.to_string_lossy();
        for value in [value.to_string(), value.replace("\r\n", "\n")] {
            if !value.is_empty() {
                let json = serde_json::to_string(&value).unwrap();
                let json = &json[1..json.len() - 1];
                let repr = python_repr(&value);
                needles.extend([value, json.into(), repr[1..repr.len() - 1].into()]);
            }
        }
    }
    needles.sort_by_key(|needle| (std::cmp::Reverse(needle.chars().count()), needle.clone()));
    for needle in needles {
        message = message.replace(&needle, "[REDACTED]");
    }
    message
}

fn help_sources() -> ExitCode {
    emit(io::stdout(), &format!("{SOURCES}\n{SOURCES_HELP}"));
    ExitCode::SUCCESS
}

fn help_read(show: bool) -> ExitCode {
    let output = if show {
        format!("{SHOW}\n\npositional arguments:\n  source_id\n{READ_OPTIONS}")
    } else {
        format!("{LIST}\n{READ_OPTIONS}")
    };
    emit(io::stdout(), &output);
    ExitCode::SUCCESS
}

fn help_diff() -> ExitCode {
    emit(io::stdout(), &format!("{DIFF}\n{DIFF_HELP}"));
    ExitCode::SUCCESS
}

fn usage(line: &str, command: &str, message: &str) -> ExitCode {
    emit(
        io::stderr(),
        &format!("{line}\noah{command}: error: {message}\n"),
    );
    ExitCode::from(super::USAGE)
}

fn emit(mut stream: impl Write, text: &str) {
    if cfg!(windows) {
        let _ = stream.write_all(text.replace('\n', "\r\n").as_bytes());
    } else {
        let _ = stream.write_all(text.as_bytes());
    }
}
