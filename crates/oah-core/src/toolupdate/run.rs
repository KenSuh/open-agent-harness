use super::{
    CODEX_PLUGINS_NOTE, Finished, MODELS_NOTE, Pass, SKILLS_NOTE, Settings, State, component_key,
    component_line, counts, label, probes, readiness,
    records::{self, COMPONENTS, ENGINES, WriteError, due_since},
    steps::Context,
    verdict::{CURRENT, UNSUPPORTED, UPDATED},
};
use crate::fsx::{FsxError, LockOptions};
use crate::intent::{io_description, python_repr};
use crate::lease_document::{
    StateLock, StateLockError, aware_timestamp, open_single_state_file, resolve_with_missing,
};
use crate::paths::Env;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const LOCK: &str = "pass.lock";
const LOG: &str = "pass.log";
const STARTED: &str =
    "OAH_UPDATE_STARTED: checking for tool updates in the background; see oah update status";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassTrigger {
    Manual,
    AfterFinish,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassOutcome {
    Skipped,
    Busy,
    Deferred,
    Complete,
    NeedsAttention,
}

#[derive(Debug)]
pub enum PassError {
    IntervalOverflow,
    InvalidRecord(String),
    Storage(FsxError),
    Io { path: PathBuf, error: io::Error },
}

impl PassError {
    pub fn exception_name(&self) -> &'static str {
        match self {
            Self::IntervalOverflow => "OverflowError",
            Self::InvalidRecord(_) => "ValueError",
            Self::Storage(_) => "StorageError",
            Self::Io { error, .. } => io_name(error),
        }
    }
}

impl fmt::Display for PassError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (path, detail) = match self {
            Self::IntervalOverflow => {
                return f.write_str("OverflowError: update interval exceeds the supported range");
            }
            Self::InvalidRecord(reason) => return write!(f, "ValueError: {reason}"),
            Self::Storage(error) => (
                error.path(),
                error.io_error().map_or_else(
                    || error.detail().to_owned(),
                    |cause| io_description(cause, Some(error.path())),
                ),
            ),
            Self::Io { path, error } => (path.as_path(), error.to_string()),
        };
        write!(
            f,
            "OAH_STATE_IO: cannot access {}: {detail}. Check permissions and free disk space, then retry.",
            path.display()
        )
    }
}

impl std::error::Error for PassError {}

impl From<WriteError> for PassError {
    fn from(error: WriteError) -> Self {
        match error {
            WriteError::Invalid(reason) => Self::InvalidRecord(reason),
            WriteError::Storage(error) => Self::Storage(error),
        }
    }
}

fn updates_dir(home: &Path) -> PathBuf {
    home.join(".oah").join("updates")
}

fn worker(env: &Env) -> bool {
    env.var("OAH_WORKER").is_some_and(|value| value == "1")
}

fn settings_error(error: crate::config::ConfigError) -> String {
    format!("OAH_UPDATE_SKIPPED: {error}. Tool updates stay off until [updates] can be read")
}

fn now_stamp() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

fn due(previous: Option<&State>, settings: &Settings, now: &str) -> Result<bool, PassError> {
    let started = previous.map(|state| state.pass.started.as_str());
    if settings.interval_hours >= 24_000_000_000.0
        && started
            .and_then(aware_timestamp)
            .zip(aware_timestamp(now))
            .is_some_and(|(last, now)| last <= now)
    {
        return Err(PassError::IntervalOverflow);
    }
    Ok(due_since(started, settings, now))
}

