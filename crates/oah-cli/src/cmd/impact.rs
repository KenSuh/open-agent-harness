use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::LazyLock;

use fancy_regex::Regex;
use oah_core::app::{self, Session};
use oah_core::dto::ProjectKindDto;
use oah_core::error::Coded;
use oah_core::impact_calls::{self, Request};
use oah_core::intent::python_repr;
use oah_core::paths::{Env, PathsErrorKind};
use oah_core::project_tools::impact_map_manifest::{self as manifest, Decision, Generator};
use oah_core::project_tools::impact_map_store::{self as store, RefreshAction};
use oah_core::tasks::{CancelToken, NoProgress};
use serde::Serialize;
use serde_json::Value;

const ROOT_USAGE: &str = "usage: oah [-h] [--version] <command> ...";
const USAGE: &str = "usage: oah impact [-h] [--changed-since REV] [--strong-only] [--json]
                  [--ref REV] [--no-refresh] [--offline] [--no-rerank]
                  [--task TASK] [--kind KIND] [--call-sites FUNCTION]
                  [--typescript ABSOLUTE_PATH] [--top COUNT]
                  [TARGET ...]";
const HELP: &str = "
positional arguments:
  TARGET                files, folders or DB entities (db_table:NAME,
                        db_routine:NAME, db_grant:ROLE); or one of build,
                        refresh, status

options:
  -h, --help            show this help message and exit
  --changed-since, --c REV
                        add the files changed since REV and list what to re-
                        run
  --strong-only         list every pin and exec result, nothing weaker
  --json                print machine-readable JSON
  --ref REV             answer for another commit (built in memory, not
                        stored)
  --no-refresh          refuse a stale map instead of refreshing it
  --offline             do not fetch the default branch; use the last fetched
                        commit, labelled stale
  --no-rerank           do not re-rank (the brief says so)
  --task, --t TASK      use this task's lease Scope as the targets
  --kind KIND           with --task: only files of this kind; repeat for more
  --call-sites FUNCTION
                        find direct TypeScript calls to the definition in
                        TARGET
  --typescript ABSOLUTE_PATH
                        trusted lib/typescript.js outside the queried
                        repository
  --top COUNT           with --call-sites: show up to COUNT locations (default
                        40; 0 for all)";
const GENERATOR: Generator = Generator::Oah1_7_14;

mod query;

const OPTIONS: &[(&str, &str, bool)] = &[
    ("--help", "-h/--help", false),
    ("--changed-since", "--changed-since/--c", true),
    ("--c", "--changed-since/--c", true),
    ("--strong-only", "--strong-only", false),
    ("--json", "--json", false),
    ("--ref", "--ref", true),
    ("--no-refresh", "--no-refresh", false),
    ("--offline", "--offline", false),
    ("--no-rerank", "--no-rerank", false),
    ("--task", "--task/--t", true),
    ("--t", "--task/--t", true),
    ("--kind", "--kind", true),
    ("--call-sites", "--call-sites", true),
    ("--typescript", "--typescript", true),
    ("--top", "--top", true),
];

pub fn command() -> clap::Command {
    clap::Command::new("impact")
        .about("list what to re-check when files or DB objects change")
        .arg_required_else_help(true)
        .override_help(format!("{USAGE}\n{HELP}\n"))
}

