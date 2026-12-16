use clap::builder::ValueParser;
use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fancy_regex::Regex;
use num_bigint::BigInt;
use oah_core::intent::python_repr;
use oah_core::lease_document::{
    DesignCarryRequest, carry_design, read_design_context, read_design_revision,
    read_design_status, reconcile_design, recover_design, write_design_project,
};
use oah_core::paths::{Env, PathsErrorKind, Project, ProjectKind, locate_project};
use oah_core::{Coded, design_records::DesignReadError};
use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::LazyLock;

const ROOT_USAGE: &str = "usage: oah [-h] [--version] <command> ...";
const GROUP_USAGE: &str = "usage: oah design [-h] <design command> ...";
const PROJECT_USAGE: &str = "usage: oah design project [-h] <project command> ...";
const ADD_USAGE: &str = "usage: oah design project add [-h] --title TITLE [--event EVENT] project";
const RENAME_USAGE: &str =
    "usage: oah design project rename [-h] --title TITLE [--event EVENT] project";
const PROJECT_HELP: &str = "
positional arguments:
  <project command>
    add              register a project; its designs then change only on this
                     branch
    rename           change a project's title; its ID and files stay

options:
  -h, --help         show this help message and exit\n";
const ADD_HELP: &str = "
positional arguments:
  project        the project ID, such as academy-booking

options:
  -h, --help     show this help message and exit
  --title TITLE  the name people see, in any language
  --event EVENT  an ID for this change, so a retry never repeats it\n";
const RENAME_HELP: &str = "
positional arguments:
  project

options:
  -h, --help     show this help message and exit
  --title TITLE
  --event EVENT\n";
const STATUS_USAGE: &str = "usage: oah design status [-h] [--json] [project] [design]";
const SHOW_USAGE: &str =
    "usage: oah design show [-h] [--revision REVISION] [--part PART] project design";
const CONTEXT_USAGE: &str = "usage: oah design context [-h] project design";
const RECONCILE_USAGE: &str = "usage: oah design reconcile [-h] [project] [design]";
const RECOVER_USAGE: &str = "usage: oah design recover [-h] [--resolved]";
const RECOVER_HELP: &str = "
options:
  -h, --help  show this help message and exit
  --resolved  after fixing a recovery conflict by hand: keep the journal aside
              and go on\n";
const CHECK_USAGE: &str = "usage: oah design check [-h] --revision REVISION --digest DIGEST [--accepted]\n                        project design";
const CARRY_USAGE: &str = "usage: oah design carry [-h] --agent AGENT --revision REVISION --digest DIGEST\n                        --reason REASON\n                        task";
const CARRY_HELP: &str = "\npositional arguments:\n  task\n\noptions:\n  -h, --help           show this help message and exit\n  --agent AGENT        who decides; the lease holder while the lease is open\n  --revision REVISION  the newest revision you read (oah design task)\n  --digest DIGEST      that revision's digest\n  --reason REASON      why the change does not affect the task, in one line\n";
const ACTIONS: &str = "project, new, save, accept, status, show, context, check, coverage, reconcile, recover, task, carry";
const GROUP_HELP: &str = "\n\
Designs live in .oah/designs (the record) and in <wiki>/designs (the pages\n\
people read and edit). Designs change only on the branch their project was\n\
registered on; every branch can read them.\n
positional arguments:
  <design command>
    project         register a design project, or change its title
    new             create a design at its first revision
    save            save a change as the next revision of the revision you
                    read
    accept          record that a revision is approved for implementation
    status          list projects and designs, or show one design's history
                    (reads only)
    show            print one part of a design (reads only)
    context         print everything about one design as JSON (reads only)
    check           fail unless a revision and digest are still the design's
                    current ones
    coverage        the nine design stages: status, re-checks, skills and gaps
                    (reads only), or `coverage edit` to build a new coverage
                    part
    reconcile       rewrite the design pages and lists from the records
    recover         finish or check an interrupted design write
    task            show the design a task follows, its state and its text
                    (reads only)
    carry           record that a design change does not change a task, so its
                    evidence keeps counting

options:
  -h, --help        show this help message and exit\n";
const SHOW_HELP: &str = "
positional arguments:
  project
  design

