use super::public::{bundled_skills, desktop_command, emit, toolkit_context};
use crate::cmd::{ENVIRONMENT, USAGE};
use oah_core::intent::python_repr;
use oah_core::paths::Env;
use oah_core::skills::toolkit::{self, InstallConsent, InstallLevel, InstallTarget};
use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

const USAGE_TEXT: &str = "usage: oah skills install [-h] [--all] [--target {claude,codex,both}]
                          [--global | --project] [--dry-run] [--yes]
                          [name ...]
";
const HELP_TEXT: &str = "
positional arguments:
  name

options:
  -h, --help            show this help message and exit
  --all                 every default bundled item (opt-in and linked items
                        must be named)
  --target {claude,codex,both}
  --global, --user      your user-level skill folders (global files; asks
                        first)
  --project             this project's tracked skill folders (the default;
                        takes its own lease)
  --dry-run             show the plan and write nothing
  --yes                 agree to writes outside the project
";
const OPTIONS: [&str; 8] = [
    "--help",
    "--all",
    "--target",
    "--global",
    "--user",
    "--project",
    "--dry-run",
    "--yes",
];
const PROMPT: &str = "This writes outside the project (user-level skill folders or a linked installer). Continue? [y/N] ";

pub(super) fn help() -> ExitCode {
    emit(io::stdout(), &format!("{USAGE_TEXT}{HELP_TEXT}"));
    ExitCode::SUCCESS
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    let mut starter = false;
    let mut toolkit = false;
    let mut separator = false;
    let args: Vec<_> = args
        .iter()
        .filter(|arg| {
            if !separator {
                match arg.to_str() {
                    Some("--") => separator = true,
                    Some("--starter") => {
                        starter = true;
                        return false;
                    }
                    Some("--toolkit") => {
                        toolkit = true;
                        return false;
                    }
                    _ => {}
                }
            }
            true
        })
        .cloned()
        .collect();
    if starter && toolkit {
        return arg_error("argument --starter: not allowed with argument --toolkit");
    }
    let desktop = || {
        let mut desktop = vec![OsString::from("skills"), OsString::from("install")];
        desktop.extend(args.iter().cloned());
        desktop_command(&desktop)
    };
    if starter {
        return desktop();
    }
    let parsed = match parse(&args) {
        Ok(Some(parsed)) => parsed,
        Ok(None) => return help(),
        Err(code) => return code,
    };
    if !toolkit
        && !parsed.all
        && parsed.level == Some(InstallLevel::User)
        && let [name] = parsed.names.as_slice()
        && oah_core::app::BundledSkill::named(name).is_some()
    {
        return desktop();
    }
    execute(&parsed)
}

#[derive(Default)]
struct Options<'a> {
    names: Vec<&'a str>,
    target: InstallTarget,
    level: Option<InstallLevel>,
    all: bool,
    dry_run: bool,
    yes: bool,
}

fn arg_error(message: &str) -> ExitCode {
    emit(
        io::stderr(),
        &format!("{USAGE_TEXT}oah skills install: error: {message}\n"),
    );
    ExitCode::from(USAGE)
}

fn parse(args: &[OsString]) -> Result<Option<Options<'_>>, ExitCode> {
    let mut parsed = Options::default();
    let mut unknown = Vec::new();
    let mut finished_names = false;
    let mut separator = false;
    let mut words = args.iter().peekable();
    while let Some(arg) = words.next() {
        let word = arg
            .to_str()
            .ok_or_else(|| arg_error("arguments must be Unicode text"))?;
        if !separator && word == "--" {
            separator = true;
            continue;
        }
        if separator || !word.starts_with('-') || word == "-" {
            if finished_names {
                unknown.push(word);
            } else {
                parsed.names.push(word);
            }
            continue;
        }
        finished_names |= !parsed.names.is_empty();
        let (flag, value) = word
            .split_once('=')
            .map_or((word, None), |(flag, value)| (flag, Some(value)));
        let option = if let Some(exact) = OPTIONS.iter().copied().find(|&option| option == flag) {
            exact
        } else if flag.starts_with("--") {
            let mut matches = OPTIONS
                .iter()
                .copied()
                .filter(|option| option.starts_with(flag));
            let Some(option) = matches.next() else {
                unknown.push(word);
                continue;
            };
            if matches.clone().next().is_some() {
                let choices = std::iter::once(option)
                    .chain(matches.by_ref())
                    .collect::<Vec<_>>();
                return Err(arg_error(&format!(
                    "ambiguous option: {flag} could match {}",
                    choices.join(", ")
                )));
            }
            option
        } else if let Some(suffix) = word.strip_prefix("-h") {
            if suffix.bytes().all(|byte| byte == b'h') {
                return Ok(None);
            }
            return Err(arg_error(&format!(
                "argument -h/--help: ignored explicit argument {}",
                python_repr(suffix.strip_prefix('=').unwrap_or(suffix))
            )));
        } else {
            unknown.push(word);
            continue;
        };
        let label = match option {
            "--help" => "-h/--help",
            "--global" | "--user" => "--global/--user",
            _ => option,
        };
        if let Some(value) = value.filter(|_| option != "--target") {
            return Err(arg_error(&format!(
                "argument {label}: ignored explicit argument {}",
                python_repr(value)
            )));
        }
        match option {
            "--help" => return Ok(None),
            "--all" => parsed.all = true,
            "--dry-run" => parsed.dry_run = true,
            "--yes" => parsed.yes = true,
            "--target" => {
                let value = value
                    .or_else(|| {
                        words
                            .peek()
                            .and_then(|word| word.to_str())
                            .filter(|word| !word.starts_with('-') || *word == "-")?;
                        words.next().and_then(|word| word.to_str())
                    })
                    .ok_or_else(|| arg_error("argument --target: expected one argument"))?;
                parsed.target = match value {
                    "claude" => InstallTarget::Claude,
                    "codex" => InstallTarget::Codex,
                    "both" => InstallTarget::Both,
                    _ => {
                        return Err(arg_error(&format!(
                            "argument --target: invalid choice: {} (choose from claude, codex, both)",
                            python_repr(value)
                        )));
                    }
                };
            }
            "--global" | "--user" | "--project" => {
                let level = if option == "--project" {
                    InstallLevel::Project
                } else {
                    InstallLevel::User
                };
                if parsed.level.is_some_and(|previous| previous != level) {
                    let previous = if level == InstallLevel::Project {
                        "--global/--user"
                    } else {
                        "--project"
                    };
                    return Err(arg_error(&format!(
                        "argument {label}: not allowed with argument {previous}"
                    )));
                }
                parsed.level = Some(level);
            }
            _ => unreachable!("install option"),
        }
    }
    if !unknown.is_empty() {
        emit(
            io::stderr(),
            &format!(
                "usage: oah [-h] [--version] <command> ...\noah: error: unrecognized arguments: {}\n",
                unknown.join(" ")
            ),
        );
        return Err(ExitCode::from(USAGE));
    }
    Ok(Some(parsed))
}

