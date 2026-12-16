use std::borrow::Cow;
use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::ExitCode;
use std::sync::LazyLock;
use std::time::SystemTime;

use fancy_regex::Regex;
use oah_core::capabilities::{Engine, assess::Stage};
use oah_core::intent::python_repr;
use oah_core::paths::Env;
use oah_core::skills::{admission::DispatchRequest, plan};

use super::public::{emit, toolkit_context};
use crate::cmd::{ENVIRONMENT, REFUSED, USAGE, capabilities::redact, status::comparison_time};

const USAGE_TEXT: &str =
    "usage: oah skills plan [-h] --task TASK --stage {initial,correction,review}
                       [--engine {claude,codex}] [--skill-needs FILE] [--json]";
const HELP: &str = "
options:
  -h, --help            show this help message and exit
  --task TASK
  --stage {initial,correction,review}
  --engine {claude,codex}
  --skill-needs FILE    plan with this needs file, as oah call --skill-needs
  --json                print machine-readable JSON";
const OPTIONS: &[&str] = &[
    "--help",
    "--task",
    "--stage",
    "--engine",
    "--skill-needs",
    "--json",
];

fn bad(message: &str) -> ExitCode {
    emit(
        io::stderr(),
        &format!("{USAGE_TEXT}\noah skills plan: error: {message}\n"),
    );
    ExitCode::from(USAGE)
}

fn unknown(extra: &[&str]) -> ExitCode {
    emit(
        io::stderr(),
        &format!(
            "usage: oah [-h] [--version] <command> ...\noah: error: unrecognized arguments: {}\n",
            extra.join(" ")
        ),
    );
    ExitCode::from(USAGE)
}

pub(super) fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    let args = if args.first().is_some_and(|arg| arg == "--") {
        &args[1..]
    } else {
        args
    };
    let [group, command, rest @ ..] = args else {
        return None;
    };
    if group != "skills" || command != "plan" {
        return None;
    }
    let words: Vec<_> = rest.iter().map(|arg| arg.to_string_lossy()).collect();
    Some(run(&words))
}

enum Word<'a> {
    Option(&'static str, Option<&'a str>),
    Ambiguous(Vec<&'static str>),
    Unknown,
    Value,
}

fn classify(word: &str) -> Word<'_> {
    let (name, attached) = word
        .split_once('=')
        .map_or((word, None), |(name, value)| (name, Some(value)));
    if name.starts_with("--") && word != "--" {
        let matches: Vec<_> = OPTIONS
            .iter()
            .copied()
            .filter(|option| option.starts_with(name))
            .collect();
        match matches.as_slice() {
            [] => (),
            [option] => return Word::Option(option, attached),
            _ => return Word::Ambiguous(matches),
        }
    } else if name.starts_with("-h") {
        return Word::Option("--help", attached);
    }
    static NEGATIVE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^-\.?\d").expect("negative argument prefix"));
    if !word.starts_with('-')
        || word == "-"
        || word.contains(' ')
        || NEGATIVE.is_match(word).unwrap_or(false)
    {
        Word::Value
    } else {
        Word::Unknown
    }
}

fn choice(option: &str, value: &str, choices: &str) -> ExitCode {
    bad(&format!(
        "argument {option}: invalid choice: {} (choose from {choices})",
        python_repr(value)
    ))
}

fn run(words: &[Cow<'_, str>]) -> ExitCode {
    let mut words = words.iter().map(Cow::as_ref).peekable();
    let (mut task, mut stage, mut needs_file) = (None, None, None);
    let mut engine = Engine::default();
    let mut json = false;
    let mut extra = Vec::new();
    while let Some(word) = words.next() {
        if word == "--" {
            extra.push(word);
            extra.extend(words);
            break;
        }
        let (option, attached) = match classify(word) {
            Word::Option(option, attached) => (option, attached),
            Word::Value | Word::Unknown => {
                extra.push(word);
                continue;
            }
            Word::Ambiguous(choices) => {
                return bad(&format!(
                    "ambiguous option: {word} could match {}",
                    choices.join(", ")
                ));
            }
        };
        if matches!(option, "--help" | "--json") {
            if let Some(value) = attached {
                let label = if option == "--help" {
                    "-h/--help"
                } else {
                    option
                };
                return bad(&format!(
                    "argument {label}: ignored explicit argument {}",
                    python_repr(value)
                ));
            }
            if option == "--help" {
                emit(io::stdout(), &format!("{USAGE_TEXT}\n{HELP}\n"));
                return ExitCode::SUCCESS;
            }
            json = true;
            continue;
        }
        let value = match (attached, words.peek()) {
            (Some(value), _) => value,
            (None, Some(value)) if matches!(classify(value), Word::Value) => {
                let value = *value;
                words.next();
                value
            }
            _ => return bad(&format!("argument {option}: expected one argument")),
        };
        match option {
            "--task" => task = Some(value),
            "--stage" => {
                stage = Some(match value {
                    "initial" => Stage::Initial,
                    "correction" => Stage::Correction,
                    "review" => Stage::Review,
                    _ => return choice(option, value, "initial, correction, review"),
                })
            }
            "--engine" => {
                engine = match value {
                    "claude" => Engine::Claude,
                    "codex" => Engine::Codex,
                    _ => return choice(option, value, "claude, codex"),
                }
            }
            "--skill-needs" => needs_file = Some(Path::new(value)),
            _ => unreachable!("known option"),
        }
    }
    let (Some(task), Some(stage)) = (task, stage) else {
        let missing = match (task, stage) {
            (None, None) => "--task, --stage",
            (None, _) => "--task",
            _ => "--stage",
        };
        return bad(&format!("the following arguments are required: {missing}"));
    };
    if !extra.is_empty() {
        return unknown(&extra);
    }
    execute(task, stage, engine, needs_file, json)
}

fn execute(
    task: &str,
    stage: Stage,
    engine: Engine,
    needs_file: Option<&Path>,
    json: bool,
) -> ExitCode {
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => return diagnostic(ENVIRONMENT, error.to_string()),
    };
    let (project, state, _) = match toolkit_context(&env) {
        Ok(context) => context,
        Err(error) => return diagnostic(ENVIRONMENT, redact(&env, error)),
    };
    let state = env.cwd().join(state);
    let now = comparison_time(SystemTime::now());
    let result = plan::for_task(&DispatchRequest {
        env: &env,
        project: &project,
        state: &state,
        task,
        stage,
        engine,
        needs_file,
        now: &now,
    });
    let bundle = match result {
        Ok(result) => result.map(|finalized| finalized.bundle),
        Err(error) => {
            let status = if error.is_environment() {
                ENVIRONMENT
            } else {
                REFUSED
            };
            return diagnostic(status, redact(&env, error.to_string()));
        }
    };
    let plan = plan::Plan {
        task,
        stage,
        engine,
        bundle,
    };
    let output = if json {
        let value = serde_json::to_string_pretty(&plan).expect("skill plan is JSON");
        format!("{value}\n")
    } else {
        plan.text()
    };
    emit(io::stdout(), &output);
    ExitCode::SUCCESS
}

fn diagnostic(code: u8, message: String) -> ExitCode {
    emit(io::stderr(), &format!("{message}\n"));
    ExitCode::from(code)
}
