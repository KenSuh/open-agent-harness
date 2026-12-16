use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::process::ExitCode;

use oah_core::intent::python_repr;
use oah_core::paths::Env;
use oah_core::skills::find::{self, FindError, Provider, Request, Settings};

use super::public::{emit, toolkit_project_state};
use crate::cmd::{ENVIRONMENT, REFUSED, USAGE, capabilities::redact};

const FIND_USAGE: &str = "usage: oah skills find [-h] [--design P/D] [--design-stage S] [--check C]
                       [--tech LABEL=VALUE]
                       [--provider {seed,installed,skills-sh}]
                       [--public-query TEXT] [--public-source URL] [--need ID]
                       [--task T] [--subtask ID] [--constraint TEXT]
                       [--required]
                       [--dispatch-stage {initial,correction,review}]
                       [--engine {claude,codex}] [--needs FILE] [--out FILE]
                       [--json]";

const OPTIONS_HELP: &str = "
options:
  -h, --help            show this help message and exit
  --design P/D          use this design's stages, checks and technology
                        decisions
  --design-stage S      only this design stage, such as data
  --check C             only this check of the stage, such as entities
  --tech LABEL=VALUE    a technology decision without a design, such as
                        database=postgresql (repeatable)
  --provider {seed,installed,skills-sh}
                        only the stage catalog, only skills on this machine,
                        or also the skills.sh search
  --public-query TEXT   your own public search words for one need
  --public-source URL   the public https page that uses those exact words
  --need ID             the need id (from --json) the public query is for
  --task T              find for this started task's own skill needs (its
                        packet, scope and design); prints and with --out saves
                        the needs for oah skills select and oah call
  --subtask ID          with --task: one subtask's need, such as migrate
  --constraint TEXT     with --task: a local compatibility constraint such as
                        a version (kept as a digest, never searched;
                        repeatable)
  --required            with --task: the call refuses until this need is met
                        by a selected (or, with a design, an accepted linked)
                        skill
  --dispatch-stage {initial,correction,review}
                        with --task: the dispatch stage the need is for
                        (default initial)
  --engine {claude,codex}
                        with --task: the engine the task's next dispatch uses
                        (default claude)
  --needs FILE          with --task: search again for the needs in this file
  --out FILE            with --task: write the needs file here
  --json                print machine-readable JSON
";

const OPTIONS: &[&str] = &[
    "--help",
    "--design",
    "--design-stage",
    "--check",
    "--tech",
    "--provider",
    "--public-query",
    "--query",
    "--public-source",
    "--need",
    "--task",
    "--subtask",
    "--constraint",
    "--required",
    "--dispatch-stage",
    "--engine",
    "--needs",
    "--out",
    "--json",
];

pub(super) fn help() -> ExitCode {
    emit(io::stdout(), &format!("{FIND_USAGE}\n{OPTIONS_HELP}"));
    ExitCode::SUCCESS
}

pub(super) fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    let mut parsed = Parsed::default();
    match parse(args, &mut parsed) {
        Err(ParseStop::Help) => return Some(help()),
        _ if parsed.requires_source() => return None,
        Ok(()) => (),
        Err(ParseStop::Option(message)) => {
            return Some(fail(
                USAGE,
                format!("{FIND_USAGE}\noah skills find: error: {message}"),
            ));
        }
        Err(ParseStop::Unknown(words)) => {
            return Some(fail(
                USAGE,
                format!(
                    "usage: oah [-h] [--version] <command> ...\noah: error: unrecognized arguments: {words}"
                ),
            ));
        }
    }
    if std::env::var_os("OAH_WORKER").is_some_and(|value| value == "1") {
        return Some(fail(
            REFUSED,
            "OAH_SKILLS_WORKER_REFUSED: dispatched workers do not run oah skills find; nothing was searched, fetched or read. Skills reach a worker only through its run's managed bundle (oah skills read --run RUN --item N)",
        ));
    }
    let explicit_provider = parsed.get("--provider").and_then(Provider::named);
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(_) if explicit_provider.is_none() => return None,
        Err(error) => return Some(fail(ENVIRONMENT, error)),
    };
    let (project, state) = match toolkit_project_state(&env) {
        Ok(context) => context,
        Err(_) if explicit_provider.is_none() => return None,
        Err(error) => return Some(fail(ENVIRONMENT, redact(&env, error))),
    };
    let settings = match Settings::load(&project.root) {
        Ok(settings) => settings,
        Err(error) => return Some(fail(ENVIRONMENT, redact(&env, error.to_string()))),
    };
    let provider = explicit_provider.or(settings.provider)?;
    if ["--subtask", "--required", "--needs", "--out"]
        .into_iter()
        .any(|flag| parsed.set(flag))
        || !parsed.many("--constraint").is_empty()
    {
        return Some(fail(
            REFUSED,
            "OAH_SKILLS_USAGE: --subtask, --constraint, --required, --needs and --out go with --task",
        ));
    }
    let request = Request {
        provider,
        design: parsed.get("--design"),
        stage: parsed.get("--design-stage"),
        check: parsed.get("--check"),
        tech: parsed.many("--tech"),
        json: parsed.set("--json"),
    };
    Some(
        match find::render(
            request,
            &settings,
            &env,
            &project.root,
            &env.cwd().join(state),
        ) {
            Ok(text) => {
                emit(io::stdout(), &text);
                ExitCode::SUCCESS
            }
            Err(error) => {
                let code = match &error {
                    FindError::Design(error) => error.exit_code(),
                    _ => REFUSED,
                };
                fail(code, redact(&env, error.to_string()))
            }
        },
    )
}

