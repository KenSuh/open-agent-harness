use clap::Command;
use oah_core::{
    ci::{self, Choice, Detection, Error, Plan, WORKFLOW_PATH},
    intent::python_repr,
    paths::Env,
};
use std::{
    ffi::OsString,
    io::{self, Write},
    process::ExitCode,
};

const ACTION: &str = "write a starter workflow: tests on your OSes plus a secret scan";
const MAIN_USAGE: &str = "usage: oah [-h] [--version] <command> ...";
const CI_USAGE: &str = "usage: oah ci [-h] <action> ...";
const INIT_USAGE: &str = "usage: oah ci init [-h] [--os OS] [--test-command TEST_COMMAND] [--dry-run]\n                   [--yes] [--force]";

fn ci_help() -> String {
    format!(
        "{CI_USAGE}\n\npositional arguments:\n  <action>\n    init      {ACTION}\n\noptions:\n  -h, --help  show this help message and exit\n"
    )
}

fn init_help() -> String {
    format!(
        "{INIT_USAGE}\n
Write .github/workflows/oah-ci.yml after showing it in full. Nothing is
written until you confirm, or pass --yes.

options:
  -h, --help            show this help message and exit
  --os OS               comma-separated runners to test on: macos, windows,
                        linux (default: this computer's OS)
  --test-command TEST_COMMAND
                        the command that runs your tests (default: detected)
  --dry-run             show the workflow and write nothing
  --yes                 accept the detected command and write without asking
  --force               with --yes, replace an existing workflow file (its
                        diff is still shown)
"
    )
}

pub fn command() -> Command {
    Command::new("ci")
        .about("set up GitHub Actions checks for this project")
        .override_help(ci_help())
        .subcommand(
            Command::new("init")
                .about(ACTION)
                .override_help(init_help()),
        )
}

pub fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    if args.iter().eq(["help", "ci"]) {
        return Some(report(out(&ci_help())));
    }
    if args.iter().eq(["help", "ci", "init"]) {
        return Some(report(out(&init_help())));
    }
    if args.first()? != "ci" {
        return None;
    }
    let args = args[1..]
        .iter()
        .map(|arg| arg.to_string_lossy())
        .collect::<Vec<_>>();
    let args = args.iter().map(|arg| arg.as_ref()).collect::<Vec<_>>();
    Some(report(route(&args)))
}

fn route(args: &[&str]) -> Result<(), Error> {
    let mut extra = Vec::new();
    let mut args = args.iter().copied();
    while let Some(arg) = args.next() {
        if arg == "-h" || arg.starts_with("--h") && "--help".starts_with(arg) {
            return out(&ci_help());
        }
        if arg == "init" {
            return match parse(args)? {
                Some((options, remainder)) => {
                    extra.extend(remainder);
                    if extra.is_empty() {
                        init(options)
                    } else {
                        Err(unrecognized(&extra))
                    }
                }
                None => out(&init_help()),
            };
        }
        if is_value(arg) || arg == "--" {
            return Err(usage(
                CI_USAGE,
                "oah ci",
                &format!(
                    "argument <action>: invalid choice: {} (choose from init)",
                    python_repr(arg)
                ),
            ));
        }
        extra.push(arg);
    }
    Err(usage(
        CI_USAGE,
        "oah ci",
        "the following arguments are required: <action>",
    ))
}

#[derive(Default)]
struct Options<'a> {
    os: Option<&'a str>,
    command: Option<&'a str>,
    dry_run: bool,
    yes: bool,
    force: bool,
}

fn usage(usage: &str, prog: &str, problem: &str) -> Error {
    Error::new(2, format!("{usage}\n{prog}: error: {problem}"))
}

fn unrecognized(args: &[&str]) -> Error {
    usage(
        MAIN_USAGE,
        "oah",
        &format!("unrecognized arguments: {}", args.join(" ")),
    )
}

fn is_value(arg: &str) -> bool {
    !arg.starts_with('-')
        || arg == "-"
        || arg.contains(' ')
        || arg.strip_prefix('-').is_some_and(|rest| {
            let mut pieces = rest.split('.');
            let first = pieces.next().unwrap_or_default();
            match pieces.next() {
                None => !first.is_empty() && first.bytes().all(|b| b.is_ascii_digit()),
                Some(tail) => {
                    !tail.is_empty()
                        && first
                            .bytes()
                            .chain(tail.bytes())
                            .all(|b| b.is_ascii_digit())
                        && pieces.next().is_none()
                }
            }
        })
}

