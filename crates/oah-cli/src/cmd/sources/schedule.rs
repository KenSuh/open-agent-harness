use super::{ROOT, emit, json_text, looks_like_option, redact_error, run_with_env, text, usage};
use crate::cmd::update;
use oah_core::design_sources::SourceReader;
use oah_core::intent::python_repr;
use oah_core::skills::schedule::{
    Entry, Inspection, OS_WAKEUP_SECONDS, Platform, Purpose, ScheduleError,
};
use serde::Serialize;
use serde_json::Value;
use std::borrow::Cow;
use std::fmt::Write;
use std::io;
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
                (Some(_), None) => {}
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
        Some(_) => None,
    }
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
