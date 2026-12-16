mod plan;

use crate::cmd::{ENVIRONMENT, REFUSED, USAGE};
use oah_core::capabilities::{self, Engine, Inventory, Settings, relay};
use oah_core::intent::python_repr;
use oah_core::paths::{self, Env, PathsErrorKind};
use std::borrow::Cow;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::SystemTime;

const ROOT_USAGE: &str = "usage: oah [-h] [--version] <command> ...";
const CAP_USAGE: &str = "usage: oah capabilities [-h] <subcommand> ...";
const SHOW_USAGE: &str = "usage: oah capabilities show [-h] [--engine {claude,codex}] [--json]";
const RELAY_USAGE: &str = "usage: oah capabilities relay [-h] --request FILE --capability ID
                              --result-file FILE --invocation FILE [--json]";

const CAP_HELP: &str = "
positional arguments:
  <subcommand>
    show        the child engine's configured capabilities: names and flags,
                never a connection (reads only)
    plan        route a task's capability needs; prints relay requests when
                the lead must fetch something (writes nothing)
    relay       store the result of a tool call the lead made for a relay
                request

options:
  -h, --help    show this help message and exit";

const SHOW_HELP: &str = "
options:
  -h, --help            show this help message and exit
  --engine {claude,codex}
  --json                print machine-readable JSON";

const RELAY_HELP: &str = "
options:
  -h, --help          show this help message and exit
  --request FILE      the RelayRequestV1 that plan printed
  --capability ID     the capability id the request names
  --result-file FILE  the tool's result, UTF-8, ≤64 KiB
  --invocation FILE   {outcome: ok|error|denied, at: ISO time,
                      arguments_digest: sha256:...}
  --json              print machine-readable JSON";

pub fn command() -> clap::Command {
    clap::Command::new("capabilities").about("show the child's capability inventory, plan a task's capabilities, or record a parent relay result")
}

pub fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    if args.iter().eq(["help", "capabilities"]) {
        return Some(help(CAP_USAGE, CAP_HELP));
    }
    if args.iter().eq(["help", "capabilities", "show"]) {
        return Some(help(SHOW_USAGE, SHOW_HELP));
    }
    if args.iter().eq(["help", "capabilities", "relay"]) {
        return Some(help(RELAY_USAGE, RELAY_HELP));
    }
    if args.iter().eq(["help", "capabilities", "plan"]) {
        return Some(plan::help());
    }
    let args = if args.first().is_some_and(|arg| arg == "--") {
        &args[1..]
    } else {
        args
    };
    let (command, args) = args.split_first()?;
    if command != "capabilities" {
        return None;
    }

    let mut extra = Vec::new();
    for (index, arg) in args.iter().map(|arg| arg.to_string_lossy()).enumerate() {
        let (name, value) = split_option(&arg);
        match name {
            name if long_option(name, "--help") => {
                return Some(value.map_or_else(
                    || help(CAP_USAGE, CAP_HELP),
                    |value| explicit_flag(false, "--help", value),
                ));
            }
            name if name.starts_with("-h") => return Some(short_help(false, name, value)),
            "show" if value.is_none() => return Some(show_args(&args[index + 1..], extra)),
            "relay" if value.is_none() => return Some(relay_args(&args[index + 1..], extra)),
            "plan" if value.is_none() => return Some(plan::dispatch(&args[index + 1..], extra)),
            _ if arg.starts_with('-') && arg != "-" => extra.push(arg),
            _ => {
                return Some(usage(
                    CAP_USAGE,
                    "oah capabilities",
                    &format!(
                        "argument <subcommand>: invalid choice: {} (choose from show, plan, relay)",
                        python_repr(&arg)
                    ),
                ));
            }
        }
    }
    Some(usage(
        CAP_USAGE,
        "oah capabilities",
        "the following arguments are required: <subcommand>",
    ))
}

fn split_option(raw: &str) -> (&str, Option<&str>) {
    raw.split_once('=')
        .map_or((raw, None), |(name, value)| (name, Some(value)))
}

