//! Direct TypeScript call sites in a pinned local Git revision.

mod snapshot;
mod tools;

use crate::intent::{python_repr, python_space};
use crate::paths::{Env, canonical_folder};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::fmt::{self, Write};
use std::path::Path;

const SCOPE: &str = concat!(
    "Direct calls in tracked TypeScript. Tracked JavaScript is used for module resolution. ",
    "Installed dependencies, submodules, JSX tags, constructors, tagged templates and calls ",
    "through runtime values are outside the query."
);
const USAGE: &str = "OAH_IMPACT_CALL_USAGE";

/// Parsed options for call-site mode. The caller supplies the invocation directory in the environment.
#[derive(Default)]
pub struct Request<'a> {
    pub targets: &'a [&'a OsStr],
    pub name: &'a str,
    pub revision: Option<&'a str>,
    pub typescript: Option<&'a Path>,
    pub top: Option<i64>,
    pub changed_since: Option<&'a str>,
    pub strong_only: bool,
    pub no_refresh: bool,
    pub offline: bool,
    pub no_rerank: bool,
    pub task: Option<&'a str>,
    pub kinds: &'a [&'a str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    Ok,
    Incomplete,
    NotFound,
    Ambiguous,
}

impl State {
    fn label(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Incomplete => "incomplete",
            Self::NotFound => "not-found",
            Self::Ambiguous => "ambiguous",
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Position {
    pub path: String,
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Call {
    #[serde(flatten)]
    pub position: Position,
    pub evidence: String,
}

/// Diagnostic keys are optional for snapshot errors and project-wide compiler diagnostics.
#[derive(Debug, Serialize, Deserialize)]
pub struct Diagnostic {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct Analysis {
    typescript_version: String,
    definitions: Vec<Position>,
    diagnostic_count: usize,
    diagnostics: Vec<Diagnostic>,
    state: State,
    calls: Vec<Call>,
    total_calls: usize,
    total_files: usize,
}

/// Results have counts for complete or incomplete coverage, including an exact zero for a complete query.
#[derive(Debug, Serialize)]
pub struct Report {
    pub typescript_version: String,
    pub definitions: Vec<Position>,
    pub diagnostic_count: usize,
    pub diagnostics: Vec<Diagnostic>,
    pub state: State,
    pub calls: Vec<Call>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_calls: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_files: Option<usize>,
    pub commit: String,
    pub name: String,
    pub path: String,
    pub scope: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calls_are_lower_bound: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shown_calls: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
}

#[derive(Debug)]
pub struct Error {
    pub code: &'static str,
    pub message: String,
    pub exit_code: u8,
}

impl Error {
    fn new(code: &'static str, message: impl Into<String>, exit_code: u8) -> Self {
        Self {
            code,
            message: message.into(),
            exit_code,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for Error {}

/// Compute call sites without writing to the worktree or to its Impact Map.
pub fn analyze(env: &Env, request: &Request<'_>) -> Result<Report, Error> {
    validate(request)?;
    let cwd = canonical_folder(env.cwd()).map_err(|_| tools::not_in_repo())?;
    let git = tools::Git::open(env, &cwd)?;
    let definition = snapshot::definition_path(request.targets[0], &git.root, &cwd)?;
    let runtime = tools::Compiler::find(&git, request.typescript)?;
    let revision = request
        .revision
        .filter(|rev| !rev.is_empty())
        .unwrap_or("HEAD");
    let snapshot = snapshot::read(&git, revision, &definition)?;
    let analysis = runtime.analyze(
        &snapshot,
        &definition,
        request.name,
        request.top.unwrap_or(40) as u64,
    )?;
    let has_counts = matches!(analysis.state, State::Ok | State::Incomplete);
    Ok(Report {
        typescript_version: analysis.typescript_version,
        definitions: analysis.definitions,
        diagnostic_count: analysis.diagnostic_count,
        diagnostics: analysis.diagnostics,
        state: analysis.state,
        total_calls: has_counts.then_some(analysis.total_calls),
        total_files: has_counts.then_some(analysis.total_files),
        calls_are_lower_bound: has_counts.then_some(analysis.state == State::Incomplete),
        shown_calls: has_counts.then_some(analysis.calls.len()),
        truncated: has_counts.then_some(analysis.calls.len() < analysis.total_calls),
        calls: analysis.calls,
        commit: snapshot.commit,
        name: request.name.to_owned(),
        path: definition,
        scope: SCOPE,
    })
}

fn validate(request: &Request<'_>) -> Result<(), Error> {
    let message =
        if request.targets.len() != 1 || request.name.trim_matches(python_space).is_empty() {
            "give one definition path and one function name"
        } else if request.changed_since.is_some_and(|rev| !rev.is_empty())
            || request.strong_only
            || request.no_refresh
            || request.offline
            || request.no_rerank
            || request.task.is_some_and(|task| !task.is_empty())
            || !request.kinds.is_empty()
        {
            "--call-sites accepts one definition path, --ref, --top, --typescript and --json"
        } else if request.top.is_some_and(|top| top < 0) {
            "--top must be zero or a positive count"
        } else {
            return Ok(());
        };
    Err(Error::new(USAGE, message, 1))
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub exit_code: u8,
    pub stdout: String,
    pub stderr: String,
}

/// Render the call-site command's streams and exit code for use by a CLI.
pub fn run(env: &Env, request: &Request<'_>, json: bool) -> Output {
    match analyze(env, request) {
        Ok(report) if json => Output {
            exit_code: u8::from(report.state != State::Ok),
            stdout: ascii_json(
                serde_json::to_string_pretty(&report).expect("report is serializable"),
            ) + "\n",
            stderr: String::new(),
        },
        Ok(report) => render_text(&report),
        Err(error) if json && error.code != USAGE => {
            let state = match error.exit_code {
                75 => "timeout",
                69 => "unavailable",
                _ => "invalid",
            };
            let message = ascii_json(
                serde_json::to_string(&error.to_string()).expect("string is serializable"),
            );
            Output {
                exit_code: error.exit_code,
                stdout: format!(
                    "{{\"state\": \"{state}\", \"code\": \"{}\", \"message\": {message}}}\n",
                    error.code,
                ),
                stderr: String::new(),
            }
        }
        Err(error) => Output {
            exit_code: error.exit_code,
            stderr: format!("{error}\n"),
            stdout: String::new(),
        },
    }
}

fn ascii_json(text: String) -> String {
    if text.bytes().all(|byte| byte < 127) {
        return text;
    }
    let mut ascii = String::with_capacity(text.len());
    for unit in text.encode_utf16() {
        if unit < 127 {
            ascii.push(char::from(unit as u8));
        } else {
            let _ = write!(ascii, "\\u{unit:04x}");
        }
    }
    ascii
}

fn render_text(report: &Report) -> Output {
    let mut stdout = format!(
        "TypeScript direct calls ({}) at {}\n{} {}\n",
        report.state.label(),
        report.commit,
        python_repr(&report.path),
        python_repr(&report.name)
    );
    for definition in &report.definitions {
        let _ = writeln!(stdout, "  definition {}", coordinate(definition));
    }
    if let (Some(calls), Some(files)) = (report.total_calls, report.total_files)
        && !report.definitions.is_empty()
    {
        let _ = writeln!(stdout, "{calls} confirmed calls in {files} files");
        for call in &report.calls {
            let _ = writeln!(stdout, "  {}", coordinate(&call.position));
        }
        let omitted = calls.saturating_sub(report.calls.len());
        if omitted != 0 {
            let _ = writeln!(stdout, "  {omitted} more calls (--top 0 to show all)");
        }
    }
    stdout.push_str(match report.state {
        State::Ok => "",
        State::Incomplete => "Coverage is incomplete. Any confirmed count is a lower bound.\n",
        State::Ambiguous => "The file contains several implementations with this name.\n",
        State::NotFound => "No named function implementation was found in the requested file.\n",
    });
    let _ = writeln!(stdout, "{}", report.scope);

    let mut stderr = String::new();
    if report.diagnostic_count != 0 {
        let _ = writeln!(stderr, "{} analysis diagnostics", report.diagnostic_count);
        for row in report.diagnostics.iter().take(10) {
            let _ = write!(
                stderr,
                "  {}",
                python_repr(row.path.as_deref().unwrap_or("snapshot"))
            );
            if let (Some(line), Some(column)) = (row.line, row.column) {
                let _ = write!(stderr, ":{line}:{column}");
            }
            let _ = write!(stderr, " {}", row.reason);
            if let Some(code) = row.code {
                let _ = write!(stderr, " TS{code}");
            }
            stderr.push('\n');
        }
        if report.diagnostic_count > 10 {
            stderr.push_str("  See --json for additional diagnostics.\n");
        }
    }
    Output {
        exit_code: u8::from(report.state != State::Ok),
        stdout,
        stderr,
    }
}

fn coordinate(position: &Position) -> String {
    format!(
        "{}:{}:{}",
        python_repr(&position.path),
        position.line,
        position.column
    )
}