fn fail(code: u8, message: impl std::fmt::Display) -> ExitCode {
    emit(io::stderr(), &format!("{message}\n"));
    ExitCode::from(code)
}

#[derive(Default)]
struct Parsed(BTreeMap<&'static str, Vec<String>>);

impl Parsed {
    fn requires_source(&self) -> bool {
        self.get("--provider") == Some("skills-sh")
            || [
                "--task",
                "--public-query",
                "--query",
                "--public-source",
                "--need",
            ]
            .into_iter()
            .any(|flag| self.set(flag))
    }

    fn get(&self, option: &str) -> Option<&str> {
        self.many(option).last().map(String::as_str)
    }

    fn many(&self, option: &str) -> &[String] {
        self.0.get(option).map_or(&[], Vec::as_slice)
    }

    fn set(&self, option: &str) -> bool {
        self.get(option).is_some_and(|value| !value.is_empty())
    }
}

enum ParseStop {
    Help,
    Option(String),
    Unknown(String),
}

fn parse(args: &[OsString], parsed: &mut Parsed) -> Result<(), ParseStop> {
    let mut unknown = Vec::new();
    let mut words = args.iter().map(|word| word.to_string_lossy()).peekable();
    while let Some(word) = words.next() {
        if word == "--" {
            unknown.push(word);
            unknown.extend(words);
            break;
        }
        let (name, attached) = word
            .split_once('=')
            .map_or((&*word, None), |(name, value)| (name, Some(value)));
        let option = if let Some(&exact) = OPTIONS.iter().find(|&&option| name == option) {
            exact
        } else if name.starts_with("-h") {
            if name != "-h" {
                return Err(ParseStop::Help);
            }
            "--help"
        } else {
            let matches = OPTIONS
                .iter()
                .copied()
                .filter(|option| name.starts_with("--") && option.starts_with(name))
                .collect::<Vec<_>>();
            match matches.as_slice() {
                [option] => *option,
                [] => {
                    unknown.push(word);
                    continue;
                }
                _ => {
                    return Err(ParseStop::Option(format!(
                        "ambiguous option: {word} could match {}",
                        matches.join(", ")
                    )));
                }
            }
        };
        if matches!(option, "--help" | "--required" | "--json") {
            if let Some(value) = attached {
                let label = if option == "--help" {
                    "-h/--help"
                } else {
                    option
                };
                return Err(ParseStop::Option(format!(
                    "argument {label}: ignored explicit argument {}",
                    python_repr(value)
                )));
            }
            if option == "--help" {
                return Err(ParseStop::Help);
            }
            parsed.0.insert(option, vec!["true".into()]);
            continue;
        }
        let value = attached
            .map(str::to_owned)
            .or_else(|| {
                words
                    .next_if(|word| is_value(word))
                    .map(|word| word.into_owned())
            })
            .ok_or_else(|| {
                ParseStop::Option(format!("argument {option}: expected one argument"))
            })?;
        let choices = match option {
            "--provider" => &["seed", "installed", "skills-sh"][..],
            "--dispatch-stage" => &["initial", "correction", "review"],
            "--engine" => &["claude", "codex"],
            _ => &[],
        };
        if !choices.is_empty() && !choices.contains(&value.as_str()) {
            return Err(ParseStop::Option(format!(
                "argument {option}: invalid choice: {} (choose from {})",
                python_repr(&value),
                choices.join(", ")
            )));
        }
        if matches!(option, "--tech" | "--constraint") {
            parsed.0.entry(option).or_default().push(value);
        } else {
            parsed.0.insert(option, vec![value]);
        }
    }
    if !unknown.is_empty() {
        return Err(ParseStop::Unknown(unknown.join(" ")));
    }
    Ok(())
}

fn is_value(word: &str) -> bool {
    word.strip_prefix('-').is_none_or(|rest| {
        let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
        match rest.split_once('.') {
            Some((integer, fraction)) => {
                !fraction.is_empty() && digits(integer) && digits(fraction)
            }
            None => digits(rest),
        }
    })
}
