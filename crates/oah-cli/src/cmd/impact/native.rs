use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use oah_core::app::{self, Session};
use oah_core::dto::ProjectKindDto;
use oah_core::error::Coded;
use oah_core::intent::python_repr;
use oah_core::paths::{Env, PathsErrorKind};
use oah_core::project_tools::impact_map_manifest::{self as manifest, Decision, Generator};
use oah_core::project_tools::impact_map_store::{self as store, RefreshAction};
use oah_core::tasks::{CancelToken, NoProgress};
use serde::Serialize;
use serde_json::Value;

use super::emit;

#[path = "query.rs"]
mod query;

const GENERATOR: Generator = Generator::Oah1_7_14;

pub(super) use query::{Args, run as query};

pub(super) fn run(action: &str, json: bool) -> ExitCode {
    let outcome = run_action(action, json);
    if let Err((code, message)) = outcome {
        emit(io::stderr(), format_args!("{code}: {message}\n"));
        return ExitCode::from(super::super::ENVIRONMENT);
    }
    ExitCode::SUCCESS
}

type Diagnostic = (&'static str, String);

fn diagnostic(error: &impl Coded) -> Diagnostic {
    let message = match error.code() {
        "OAH_IMPACT_NO_COMMIT" => {
            "this repository has no commits yet; make a first commit, then run oah impact build"
                .to_owned()
        }
        _ => error.message(),
    };
    (error.code(), message)
}

fn capture_diagnostic(error: &manifest::Error) -> Diagnostic {
    match error {
        manifest::Error::ConfigValue(error) => (error.code(), error.message().to_owned()),
        _ => diagnostic(error),
    }
}

fn refresh_diagnostic(
    error: &store::RefreshError<manifest::Error>,
    state_override: Option<&Path>,
) -> Diagnostic {
    use store::RefreshError;
    match error {
        RefreshError::Build(error) | RefreshError::Capture(error) => capture_diagnostic(error),
        RefreshError::LockTimeout { path, wait } => {
            let path = state_override.map_or_else(
                || path.clone(),
                |state| state.join("impact").join(".lock"),
            );
            (
                error.code(),
                format!("another oah command holds {}; waited {}s", path.display(), wait.as_secs_f64()),
            )
        }
        RefreshError::InputsMoved => (
            error.code(),
            "files kept changing while the impact map was built (3 attempts), so it was not stored; let your edits settle, then run oah impact refresh.".to_owned(),
        ),
        _ => diagnostic(error),
    }
}

fn environment() -> Result<(Env, Option<PathBuf>), Diagnostic> {
    let mut env =
        Env::from_process().map_err(|error| (error.code(), error.message().to_owned()))?;
    let state_override = env
        .var("OAH_STATE_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    if let Some(path) = &state_override
        && path.is_relative()
    {
        env.set("OAH_STATE_DIR", env.cwd().join(path));
    }
    Ok((env, state_override))
}

struct OpenedProject {
    id: String,
    root: PathBuf,
}

fn open_project(ctx: &app::Ctx<'_>) -> Result<OpenedProject, Diagnostic> {
    let cwd = ctx.env.cwd();
    let not_repo = || {
        (
            "OAH_NOT_A_REPO",
            format!("{} is not inside a git repository", cwd.display()),
        )
    };
    let project = app::project_open(ctx, cwd).map_err(|error| match &error {
        oah_core::Error::Paths(err) if err.kind() == PathsErrorKind::GitMissing => {
            ("OAH_GIT_MISSING", "git was not found on PATH".to_owned())
        }
        oah_core::Error::Paths(err) if err.kind() == PathsErrorKind::GitProbeFailed => not_repo(),
        _ => diagnostic(&error),
    })?;
    if project.kind != ProjectKindDto::Git {
        return Err(not_repo());
    }
    let root = ctx
        .session
        .project()
        .filter(|opened| opened.id == project.id)
        .map(|opened| opened.project.root)
        .ok_or_else(not_repo)?;
    Ok(OpenedProject {
        id: project.id,
        root,
    })
}

fn run_action(action: &str, json: bool) -> Result<(), Diagnostic> {
    if action == "status" {
        let (env, _) = environment()?;
        let session = Session::new(env);
        let cancel = CancelToken::new();
        let ctx = session.ctx(&cancel, &NoProgress);
        let project = open_project(&ctx)?;
        let (decision, stored) = manifest::read_status(&ctx, &project.id, GENERATOR)
            .map_err(|error| capture_diagnostic(&error))?;
        let reason = decision.reason();
        let state = if decision == Decision::Fresh {
            "fresh"
        } else {
            "stale"
        };
        let map = stored
            .as_ref()
            .map(|stored| map_info(stored, state, 0, reason))
            .transpose()?;
        if let Some(map) = &map {
            show_warnings(map, json);
        }
        if json {
            let state = if map.is_some() { state } else { reason };
            let reason = if reason.is_empty() { "fresh" } else { reason };
            print_json(&Status {
                state,
                reason,
                warnings: map.as_ref().map_or(&[], |map| map.warnings.as_slice()),
                map: map.as_ref(),
            });
        } else {
            match map {
                None => emit(
                    io::stdout(),
                    format_args!("map: {reason}; run oah impact build\n"),
                ),
                Some(map) if state == "fresh" => {
                    emit(
                        io::stdout(),
                        format_args!("map: fresh {}\n", map.identity()),
                    );
                }
                Some(_) => emit(
                    io::stdout(),
                    format_args!("map: stale ({reason}); run oah impact refresh\n"),
                ),
            }
        }
    } else {
        let result = refresh_map(action == "build")?;
        let map = refresh_info(&result)?;
        show_warnings(&map, json);
        if json {
            print_json(&map);
        } else {
            let identity = map.identity();
            let rendered = match result.action {
                RefreshAction::Built => {
                    format!("OAH_IMPACT_BUILT {identity} files={}", map.changed)
                }
                RefreshAction::Refreshed => {
                    format!("OAH_IMPACT_REFRESHED {identity} changed={}", map.changed)
                }
                RefreshAction::Fresh => format!("OAH_IMPACT_FRESH {identity}"),
            };
            emit(io::stdout(), format_args!("{rendered}\n"));
        }
    }
    Ok(())
}

fn refresh_map(force: bool) -> Result<store::RefreshResult, Diagnostic> {
    let (env, state_override) = environment()?;
    let session = Session::new(env);
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let project = open_project(&ctx)?;
    store::refresh_map(&ctx, &project.id, GENERATOR, force)
        .map_err(|error| refresh_diagnostic(&error, state_override.as_deref()))
}

pub(in crate::cmd) fn ensure_fresh() -> Result<store::RefreshResult, Diagnostic> {
    refresh_map(false)
}

pub(in crate::cmd) fn refresh_info(
    result: &store::RefreshResult,
) -> Result<MapInfo<'_>, Diagnostic> {
    let action = match result.action {
        RefreshAction::Fresh => "fresh",
        RefreshAction::Built => "built",
        RefreshAction::Refreshed => "refreshed",
    };
    map_info(&result.stored, action, result.changed, &result.reason)
}

#[derive(Serialize)]
struct Status<'a> {
    state: &'a str,
    reason: &'a str,
    map: Option<&'a MapInfo<'a>>,
    warnings: &'a [String],
}