pub fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    if args.iter().eq(["help", "impact"]) {
        return Some(help());
    }
    let (command, args) = args.split_first()?;
    if command != "impact" {
        return None;
    }
    let decoded: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let mut args = args
        .iter()
        .zip(&decoded)
        .map(|(raw, decoded)| (raw.as_os_str(), decoded.as_ref()))
        .peekable();
    let mut targets = Vec::new();
    let mut extras = Vec::new();
    let mut targets_closed = false;
    let mut json = false;
    let mut call_sites = None;
    let mut revision = None;
    let mut typescript = None;
    let mut top = None;
    let mut changed_since = None;
    let mut strong_only = false;
    let mut no_refresh = false;
    let mut offline = false;
    let mut no_rerank = false;
    let mut task = None;
    let mut kinds = Vec::new();
    while let Some((raw, arg)) = args.next() {
        if arg == "--" {
            if targets_closed {
                extras.push(arg);
                extras.extend(args.map(|(_, arg)| arg));
            } else {
                targets.extend(args.map(|(raw, _)| raw));
            }
            break;
        }
        if !looks_like_option(arg) {
            if targets_closed {
                extras.push(arg);
            } else {
                targets.push(raw);
            }
            continue;
        }
        targets_closed |= !targets.is_empty();
        let (name, attached) = arg
            .split_once('=')
            .map_or((arg, None), |(name, value)| (name, Some(value)));
        let short_help = name.starts_with("-h");
        let selected = if short_help {
            Some(OPTIONS[0])
        } else if let Some(exact) = OPTIONS.iter().find(|option| option.0 == name) {
            Some(*exact)
        } else {
            let mut matches = OPTIONS.iter().filter(|option| option.0.starts_with(name));
            let first = matches.next();
            if let Some(second) = matches.next() {
                let choices = first
                    .into_iter()
                    .chain([second])
                    .chain(matches)
                    .map(|option| option.0)
                    .collect::<Vec<_>>();
                return Some(usage(&format!(
                    "ambiguous option: {arg} could match {}",
                    choices.join(", ")
                )));
            }
            first.copied()
        };
        let Some((flag, label, takes_value)) = selected else {
            extras.push(arg);
            continue;
        };
        if takes_value {
            let value = attached
                .map(|value| {
                    let bytes = &raw.as_encoded_bytes()[name.len() + 1..];
                    // SAFETY: A recognized ASCII option followed by '=' ends at an encoding boundary.
                    (unsafe { OsStr::from_encoded_bytes_unchecked(bytes) }, value)
                })
                .or_else(|| args.next_if(|(_, next)| !looks_like_option(next)));
            let Some((raw_value, value)) = value else {
                return Some(usage(&format!("argument {label}: expected one argument")));
            };
            match flag {
                "--call-sites" => call_sites = Some(value),
                "--ref" => revision = Some(value),
                "--typescript" => typescript = Some(Path::new(raw_value)),
                "--top" => {
                    let Some(count) = parse_top(value) else {
                        return Some(usage(&format!(
                            "argument --top: invalid int value: {}",
                            python_repr(value)
                        )));
                    };
                    top = Some(count);
                }
                "--changed-since" | "--c" => changed_since = Some(value),
                "--task" | "--t" => task = Some(value),
                "--kind" => kinds.push(value),
                _ => unreachable!("unexpected impact option taking a value"),
            }
        } else {
            if let Some(value) = attached.filter(|_| !short_help || name == "-h") {
                return Some(usage(&format!(
                    "argument {label}: ignored explicit argument {}",
                    python_repr(value)
                )));
            }
            if flag == "--help" {
                return Some(help());
            }
            match flag {
                "--json" => json = true,
                "--strong-only" => strong_only = true,
                "--no-refresh" => no_refresh = true,
                "--offline" => offline = true,
                "--no-rerank" => no_rerank = true,
                _ => unreachable!("unexpected impact flag"),
            }
        }
    }
    if !extras.is_empty() {
        emit(
            io::stderr(),
            format_args!(
                "{ROOT_USAGE}\noah: error: unrecognized arguments: {}\n",
                extras.join(" ")
            ),
        );
        return Some(ExitCode::from(super::USAGE));
    }
    if let Some(name) = call_sites {
        let request = Request {
            targets: &targets,
            name,
            revision,
            typescript,
            top,
            changed_since,
            strong_only,
            no_refresh,
            offline,
            no_rerank,
            task,
            kinds: &kinds,
        };
        let env = match Env::from_process() {
            Ok(env) => env,
            Err(error) => {
                emit(
                    io::stderr(),
                    format_args!("{}: {}\n", error.code(), error.message()),
                );
                return Some(ExitCode::from(super::ENVIRONMENT));
            }
        };
        let output = impact_calls::run(&env, &request, json);
        emit(io::stdout(), format_args!("{}", output.stdout));
        emit(io::stderr(), format_args!("{}", output.stderr));
        return Some(ExitCode::from(output.exit_code));
    }
    if typescript.is_some() || top.is_some() {
        emit(
            io::stderr(),
            format_args!("OAH_IMPACT_CALL_USAGE: --typescript and --top require --call-sites\n"),
        );
        return Some(ExitCode::from(super::REFUSED));
    }
    if cfg!(any(target_os = "macos", windows))
        && let [action] = targets.as_slice()
        && let Some(action @ ("status" | "build" | "refresh")) = action.to_str()
    {
        return Some(run(action, json));
    }
    cfg!(any(target_os = "macos", windows)).then(|| {
        query::run(query::Args {
            targets: &targets,
            revision,
            changed_since,
            strong_only,
            no_refresh,
            offline,
            no_rerank,
            task,
            kinds: &kinds,
            json,
        })
    })
}

