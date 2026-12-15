use crate::cmd::{ENVIRONMENT, REFUSED, USAGE};
use oah_core::Error;
use oah_core::fsx::LockOptions;
use oah_core::intent::python_repr;
use oah_core::paths::{Env, PathsErrorKind, git_worktree_root};
use oah_core::rules::{LANGS, Lang, apply_sync, plan_public_sync};
use oah_core::tasks::CancelToken;
use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;

const ROOT_USAGE: &str = "usage: oah [-h] [--version] <command> ...";
const RULES_USAGE: &str = "usage: oah rules [-h] <rules command> ...";
const RULES_HELP: &str = concat!(
    "\npositional arguments:\n",
    "  <rules command>\n",
    "    sync           write or update the managed block and the @AGENTS.md import\n",
    "    check          report drift from the template (reads only; exit 1 on\n",
    "                   drift)\n",
    "\noptions:\n",
    "  -h, --help       show this help message and exit\n",
);
const VERB_HELP: &str = concat!(
    "\noptions:\n",
    "  -h, --help      show this help message and exit\n",
    "  --lang {en,ko}  block language (default: the block's current language, else\n",
    "                  en)\n",
);
const DRIFT_HINT: &str = "Run `oah rules sync` to update AGENTS.md and CLAUDE.md.\n";

pub fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    match args {
        [help, rules] if help == "help" && rules == "rules" => Some(help_for(None)),
        [help, rules, action]
            if help == "help"
                && rules == "rules"
                && matches!(action.to_str(), Some("sync" | "check")) =>
        {
            Some(help_for(action.to_str()))
        }
        [rules, tail @ ..] if rules == "rules" => {
            if matches!(tail, [action, options @ ..] if matches!(action.to_str(), Some("sync" | "check"))
            && options.iter().take_while(|arg| *arg != "--").any(|arg| {
                    arg.to_str().is_some_and(|arg| {
                        let name = arg.split_once('=').map_or(arg, |(name, _)| name);
                        name == "--json" || (action == "sync" && name == "--approve-upgrade")
                    })
            })) {
                return None;
            }
            Some(parse(tail))
        }
        [separator, rules, tail @ ..] if separator == "--" && rules == "rules" => Some(parse(tail)),
        _ => None,
    }
}

fn usage(verb: Option<&str>) -> String {
    verb.map_or_else(
        || RULES_USAGE.to_owned(),
        |name| format!("usage: oah rules {name} [-h] [--lang {{en,ko}}]"),
    )
}

fn help_for(verb: Option<&str>) -> ExitCode {
    let help = if verb.is_some() {
        VERB_HELP
    } else {
        RULES_HELP
    };
    output(format_args!("{}\n{help}", usage(verb)));
    ExitCode::SUCCESS
}

fn parser_error(verb: Option<&str>, message: &str) -> ExitCode {
    let suffix = verb.map_or_else(String::new, |name| format!(" {name}"));
    diagnostic(format_args!(
        "{}\noah rules{suffix}: error: {message}\n",
        usage(verb)
    ));
    ExitCode::from(USAGE)
}

fn flag(word: &str, name: &str) -> bool {
    word.starts_with("--") && word.len() > 2 && name.starts_with(word)
}

fn is_option(word: &str) -> bool {
    word.len() > 1 && word.starts_with('-') && !word.contains(' ') && word.parse::<f64>().is_err()
}