#[derive(Serialize)]
pub(in crate::cmd) struct MapInfo<'a> {
    pub(in crate::cmd) commit: &'a str,
    manifest: Cow<'a, str>,
    tool: &'a str,
    result: &'a str,
    pub(in crate::cmd) action: &'a str,
    pub(in crate::cmd) changed: usize,
    reason: &'a str,
    excluded_paths: BTreeSet<&'a str>,
    sql_unparsed: &'a [Value],
    warnings: Vec<String>,
}

impl MapInfo<'_> {
    fn identity(&self) -> String {
        let prefix = |value: &str| value.chars().take(12).collect::<String>();
        format!(
            "commit={} manifest={} tool={} result={}",
            self.commit,
            prefix(&self.manifest),
            prefix(self.tool),
            prefix(self.result)
        )
    }

    fn coverage_warnings(&self, summarize_sql: bool) -> Vec<String> {
        let mut warnings = Vec::new();
        if !self.excluded_paths.is_empty() {
            let paths = self
                .excluded_paths
                .iter()
                .copied()
                .collect::<Vec<_>>()
                .join(", ");
            warnings.push(format!(
                "OAH_IMPACT_INCOMPLETE: incomplete coverage; excluded symlink inputs: {paths}; replace these symlinks with regular repository files and run oah impact refresh"
            ));
        }
        let reason = |region: &Value| region["reason"].as_str().unwrap_or_default().to_owned();
        let mut counts = BTreeMap::new();
        if summarize_sql {
            for region in self.sql_unparsed {
                *counts.entry(reason(region)).or_insert(0) += 1;
            }
        }
        for region in self.sql_unparsed {
            let reason = reason(region);
            match counts.get_mut(&reason) {
                Some(count @ 2..) => {
                    warnings.push(format!(
                        "OAH_IMPACT_SQL_UNPARSED: {count} regions: {reason}; review their dependencies before selecting checks (see --json for file and line)"
                    ));
                    *count = 0;
                }
                Some(0) => {}
                _ => {
                    let file = region["file"].as_str().unwrap_or_default();
                    let line = &region["line"];
                    warnings.push(format!(
                        "OAH_IMPACT_SQL_UNPARSED: {file}:{line}: {reason}; review this SQL region manually for dependencies before selecting checks"
                    ));
                }
            }
        }
        warnings
    }
}