fn parse<'a>(
    args: impl Iterator<Item = &'a str>,
) -> Result<Option<(Options<'a>, Vec<&'a str>)>, Error> {
    let problem = |detail: &str| usage(INIT_USAGE, "oah ci init", detail);
    let mut args = args.peekable();
    let mut options = Options::default();
    let mut extra = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--" {
            extra.push(arg);
            extra.extend(args);
            break;
        }
        let (name, value) = arg
            .split_once('=')
            .map_or((arg, None), |(name, value)| (name, Some(value)));
        let option = if name == "-h" {
            Some("--help")
        } else {
            [
                "--os",
                "--test-command",
                "--dry-run",
                "--yes",
                "--force",
                "--help",
            ]
            .into_iter()
            .find(|option| name.starts_with("--") && option.starts_with(name))
        };
        match option {
            Some(option @ ("--os" | "--test-command")) => {
                let value = value
                    .or_else(|| args.next_if(|arg| is_value(arg)))
                    .ok_or_else(|| problem(&format!("argument {option}: expected one argument")))?;
                if option == "--os" {
                    options.os = Some(value);
                } else {
                    options.command = Some(value);
                }
            }
            Some(option) => {
                if let Some(value) = value {
                    let display = if option == "--help" {
                        "-h/--help"
                    } else {
                        option
                    };
                    return Err(problem(&format!(
                        "argument {display}: ignored explicit argument {}",
                        python_repr(value)
                    )));
                }
                match option {
                    "--dry-run" => options.dry_run = true,
                    "--yes" => options.yes = true,
                    "--force" => options.force = true,
                    _ => return Ok(None),
                }
            }
            None => extra.push(arg),
        }
    }
    Ok(Some((options, extra)))
}

fn report(result: Result<(), Error>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let mut stderr = io::stderr().lock();
            let _ = emit(&mut stderr, &format!("{error}\n"));
            ExitCode::from(error.exit)
        }
    }
}

fn emit(stream: &mut impl Write, text: &str) -> io::Result<()> {
    if cfg!(windows) {
        stream.write_all(text.replace('\n', "\r\n").as_bytes())
    } else {
        stream.write_all(text.as_bytes())
    }
}

fn out(text: &str) -> Result<(), Error> {
    emit(&mut io::stdout().lock(), text).map_err(|err| Error::new(69, err.to_string()))
}

fn not_written(reason: &str) -> Error {
    Error::new(
        1,
        format!(
            "OAH_CI_NOT_WRITTEN: {reason} Nothing was written; run oah ci init again when you are ready."
        ),
    )
}

fn ask(question: &str) -> Result<String, Error> {
    let mut stdout = io::stdout().lock();
    emit(&mut stdout, &format!("{question} "))
        .and_then(|()| stdout.flush())
        .map_err(|err| Error::new(69, err.to_string()))?;
    drop(stdout);
    let mut line = String::new();
    if io::stdin()
        .read_line(&mut line)
        .map_err(|err| not_written(&format!("Could not read an answer ({err}).")))?
        == 0
    {
        out("\n")?;
        return Err(not_written("No answer was given (end of input)."));
    }
    Ok(ci::strip(&line).to_owned())
}

fn yes(question: &str, default: bool) -> Result<bool, Error> {
    let hint = if default { "Y/n" } else { "y/N" };
    let answer = ask(&format!("{question} [{hint}]"))?;
    Ok(if answer.is_empty() {
        default
    } else {
        answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")
    })
}

fn show_steps(item: &Detection) -> Result<(), Error> {
    for step in &item.steps {
        out(&format!("    {}\n", step.run))?;
    }
    Ok(())
}

enum ChoiceInput<'a> {
    Detected(&'a Detection),
    Typed(String),
}

