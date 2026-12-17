use super::{ROOT, emit, json_text, looks_like_option, redact_error, run_with_env, text, usage};
use crate::cmd::{ENVIRONMENT, REFUSED, capabilities::redact, update};
use oah_core::design_sources::SourceReader;
use oah_core::intent::python_repr;
use oah_core::paths::Env;
use oah_core::skills::schedule::{
    Entry, Inspection, OS_WAKEUP_SECONDS, Platform, Purpose, ScheduleError,
};
use serde::Serialize;
use serde_json::Value;
use std::borrow::Cow;
use std::fmt::Write;
use std::io::{self, IsTerminal, Write as _};
use std::path::Path;
use std::process::ExitCode;

const COMMAND: &str = " sources schedule";
const USAGE: &str = "usage: oah sources schedule [-h] [--yes] [--json] {install,remove,status}";
const HELP: &str = "
positional arguments:
  {install,remove,status}

options:
  -h, --help            show this help message and exit
  --yes                 agree to changing the OS scheduler
  --json
";

pub(super) fn help() -> ExitCode {
    emit(io::stdout(), &format!("{USAGE}\n{HELP}"));
    ExitCode::SUCCESS
}

pub(super) fn dispatch<'a>(
    args: &'a [Cow<'_, str>],
    mut unknown: Vec<&'a str>,
) -> Option<ExitCode> {
    let (mut action, mut json, mut positional_only) = (None, false, false);
    let mut yes = false;
    for word in args.iter().map(|word| word.as_ref()) {
        if !positional_only && word == "--" {
            positional_only = true;
        } else if !positional_only && looks_like_option(word) {
            let (name, attached) = word
                .split_once('=')
                .map_or((word, None), |(k, v)| (k, Some(v)));
            if let Some(value) = word.strip_prefix("-h") {
                if value.bytes().all(|byte| byte == b'h') {
                    return Some(help());
                }
                return Some(usage(
                    USAGE,
                    COMMAND,
                    &format!(
                        "argument -h/--help: ignored explicit argument {}",
                        python_repr(value.strip_prefix('=').unwrap_or(value))
                    ),
                ));
            }
            let option = ["--help", "--yes", "--json"].into_iter().find(|option| {
                name.len() > 2 && name.starts_with("--") && option.starts_with(name)
            });
            match (option, attached) {
                (Some(option), Some(value)) => {
                    let option = if option == "--help" {
                        "-h/--help"
                    } else {
                        option
                    };
                    return Some(usage(
                        USAGE,
                        COMMAND,
                        &format!(
                            "argument {option}: ignored explicit argument {}",
                            python_repr(value)
                        ),
                    ));
                }
                (Some("--help"), None) => return Some(help()),
                (Some("--json"), None) => json = true,
                (Some(_), None) => yes = true,
                (None, _) => unknown.push(word),
            }
        } else if action.is_none() {
            if !matches!(word, "install" | "remove" | "status") {
                return Some(usage(
                    USAGE,
                    COMMAND,
                    &format!(
                        "argument action: invalid choice: {} (choose from install, remove, status)",
                        python_repr(word)
                    ),
                ));
            }
            action = Some(word);
        } else {
            unknown.push(word);
        }
    }
    match action {
        None => Some(usage(
            USAGE,
            COMMAND,
            "the following arguments are required: action",
        )),
        Some(_) if !unknown.is_empty() => Some(usage(
            ROOT,
            "",
            &format!("unrecognized arguments: {}", unknown.join(" ")),
        )),
        Some("status") => Some(status(json)),
        Some("remove") if !matches!(Platform::host(), Platform::Unsupported(_)) => {
            Some(remove(yes))
        }
        Some(_) => None,
    }
}

fn remove(yes: bool) -> ExitCode {
    run_with_env(|env| {
        let sources = SourceReader::open(env)?;
        let (root, state, _, _) = sources.schedule_context();
        let Some(home) = update::home().filter(|home| home.is_absolute()) else {
            return Ok(removal_error(
                ENVIRONMENT,
                "OAH_HOME_UNAVAILABLE: cannot determine the user home",
            ));
        };
        let entry = std::env::current_exe()
            .map_err(ScheduleError::from)
            .and_then(|exe| {
                Entry::plan(Purpose::Sources, Platform::host(), root, &home, state, &exe)
            });
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => return Ok(schedule_error(env, error)),
        };
        let display_python = env
            .var("OPEN_AGENT_HARNESS_PYTHON")
            .map(Path::new)
            .filter(|path| path.is_absolute() && path.is_file());
        emit(io::stdout(), &entry.describe_with_python(display_python));
        if let Err(message) = confirm_remove(yes) {
            return Ok(removal_error(REFUSED, &redact(env, message.to_owned())));
        }
        Ok(match entry.remove(env) {
            Ok(removed) => {
                let message = if removed {
                    "OAH_SCHEDULE_REMOVED"
                } else {
                    "OAH_SCHEDULE_ABSENT"
                };
                (format!("{message} {}\n", entry.name()), ExitCode::SUCCESS)
            }
            Err(error) => schedule_error(env, error),
        })
    })
}