options:
  -h, --help           show this help message and exit
  --revision REVISION
  --part PART\n";
const CONTEXT_HELP: &str = "
positional arguments:
  project
  design

options:
  -h, --help  show this help message and exit\n";
const RECONCILE_HELP: &str = CONTEXT_HELP;
const CHECK_HELP: &str = "
positional arguments:
  project
  design

options:
  -h, --help           show this help message and exit
  --revision REVISION
  --digest DIGEST
  --accepted           compare with the accepted revision instead\n";

const STATUS_HELP: &str = "\
\n\
positional arguments:
  project
  design

options:
  -h, --help  show this help message and exit
  --json\n";

pub fn command() -> Command {
    fn action(name: &'static str) -> Command {
        Command::new(name)
            .infer_long_args(true)
            .args_override_self(true)
            .arg(Arg::new("project").value_name("project").required(true))
            .arg(Arg::new("design").value_name("design").required(true))
    }
    let revision = Arg::new("revision")
        .long("revision")
        .value_name("REVISION")
        .allow_negative_numbers(true)
        .value_parser(ValueParser::new(parse_revision));
    let project_action = |name| {
        Command::new(name)
            .infer_long_args(true)
            .args_override_self(true)
            .arg(
                Arg::new("project")
                    .value_name("project")
                    .required(true)
                    .allow_negative_numbers(true),
            )
            .arg(
                Arg::new("title")
                    .long("title")
                    .value_name("TITLE")
                    .required(true)
                    .allow_negative_numbers(true),
            )
            .arg(
                Arg::new("event")
                    .long("event")
                    .value_name("EVENT")
                    .allow_negative_numbers(true),
            )
    };
    Command::new("design")
        .about("keep each product's design, its revisions and its wiki pages")
        .subcommand_required(true)
        .disable_help_subcommand(true)
        .infer_long_args(true)
        .subcommand(
            Command::new("project")
                .subcommand_required(true)
                .disable_help_subcommand(true)
                .subcommand(project_action("add"))
                .subcommand(project_action("rename")),
        )
        .subcommand(
            Command::new("status")
                .infer_long_args(true)
                .args_override_self(true)
                .arg(Arg::new("project").allow_negative_numbers(true))
                .arg(Arg::new("design").allow_negative_numbers(true))
                .arg(Arg::new("json").long("json").action(ArgAction::SetTrue)),
        )
        .subcommand(
            action("show")
                .arg(revision.clone())
                .arg(Arg::new("part").long("part").default_value("design")),
        )
        .subcommand(action("context"))
        .subcommand(write::new(action("new")))
        .subcommand(write::save(action("save")))
        .subcommand(write::accept(action("accept"), revision.clone()))
        .subcommand(coverage::command(revision.clone()))
        .subcommand(
            Command::new("reconcile")
                .arg(Arg::new("project"))
                .arg(Arg::new("design")),
        )
        .subcommand(
            Command::new("recover")
                .infer_long_args(true)
                .args_override_self(true)
                .arg(
                    Arg::new("resolved")
                        .long("resolved")
                        .action(ArgAction::SetTrue),
                ),
        )
        .subcommand(
            action("check")
                .arg(revision.clone().required(true))
                .arg(Arg::new("digest").long("digest").required(true))
                .arg(
                    Arg::new("accepted")
                        .long("accepted")
                        .action(ArgAction::SetTrue),
                ),
        )
        .subcommand(
            Command::new("carry")
                .infer_long_args(true)
                .args_override_self(true)
                .arg(
                    Arg::new("task")
                        .value_name("task")
                        .required(true)
                        .allow_negative_numbers(true),
                )
                .arg(
                    Arg::new("agent")
                        .long("agent")
                        .value_name("AGENT")
                        .required(true)
                        .allow_negative_numbers(true),
                )
                .arg(revision.required(true))
                .arg(
                    Arg::new("digest")
                        .long("digest")
                        .value_name("DIGEST")
                        .required(true)
                        .allow_negative_numbers(true),
                )
                .arg(
                    Arg::new("reason")
                        .long("reason")
                        .value_name("REASON")
                        .required(true)
                        .allow_negative_numbers(true),
                ),
        )
}