fn show_args<'a>(args: &'a [OsString], mut extra: Vec<Cow<'a, str>>) -> ExitCode {
    let mut engine = Engine::default();
    let mut json = false;
    let mut args = args.iter().map(|arg| arg.to_string_lossy()).peekable();
    while let Some(arg) = args.next() {
        let (name, value) = split_option(&arg);
        match name {
            "--" => {
                extra.push(arg);
                extra.extend(args);
                break;
            }
            name if name.starts_with("-h") => return short_help(true, name, value),
            name if long_option(name, "--help") => {
                return value.map_or_else(
                    || help(SHOW_USAGE, SHOW_HELP),
                    |value| explicit_flag(true, "--help", value),
                );
            }
            name if long_option(name, "--json") => {
                if let Some(value) = value {
                    return explicit_flag(true, "--json", value);
                }
                json = true;
            }
            name if long_option(name, "--engine") => {
                let value = value.map(Cow::Borrowed).or_else(|| {
                    let next = args.peek()?;
                    if !next.starts_with('-') || next == "-" || next.parse::<f64>().is_ok() {
                        args.next()
                    } else {
                        None
                    }
                });
                engine = match value.as_deref() {
                    Some("claude") => Engine::Claude,
                    Some("codex") => Engine::Codex,
                    Some(value) => {
                        return show_usage(&format!(
                            "argument --engine: invalid choice: {} (choose from claude, codex)",
                            python_repr(value)
                        ));
                    }
                    None => return show_usage("argument --engine: expected one argument"),
                };
            }
            _ => extra.push(arg),
        }
    }
    if !extra.is_empty() {
        return usage(
            ROOT_USAGE,
            "oah",
            &format!("unrecognized arguments: {}", extra.join(" ")),
        );
    }
    show(engine, json)
}

fn long_option(arg: &str, long: &str) -> bool {
    arg.starts_with("--") && arg.len() > 2 && long.starts_with(arg)
}

fn relay_args<'a>(args: &'a [OsString], mut extra: Vec<Cow<'a, str>>) -> ExitCode {
    const REQUIRED: &[&str; 4] = &["--request", "--capability", "--result-file", "--invocation"];
    let usage = |message: &str| usage(RELAY_USAGE, "oah capabilities relay", message);
    let mut fields = [None, None, None, None];
    let mut json = false;
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        let raw = arg.to_string_lossy();
        let (name, value) = split_option(&raw);
        match name {
            "--" => {
                extra.push(raw);
                extra.extend(args.map(|arg| arg.to_string_lossy()));
                break;
            }
            name if name.starts_with("-h") => {
                let rest = &name[2..];
                return if value.is_none() && rest.bytes().all(|byte| byte == b'h') {
                    help(RELAY_USAGE, RELAY_HELP)
                } else {
                    usage(&flag_problem(
                        "-h/--help",
                        if rest.is_empty() {
                            value.unwrap_or_default()
                        } else {
                            rest
                        },
                    ))
                };
            }
            name if long_option(name, "--help") => {
                return value.map_or_else(
                    || help(RELAY_USAGE, RELAY_HELP),
                    |value| usage(&flag_problem("-h/--help", value)),
                );
            }
            name if long_option(name, "--json") => {
                if let Some(value) = value {
                    return usage(&flag_problem("--json", value));
                }
                json = true;
            }
            _ => {
                let mut matches = REQUIRED
                    .iter()
                    .enumerate()
                    .filter(|(_, long)| long_option(name, long));
                let Some((index, option)) = matches.next() else {
                    extra.push(raw);
                    continue;
                };
                if let Some((_, other)) = matches.next() {
                    return usage(&format!(
                        "ambiguous option: {name} could match {option}, {other}"
                    ));
                }
                let value = value.map(OsString::from).or_else(|| {
                    let next = args.peek()?.to_string_lossy();
                    (!next.starts_with('-') || next == "-" || next.parse::<f64>().is_ok())
                        .then(|| args.next().expect("peeked argument").clone())
                });
                let Some(value) = value else {
                    return usage(&format!("argument {option}: expected one argument"));
                };
                fields[index] = Some(value);
            }
        }
    }
    let [
        Some(request),
        Some(capability),
        Some(result),
        Some(invocation),
    ] = fields
    else {
        let missing = REQUIRED
            .iter()
            .zip(fields)
            .filter_map(|(key, value)| value.is_none().then_some(*key))
            .collect::<Vec<_>>()
            .join(", ");
        return usage(&format!("the following arguments are required: {missing}"));
    };
    if !extra.is_empty() {
        return self::usage(
            ROOT_USAGE,
            "oah",
            &format!("unrecognized arguments: {}", extra.join(" ")),
        );
    }
    run_relay(
        request.into(),
        capability.to_string_lossy(),
        result.into(),
        invocation.into(),
        json,
    )
}

