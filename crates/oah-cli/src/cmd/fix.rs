use std::ffi::OsString;
use std::process::ExitCode;

use oah_core::{
    paths::Env,
    review_records::manual_fix::{self, Error, Recovery},
};
use serde_json::json;

const HELP: &str = "usage: oah fix [-h] --task TASK [--bind | --manual | --abort]
               [--engine {claude,codex,human}] [--finding ID [ID ...]]
               [--tier {low,medium,high,max}]
               [--timeout-seconds TIMEOUT_SECONDS] [--json]

options:
  -h, --help            show this help message and exit
  --task TASK           the task whose latest review is corrected
  --bind                bind the committed correction to the attempt that
                        waits for it
  --manual              record a correction you or Claude made and committed
                        (needs --engine)
  --abort               record as aborted an attempt whose oah fix stopped
                        without an outcome
  --engine {claude,codex,human}
                        who wrote the commits: required with --manual (claude
                        or human); with --bind, who replaced Codex's changes
                        (recorded)
  --finding ID [ID ...]
                        correct only these P0/P1 findings of the latest
                        receipt (default: those without an applied correction)
  --tier {low,medium,high,max}
                        the corrector's tier (default: the packet's plan, else
                        scored from the task)
  --timeout-seconds TIMEOUT_SECONDS
                        stop the corrector after this many seconds (default:
                        the tier's timeout_min)
  --json                print the result as JSON
";

pub fn group() -> clap::Command {
    clap::Command::new("fix").about("run one Codex correction of the latest review's findings, or record and bind a correction so the next review counts it")
}

const OPTIONS: &[&str] = &[
    "--help",
    "--task",
    "--bind",
    "--manual",
    "--abort",
    "--engine",
    "--finding",
    "--tier",
    "--timeout-seconds",
    "--json",
];

fn option(token: &str) -> Option<(&'static str, Option<&str>)> {
    let (name, value) = token
        .split_once('=')
        .map_or((token, None), |(name, value)| (name, Some(value)));
    if name == "-h" {
        return Some(("--help", value));
    }
    if !name.starts_with("--") || name.len() <= 2 {
        return None;
    }
    let mut found = OPTIONS.iter().copied().filter(|key| key.starts_with(name));
    let first = found.next()?;
    (first == name || found.next().is_none()).then_some((first, value))
}

#[derive(Default)]
struct Options<'a> {
    task: &'a str,
    engine: Option<&'a str>,
    findings: Vec<&'a str>,
    as_json: bool,
}

enum Parsed<'a> {
    Help,
    Manual(Options<'a>, &'a str),
    Recovery(Options<'a>, Recovery<'a>),
}

fn value_token(token: &str) -> bool {
    token == "-"
        || !token.starts_with('-')
        || (!token.contains(['e', 'E', '+']) && token.parse::<f64>().is_ok_and(f64::is_finite))
}

fn parse<'a>(args: &[&'a str]) -> Result<Parsed<'a>, bool> {
    let raw_json = args.contains(&"--json");
    let mut out = Options::default();
    let mut task = None;
    let mut mode = None;
    let mut unknown = false;
    let mut run_options = false;
    let mut tokens = args.iter().copied().peekable();
    while let Some(token) = tokens.next() {
        if token == "--" {
            return Err(raw_json);
        }
        let Some((key, inline)) = option(token) else {
            unknown = true;
            continue;
        };
        match key {
            "--help" | "--json" | "--manual" | "--bind" | "--abort" => {
                if inline.is_some() {
                    return Err(raw_json);
                }
                match key {
                    "--help" => return Ok(Parsed::Help),
                    "--json" => out.as_json = true,
                    _ if mode.is_none_or(|previous| previous == key) => mode = Some(key),
                    _ => return Err(raw_json),
                }
            }
            "--task" | "--engine" | "--finding" | "--tier" | "--timeout-seconds" => {
                let value = inline
                    .or_else(|| tokens.next_if(|token| value_token(token)))
                    .ok_or(raw_json)?;
                match key {
                    "--task" => task = Some(value),
                    "--engine" if matches!(value, "claude" | "codex" | "human") => {
                        out.engine = Some(value)
                    }
                    "--finding" => {
                        out.findings.push(value);
                        if inline.is_none() {
                            while let Some(value) = tokens.next_if(|token| value_token(token)) {
                                out.findings.push(value);
                            }
                        }
                    }
                    "--tier" if matches!(value, "low" | "medium" | "high" | "max") => {
                        run_options = true
                    }
                    "--timeout-seconds"
                        if value.parse::<f64>().is_ok_and(|n| n.is_finite() && n > 0.0) =>
                    {
                        run_options = true
                    }
                    _ => return Err(raw_json),
                }
            }
            _ => return Err(raw_json),
        }
    }
    out.task = task.filter(|_| !unknown).ok_or(raw_json)?;
    if run_options {
        return Err(out.as_json);
    }
    match (mode, out.engine) {
        (Some("--manual"), Some(engine @ ("claude" | "human"))) => Ok(Parsed::Manual(out, engine)),
        (Some("--bind"), engine) if out.findings.is_empty() => {
            Ok(Parsed::Recovery(out, Recovery::Bind { engine }))
        }
        (Some("--abort"), None) if out.findings.is_empty() => {
            Ok(Parsed::Recovery(out, Recovery::Abort))
        }
        _ => Err(out.as_json),
    }
}

pub fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    let [command, rest @ ..] = args else {
        return None;
    };
    if command != "fix" {
        return None;
    }
    let tokens: Vec<_> = rest
        .iter()
        .map(|arg| arg.to_str().unwrap_or("\0"))
        .collect();
    let flags: Vec<_> = tokens
        .iter()
        .take_while(|&&token| token != "--")
        .filter_map(|token| option(token).map(|(key, _)| key))
        .collect();
    let compat = flags.iter().any(|&key| matches!(key, "--bind" | "--abort"));
    if !flags.contains(&"--help") && !compat && !flags.contains(&"--manual") {
        return None;
    }
    Some(match parse(&tokens) {
        Ok(Parsed::Help) => {
            print!("{HELP}");
            ExitCode::SUCCESS
        }
        Err(_) if compat => return None,
        Err(as_json) => refused(Error::new("OAH_USAGE"), as_json),
        Ok(Parsed::Manual(opts, engine)) => {
            let result = Env::from_process()
                .map_err(|_| Error::new("OAH_STATE_IO"))
                .and_then(|env| manual_fix::record(&env, opts.task, engine, &opts.findings));
            render(result, opts.as_json)
        }
        Ok(Parsed::Recovery(opts, mode)) => {
            let env = match Env::from_process() {
                Ok(env) => env,
                Err(_) => return Some(refused(Error::new("OAH_STATE_IO"), opts.as_json)),
            };
            render(manual_fix::recover(&env, opts.task, mode)?, opts.as_json)
        }
    })
}

fn render(result: Result<manual_fix::Report, Error>, as_json: bool) -> ExitCode {
    let report = match result {
        Ok(report) => report,
        Err(error) => return refused(error, as_json),
    };
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("fix result JSON")
        );
    } else {
        println!("{}", report.message);
        for line in report.lines {
            println!("{line}");
        }
    }
    ExitCode::SUCCESS
}

fn refused(error: Error, as_json: bool) -> ExitCode {
    let message = error.to_string();
    eprintln!("{message}");
    if as_json {
        let report =
            json!({"code": error.code(), "exit_code": error.exit_code(), "message": message});
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("fix diagnostic JSON")
        );
    }
    ExitCode::from(error.exit_code())
}
