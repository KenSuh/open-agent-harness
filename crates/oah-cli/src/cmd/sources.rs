use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::process::ExitCode;

use oah_core::design_sources::SourceReader;
use oah_core::intent::python_repr;
use oah_core::paths::Env;
use serde::Serialize;
use serde_json::Value;

const ROOT: &str = "usage: oah [-h] [--version] <command> ...";
const SOURCES: &str = "usage: oah sources [-h] <sources command> ...";
const LIST: &str = "usage: oah sources list [-h] [--json]";
const SHOW: &str = "usage: oah sources show [-h] [--json] source_id";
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
        .subcommand(clap::Command::new("list"))
        .subcommand(clap::Command::new("show"))
}

pub fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    match args {
        [help, sources] if help == "help" && sources == "sources" => return Some(help_sources()),
        [help, sources, action] if help == "help" && sources == "sources" => {
            return action
                .to_str()
                .filter(|word| matches!(*word, "list" | "show"))
                .map(|word| help_read(word == "show"));
        }
        _ => {}
    }
    let tail = match args {
        [sources, tail @ ..] if sources == "sources" => tail,
        [separator, sources, tail @ ..] if separator == "--" && sources == "sources" => tail,
        _ => return None,
    };
    let args: Vec<_> = tail.iter().map(|word| word.to_string_lossy()).collect();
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
            "list" | "show" => Some(read(word == "show", &args[index + 1..], unknown)),
            "register" | "remove" | "check" | "diff" | "proposals" | "dismiss" | "materials"
            | "schedule" => None,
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
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            emit(io::stderr(), &format!("{error}\n"));
            return ExitCode::from(super::ENVIRONMENT);
        }
    };
    let output = SourceReader::open(&env).and_then(|registry| {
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
    });
    match output {
        Ok(output) => {
            emit(io::stdout(), &output);
            ExitCode::SUCCESS
        }
        Err(error) => {
            let message = redact_error(&env, error.to_string());
            emit(io::stderr(), &format!("{message}\n"));
            ExitCode::from(if error.is_missing() {
                super::REFUSED
            } else {
                super::ENVIRONMENT
            })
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
