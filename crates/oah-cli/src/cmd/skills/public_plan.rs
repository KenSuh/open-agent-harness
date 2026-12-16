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
const ROOT_CHOICES: &str = "'bridge', 'call', 'wait', 'worker-run', 'capabilities', 'check', 'ci', \
    'design', 'doctor', 'eval', 'fix', 'gates', 'graph', 'hook', 'hooks', 'impact', 'init', 'intent', \
    'land', 'start', 'renew', 'status', 'finish', 'release', 'log', 'models', 'packet', 'preflight', \
    'recommend', 'review', 'rules', 'skills', 'sources', 'update', 'wiki'";

fn bad(message: &str) -> ExitCode {
    emit(
        io::stderr(),
        &format!("{USAGE_TEXT}\noah skills plan: error: {message}\n"),
    );
    ExitCode::from(USAGE)
}

fn root_error(message: &str) -> ExitCode {
    emit(
        io::stderr(),
        &format!("usage: oah [-h] [--version] <command> ...\noah: error: {message}\n"),
    );
    ExitCode::from(USAGE)
}

pub(super) fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    let leading_separator = args.first().is_some_and(|arg| arg == "--");
    let args = &args[usize::from(leading_separator)..];
    let [group, command, rest @ ..] = args else {
        return None;
    };
    if group != "skills" || command != "plan" {
        return None;
    }
    if leading_separator {
        return Some(root_error(&format!(
            "argument <command>: invalid choice: '--' (choose from {ROOT_CHOICES})"
        )));
    }
    let words: Vec<_> = rest.iter().map(|arg| arg.to_string_lossy()).collect();
    Some(run(&words))
}

enum Word<'a> {
    Option(&'static str, Option<&'a str>),
    Unknown,
    Value,
}

fn classify(word: &str) -> Result<Word<'_>, String> {
    let (name, attached) = word
        .split_once('=')
        .map_or((word, None), |(name, value)| (name, Some(value)));
    if name.starts_with("--") {
        let matches: Vec<_> = OPTIONS
            .iter()
            .copied()
            .filter(|option| option.starts_with(name))
            .collect();
        match matches.as_slice() {
            [] => (),
            [option] => return Ok(Word::Option(option, attached)),
            _ => {
                return Err(format!(
                    "ambiguous option: {word} could match {}",
                    matches.join(", ")
                ));
            }
        }
    } else if let Some(tail) = word.strip_prefix("-h") {
        let tail = tail.trim_start_matches('h');
        let value = tail
            .strip_prefix('=')
            .or_else(|| tail.starts_with('-').then_some(tail));
        return Ok(Word::Option("--help", value));
    }
    static NEGATIVE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A-(?:[\d&&\p{Age:14.0}]+|[\d&&\p{Age:14.0}]*\.[\d&&\p{Age:14.0}]+)\n?\z")
            .expect("negative argument")
    });
    if !word.starts_with('-')
        || word == "-"
        || word.contains(' ')
        || NEGATIVE.is_match(word).unwrap_or(false)
    {
        Ok(Word::Value)
    } else {
        Ok(Word::Unknown)
    }
}

fn argument_repr(value: &str) -> String {
    static UNASSIGNED_311: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\P{Age:14.0}").expect("unassigned in Unicode 14"));
    UNASSIGNED_311
        .replace_all(
            &python_repr(value),
            |captures: &fancy_regex::Captures<'_, str>| {
                let code = u32::from(captures[0].chars().next().expect("one Unicode character"));
                if code <= 0xffff {
                    format!("\\u{code:04x}")
                } else {
                    format!("\\U{code:08x}")
                }
            },
        )
        .into_owned()
}

fn choice(option: &str, value: &str, choices: &str) -> ExitCode {
    bad(&format!(
        "argument {option}: invalid choice: {} (choose from {choices})",
        argument_repr(value)
    ))
}

fn run(words: &[Cow<'_, str>]) -> ExitCode {
    let end = words
        .iter()
        .position(|word| word == "--")
        .unwrap_or(words.len());
    let (options, trailing) = words.split_at(end);
    if let Some(word) = options.iter().find(|word| word.starts_with("--=")) {
        return root_error(&format!(
            "ambiguous option: {word} could match --help, --version"
        ));
    }
    // CPython 3.11 rejects lexical ambiguities before evaluating actions, including help.
    let mut tokens = Vec::with_capacity(options.len());
    for word in options.iter().map(Cow::as_ref) {
        match classify(word) {
            Ok(token) => tokens.push((word, token)),
            Err(error) => return bad(&error),
        }
    }
    let mut tokens = tokens.into_iter().peekable();
    let (mut task, mut stage, mut needs_file) = (None, None, None);
    let mut engine = Engine::default();
    let mut json = false;
    let mut extra = Vec::new();
    while let Some((word, token)) = tokens.next() {
        let (option, attached) = match token {
            Word::Option(option, attached) => (option, attached),
            Word::Value | Word::Unknown => {
                extra.push(word);
                continue;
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
                    argument_repr(value)
                ));
            }
            if option == "--help" {
                emit(io::stdout(), &format!("{USAGE_TEXT}\n{HELP}\n"));
                return ExitCode::SUCCESS;
            }
            json = true;
            continue;
        }
        let value = match (attached, tokens.peek()) {
            (Some(value), _) => value,
            (None, Some((value, Word::Value))) => {
                let value = *value;
                tokens.next();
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
                    _ => return choice(option, value, "'initial', 'correction', 'review'"),
                })
            }
            "--engine" => {
                engine = match value {
                    "claude" => Engine::Claude,
                    "codex" => Engine::Codex,
                    _ => return choice(option, value, "'claude', 'codex'"),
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
    extra.extend(trailing.iter().map(Cow::as_ref));
    if !extra.is_empty() {
        return root_error(&format!("unrecognized arguments: {}", extra.join(" ")));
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