pub(super) fn parse_revision(value: &str) -> Result<BigInt, String> {
    static INTEGER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[+-]?\d(?:_?\d)*$").expect("integer argument"));
    let digits = value.trim();
    if INTEGER.is_match(digits).unwrap_or(false) {
        let number: String = digits
            .chars()
            .filter(|&ch| ch != '_')
            .map(|ch| {
                if ch.is_ascii() {
                    ch
                } else {
                    char::from(b'0' + super::impact::decimal_digit(ch) as u8)
                }
            })
            .collect();
        if number.trim_start_matches(['+', '-']).len() <= 4_300
            && let Some(number) = BigInt::parse_bytes(number.as_bytes(), 10)
        {
            return Ok(number);
        }
    }
    Err(format!("invalid int value: {}", python_repr(value)))
}

fn design_args(args: &[OsString]) -> Option<(&[OsString], bool)> {
    match args {
        [command, tail @ ..] if command == "design" => Some((tail, false)),
        [prefix, command, tail @ ..] if command == "design" && prefix == "--" => {
            Some((tail, false))
        }
        [prefix, command, tail @ ..] if command == "design" && prefix == "help" => {
            Some((tail, true))
        }
        _ => None,
    }
}

pub fn handles(args: &[OsString]) -> bool {
    design_args(args).is_some_and(|(tail, direct_help)| match tail {
        [action, options @ ..] if action == "task" => {
            !matches!(task::parse(options, direct_help), task::Route::Legacy)
        }
        _ => true,
    })
}

pub fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    let (tail, direct_help) = design_args(args)?;
    if let [action, options @ ..] = tail
        && action == "task"
    {
        return task::dispatch(options, direct_help);
    }
    let (usage, help, name, depth) = match tail.first().and_then(|arg| arg.to_str()) {
        Some("new") => (write::NEW_USAGE, write::NEW_HELP, "oah design new", 1),
        Some("save") => (write::SAVE_USAGE, write::SAVE_HELP, "oah design save", 1),
        Some("accept") => (
            write::ACCEPT_USAGE,
            write::ACCEPT_HELP,
            "oah design accept",
            1,
        ),
        Some("status") => (STATUS_USAGE, STATUS_HELP, "oah design status", 1),
        Some("show") => (SHOW_USAGE, SHOW_HELP, "oah design show", 1),
        Some("context") => (CONTEXT_USAGE, CONTEXT_HELP, "oah design context", 1),
        Some("reconcile") => (RECONCILE_USAGE, RECONCILE_HELP, "oah design reconcile", 1),
        Some("recover") => (RECOVER_USAGE, RECOVER_HELP, "oah design recover", 1),
        Some("check") => (CHECK_USAGE, CHECK_HELP, "oah design check", 1),
        Some("carry") => (CARRY_USAGE, CARRY_HELP, "oah design carry", 1),
        Some("coverage") => (coverage::USAGE, coverage::HELP, "oah design coverage", 1),
        Some("project") => match tail.get(1).and_then(|arg| arg.to_str()) {
            Some("add") => (ADD_USAGE, ADD_HELP, "oah design project add", 2),
            Some("rename") => (RENAME_USAGE, RENAME_HELP, "oah design project rename", 2),
            _ => (PROJECT_USAGE, PROJECT_HELP, "oah design project", 1),
        },
        _ => (GROUP_USAGE, GROUP_HELP, "oah design", 0),
    };
    if direct_help && tail.len() == depth {
        emit(io::stdout(), &format!("{usage}\n{help}"));
        return Some(ExitCode::SUCCESS);
    }
    let normalized;
    let tail = if usage == RECONCILE_USAGE {
        match reconcile_arguments(&tail[1..]) {
            Ok(args) => {
                normalized = args;
                normalized.as_slice()
            }
            Err(code) => return Some(code),
        }
    } else {
        tail
    };
    let args = std::iter::once(OsString::from("design")).chain(tail.iter().cloned());
    Some(match command().try_get_matches_from(args) {
        Ok(matches) => run(&matches),
        Err(error) if error.kind() == ErrorKind::DisplayHelp => {
            emit(io::stdout(), &format!("{usage}\n{help}"));
            ExitCode::SUCCESS
        }
        Err(error) => display_error(&error, usage, name),
    })
}