/// Run a single machine-wide update pass for a Git root and its legacy state directory.
pub fn run_pass(
    root: &Path,
    state: &Path,
    home: &Path,
    env: &Env,
    trigger: PassTrigger,
    mut out: impl FnMut(&str) -> io::Result<()>,
) -> Result<PassOutcome, PassError> {
    let dir = updates_dir(home);
    let io_error = |error| PassError::Io {
        path: dir.clone(),
        error,
    };
    if worker(env) {
        out("OAH_UPDATE_SKIPPED: dispatched workers never update tools; the dispatcher's oah finish starts the pass").map_err(io_error)?;
        return Ok(PassOutcome::Skipped);
    }
    let settings = match records::read_settings(root) {
        Ok(settings) if settings.after_finish => settings,
        Ok(_) => {
            out("OAH_UPDATE_SKIPPED: tool updates are off for this repository; set after_finish = true under [updates] in .oah/config.toml to turn them on").map_err(io_error)?;
            return Ok(PassOutcome::Skipped);
        }
        Err(error) => {
            out(&settings_error(error)).map_err(io_error)?;
            return Ok(PassOutcome::Skipped);
        }
    };

    let lock_name = OsStr::new(LOCK);
    let options = LockOptions {
        wait: Duration::from_secs(1),
        ..LockOptions::default()
    };
    let guard = match fs::create_dir_all(&dir)
        .map_err(StateLockError::Io)
        .and_then(|()| StateLock::acquire_named(&dir, lock_name, options))
    {
        Ok(guard) => guard,
        Err(StateLockError::Timeout) => {
            out("OAH_UPDATE_BUSY: another update pass is running; see oah update status when it finishes").map_err(io_error)?;
            return Ok(PassOutcome::Busy);
        }
        Err(error) => {
            let class = match error {
                StateLockError::Io(error) | StateLockError::StateRoot(error) => io_name(&error),
                _ => "OSError",
            };
            out(&format!(
                "OAH_UPDATE_SKIPPED: {} cannot be locked ({class}); check that folder's permissions, then run oah update",
                dir.join(LOCK).display()
            )).map_err(io_error)?;
            return Ok(PassOutcome::Skipped);
        }
    };

    let (previous, pending) = match records::read_state(&dir) {
        Ok(previous) => (previous, None),
        Err(error) => {
            let line = error.to_string();
            out(&line).map_err(io_error)?;
            (None, Some(line))
        }
    };
    let started = now_stamp();
    let log = if trigger == PassTrigger::AfterFinish {
        if !due(previous.as_ref(), &settings, &started)? {
            out(&format!(
                "OAH_UPDATE_SKIPPED: a pass started less than {} hours ago; oah update runs one now",
                six_significant_digits(settings.interval_hours)
            )).map_err(io_error)?;
            return Ok(PassOutcome::Skipped);
        }
        guard.verify_named(&dir, lock_name).map_err(io_error)?;
        let mut log = open_log(&dir.join(LOG)).map_err(io_error)?;
        if let Some(line) = pending {
            log_line(&mut log, &line).map_err(io_error)?;
        }
        Some(log)
    } else {
        None
    };
    let mut log = log;
    let mut print = |line: &str| {
        out(line).map_err(io_error)?;
        if let Some(log) = &mut log {
            log_line(log, line).map_err(io_error)?;
        }
        Ok::<_, PassError>(())
    };

    let redact = credential_redactor(env);
    if let Some(reason) = readiness(state) {
        print(&format!(
            "OAH_UPDATE_DEFERRED: {}, so nothing was run; the pass starts after the next oah finish that leaves no work in flight, or run oah update then",
            redact(&reason)
        ))?;
        return Ok(PassOutcome::Deferred);
    }
    let (components, models_refresh, last_finished) = previous.map_or_else(
        || (Vec::new(), Vec::new(), None),
        |state| {
            (
                state.pass.components,
                state.pass.models_refresh,
                state.finished,
            )
        },
    );
    let mut pass = Pass {
        started,
        trigger: match trigger {
            PassTrigger::Manual => "manual",
            PassTrigger::AfterFinish => "after-finish",
        },
        components,
        models_refresh,
    };
    guard.verify_named(&dir, lock_name).map_err(io_error)?;
    records::write_state(&dir, &pass, last_finished.as_ref())?;
    print("oah: checking Claude Code, Codex and Claude Code plugins; this can take a few minutes")?;

    let mut context = Context::new(
        env,
        home,
        &dir,
        &pass.started,
        Duration::from_secs_f64(settings.timeout_seconds),
    );
    let mut components = vec![
        context.cli_update(probes::Tool::Claude),
        context.cli_update(probes::Tool::Codex),
        context.claude_marketplaces(),
    ];
    components.extend(context.claude_plugins());
    components.retain_mut(|entry| {
        entry.name = redact(&entry.name);
        if component_key(&entry.name).is_none() {
            return false;
        }
        for text in [
            &mut entry.before,
            &mut entry.after,
            &mut entry.settled_version,
        ]
        .into_iter()
        .flatten()
        {
            *text = redact(text);
        }
        entry.checked_at = redact(&entry.checked_at);
        entry.next_step = redact(&entry.next_step);
        true
    });
    for (name, _) in COMPONENTS {
        if !components.iter().any(|entry| entry.name == name) {
            components.push(context.missing(name));
        }
    }
    components
        .sort_by(|a, b| (component_key(&a.name), &a.name).cmp(&(component_key(&b.name), &b.name)));
    pass.models_refresh = ENGINES
        .into_iter()
        .filter(|engine| {
            components
                .iter()
                .any(|entry| entry.name == *engine && entry.status == UPDATED)
        })
        .collect();
    let complete = components
        .iter()
        .all(|entry| matches!(entry.status, UPDATED | CURRENT | UNSUPPORTED));
    pass.components = components;
    let finished = Finished {
        at: now_stamp(),
        outcome: if complete {
            "complete"
        } else {
            "needs-attention"
        },
    };
    guard.verify_named(&dir, lock_name).map_err(io_error)?;
    records::write_state(&dir, &pass, Some(&finished))?;
    guard.verify_named(&dir, lock_name).map_err(io_error)?;
    records::append_run(&dir, &pass, &finished)?;

    for entry in pass
        .components
        .iter()
        .filter(|entry| entry.status != CURRENT)
    {
        print(&component_line(entry))?;
    }
    if !pass.models_refresh.is_empty() {
        let changed: Vec<_> = pass
            .models_refresh
            .iter()
            .map(|engine| label(engine))
            .collect();
        print(&format!(
            "oah: {MODELS_NOTE} ({} changed)",
            changed.join(", ")
        ))?;
    }
    if probes::codex_plugins_installed(&probes::codex_home(env, home)) != Some(false) {
        print(&format!("oah: {CODEX_PLUGINS_NOTE}"))?;
    }
    print(&format!("oah: {SKILLS_NOTE}"))?;
    let step = if complete {
        "nothing else to do"
    } else {
        "follow the steps above; oah update status shows them again"
    };
    print(&format!(
        "OAH_UPDATE_FINISHED: outcome {} ({}); {step}",
        finished.outcome,
        counts(&pass.components)
    ))?;
    Ok(if complete {
        PassOutcome::Complete
    } else {
        PassOutcome::NeedsAttention
    })
}