fn choose<'a>(found: &'a [Detection], options: &Options<'_>) -> Result<ChoiceInput<'a>, Error> {
    let interactive = !options.dry_run && !options.yes;
    let prompt = match found {
        [] => {
            out(
                "oah could not find a test command (it looks for Python, Node.js, Go and Rust projects).\n",
            )?;
            if !interactive {
                out("The workflow gets a placeholder step that fails until you edit it.\n")?;
                return Ok(ChoiceInput::Typed(String::new()));
            }
            "Type the command that runs your tests, or press Enter to leave a placeholder step to edit later:"
        }
        [item] => {
            out(&format!(
                "Detected test command for {} ({}):\n",
                item.label, item.reason
            ))?;
            show_steps(item)?;
            if !interactive || yes("Use these steps?", true)? {
                return Ok(ChoiceInput::Detected(item));
            }
            "Type the command that runs your tests (or press Enter for a placeholder step to edit later):"
        }
        _ => {
            out("This project matches several kinds of tests:\n")?;
            for (index, item) in found.iter().enumerate() {
                out(&format!(
                    "  {}. {}: {}\n",
                    index + 1,
                    item.label,
                    item.reason
                ))?;
                show_steps(item)?;
            }
            if options.dry_run {
                out("(dry run: showing choice 1; a real run asks you to pick)\n")?;
                return Ok(ChoiceInput::Detected(&found[0]));
            }
            if options.yes {
                let labels = found
                    .iter()
                    .map(|item| item.label)
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(Error::new(
                    1,
                    format!(
                        "OAH_CI_AMBIGUOUS: --yes cannot pick between {labels}; rerun without --yes to pick one, or pass the command with --test-command"
                    ),
                ));
            }
            let count = found.len();
            let answer = ask(&format!("Which one should CI run? Type 1-{count}:"))?;
            return ci::choice_index(&answer)
                .and_then(|index| found.get(index))
                .map(ChoiceInput::Detected)
                .ok_or_else(|| {
                    not_written(&format!(
                        "{} is not one of 1-{count}.",
                        python_repr(&answer)
                    ))
                });
        }
    };
    Ok(ChoiceInput::Typed(ask(prompt)?))
}

fn init(options: Options<'_>) -> Result<(), Error> {
    let env = Env::from_process().map_err(|err| Error::new(69, err.to_string()))?;
    let root = ci::project_root(&env)?;
    let settings = ci::settings(&root)?;
    let runners = match options.os {
        Some(oses) => ci::parse_runners(oses.split(','))?,
        None => settings.runners,
    };
    let found;
    let selected;
    let choice = match options.command.or(settings.command.as_deref()) {
        Some(command) => Choice::Command(ci::check_command(command)?),
        None => {
            found = ci::detect(&root);
            selected = choose(&found, &options)?;
            match &selected {
                ChoiceInput::Detected(item) => Choice::Detected(item),
                ChoiceInput::Typed(text) if !text.is_empty() => Choice::Command(text),
                ChoiceInput::Typed(_) => Choice::Placeholder,
            }
        }
    };
    let plan = Plan::new(&root, &runners, choice)?;
    let exists = plan.exists();
    let state = if exists {
        "replaces the existing file"
    } else {
        "new file"
    };
    out(&format!(
        "\n----- {WORKFLOW_PATH} ({state}) -----\n{}----- end of {WORKFLOW_PATH} -----\n",
        plan.text()
    ))?;
    if plan.placeholder() {
        out(
            "Note: the 'Run tests (edit me)' step fails on purpose until you put your test command in it.\n",
        )?;
    }
    if plan.up_to_date() {
        return out(&format!(
            "{WORKFLOW_PATH} is already up to date; nothing to do.\n"
        ));
    }
    if exists {
        out(&format!(
            "\nChanges to your existing {WORKFLOW_PATH}:\n{}",
            plan.diff()
        ))?;
    }
    if options.dry_run {
        return out("\ndry run: nothing was written.\n");
    }
    if options.yes {
        if exists && !options.force {
            return Err(Error::new(
                1,
                format!(
                    "OAH_CI_EXISTS: {WORKFLOW_PATH} already exists and --yes alone never replaces it. Rerun without --yes to review the diff and answer, or pass --force --yes to replace it"
                ),
            ));
        }
    } else {
        let question = if exists {
            format!("Replace {WORKFLOW_PATH} with this version?")
        } else {
            format!("Write {WORKFLOW_PATH}?")
        };
        if !yes(&question, false)? {
            return Err(not_written("You did not confirm."));
        }
    }
    plan.write()?;
    out(&format!(
        "OAH_CI_WRITTEN path={WORKFLOW_PATH}\nNext: commit and push this file, then open the Actions tab of your repository on GitHub. To make these checks required on your default branch, see the oah CI starter guide (docs/ci-starter.md).\n"
    ))
}
