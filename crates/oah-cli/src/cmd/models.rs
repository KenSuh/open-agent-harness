use oah_core::{
    intent::python_repr,
    models_records::{self, OutputFormat},
    net::HttpsTransport,
    paths::Env,
    stored_models::model_catalog,
};
use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;

const ROOT_USAGE: &str = "usage: oah [-h] [--version] <command> ...";
const MODELS_USAGE: &str = "usage: oah models [-h] [--refresh] [--json] {report,export} ...";
const MODELS_HELP: &str = "
positional arguments:
  {report,export}
    report         count how this repository's runs chose their tier and model
                   (reads run records only)
    export         print one JSON line per run with its tier and model
                   decision data and outcome (reads run records only; no
                   prompts, paths or commands)

options:
  -h, --help       show this help message and exit
  --refresh        read the CLIs' model lists again now
  --json           print machine-readable JSON
";
const REPORT_USAGE: &str = "usage: oah models report [-h] [--json]";
const EXPORT_USAGE: &str = "usage: oah models export [-h]";
const ACTION_HELP: &str = "\noptions:\n  -h, --help  show this help message and exit\n";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Catalog,
    Report,
    Export,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::Catalog => "catalog",
            Self::Report => "report",
            Self::Export => "export",
        }
    }
}

pub fn route(args: &[OsString]) -> Option<(Action, usize)> {
    let (command, args) = args.split_first()?;
    if command != "models" {
        return None;
    }
    let mut after_separator = false;
    for (index, arg) in args.iter().enumerate() {
        if after_separator || !arg.to_string_lossy().starts_with('-') || arg == "-" {
            return Some((
                match arg.to_str() {
                    Some("report") => Action::Report,
                    Some("export") => Action::Export,
                    _ => Action::Catalog,
                },
                index,
            ));
        }
        after_separator = arg == "--";
    }
    Some((Action::Catalog, args.len()))
}

pub fn command() -> clap::Command {
    clap::Command::new("models")
        .about("show (and refresh) the model each tier uses for each engine")
}

pub fn run(action: Action, placement: usize, args: &[OsString]) -> ExitCode {
    let mut refresh = false;
    let mut json = false;
    let mut unknown = Vec::new();
    for (index, arg) in args.iter().enumerate() {
        if index == placement {
            if action == Action::Catalog {
                return stderr(
                    &format!(
                        "{MODELS_USAGE}\noah models: error: argument {{report,export}}: invalid choice: {} (choose from report, export)\n",
                        python_repr(&arg.to_string_lossy()),
                    ),
                    super::USAGE,
                );
            }
            continue;
        }
        let parent = index < placement;
        let raw = arg.to_string_lossy();
        if raw == "--" {
            if parent && action != Action::Catalog {
                continue;
            }
            unknown.extend(args[index..].iter().map(|arg| arg.to_string_lossy()));
            break;
        }
        let (token, explicit) = raw
            .split_once('=')
            .map_or((raw.as_ref(), None), |(k, v)| (k, Some(v)));
        let options: &[&str] = if parent {
            &["--help", "--refresh", "--json"]
        } else if action == Action::Report {
            &["--help", "--json"]
        } else {
            &["--help"]
        };
        let (usage, command) = if parent {
            (MODELS_USAGE, "oah models")
        } else if action == Action::Report {
            (REPORT_USAGE, "oah models report")
        } else {
            (EXPORT_USAGE, "oah models export")
        };
        let flag = if token == "-h" {
            Some("--help")
        } else if token.starts_with("--") {
            options
                .iter()
                .copied()
                .find(|option| option.starts_with(token))
        } else if let Some(rest) = raw.strip_prefix("-h") {
            if rest.bytes().all(|byte| byte == b'h') {
                Some("--help")
            } else {
                return argument_error(usage, command, "-h/--help", rest);
            }
        } else {
            None
        };
        let Some(flag) = flag else {
            unknown.push(raw);
            continue;
        };
        if let Some(value) = explicit {
            return argument_error(
                usage,
                command,
                if flag == "--help" { "-h/--help" } else { flag },
                value,
            );
        }
        match flag {
            "--help" => {
                let help = if parent { MODELS_HELP } else { ACTION_HELP };
                let json_option = if !parent && action == Action::Report {
                    "  --json      print the counts as one JSON object\n"
                } else {
                    ""
                };
                return stdout(&format!("{usage}\n{help}{json_option}"));
            }
            "--refresh" => refresh = true,
            "--json" if !parent || action == Action::Catalog => json = true,
            _ => {}
        }
    }
    if !unknown.is_empty() {
        return stderr(
            &format!(
                "{ROOT_USAGE}\noah: error: unrecognized arguments: {}\n",
                unknown.join(" ")
            ),
            super::USAGE,
        );
    }
    if action == Action::Catalog {
        let report = Env::from_process()
            .map_err(|error| error.to_string())
            .and_then(|env| model_catalog(&env, refresh, &HttpsTransport::new()));
        return match report {
            Ok(report) => {
                for warning in report.warnings() {
                    let _ = stderr(&format!("{warning}\n"), 0);
                }
                stdout_with_label(
                    &if json { report.json() } else { report.text() },
                    "models catalog",
                )
            }
            Err(error) => stderr(&format!("{error}\n"), super::ENVIRONMENT),
        };
    }
    if refresh {
        return stderr(
            &format!(
                "OAH_USAGE: oah models {} reads run records only; drop --refresh, or run oah models --refresh\n",
                action.name()
            ),
            super::USAGE,
        );
    }
    let format = match (action, json) {
        (Action::Report, false) => OutputFormat::Text,
        (Action::Report, true) => OutputFormat::Json,
        (Action::Export, _) => OutputFormat::JsonLines,
        (Action::Catalog, _) => unreachable!(),
    };
    let output = Env::from_process()
        .map_err(|error| error.to_string())
        .and_then(|env| models_records::read(&env, format));
    match output {
        Ok(output) => {
            if let Some(warning) = output.warning {
                let _ = stderr(&format!("{warning}\n"), 0);
            }
            stdout(&output.stdout)
        }
        Err(error) => stderr(&format!("{error}\n"), super::ENVIRONMENT),
    }
}

fn argument_error(usage: &str, command: &str, flag: &str, value: &str) -> ExitCode {
    stderr(
        &format!(
            "{usage}\n{command}: error: argument {flag}: ignored explicit argument {}\n",
            python_repr(value)
        ),
        super::USAGE,
    )
}

fn platform_text(text: &str) -> std::borrow::Cow<'_, str> {
    if cfg!(windows) {
        text.replace('\n', "\r\n").into()
    } else {
        text.into()
    }
}

fn stderr(text: &str, code: u8) -> ExitCode {
    let _ = io::stderr().write_all(platform_text(text).as_bytes());
    ExitCode::from(code)
}

fn stdout(text: &str) -> ExitCode {
    stdout_with_label(text, "models records")
}

fn stdout_with_label(text: &str, label: &str) -> ExitCode {
    let mut output = io::stdout().lock();
    match output
        .write_all(platform_text(text).as_bytes())
        .and_then(|()| output.flush())
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => stderr(
            &format!("OAH_OUTPUT_IO: cannot write {label}: {error}\n"),
            super::ENVIRONMENT,
        ),
    }
}