fn open_log(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false);
    let file = open_single_state_file(path, &mut options)?;
    file.set_len(0)?;
    Ok(file)
}

fn log_line(log: &mut File, line: &str) -> io::Result<()> {
    writeln!(log, "{line}")?;
    log.flush()
}

pub(crate) fn credential_redactor(env: &Env) -> impl Fn(&str) -> String {
    use std::fmt::Write as _;

    let mut needles = env
        .vars()
        .filter_map(|(key, value)| {
            let key = key.to_string_lossy().to_ascii_uppercase();
            (["_KEY", "_TOKEN", "_PASSWORD", "_SECRET"]
                .iter()
                .any(|suffix| key.ends_with(suffix))
                && !value.is_empty())
            .then(|| value.to_string_lossy().into_owned())
        })
        .flat_map(|raw| [raw.clone(), raw.replace("\r\n", "\n")])
        .flat_map(|text| {
            let json = serde_json::to_string(&text).expect("string serialization");
            let json = &json[1..json.len() - 1];
            let mut ascii = String::new();
            for unit in json.encode_utf16() {
                if unit < 0x7f {
                    ascii.push(char::from(unit as u8));
                } else {
                    write!(ascii, "\\u{unit:04x}").expect("writing to a string");
                }
            }
            let repr = python_repr(&text);
            [text, json.into(), ascii, repr[1..repr.len() - 1].into()]
        })
        .collect::<Vec<_>>();
    needles.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    needles.dedup();
    move |text| {
        needles.iter().fold(text.to_owned(), |text, needle| {
            text.replace(needle, "[REDACTED]")
        })
    }
}