fn run_relay(
    request: PathBuf,
    capability: Cow<'_, str>,
    result: PathBuf,
    invocation: PathBuf,
    json: bool,
) -> ExitCode {
    if std::env::var_os("OAH_WORKER").is_some_and(|value| value == "1") {
        let _ = emit(
            io::stderr(),
            format_args!(
                "OAH_SKILLS_WORKER_REFUSED: dispatched workers do not run oah capabilities relay; only the lead records relay results\n"
            ),
        );
        return ExitCode::from(REFUSED);
    }
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            let _ = emit(io::stderr(), format_args!("{error}\n"));
            return ExitCode::from(ENVIRONMENT);
        }
    };
    let stored = match relay::ingest_files(&env, &request, &capability, &result, &invocation) {
        Ok(stored) => stored,
        Err(error) => {
            let _ = emit(
                io::stderr(),
                format_args!("{}\n", redact(&env, error.to_string())),
            );
            return ExitCode::from(error.exit_code());
        }
    };
    let record = &stored.record;
    let id = record["id"].as_str().expect("sealed relay result");
    let word = stored.word;
    let line = if json {
        #[derive(serde::Serialize)]
        struct Readout<'a> {
            id: &'a str,
            word: &'a str,
            need_id: &'a serde_json::Value,
            prep_id: &'a serde_json::Value,
        }
        serde_json::to_string_pretty(&Readout {
            id,
            word,
            need_id: &record["need_id"],
            prep_id: &record["prep_id"],
        })
        .expect("relay readout serializes")
    } else {
        format!(
            "OAH_CAPABILITY_RELAY {word} {id} for {capability} ({} bytes, attestation cooperative); call again with --relay-result {id}",
            record["payload"]["bytes"]
        )
    };
    match emit(io::stdout(), format_args!("{line}\n")).and_then(|()| io::stdout().flush()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = emit(
                io::stderr(),
                format_args!(
                    "OAH_CAPABILITIES_IO: {error}. Check permissions and free disk space, then retry.\n"
                ),
            );
            ExitCode::from(ENVIRONMENT)
        }
    }
}

fn help(usage: &str, body: &str) -> ExitCode {
    let _ = emit(io::stdout(), format_args!("{usage}\n{body}\n"));
    ExitCode::SUCCESS
}

fn short_help(show: bool, name: &str, explicit: Option<&str>) -> ExitCode {
    let remaining = &name[2..];
    if remaining.bytes().all(|byte| byte == b'h') && explicit.is_none() {
        return if show {
            help(SHOW_USAGE, SHOW_HELP)
        } else {
            help(CAP_USAGE, CAP_HELP)
        };
    }
    explicit_flag(
        show,
        "-h",
        if remaining.is_empty() {
            explicit.unwrap_or_default()
        } else {
            remaining
        },
    )
}

fn usage(usage: &str, command: &str, problem: &str) -> ExitCode {
    let _ = emit(
        io::stderr(),
        format_args!("{usage}\n{command}: error: {problem}\n"),
    );
    ExitCode::from(USAGE)
}

fn show_usage(problem: &str) -> ExitCode {
    usage(SHOW_USAGE, "oah capabilities show", problem)
}

fn explicit_flag(show: bool, name: &str, value: &str) -> ExitCode {
    let label = if name == "-h" || name == "--help" {
        "-h/--help"
    } else {
        name
    };
    let message = flag_problem(label, value);
    if show {
        show_usage(&message)
    } else {
        usage(CAP_USAGE, "oah capabilities", &message)
    }
}

fn flag_problem(label: &str, value: &str) -> String {
    format!(
        "argument {label}: ignored explicit argument {}",
        python_repr(value)
    )
}

