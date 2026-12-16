mod output;

use std::borrow::Cow;
use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::ExitCode;

use oah_core::capabilities::{
    Engine,
    assess::Stage,
    plan::{self, Request},
};
use oah_core::intent::python_repr;
use oah_core::paths::Env;

use super::{ROOT_USAGE, emit, flag_problem, long_option, redact, split_option, usage};
use crate::cmd::ENVIRONMENT;

const USAGE: &str = "usage: oah capabilities plan [-h] --task TASK
                             --stage {initial,correction,review}
                             [--engine {claude,codex}]
                             [--parent-inventory FILE] [--relay-result HASH]
                             [--skill-needs FILE] [--json]";
const HELP: &str = "
options:
  -h, --help            show this help message and exit
  --task TASK
  --stage {initial,correction,review}
  --engine {claude,codex}
  --parent-inventory FILE
                        the lead's InventoryV1 of its own tools
  --relay-result HASH   a stored relay result (repeatable)
  --skill-needs FILE    plan with this needs file, as oah call --skill-needs
  --json                print machine-readable JSON";

pub(super) fn help() -> ExitCode {
    super::help(USAGE, HELP)
}

fn bad(problem: &str) -> ExitCode {
    usage(USAGE, "oah capabilities plan", problem)
}

fn choice(name: &str, value: &str, choices: &str) -> ExitCode {
    bad(&format!(
        "argument {name}: invalid choice: {} (choose from {choices})",
        python_repr(value)
    ))
}

pub(super) fn dispatch<'a>(args: &'a [OsString], mut extra: Vec<Cow<'a, str>>) -> ExitCode {
    const OPTIONS: [&str; 8] = [
        "--help",
        "--task",
        "--stage",
        "--engine",
        "--parent-inventory",
        "--relay-result",
        "--skill-needs",
        "--json",
    ];
    let (mut task, mut stage, mut parent, mut needs) = (None, None, None, None);
    let mut engine = Engine::default();
    let mut relays = Vec::new();
    let mut json = false;
    let mut args = args.iter().map(|arg| arg.to_string_lossy()).peekable();
    while let Some(arg) = args.next() {
        let (name, explicit) = split_option(&arg);
        if name == "--" {
            extra.push(arg);
            extra.extend(args);
            break;
        }
        let known = if let Some(tail) = name.strip_prefix("-h") {
            if !tail.bytes().all(|byte| byte == b'h') {
                return bad(&flag_problem("-h", tail));
            }
            Some("-h")
        } else {
            let mut matches = OPTIONS.into_iter().filter(|known| long_option(name, known));
            let first = matches.next();
            if let (Some(first), Some(second)) = (first, matches.next()) {
                let options = [first, second]
                    .into_iter()
                    .chain(matches)
                    .collect::<Vec<_>>();
                return bad(&format!(
                    "ambiguous option: {name} could match {}",
                    options.join(", ")
                ));
            }
            first
        };
        let Some(known) = known else {
            extra.push(arg);
            continue;
        };
        if matches!(known, "-h" | "--help" | "--json") {
            if let Some(explicit) = explicit {
                return bad(&flag_problem(known, explicit));
            }
            if known != "--json" {
                return help();
            }
            json = true;
            continue;
        }
        let value = explicit.map(Cow::Borrowed).or_else(|| {
            let next = args.peek()?;
            if !next.starts_with('-') || next == "-" || next.parse::<f64>().is_ok() {
                args.next()
            } else {
                None
            }
        });
        let Some(value) = value else {
            return bad(&format!("argument {known}: expected one argument"));
        };
        match known {
            "--task" => task = Some(value.into_owned()),
            "--stage" => {
                stage = Some(match value.as_ref() {
                    "initial" => Stage::Initial,
                    "correction" => Stage::Correction,
                    "review" => Stage::Review,
                    value => return choice(known, value, "initial, correction, review"),
                })
            }
            "--engine" => {
                engine = match value.as_ref() {
                    "claude" => Engine::Claude,
                    "codex" => Engine::Codex,
                    value => return choice(known, value, "claude, codex"),
                }
            }
            "--parent-inventory" => parent = Some(value.into_owned()),
            "--skill-needs" => needs = Some(value.into_owned()),
            "--relay-result" => relays.push(value.into_owned()),
            _ => unreachable!("known value option"),
        }
    }
    let (Some(task), Some(stage)) = (&task, stage) else {
        let required = match (task.is_none(), stage.is_none()) {
            (true, true) => "--task, --stage",
            (true, false) => "--task",
            (false, _) => "--stage",
        };
        return bad(&format!("the following arguments are required: {required}"));
    };
    if !extra.is_empty() {
        return usage(
            ROOT_USAGE,
            "oah",
            &format!("unrecognized arguments: {}", extra.join(" ")),
        );
    }
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => {
            let _ = emit(io::stderr(), format_args!("{error}\n"));
            return ExitCode::from(ENVIRONMENT);
        }
    };
    let request = Request {
        env: &env,
        task,
        stage,
        engine,
        needs_file: needs.as_deref().map(Path::new),
        parent_inventory: parent.as_deref().map(Path::new),
        relay_refs: &relays,
        now: std::time::SystemTime::now().into(),
    };
    match plan::for_task(&request) {
        Ok(plan) => {
            let text = output::success(&request, plan.as_deref(), json);
            let _ = emit(io::stdout(), format_args!("{text}"));
            ExitCode::SUCCESS
        }
        Err(error) => {
            if let plan::Error::Capability(refusal) = &error {
                let text = output::refused(refusal, json);
                let _ = emit(io::stdout(), format_args!("{text}"));
            }
            let detail = redact(&env, error.to_string());
            let _ = emit(io::stderr(), format_args!("{detail}\n"));
            ExitCode::from(error.exit_code())
        }
    }
}