fn six_significant_digits(value: f64) -> String {
    let scientific = format!("{value:.5e}");
    let (mantissa, exponent) = scientific.split_once('e').expect("scientific notation");
    let exponent: i32 = exponent.parse().expect("decimal exponent");
    let trim = |text: &str| text.trim_end_matches('0').trim_end_matches('.').to_owned();
    if !(-4..6).contains(&exponent) {
        format!("{}e{exponent:+03}", trim(mantissa))
    } else {
        let precision = (5 - exponent) as usize;
        let fixed = format!("{value:.precision$}");
        if precision == 0 { fixed } else { trim(&fixed) }
    }
}

fn io_name(error: &io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::PermissionDenied => "PermissionError",
        io::ErrorKind::AlreadyExists => "FileExistsError",
        io::ErrorKind::IsADirectory => "IsADirectoryError",
        io::ErrorKind::NotADirectory => "NotADirectoryError",
        io::ErrorKind::NotFound => "FileNotFoundError",
        io::ErrorKind::BrokenPipe => "BrokenPipeError",
        io::ErrorKind::Interrupted => "InterruptedError",
        io::ErrorKind::WouldBlock => "BlockingIOError",
        _ => "OSError",
    }
}

/// Start a detached native CLI pass when due. Any failure is reported without changing finish's result.
pub fn start_after_finish(
    executable: &Path,
    root: &Path,
    state: &Path,
    home: &Path,
    env: &Env,
    mut out: impl FnMut(&str),
) -> bool {
    if worker(env) {
        return false;
    }
    let settings = match records::read_settings(root) {
        Ok(settings) if settings.after_finish => settings,
        Ok(_) => return false,
        Err(error) => {
            out(&settings_error(error));
            return false;
        }
    };
    let launched = (|| {
        let state =
            resolve_with_missing(&env.cwd().join(state)).map_err(|error| io_name(&error))?;
        let previous = || records::read_state(&updates_dir(home)).ok().flatten();
        if readiness(&state).is_some()
            || !due(previous().as_ref(), &settings, &now_stamp())
                .map_err(|error| error.exception_name())?
        {
            return Ok(false);
        }
        let mut command = Command::new(executable);
        command
            .args(["update", "--after-finish", "--repo"])
            .arg(root)
            .current_dir(root)
            .env_clear()
            .envs(env.vars())
            .env("OAH_STATE_DIR", state)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        detach(&mut command);
        let mut child = command.spawn().map_err(|error| io_name(&error))?;
        let _ = std::thread::Builder::new().spawn(move || child.wait());
        Ok::<_, &'static str>(true)
    })();
    match launched {
        Ok(true) => {
            out(STARTED);
            true
        }
        Ok(false) => false,
        Err(class) => {
            out(&format!(
                "OAH_UPDATE_SKIPPED: the background update pass could not start ({class}); run oah update to update now"
            ));
            false
        }
    }
}

fn detach(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        // SAFETY: the child only calls setsid before exec.
        unsafe {
            command.pre_exec(|| rustix::process::setsid().map(|_| ()).map_err(Into::into));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::{
            CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, DETACHED_PROCESS,
        };
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW | DETACHED_PROCESS);
    }
}