fn confirm_remove(yes: bool) -> Result<(), &'static str> {
    if yes {
        return Ok(());
    }
    let stdin = io::stdin();
    if !stdin.is_terminal() || !io::stdout().is_terminal() {
        return Err(concat!(
            "OAH_SOURCES_CONSENT_REQUIRED: This removes the OS scheduler entry. ",
            "Run the same command with --yes to agree."
        ));
    }
    emit(
        io::stderr(),
        "This removes the OS scheduler entry. Continue? [y/N] ",
    );
    let _ = io::stderr().flush();
    let mut answer = String::new();
    if stdin.read_line(&mut answer).is_ok()
        && ["y", "yes"]
            .iter()
            .any(|word| answer.trim().eq_ignore_ascii_case(word))
    {
        Ok(())
    } else {
        Err("OAH_SOURCES_DECLINED: nothing was changed")
    }
}

fn schedule_error(env: &Env, error: ScheduleError) -> (String, ExitCode) {
    let error = error.for_sources();
    let code = if error.is_environment_error() {
        ENVIRONMENT
    } else {
        REFUSED
    };
    removal_error(code, &redact(env, error.to_string()))
}

fn removal_error(code: u8, message: &str) -> (String, ExitCode) {
    emit(io::stderr(), &format!("{message}\n"));
    (String::new(), ExitCode::from(code))
}

#[derive(Serialize)]
struct Status<'a> {
    version: u8,
    kind: &'static str,
    auto_check: bool,
    auto_check_note: Option<&'static str>,
    os_wakeup_seconds: u32,
    check_interval_hours: f64,
    entry: Option<Registration<'a>>,
    #[serde(flatten)]
    inspection: &'a Inspection,
    evidence: Evidence<'a>,
}

#[derive(Serialize)]
struct Registration<'a> {
    name: &'a str,
    scheduler: &'static str,
}

#[derive(Serialize)]
struct Evidence<'a> {
    source_command_run: &'a Value,
    cooperative_scheduled_run: &'a Value,
    os_run_observation: &'a Value,
}

fn status(json: bool) -> ExitCode {
    run_with_env(|env| {
        let sources = SourceReader::open(env)?;
        let (root, state, auto_check, check_interval_hours) = sources.schedule_context();
        let Some(home) = update::home() else {
            emit(
                io::stderr(),
                "OAH_HOME_UNAVAILABLE: cannot determine the user home\n",
            );
            return Ok((String::new(), ExitCode::from(crate::cmd::ENVIRONMENT)));
        };
        let entry = std::env::current_exe()
            .map_err(ScheduleError::from)
            .and_then(|exe| {
                Entry::plan(Purpose::Sources, Platform::host(), root, &home, state, &exe)
            });
        if let Err(error) = &entry {
            emit(
                io::stderr(),
                &format!("{}\n", redact_error(env, error.to_string())),
            );
        }
        let evidence = sources.schedule_state()?;
        let entry = entry.ok();
        let inspection = entry.as_ref().map_or_else(
            || Inspection::unavailable("unsupported"),
            |entry| entry.inspect_sources(env),
        );
        let report = Status {
            version: 1,
            kind: "oah-sources-schedule-status",
            auto_check,
            auto_check_note: (!auto_check).then_some("auto-check-off"),
            os_wakeup_seconds: OS_WAKEUP_SECONDS,
            check_interval_hours,
            entry: entry.as_ref().map(|entry| Registration {
                name: entry.name(),
                scheduler: entry.scheduler(),
            }),
            inspection: &inspection,
            evidence: Evidence {
                source_command_run: &evidence["source_command_run"],
                cooperative_scheduled_run: &evidence["cooperative_scheduled_run"],
                os_run_observation: &inspection.os_run,
            },
        };
        Ok((
            if json {
                json_text(&report)
            } else {
                report.text()
            },
            ExitCode::SUCCESS,
        ))
    })
}

impl Status<'_> {
    fn text(&self) -> String {
        let mut output = format!(
            "OAH_SCHEDULE {} {}\n  os_wakeup_seconds={} check_interval_hours={:?} auto_check={}\n",
            self.inspection.registration_state,
            self.entry.as_ref().map_or("-", |entry| entry.name),
            self.os_wakeup_seconds,
            self.check_interval_hours,
            if self.auto_check { "on" } else { "off" },
        );
        for reason in &self.inspection.reasons {
            writeln!(output, "  {reason}").unwrap();
        }
        let command = self.evidence.source_command_run;
        let scheduled = self.evidence.cooperative_scheduled_run;
        let os_run = self.evidence.os_run_observation;
        writeln!(
            output,
            "  last command run: {} ({}); it does not show who started it",
            text(&command["ended_at"]),
            text(&command["outcome"])
        )
        .unwrap();
        writeln!(
            output,
            "  last --scheduled run: {}; a manual command can produce it",
            text(&scheduled["at"])
        )
        .unwrap();
        write!(output, "  OS run record: {}", text(&os_run["status"])).unwrap();
        if let Some(reason) = os_run["reason"].as_str() {
            write!(output, " ({reason})").unwrap();
        }
        output.push('\n');
        output
    }
}