fn map_info<'a>(
    stored: &'a Value,
    action: &'a str,
    changed: usize,
    reason: &'a str,
) -> Result<MapInfo<'a>, Diagnostic> {
    let invalid = || {
        (
            "OAH_IMPACT_INVALID_DATA",
            "The saved map has invalid identity or coverage fields.".to_owned(),
        )
    };
    let data = &stored["data"];
    let excluded_paths = data["excluded_paths"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(Value::as_str)
        .collect::<Option<BTreeSet<_>>>()
        .ok_or_else(invalid)?;
    let sql_unparsed = data["db"]["unparsed"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    if sql_unparsed.iter().any(|region| {
        !region["file"].is_string() || !region["line"].is_number() || !region["reason"].is_string()
    }) {
        return Err(invalid());
    }
    let mut info = MapInfo {
        commit: stored["manifest"]["head"].as_str().ok_or_else(invalid)?,
        manifest: Cow::Borrowed(stored["manifest_digest"].as_str().ok_or_else(invalid)?),
        tool: stored["tool"].as_str().ok_or_else(invalid)?,
        result: stored["result"].as_str().ok_or_else(invalid)?,
        action,
        changed,
        reason,
        excluded_paths,
        sql_unparsed,
        warnings: Vec::new(),
    };
    info.warnings = info.coverage_warnings(false);
    Ok(info)
}

pub(in crate::cmd) fn show_warnings(map: &MapInfo<'_>, json: bool) {
    let summary;
    let warnings = if json {
        &map.warnings
    } else {
        summary = map.coverage_warnings(true);
        &summary
    };
    for warning in warnings {
        emit(io::stderr(), format_args!("{warning}\n"));
    }
}

fn print_json(value: &impl Serialize) {
    let pretty = serde_json::to_string_pretty(value).expect("impact output is JSON data");
    let mut ascii = String::with_capacity(pretty.len());
    for unit in pretty.encode_utf16() {
        if unit < 0x7f {
            ascii.push(char::from(unit as u8));
        } else {
            write!(ascii, "\\u{unit:04x}").expect("writing to a string");
        }
    }
    emit(io::stdout(), format_args!("{ascii}\n"));
}