fn looks_like_option(arg: &str) -> bool {
    if !arg.starts_with('-') || arg == "-" {
        return false;
    }
    let name = arg.split_once('=').map_or(arg, |(name, _)| name);
    if arg.starts_with("-h") || OPTIONS.iter().any(|option| option.0.starts_with(name)) {
        return true;
    }
    static NEGATIVE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^-[.]?\d").expect("negative argument prefix"));
    !arg.contains(' ') && !NEGATIVE.is_match(arg).unwrap_or(false)
}

fn parse_top(value: &str) -> Option<i64> {
    const PYTHON_DEFAULT_INT_DIGITS: usize = 4_300;
    static INTEGER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[+-]?\d(?:_?\d)*$").expect("integer argument"));
    let value = value.trim();
    if !INTEGER.is_match(value).unwrap_or(false) {
        return None;
    }
    let digits = value.trim_start_matches(['+', '-']).replace('_', "");
    if digits.chars().count() > PYTHON_DEFAULT_INT_DIGITS {
        return None;
    }
    // A count beyond i64::MAX still displays every call in the bounded snapshot.
    let count = digits.chars().fold(0i64, |count, ch| {
        count.saturating_mul(10).saturating_add(decimal_digit(ch))
    });
    Some(if value.starts_with('-') {
        -count
    } else {
        count
    })
}

pub(super) fn decimal_digit(ch: char) -> i64 {
    if let Some(digit) = ch.to_digit(10) {
        return digit.into();
    }
    static DIGIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d$").expect("decimal digit"));
    // Unicode decimal digits are ordered in runs of ten, including adjacent sets.
    let n = u32::from(ch);
    let mut zero = n;
    while char::from_u32(zero - 1).is_some_and(|prev| {
        DIGIT
            .is_match(prev.encode_utf8(&mut [0; 4]))
            .unwrap_or(false)
    }) {
        zero -= 1;
    }
    i64::from((n - zero) % 10)
}

fn help() -> ExitCode {
    emit(io::stdout(), format_args!("{USAGE}\n{HELP}\n"));
    ExitCode::SUCCESS
}

fn usage(message: &str) -> ExitCode {
    emit(
        io::stderr(),
        format_args!("{USAGE}\noah impact: error: {message}\n"),
    );
    ExitCode::from(super::USAGE)
}

fn run(action: &str, json: bool) -> ExitCode {
    let outcome = run_action(action, json);
    if let Err((code, message)) = outcome {
        emit(io::stderr(), format_args!("{code}: {message}\n"));
        return ExitCode::from(super::ENVIRONMENT);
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

fn open_project(ctx: &app::Ctx<'_>) -> Result<oah_core::dto::ProjectDto, Diagnostic> {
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
    Ok(project)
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

pub(super) fn ensure_fresh() -> Result<store::RefreshResult, Diagnostic> {
    refresh_map(false)
}

pub(super) fn refresh_info(result: &store::RefreshResult) -> Result<MapInfo<'_>, Diagnostic> {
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
pub(super) struct MapInfo<'a> {
    pub(super) commit: &'a str,
    manifest: Cow<'a, str>,
    tool: &'a str,
    result: &'a str,
    pub(super) action: &'a str,
    pub(super) changed: usize,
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

pub(super) fn show_warnings(map: &MapInfo<'_>, json: bool) {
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

pub(super) fn emit(mut stream: impl Write, output: std::fmt::Arguments<'_>) {
    if cfg!(windows) {
        let _ = stream.write_all(output.to_string().replace('\n', "\r\n").as_bytes());
    } else {
        let _ = stream.write_fmt(output);
    }
}
