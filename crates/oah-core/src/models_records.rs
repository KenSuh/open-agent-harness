mod export;
mod record;
mod report;

use crate::paths::{Env, PathsErrorKind, git_run_state};
use std::path::{Component, PathBuf};

pub enum OutputFormat {
    Text,
    Json,
    JsonLines,
}

pub struct Output {
    pub stdout: String,
    pub warning: Option<&'static str>,
}

pub fn read(env: &Env, format: OutputFormat) -> Result<Output, String> {
    let not_repo = || {
        format!(
            "OAH_NOT_A_REPO: {} is not inside a git repository",
            env.cwd().display()
        )
    };
    let state = git_run_state(env)
        .map_err(|error| match error.kind() {
            PathsErrorKind::GitMissing => "OAH_GIT_MISSING: git was not found on PATH".into(),
            PathsErrorKind::GitProbeFailed => not_repo(),
            _ => error.to_string(),
        })?
        .ok_or_else(not_repo)?;
    let mut state: PathBuf = state
        .components()
        .filter(|part| *part != Component::CurDir)
        .collect();
    if state.as_os_str().is_empty() {
        state.push(".");
    }
    let records = record::Runs::list(env.cwd(), &state)?;
    let (stdout, warning) = match format {
        OutputFormat::Text => (report::Report::collect(&state, records).text(), None),
        OutputFormat::Json => {
            let json = serde_json::to_string_pretty(&report::Report::collect(&state, records))
                .expect("serializable report");
            (format!("{}\n", ascii_json(&json)), None)
        }
        OutputFormat::JsonLines => export::lines(records),
    };
    Ok(Output { stdout, warning })
}

pub(crate) fn ascii_json(json: &str) -> String {
    use std::fmt::Write;

    let mut result = String::with_capacity(json.len());
    for unit in json.encode_utf16() {
        if unit < 127 {
            result.push(char::from(unit as u8));
        } else {
            write!(result, "\\u{unit:04x}").unwrap();
        }
    }
    result
}
