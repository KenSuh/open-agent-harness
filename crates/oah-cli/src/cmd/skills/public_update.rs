use super::public::{bundled_skills, emit, toolkit_context};
use crate::cmd::capabilities::redact;
use crate::cmd::{ENVIRONMENT, REFUSED, USAGE};
use oah_core::Coded;
use oah_core::intent::python_repr;
use oah_core::paths::Env;
use oah_core::skills::toolkit::update::{
    Cache, CopyScope, Scheduled, Settings, Status, UpdateResult,
};
use oah_core::skills::toolkit::{InstallConsent, InstallError};
use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::process::ExitCode;
use std::time::SystemTime;

const USAGE_TEXT: &str = "usage: oah skills update [-h] [--check] [--yes] [--project | --global |
                         --scheduled | --vendored]
";
const HELP: &str = "
options:
  -h, --help   show this help message and exit
  --check      report available updates and write nothing
  --yes        agree to updating user-level skill folders
  --project    update this project's tracked skill folders, as its own leased
               task
  --global     update your user-level skill folders (asks first)
  --scheduled  the automatic check: the kit cache only, when due, never while
               a lease is active
  --vendored   update the kit's own skills/ folder (kit maintainers, inside
               the kit checkout)
";
const FLAGS: [&str; 7] = [
    "--help",
    "--check",
    "--yes",
    "--project",
    "--global",
    "--scheduled",
    "--vendored",
];

#[derive(Default)]
struct Options {
    route: Option<&'static str>,
    check: bool,
    yes: bool,
}

pub(super) fn help() -> ExitCode {
    emit(io::stdout(), &format!("{USAGE_TEXT}{HELP}"));
    ExitCode::SUCCESS
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    match parse(args) {
        Ok(options) => execute(options),
        Err(exit) => exit,
    }
}

fn parse(args: &[OsString]) -> Result<Options, ExitCode> {
    let invalid = |message| {
        fail(
            USAGE,
            &format!("{USAGE_TEXT}oah skills update: error: {message}"),
        )
    };
    let mut options = Options::default();
    let mut separator = false;
    let mut unknown = Vec::new();
    for arg in args {
        let word = arg.to_string_lossy();
        if separator {
            unknown.push(word);
            continue;
        }
        if word == "--" {
            separator = true;
            unknown.push(word);
            continue;
        }
        if let Some(value) = word.strip_prefix("-h") {
            if value.bytes().all(|byte| byte == b'h') {
                return Err(help());
            }
            return Err(invalid(format!(
                "argument -h/--help: ignored explicit argument {}",
                python_repr(value.strip_prefix('=').unwrap_or(value))
            )));
        }
        let (flag, value) = word
            .split_once('=')
            .map_or((word.as_ref(), None), |(flag, value)| (flag, Some(value)));
        let mut matches = FLAGS
            .into_iter()
            .filter(|option| flag.starts_with("--") && option.starts_with(flag));
        let Some(option) = matches.next() else {
            unknown.push(word);
            continue;
        };
        if matches.clone().next().is_some() {
            let choices = std::iter::once(option).chain(matches).collect::<Vec<_>>();
            return Err(invalid(format!(
                "ambiguous option: {flag} could match {}",
                choices.join(", ")
            )));
        }
        if let Some(value) = value {
            let label = if option == "--help" {
                "-h/--help"
            } else {
                option
            };
            return Err(invalid(format!(
                "argument {label}: ignored explicit argument {}",
                python_repr(value)
            )));
        }
        match option {
            "--help" => return Err(help()),
            "--check" => options.check = true,
            "--yes" => options.yes = true,
            route => {
                if let Some(previous) = options.route.filter(|&previous| previous != route) {
                    return Err(invalid(format!(
                        "argument {route}: not allowed with argument {previous}"
                    )));
                }
                options.route = Some(route);
            }
        }
    }
    if !unknown.is_empty() {
        return Err(fail(
            USAGE,
            &format!(
                "usage: oah [-h] [--version] <command> ...\noah: error: unrecognized arguments: {}",
                unknown.join(" "),
            ),
        ));
    }
    Ok(options)
}