fn reconcile_arguments(args: &[OsString]) -> Result<Vec<OsString>, ExitCode> {
    static NEGATIVE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^-\.?\d").expect("negative number prefix"));
    let mut positional = vec![OsString::from("reconcile"), OsString::from("--")];
    let mut unknown = Vec::new();
    let mut terminated = false;
    for raw in args {
        let arg = raw.to_string_lossy();
        if !terminated {
            if arg == "--" {
                terminated = true;
                continue;
            }
            let (name, inline) = arg
                .split_once('=')
                .map_or((arg.as_ref(), None), |(name, value)| (name, Some(value)));
            let short_help = arg
                .strip_prefix("-h")
                .map(|rest| rest.trim_start_matches('h'));
            if short_help.is_some() || (name.starts_with("--") && "--help".starts_with(name)) {
                let explicit = if let Some(rest) = short_help {
                    rest.strip_prefix('=')
                        .or_else(|| rest.starts_with('-').then_some(rest))
                } else {
                    inline
                };
                if let Some(value) = explicit {
                    return Err(argument_error(
                        RECONCILE_USAGE,
                        "oah design reconcile",
                        &format!(
                            "argument -h/--help: ignored explicit argument {}",
                            python_repr(value)
                        ),
                    ));
                }
                return Ok(vec!["reconcile".into(), "--help".into()]);
            }
            if arg.starts_with('-')
                && arg.len() > 1
                && !arg.contains(' ')
                && !NEGATIVE
                    .is_match(arg.as_ref())
                    .expect("negative number prefix")
            {
                unknown.push(arg);
                continue;
            }
        }
        if positional.len() < 4 {
            positional.push(raw.clone());
        } else {
            unknown.push(arg);
        }
    }
    if !unknown.is_empty() {
        return Err(argument_error(
            ROOT_USAGE,
            "oah",
            &format!("unrecognized arguments: {}", unknown.join(" ")),
        ));
    }
    Ok(positional)
}

fn display_error(error: &clap::Error, usage: &str, name: &str) -> ExitCode {
    let context = |key| error.get(key).map(ToString::to_string).unwrap_or_default();
    let invalid = context(ContextKind::InvalidArg);
    let option = invalid.split_whitespace().next().unwrap_or_default();
    let (subcommand, choices) = if usage == PROJECT_USAGE {
        ("<project command>", "add, rename")
    } else {
        ("<design command>", ACTIONS)
    };
    let (usage, name, message) = match error.kind() {
        ErrorKind::MissingSubcommand => (
            usage,
            name,
            format!("the following arguments are required: {subcommand}"),
        ),
        ErrorKind::InvalidSubcommand => (
            usage,
            name,
            format!(
                "argument {subcommand}: invalid choice: {} (choose from {choices})",
                python_repr(&context(ContextKind::InvalidSubcommand))
            ),
        ),
        ErrorKind::MissingRequiredArgument if usage == coverage::USAGE => (
            usage,
            name,
            "the following arguments are required: [edit] P D".into(),
        ),
        ErrorKind::MissingRequiredArgument => {
            let required = match error.get(ContextKind::InvalidArg) {
                Some(ContextValue::Strings(args)) => {
                    let mut args = args
                        .iter()
                        .map(|arg| {
                            arg.split_whitespace()
                                .next()
                                .unwrap_or_default()
                                .trim_matches(['<', '>'])
                        })
                        .collect::<Vec<_>>();
                    if matches!(usage, ADD_USAGE | RENAME_USAGE) {
                        args.sort_by_key(|arg| *arg != "project");
                    }
                    if usage == CARRY_USAGE {
                        args.sort_by_key(|arg| match *arg {
                            "task" => 0,
                            "--agent" => 1,
                            "--revision" => 2,
                            "--digest" => 3,
                            _ => 4,
                        });
                    }
                    if matches!(
                        usage,
                        write::NEW_USAGE | write::SAVE_USAGE | write::ACCEPT_USAGE
                    ) {
                        args.sort_by_key(|arg| match *arg {
                            "project" => 0,
                            "design" => 1,
                            _ => 2,
                        });
                    }
                    args.join(", ")
                }
                _ => invalid,
            };
            (
                usage,
                name,
                format!("the following arguments are required: {required}"),
            )
        }
        ErrorKind::ValueValidation => (
            usage,
            name,
            format!(
                "argument {option}: invalid int value: {}",
                python_repr(&context(ContextKind::InvalidValue))
            ),
        ),
        ErrorKind::InvalidValue
            if error
                .get(ContextKind::InvalidValue)
                .is_none_or(|value| value.to_string().is_empty()) =>
        {
            (
                usage,
                name,
                format!("argument {option}: expected one argument"),
            )
        }
        ErrorKind::TooManyValues
            if usage == STATUS_USAGE
                || usage == coverage::USAGE
                || matches!(
                    usage,
                    write::NEW_USAGE | write::SAVE_USAGE | write::ACCEPT_USAGE
                ) =>
        {
            let flag = if option == "--help" {
                "-h/--help"
            } else {
                option
            };
            (
                usage,
                name,
                format!(
                    "argument {flag}: ignored explicit argument {}",
                    python_repr(&context(ContextKind::InvalidValue))
                ),
            )
        }
        ErrorKind::UnknownArgument => (
            ROOT_USAGE,
            "oah",
            format!("unrecognized arguments: {invalid}"),
        ),
        _ => {
            emit(io::stderr(), &error.to_string());
            return ExitCode::from(super::USAGE);
        }
    };
    argument_error(usage, name, &message)
}