fn execute(options: &Options<'_>) -> ExitCode {
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => return fail(ENVIRONMENT, &error.to_string()),
    };
    let (project, state, home) = match toolkit_context(&env) {
        Ok(context) => context,
        Err(error) => return fail(ENVIRONMENT, &error),
    };
    let cache = state.join("toolkit/cache");
    let bundle = bundled_skills(&env);
    let sources = std::iter::once(cache.as_path())
        .chain(bundle.as_deref())
        .collect::<Vec<_>>();
    let plan = match toolkit::plan_install(toolkit::InstallRequest {
        names: &options.names,
        all: options.all,
        source_dirs: &sources,
        target: options.target,
        level: options.level.unwrap_or_default(),
        project_root: &project.root,
        home: &home,
    }) {
        Ok(plan) => plan,
        Err(error) => return fail(error.exit_code(), &error.to_string()),
    };
    let stdout = io::stdout();
    let mut output: Box<dyn Write> = if stdout.is_terminal() {
        Box::new(stdout)
    } else {
        Box::new(io::BufWriter::new(stdout))
    };
    emit(&mut output, "Plan:\n");
    for line in plan.describe() {
        emit(&mut output, &format!("  {line}\n"));
    }
    if let Err(error) = plan.check_refusals(true, InstallConsent::Unconfirmed) {
        return fail(error.exit_code(), &error.to_string());
    }
    if options.dry_run {
        emit(&mut output, "OAH_SKILLS_DRY_RUN nothing was written\n");
        return ExitCode::SUCCESS;
    }
    let mut consent = if options.yes {
        InstallConsent::Granted
    } else {
        InstallConsent::Unconfirmed
    };
    if consent == InstallConsent::Unconfirmed && plan.needs_consent() && io::stdin().is_terminal() {
        emit(&mut output, PROMPT);
        let _ = output.flush();
        let mut answer = String::new();
        let _ = io::stdin().read_line(&mut answer);
        consent = if answer.trim().eq_ignore_ascii_case("y")
            || answer.trim().eq_ignore_ascii_case("yes")
        {
            InstallConsent::Granted
        } else {
            InstallConsent::Declined
        };
    }
    if let Err(error) = plan.check_refusals(false, consent) {
        return fail(error.exit_code(), &error.to_string());
    }
    let installed = match toolkit::apply_install(&env, &project, &plan, consent) {
        Ok(installed) => installed,
        Err(error) => return fail(error.exit_code(), &error.to_string()),
    };
    if let Some(scope) = installed.released_scope {
        emit(
            &mut output,
            &format!(
                "OAH_SKILLS_LEASE task=oah-skills scope={} released\n",
                scope.join(",")
            ),
        );
    }
    for path in installed.paths {
        emit(
            &mut output,
            &format!("OAH_SKILL_INSTALLED {}\n", path.display()),
        );
    }
    for entry in &plan.linked {
        match toolkit::run_linked(&env, entry) {
            Ok(manual_steps) => {
                for text in manual_steps {
                    emit(
                        &mut output,
                        &format!(
                            "OAH_SKILL_MANUAL_STEP {}: type this in the tool yourself: {text}\n",
                            entry.name
                        ),
                    );
                }
                emit(&mut output, &format!("OAH_SKILL_LINKED {}\n", entry.name));
            }
            Err(error) => return fail(error.exit_code(), &error.to_string()),
        }
    }
    match toolkit::post_install_notice(&env, &project, &state, &home, bundle.as_deref()) {
        Ok(Some(notice)) => emit(&mut output, &format!("{notice}\n")),
        Ok(None) => {}
        Err(error) => emit(
            io::stderr(),
            &format!("OAH_SKILLS_AUTO_UPDATE skipped: {error}; run oah skills update to retry\n"),
        ),
    }
    ExitCode::SUCCESS
}

fn fail(code: u8, message: &str) -> ExitCode {
    emit(io::stderr(), &format!("{message}\n"));
    ExitCode::from(code)
}