fn parse(args: &[OsString]) -> ExitCode {
    let mut args = args.iter().map(|arg| arg.to_string_lossy()).peekable();
    let mut verb = None;
    let mut lang = None;
    let mut unknown = Vec::new();
    let mut separated = false;
    while let Some(word) = args.next() {
        let (name, value) = word
            .split_once('=')
            .map_or((word.as_ref(), None), |(name, value)| (name, Some(value)));
        if !separated {
            if flag(name, "--help") || word.starts_with("-h") {
                if let Some(value) = value
                    && (name == "-h" || flag(name, "--help"))
                {
                    return parser_error(
                        verb,
                        &format!(
                            "argument -h/--help: ignored explicit argument {}",
                            python_repr(value)
                        ),
                    );
                }
                return help_for(verb);
            }
            if word == "--" {
                separated = true;
                if verb.is_some() {
                    unknown.push(word);
                }
                continue;
            }
            if verb.is_some() && flag(name, "--lang") {
                let next = if let Some(value) = value {
                    value.to_owned()
                } else if args.peek().is_some_and(|next| !is_option(next)) {
                    args.next().expect("argument was peeked").into_owned()
                } else {
                    return parser_error(verb, "argument --lang: expected one argument");
                };
                match Lang::parse(&next) {
                    Some(value) => lang = Some(value.as_str()),
                    None => {
                        return parser_error(
                            verb,
                            &format!(
                                "argument --lang: invalid choice: {} (choose from {})",
                                python_repr(&next),
                                LANGS.join(", "),
                            ),
                        );
                    }
                }
                continue;
            }
        }
        if verb.is_some() || (!separated && is_option(&word)) {
            unknown.push(word);
        } else {
            verb = match word.as_ref() {
                "check" => Some("check"),
                "sync" => Some("sync"),
                _ => {
                    return parser_error(
                        None,
                        &format!(
                            "argument <rules command>: invalid choice: {} (choose from sync, check)",
                            python_repr(&word)
                        ),
                    );
                }
            };
            separated = false;
        }
    }
    let Some(verb) = verb else {
        return parser_error(
            None,
            "the following arguments are required: <rules command>",
        );
    };
    if !unknown.is_empty() {
        diagnostic(format_args!(
            "{ROOT_USAGE}\noah: error: unrecognized arguments: {}\n",
            unknown.join(" ")
        ));
        return ExitCode::from(USAGE);
    }
    run(verb, lang)
}

fn run(verb: &str, lang: Option<&str>) -> ExitCode {
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => return environment_error(format_args!("{error}")),
    };
    let root = match git_worktree_root(&env, env.cwd()) {
        Ok(Some(root)) => root,
        Err(error) if error.kind() == PathsErrorKind::GitMissing => {
            return environment_error(format_args!("OAH_GIT_MISSING: git was not found on PATH"));
        }
        Err(error) if error.kind() != PathsErrorKind::GitProbeFailed => {
            return environment_error(format_args!("{error}"));
        }
        _ => {
            return environment_error(format_args!(
                "OAH_NOT_A_REPO: {} is not inside a git repository",
                env.cwd().display()
            ));
        }
    };
    let plan = match plan_public_sync(&root, lang) {
        Ok(plan) => plan,
        Err(error @ (Error::Config(_) | Error::Rules(_))) if verb == "check" => {
            output(format_args!("{error}\n{DRIFT_HINT}"));
            return ExitCode::from(REFUSED);
        }
        Err(error @ (Error::Config(_) | Error::Rules(_))) => {
            diagnostic(format_args!("{error}\n"));
            return ExitCode::from(REFUSED);
        }
        Err(error) => return environment_error(format_args!("{error}")),
    };
    if verb == "check" {
        let drift = plan.drift();
        if drift.is_empty() {
            output(format_args!("OAH_RULES_IN_SYNC\n"));
            return ExitCode::SUCCESS;
        }
        for line in drift {
            output(format_args!("{}: {}\n", line.code, line.message));
        }
        output(format_args!("{DRIFT_HINT}"));
        return ExitCode::from(REFUSED);
    }
    let result = apply_sync(&plan, &CancelToken::new(), LockOptions::default());
    if let Some(error) = result.error {
        return environment_error(format_args!("{error}"));
    }
    let changed = result
        .items
        .iter()
        .map(|(path, _, _)| *path)
        .collect::<Vec<_>>()
        .join(",");
    let changed = if changed.is_empty() {
        "nothing"
    } else {
        &changed
    };
    output(format_args!(
        "OAH_RULES_SYNCED lang={} changed={changed} agents_bytes={} block_bytes={}\n",
        plan.rules.lang.as_str(),
        plan.rules.agents_after.len(),
        plan.rules.block_bytes
    ));
    ExitCode::SUCCESS
}

fn environment_error(message: std::fmt::Arguments<'_>) -> ExitCode {
    diagnostic(format_args!("{message}\n"));
    ExitCode::from(ENVIRONMENT)
}

fn write(stream: &mut impl Write, message: std::fmt::Arguments<'_>) {
    if cfg!(windows) {
        let _ = stream.write_all(message.to_string().replace('\n', "\r\n").as_bytes());
    } else {
        let _ = stream.write_fmt(message);
    }
}

fn output(message: std::fmt::Arguments<'_>) {
    write(&mut io::stdout().lock(), message);
}

fn diagnostic(message: std::fmt::Arguments<'_>) {
    write(&mut io::stderr().lock(), message);
}