fn argument_error(usage: &str, name: &str, message: &str) -> ExitCode {
    emit(
        io::stderr(),
        &format!("{usage}\n{name}: error: {message}\n"),
    );
    ExitCode::from(super::USAGE)
}

fn run(matches: &ArgMatches) -> ExitCode {
    let (action, args) = matches.subcommand().expect("required action");
    if action == "coverage"
        && let Some(lang) = args.get_one::<String>("lang")
        && !matches!(lang.as_str(), "en" | "ko")
    {
        return argument_error(
            coverage::USAGE,
            "oah design coverage",
            &format!(
                "argument --lang: invalid choice: {} (choose from en, ko)",
                python_repr(lang)
            ),
        );
    }
    let (code, output) = match execute(action, args) {
        Ok(output) => output,
        Err((code, message)) => {
            emit(io::stderr(), &format!("{message}\n"));
            return ExitCode::from(code);
        }
    };
    emit(io::stdout(), &output);
    code
}

fn execute(action: &str, args: &ArgMatches) -> Result<(ExitCode, String), (u8, String)> {
    let success = |output| (ExitCode::SUCCESS, output);
    let environment = |message: String| (super::ENVIRONMENT, message);
    let env = Env::from_process().map_err(|error| environment(error.to_string()))?;
    if matches!(
        action,
        "project" | "reconcile" | "recover" | "new" | "save" | "accept" | "carry"
    ) && env.var("OAH_WORKER").is_some_and(|value| value == "1")
    {
        return Err((
            1,
            format!(
                "OAH_DESIGN_WORKER_REFUSED: dispatched workers do not run oah design {action}; nothing was changed. Return your work to the dispatcher, who changes, accepts and carries designs"
            ),
        ));
    }
    let project = git_project(&env)?;
    if action == "carry" {
        let required = |name| args.get_one::<String>(name).expect("required argument");
        return carry_design(
            &env,
            &project,
            DesignCarryRequest {
                task: required("task"),
                agent: required("agent"),
                revision: args
                    .get_one::<BigInt>("revision")
                    .expect("required revision"),
                digest: required("digest"),
                reason: required("reason"),
            },
        )
        .map(success)
        .map_err(|error| {
            let code = match error.code() {
                "OAH_DESIGN_ORIGIN_UNKNOWN"
                | "OAH_DESIGN_FRESHNESS_UNKNOWN"
                | "OAH_DESIGN_RECOVERY_PENDING"
                | "OAH_STATE_CORRUPT"
                | "OAH_STATE_IO"
                | "OAH_STATE_LOCK_TIMEOUT"
                | "OAH_STATE_PENDING" => super::ENVIRONMENT,
                _ => super::REFUSED,
            };
            (code, error.to_string())
        });
    }
    if action == "recover" {
        return recover_design(&env, &project, args.get_flag("resolved"))
            .map(success)
            .map_err(|error| (error.exit_code(), error.to_string()));
    }
    if action == "project" {
        let (verb, args) = args.subcommand().expect("required project command");
        let required = |name| args.get_one::<String>(name).expect("required argument");
        return write_design_project(
            &env,
            &project,
            required("project"),
            required("title"),
            args.get_one::<String>("event").map(String::as_str),
            verb == "rename",
        )
        .map(success)
        .map_err(|error| (error.exit_code(), error.to_string()));
    }
    if matches!(action, "new" | "save" | "accept") {
        return write::execute(&env, &project, action, args).map(success);
    }
    if action == "coverage" {
        return coverage::execute(&env, &project, args);
    }
    let failure = |error: DesignReadError| (error.exit_code(), error.to_string());
    let state = project.state_dir.parent().expect("versioned state path");
    let project_id = args.get_one::<String>("project").map(String::as_str);
    let design = args.get_one::<String>("design").map(String::as_str);
    if action == "reconcile" {
        return reconcile_design(&env, &project, project_id, design)
            .map(|(output, skipped)| (ExitCode::from(u8::from(skipped)), output))
            .map_err(|error| (error.exit_code(), error.to_string()));
    }
    let Some(design) = design else {
        return read_design_status(
            &env,
            &project.root,
            state,
            project_id,
            args.get_flag("json"),
        )
        .map(success)
        .map_err(failure);
    };
    let project_id = project_id.expect("a design requires a project");
    if action == "show"
        && let Some(revision) = args.get_one::<BigInt>("revision")
    {
        let part = args.get_one::<String>("part").expect("default part");
        return read_design_revision(&env, &project.root, project_id, design, revision, part)
            .map(success)
            .map_err(failure);
    }
    read_design_context(
        &env,
        &project.root,
        state,
        project_id,
        design,
        |context| match action {
            "show" => {
                for item in &context.diagnostics {
                    if item.level != "info" || item.code == "OAH_DESIGN_NOT_AUTHORITY" {
                        emit(
                            io::stderr(),
                            &format!("{} {}: {}\n", item.level, item.code, item.message),
                        );
                    }
                }
                let part = args.get_one::<String>("part").expect("default part");
                context
                    .current_part(part)
                    .map(str::to_owned)
                    .map_err(failure)
            }
            "check" => {
                let revision = args
                    .get_one::<BigInt>("revision")
                    .expect("required revision");
                let digest = args.get_one::<String>("digest").expect("required digest");
                context
                    .check(revision, digest, args.get_flag("accepted"))
                    .map(|line| format!("{line}\n"))
                    .map_err(failure)
            }
            "status" if !args.get_flag("json") => Ok(context.status_text()),
            _ => context
                .to_json()
                .map(|json| format!("{json}\n"))
                .map_err(|error| environment(error.to_string())),
        },
    )
    .map_err(failure)?
    .map(success)
}

fn emit(mut stream: impl Write, text: &str) {
    if cfg!(windows) {
        let _ = stream.write_all(text.replace('\n', "\r\n").as_bytes());
    } else {
        let _ = stream.write_all(text.as_bytes());
    }
}

fn git_project(env: &Env) -> Result<Project, (u8, String)> {
    let environment = |message| (super::ENVIRONMENT, message);
    let not_a_repo = || {
        environment(format!(
            "OAH_NOT_A_REPO: {} is not inside a git repository",
            env.cwd().display()
        ))
    };
    let project = locate_project(env, env.cwd()).map_err(|error| match error.kind() {
        PathsErrorKind::GitMissing => {
            environment("OAH_GIT_MISSING: git was not found on PATH".into())
        }
        PathsErrorKind::GitProbeFailed => not_a_repo(),
        _ => environment(error.to_string()),
    })?;
    if !matches!(project.kind, ProjectKind::Git { .. }) {
        return Err(not_a_repo());
    }
    Ok(project)
}
mod coverage;
mod task;
mod write;