fn execute(options: Options) -> ExitCode {
    if options.check && options.route == Some("--scheduled") {
        return fail(
            REFUSED,
            "OAH_SKILLS_USAGE: --scheduled cannot be combined with --check; use oah skills update --check",
        );
    }
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => return fail(ENVIRONMENT, &error.to_string()),
    };
    let (project, state, home) = match toolkit_context(&env) {
        Ok(context) => context,
        Err(error) => return fail(ENVIRONMENT, &redact(&env, error)),
    };
    let bundle = bundled_skills(&env);
    let mut cache = Cache::new(&env, &state, &home, bundle.as_deref());
    if let Ok(executable) = std::env::current_exe() {
        cache = cache.local_checkout(&project, &executable);
    }
    let settings = match Settings::read(&project) {
        Ok(settings) => settings,
        Err(error) => return fail_update(&env, &error),
    };
    let now = SystemTime::now().into();
    match options.route {
        Some("--scheduled") => match cache.scheduled_update(&settings, now) {
            Ok(outcome) => report_scheduled(&outcome),
            Err(error) => fail_update(&env, &error),
        },
        Some(route) => {
            let scope = match route {
                "--global" => CopyScope::Global,
                "--project" => CopyScope::Project,
                "--vendored" => CopyScope::Vendored,
                _ => unreachable!("parsed update scope"),
            };
            let update = match cache.update_copies(
                &project,
                &settings,
                now,
                scope,
                options.check,
                |prompt| confirm(prompt, options.yes),
            ) {
                Ok(update) => update,
                Err(error) => return fail_update(&env, &error),
            };
            if update.nothing_installed {
                emit(
                    io::stdout(),
                    &format!(
                        "OAH_SKILLS_NOTHING_TO_UPDATE no oah-installed skills at {} level; oah skills install adds some\n",
                        scope.label()
                    ),
                );
                return ExitCode::SUCCESS;
            }
            if let Some(paths) = update.released_scope {
                emit(
                    io::stdout(),
                    &format!(
                        "OAH_SKILLS_LEASE task=oah-skills scope={} released\n",
                        paths.join(",")
                    ),
                );
            }
            if !options.check
                && let Err(error) = cache.log_copy_update(scope, now, &update.results)
            {
                return fail_update(&env, &error);
            }
            let code = report(&update.results);
            if !options.check && scope != CopyScope::Vendored {
                match Settings::read(&project).and_then(|settings| {
                    cache.scheduled_update(&settings, SystemTime::now().into())
                }) {
                    Ok(outcome) => {
                        if let Some(notice) = outcome.notice() {
                            emit(io::stdout(), &format!("{notice}\n"));
                        }
                    }
                    Err(error) => emit(
                        io::stderr(),
                        &redact(
                            &env,
                            format!(
                                "OAH_SKILLS_AUTO_UPDATE skipped: {error}; run oah skills update to retry\n"
                            ),
                        ),
                    ),
                }
            }
            code
        }
        None => match cache.refresh_cache(&settings, now, options.check) {
            Ok(results) => report(&results),
            Err(error) => fail_update(&env, &error),
        },
    }
}

fn confirm(prompt: &str, yes: bool) -> InstallConsent {
    if yes {
        return InstallConsent::Granted;
    }
    if !io::stdin().is_terminal() {
        return InstallConsent::Unconfirmed;
    }
    use std::io::Write as _;
    let mut stdout = io::stdout();
    emit(&mut stdout, &format!("{prompt} Continue? [y/N] "));
    let _ = stdout.flush();
    let mut answer = String::new();
    let _ = io::stdin().read_line(&mut answer);
    if ["y", "yes"]
        .iter()
        .any(|word| answer.trim().eq_ignore_ascii_case(word))
    {
        InstallConsent::Granted
    } else {
        InstallConsent::Declined
    }
}

fn report(results: &[UpdateResult]) -> ExitCode {
    for result in results {
        emit(io::stdout(), &format!("{result}\n"));
    }
    exit_code(results)
}

fn report_scheduled(outcome: &Scheduled) -> ExitCode {
    if let Some(notice) = outcome.notice() {
        emit(io::stdout(), &format!("{notice}\n"));
    }
    let label = match outcome {
        Scheduled::Ran(results) => return exit_code(results),
        Scheduled::Deferred(_) => return ExitCode::SUCCESS,
        Scheduled::Disabled => "disabled",
        Scheduled::NotDue => "not-due",
        Scheduled::Busy => "busy",
    };
    emit(io::stdout(), &format!("OAH_SKILLS_AUTO_UPDATE {label}\n"));
    ExitCode::SUCCESS
}

fn exit_code(results: &[UpdateResult]) -> ExitCode {
    if results.iter().any(|result| result.status == Status::Failed) {
        ExitCode::from(ENVIRONMENT)
    } else if results.iter().any(|result| {
        matches!(
            result.status,
            Status::RolledBack | Status::Blocked | Status::Deferred
        )
    }) {
        ExitCode::from(REFUSED)
    } else {
        ExitCode::SUCCESS
    }
}

fn fail_update(env: &Env, error: &InstallError) -> ExitCode {
    let code = match error.code() {
        code if code.starts_with("OAH_CONFIG_") => ENVIRONMENT,
        "OAH_SCRATCH_UNSAFE" => REFUSED,
        _ => error.exit_code(),
    };
    fail(code, &redact(env, error.to_string()))
}

fn fail(code: u8, message: &str) -> ExitCode {
    emit(io::stderr(), &format!("{message}\n"));
    ExitCode::from(code)
}