fn inventory(engine: Engine, env: &Env) -> Result<Inventory, String> {
    let not_repository = || {
        format!(
            "OAH_NOT_A_REPO: {} is not inside a git repository",
            env.cwd().display()
        )
    };
    let root = match paths::git_worktree_root(env, env.cwd()) {
        Ok(Some(root)) => root,
        Ok(None) => return Err(not_repository()),
        Err(error) if error.kind() == PathsErrorKind::GitProbeFailed => {
            return Err(not_repository());
        }
        Err(error) if error.kind() == PathsErrorKind::GitMissing => {
            return Err("OAH_GIT_MISSING: git was not found on PATH".into());
        }
        Err(error) => return Err(error.to_string()),
    };
    let settings = Settings::load(&root).map_err(|error| error.to_string())?;
    let variable = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let home = env.var(variable).filter(|value| !value.is_empty()).map(PathBuf::from)
        .or_else(std::env::home_dir).ok_or_else(|| "OAH_CAPABILITIES_IO: could not determine home directory. Check permissions and free disk space, then retry.".to_owned())?;
    Ok(capabilities::child(
        engine,
        &root,
        env,
        &home,
        SystemTime::now(),
        &settings,
    ))
}

pub(super) fn redact(env: &Env, mut message: String) -> String {
    let mut values: Vec<_> = env
        .vars()
        .filter_map(|(name, value)| {
            let name = name.to_string_lossy().to_ascii_uppercase();
            ["_KEY", "_TOKEN", "_PASSWORD", "_SECRET"]
                .iter()
                .any(|suffix| name.ends_with(suffix))
                .then(|| value.to_string_lossy())
                .filter(|value| !value.is_empty())
        })
        .flat_map(|value| {
            let lf = value.replace("\r\n", "\n");
            [value.into_owned(), lf].into_iter().flat_map(|value| {
                let repr = python_repr(&value);
                let json =
                    serde_json::to_string(&value).expect("credential serializes as a string");
                let json = &json[1..json.len() - 1];
                let mut ascii = String::new();
                for unit in json.encode_utf16() {
                    if unit < 127 {
                        ascii.push(char::from(unit as u8));
                    } else {
                        write!(ascii, "\\u{unit:04x}").expect("writing to a String");
                    }
                }
                [
                    value,
                    repr[1..repr.len() - 1].to_owned(),
                    json.to_owned(),
                    ascii,
                ]
            })
        })
        .collect();
    values
        .sort_unstable_by(|left, right| right.len().cmp(&left.len()).then_with(|| left.cmp(right)));
    values.dedup();
    for value in values {
        message = message.replace(&value, "[REDACTED]");
    }
    message
}

fn show(engine: Engine, json: bool) -> ExitCode {
    let result = Env::from_process()
        .map_err(|error| error.to_string())
        .and_then(|env| inventory(engine, &env).map_err(|message| redact(&env, message)));
    let inventory = match result {
        Ok(inventory) => inventory,
        Err(message) => {
            let _ = emit(io::stderr(), format_args!("{message}\n"));
            return ExitCode::from(ENVIRONMENT);
        }
    };
    let mut out = io::stdout().lock();
    let result = if cfg!(windows) {
        let mut bytes = Vec::new();
        write_inventory(&mut bytes, engine, &inventory, json).and_then(|()| {
            let text = String::from_utf8(bytes).expect("capability output is UTF-8");
            emit(&mut out, format_args!("{text}"))
        })
    } else {
        write_inventory(&mut out, engine, &inventory, json)
    }
    .and_then(|()| out.flush());
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = emit(
                io::stderr(),
                format_args!(
                    "OAH_CAPABILITIES_IO: {error}. Check permissions and free disk space, then retry.\n"
                ),
            );
            ExitCode::from(ENVIRONMENT)
        }
    }
}

fn emit(mut out: impl Write, args: std::fmt::Arguments<'_>) -> io::Result<()> {
    if cfg!(windows) {
        out.write_all(args.to_string().replace('\n', "\r\n").as_bytes())
    } else {
        out.write_fmt(args)
    }
}

fn write_inventory(
    out: &mut impl Write,
    engine: Engine,
    inventory: &Inventory,
    json: bool,
) -> io::Result<()> {
    if json {
        serde_json::to_writer_pretty(&mut *out, inventory)?;
        return writeln!(out);
    }
    writeln!(
        out,
        "OAH_CAPABILITIES engine={} entries={} completeness={} (configuration only: connection and schema are unknown)",
        engine.as_str(),
        inventory.entries.len(),
        inventory.completeness
    )?;
    for entry in &inventory.entries {
        write!(out, "  {:40} ", entry.id)?;
        if entry.kind == "plugin" {
            write!(out, "installed={:7} ", entry.installed)?;
        }
        writeln!(
            out,
            "enabled={:7} approval={:8} class={}",
            entry.enabled,
            entry.approval,
            entry.class.as_deref().unwrap_or("-")
        )?;
    }
    Ok(())
}
