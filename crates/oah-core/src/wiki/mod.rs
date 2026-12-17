mod lint;
mod log;
mod maintain;
pub(crate) mod markdown;
mod new;
pub(crate) mod notes;
pub mod pre_commit;
mod recovery;
mod rollover;

pub use lint::{Kind, Problem, Report};
pub(crate) use lint::{WalkEntry, reads_page, walk_files};
pub use log::{LogDate, LogEntry, parse_date};
pub(crate) use log::{add_entry, parse_log};
pub(crate) use maintain::add_to_index;
pub(crate) use maintain::{FinishWikiRead, check_lease_wiki_with_inventory};
pub use maintain::{
    LeaseWikiMaintenance, MaintenanceCheck, MaintenanceStep, check_lease_wiki_maintenance,
    maintenance_output_paths, verify_maintenance,
};
pub use new::NoteKind;
pub(crate) use recovery::JsonLine;
pub use rollover::RolloverResult;
pub(crate) use rollover::publish_new;

use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use num_bigint::{BigInt, BigUint};
use num_traits::ToPrimitive;
use serde::Serialize;
use serde_json::{Value as Json, json};

use crate::config::{SourceConfig, SourceTable, SourceValue, Value};
use crate::dto::rfc3339_utc;
use crate::fsx::{self, LockOptions};
use crate::intent::python_space;
use crate::lease_document::{StateLock, resolve_with_missing};
use crate::paths::{self, Env};
use crate::proc::{self, Output};

const LOCK: &str = ".lock";
const JOURNAL: &str = "rollover-journal.json";
const CANDIDATES: &str = "index-candidates.json";
const BASELINE: &str = "hygiene.json";

#[derive(Debug)]
pub struct WikiError {
    code: &'static str,
    message: String,
    exit: u8,
}

impl WikiError {
    pub fn exit_code(&self) -> u8 {
        self.exit
    }

    fn refused(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            exit: 1,
        }
    }

    fn environment(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            exit: 69,
        }
    }

    pub(crate) fn storage(path: &Path, error: impl fmt::Display) -> Self {
        Self::environment(
            "OAH_STATE_IO",
            format!(
                "cannot access {}: {error}. Check permissions and free disk space, then retry.",
                path.display()
            ),
        )
    }
}

impl fmt::Display for WikiError {
    fn fmt(&self, fmt: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(fmt, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for WikiError {}

impl crate::Coded for WikiError {
    fn code(&self) -> &'static str {
        self.code
    }

    fn message(&self) -> String {
        self.message.clone()
    }
}

#[derive(Serialize)]
pub(crate) struct LintConfig {
    pub(crate) dir: String,
    link_roots: Vec<String>,
    index_line_limit: u64,
    stale_days: u64,
    #[serde(skip)]
    block_new_broken_links: bool,
    #[serde(skip)]
    rollover_trigger_bytes: BigUint,
    #[serde(skip)]
    rollover_target_bytes: BigUint,
}

impl LintConfig {
    fn load(root: &Path) -> Result<Self, WikiError> {
        let path = root.join(".oah").join("config.toml");
        let data = match fs::read(&path) {
            Ok(data) => data,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => {
                return Err(WikiError::environment(
                    "OAH_CONFIG_INVALID",
                    format!(
                        "{} cannot be read ({}); make it a readable file or remove it to use the defaults",
                        path.display(),
                        os_message(&error)
                    ),
                ));
            }
        };
        Self::parse(&path, data)
    }

    pub(crate) fn section(
        config: &SourceConfig,
    ) -> Result<SourceTable, crate::config::ConfigError> {
        let mut defaults = SourceTable::new();
        for (name, value) in [
            ("dir", Value::from("docs/wiki")),
            ("link_roots", Value::Array(Vec::new())),
            ("index_line_limit", Value::Integer(120)),
            ("stale_days", Value::Integer(180)),
            ("rollover_trigger_bytes", Value::Integer(512_000)),
            ("rollover_target_bytes", Value::Integer(409_600)),
            ("new_broken_links", Value::from("warn")),
        ] {
            defaults.insert(name, value.into());
        }
        config.section("wiki", &defaults)
    }

    fn parse(path: &Path, data: Vec<u8>) -> Result<Self, WikiError> {
        let config = SourceConfig::parse(data, Some(path), None)
            .map_err(|error| WikiError::environment(error.code(), error.message().to_owned()))?;
        let values = Self::section(&config)
            .map_err(|error| WikiError::environment(error.code(), error.message().to_owned()))?;
        Self::from_section(&values)
    }

    pub(crate) fn from_section(values: &SourceTable) -> Result<Self, WikiError> {
        let field = |key| match values
            .get(key)
            .expect("validated wiki fields have defaults")
        {
            SourceValue::Value(leaf) => leaf.value(),
            _ => unreachable!("the validated Wiki defaults consist of leaves"),
        };
        let dir = field("dir").as_str().unwrap();
        let mut problems = Vec::new();
        if dir.trim_matches(python_space).is_empty() {
            problems.push("dir must be a folder path".to_owned());
        }
        let mut number = |key| {
            let value = match field(key) {
                Value::WideInteger(value) if value.get() > &BigInt::ZERO => {
                    Some(value.get().to_u64().unwrap_or(u64::MAX))
                }
                value => value
                    .as_integer()
                    .and_then(|number| u64::try_from(number).ok())
                    .filter(|number| *number != 0),
            };
            if value.is_none() {
                problems.push(format!("{key} must be a positive whole number"));
            }
            value.unwrap_or_default()
        };
        let index_line_limit = number("index_line_limit");
        let stale_days = number("stale_days");
        number("rollover_trigger_bytes");
        number("rollover_target_bytes");
        let new_broken_links = field("new_broken_links").as_str().unwrap();
        if !matches!(new_broken_links, "warn" | "block") {
            problems.push("new_broken_links must be \"warn\" or \"block\"".into());
        }
        let roots = field("link_roots").as_array().unwrap();
        let link_roots: Vec<_> = roots
            .iter()
            .filter_map(Value::as_str)
            .filter(|item| !item.is_empty())
            .map(str::to_owned)
            .collect();
        if roots.len() != link_roots.len() {
            problems.push("link_roots must be a list of folder paths".into());
        }
        if !problems.is_empty() {
            return Err(WikiError::environment(
                "OAH_CONFIG_INVALID",
                format!(
                    "[wiki] {}. Fix .oah/config.toml and retry.",
                    problems.join("; ")
                ),
            ));
        }
        let rollover_size = |key| match field(key) {
            Value::WideInteger(value) => value.get().to_biguint().unwrap(),
            value => BigUint::from(value.as_integer().unwrap() as u64),
        };
        Ok(Self {
            dir: dir.to_owned(),
            link_roots,
            index_line_limit,
            stale_days,
            block_new_broken_links: new_broken_links == "block",
            rollover_trigger_bytes: rollover_size("rollover_trigger_bytes"),
            rollover_target_bytes: rollover_size("rollover_target_bytes"),
        })
    }

    fn link_roots<'a>(
        &'a self,
        root: &'a Path,
        env: &'a Env,
    ) -> impl Iterator<Item = PathBuf> + 'a {
        self.link_roots.iter().map(|value| {
            let path = Path::new(value);
            if path.starts_with("~")
                && let Ok(home) = paths::user_home(env)
            {
                return home.join(path.strip_prefix("~").unwrap());
            }
            root.join(path)
        })
    }
}

pub(crate) fn session_log_lines(root: &Path, config: &SourceConfig) -> Option<Vec<String>> {
    let settings = LintConfig::section(config).ok()?;
    let SourceValue::Value(dir) = settings.get("dir")? else {
        return None;
    };
    let dir = dir.value().as_str()?;
    let bytes = fs::read(root.join(dir).join("log.md")).ok()?;
    let log = log::parse_log(&bytes, "log.md").ok()?;
    if log.entries.is_empty() {
        return None;
    }
    let dir = dir.replace('\\', "/");
    let prefix = if dir.starts_with("//") && !dir.starts_with("///") {
        "//"
    } else if dir.starts_with('/') {
        "/"
    } else {
        ""
    };
    let label = dir
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .chain(["log.md"])
        .collect::<Vec<_>>()
        .join("/");
    let mut lines = vec![format!("Newest wiki log entries ({prefix}{label}):")];
    lines.extend(
        log.entries
            .iter()
            .take(2)
            .map(|entry| format!("- {} {}", entry.date, entry.title)),
    );
    Some(lines)
}

pub(crate) fn configured_dir(root: &Path, raw: Vec<u8>) -> Result<String, WikiError> {
    let settings = LintConfig::parse(&root.join(".oah/config.toml"), raw)?;
    relative_configured_dir(root, &settings.dir)
}

pub(crate) fn design_read_dir(root: &Path) -> Result<Option<String>, WikiError> {
    let settings = LintConfig::load(root)?;
    Ok(relative_configured_dir(root, &settings.dir).ok())
}

#[cfg(windows)]
pub(crate) fn validate_design_read_config(root: &Path, data: Vec<u8>) -> Result<(), WikiError> {
    LintConfig::parse(&root.join(".oah").join("config.toml"), data).map(|_| ())
}

pub(crate) struct FinishWikiRoots {
    pub requested: PathBuf,
    pub dir: PathBuf,
    pub links: Vec<PathBuf>,
}

#[derive(PartialEq, Eq)]
pub(crate) struct FinishWikiInventory {
    pub dir: PathBuf,
    pub active: bool,
    pub files: Vec<PathBuf>,
    pub archives: Vec<PathBuf>,
    pub links: Vec<(PathBuf, Vec<PathBuf>)>,
}

pub(crate) fn is_finish_archive(path: &Path) -> bool {
    path.file_name()
        .and_then(OsStr::to_str)
        .and_then(log::archive_digits)
        .is_some()
}

pub(crate) fn finish_evidence_roots(env: &Env, root: &Path) -> Result<FinishWikiRoots, WikiError> {
    let settings = LintConfig::load(root)?;
    let root = resolve_with_missing(root).map_err(|error| WikiError::storage(root, error))?;
    let (dir, _) = resolve_dir(&root, &settings.dir)?;
    let requested = root.join(&settings.dir);
    let links = settings.link_roots(&root, env).collect();
    Ok(FinishWikiRoots {
        requested,
        dir,
        links,
    })
}

pub(crate) fn finish_evidence_state_paths(state: &Path) -> impl Iterator<Item = PathBuf> {
    [LOCK, JOURNAL, BASELINE, maintain::RECORDS]
        .map(|name| state.join("wiki").join(name))
        .into_iter()
}

pub(crate) fn relative_configured_dir(root: &Path, requested: &str) -> Result<String, WikiError> {
    let root = paths::canonical_folder(root)
        .map_err(|error| WikiError::environment(error.code(), error.message()))?;
    resolve_dir(&root, requested).map(|(_, relative)| relative)
}

fn resolve_dir(root: &Path, requested: &str) -> Result<(PathBuf, String), WikiError> {
    let requested = root.join(requested);
    let dir =
        resolve_with_missing(&requested).map_err(|error| WikiError::storage(&requested, error))?;
    let relative = dir.strip_prefix(root).map_err(|_| WikiError::environment("OAH_WIKI_MISSING", "[wiki] dir is outside this repository. Set [wiki] dir in .oah/config.toml to a folder inside the repository, then retry."))?;
    let relative = if relative.as_os_str().is_empty() {
        ".".into()
    } else {
        posix(relative)
    };
    Ok((dir, relative))
}

pub struct Wiki {
    env: Env,
    root: PathBuf,
    dir: PathBuf,
    state: PathBuf,
    lock_options: LockOptions,
    settings: LintConfig,
}

pub struct FinishScan {
    pub lint: String,
    pub hygiene: String,
}

impl Wiki {
    pub fn open(env: &Env) -> Result<Self, WikiError> {
        Self::open_from(env, env.cwd())
    }

    pub(crate) fn open_from(env: &Env, cwd: &Path) -> Result<Self, WikiError> {
        let root = git_path(env, cwd, &["rev-parse", "--show-toplevel"])?.ok_or_else(|| {
            WikiError::environment(
                "OAH_NOT_A_REPO",
                format!("{} is not inside a git repository", cwd.display()),
            )
        })?;
        let common = git_path(
            env,
            &root,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?
        .ok_or_else(|| {
            WikiError::environment(
                "OAH_NOT_A_REPO",
                format!("cannot find the git common directory of {}", root.display()),
            )
        })?;
        let mut settings = LintConfig::load(&root)?;
        let root = paths::canonical_folder(&root)
            .map_err(|error| WikiError::environment(error.code(), error.message()))?;
        let (dir, relative) = resolve_dir(&root, &settings.dir)?;
        settings.dir = relative;
        let state = env
            .var("OAH_STATE_DIR")
            .filter(|value| !value.is_empty())
            .map_or_else(
                || common.join("oah"),
                |value| Path::new(value).components().collect::<PathBuf>(),
            )
            .join("wiki");
        Ok(Self {
            env: env.clone(),
            root,
            dir,
            state,
            lock_options: LockOptions::default(),
            settings,
        })
    }

    pub fn relative_dir(&self) -> &str {
        &self.settings.dir
    }

    pub(crate) fn directory(&self) -> &Path {
        &self.dir
    }

    pub(crate) fn index_line_limit(&self) -> usize {
        usize::try_from(self.settings.index_line_limit).unwrap_or(usize::MAX)
    }

    pub fn candidates_path(&self) -> PathBuf {
        self.state.join(CANDIDATES)
    }

    pub fn lint(&self, index: bool) -> Result<Report, WikiError> {
        let session = self.session()?;
        let report = lint::scan(self, epoch_seconds(SystemTime::now()))?;
        if !index {
            return Ok(report);
        }
        let report = lint::scan_index(self, report)?;
        session.publish(CANDIDATES, &json!({ "version": 1, "wiki": self.dir, "generated_at": stamp(SystemTime::now()), "candidates": report.problems }))?;
        Ok(report)
    }

    pub fn hygiene(&self) -> Result<String, WikiError> {
        let session = self.session()?;
        let mut scan = self.summaries(&session.state, SystemTime::now())?;
        scan.baseline["at"] = Json::String(stamp(SystemTime::now()));
        session.publish(BASELINE, &scan.baseline)?;
        Ok(scan.finish.hygiene)
    }

    /// Scans under the wiki lock without publishing lint state. Finish can call the session method
    /// to hold that same lock across its maintenance-record checks and this scan.
    pub fn scan_for_finish(&self, now: SystemTime) -> Result<FinishScan, WikiError> {
        self.session()?.scan_for_finish(now)
    }

    fn link_roots(&self) -> impl Iterator<Item = PathBuf> + '_ {
        self.settings.link_roots(&self.root, &self.env)
    }

    fn read_page(&self, path: &Path) -> Result<String, WikiError> {
        let resolved = resolve_with_missing(path)
            .map_err(|error| WikiError::storage(path, os_error(&error, path)))?;
        if !resolved.starts_with(&self.root) {
            return Err(WikiError::storage(
                path,
                "wiki page resolves outside this repository",
            ));
        }
        let (bytes, _) = fsx::read_regular_optional(&resolved)
            .map_err(|error| fsx_error(path, &error))?
            .ok_or_else(|| WikiError::storage(path, "wiki page disappeared"))?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    pub(crate) fn session(&self) -> Result<WikiSession<'_>, WikiError> {
        self.open_session(false)
    }

    fn open_session(&self, recovering: bool) -> Result<WikiSession<'_>, WikiError> {
        self.acquire_session(recovering, true)
    }

    pub(crate) fn design_session(&self) -> Result<WikiSession<'_>, WikiError> {
        self.acquire_session(false, false)
    }

    fn acquire_session(
        &self,
        recovering: bool,
        require_dir: bool,
    ) -> Result<WikiSession<'_>, WikiError> {
        let state = self.checked_state()?;
        let lock = self.state.join(LOCK);
        fs::create_dir_all(&state)
            .map_err(|error| WikiError::storage(&lock, os_error(&error, &lock)))?;
        let guard = StateLock::acquire_named(&state, OsStr::new(LOCK), self.lock_options).map_err(|error| {
            if crate::Coded::code(&error) == "OAH_STATE_LOCK_TIMEOUT" {
                WikiError { code: "OAH_WIKI_BUSY", message: format!("another oah wiki command held {} for {}s; nothing was changed. Wait for it to finish, then retry.", lock.display(), self.lock_options.wait.as_secs_f64()), exit: 1 }
            } else {
                WikiError::storage(&lock, crate::Coded::message(&error))
            }
        })?;
        if !recovering && require_dir {
            self.check_wiki_ready(&state)?;
        } else if !recovering {
            self.check_rollover_pending(&state)?;
        }
        Ok(WikiSession {
            wiki: self,
            state,
            guard,
        })
    }

    pub(crate) fn checked_state(&self) -> Result<PathBuf, WikiError> {
        let requested = self.env.cwd().join(&self.state);
        let lock = self.state.join(LOCK);
        let state =
            resolve_with_missing(&requested).map_err(|error| WikiError::storage(&lock, error))?;
        let inside_wiki = state
            .strip_prefix(&self.dir)
            .is_ok_and(|relative| self.dir != self.root || !relative.starts_with(".git"));
        if inside_wiki {
            return Err(WikiError::storage(&lock, "wiki state is inside the wiki"));
        }
        if fs::symlink_metadata(&requested).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(WikiError::storage(&lock, "wiki state directory is a link"));
        }
        Ok(state)
    }

    fn check_rollover_pending(&self, state: &Path) -> Result<(), WikiError> {
        let journal = self.state.join(JOURNAL);
        if let Some(bytes) = read_state(&state.join(JOURNAL), &journal)? {
            let data = serde_json::from_slice::<Json>(&bytes).ok();
            let reason = match data.as_ref().and_then(Json::as_object) {
                Some(data) => {
                    let phase = data.get("phase").map_or_else(|| "?".into(), json_str);
                    let mut description = format!("phase {phase}");
                    if let Some(reason) = data.get("reason").filter(|value| json_truth(value)) {
                        description.push_str(&format!(", reason {}", json_str(reason)));
                    }
                    description
                }
                None => "unreadable".into(),
            };
            return Err(WikiError::environment(
                "OAH_WIKI_RECOVERY_PENDING",
                format!(
                    "an interrupted rollover left {} ({reason}). Nothing was read or changed. Run `oah wiki recover` to finish it, then retry.",
                    journal.display()
                ),
            ));
        }
        Ok(())
    }

    fn check_wiki_ready(&self, state: &Path) -> Result<(), WikiError> {
        self.check_rollover_pending(state)?;
        if !self.dir.is_dir() {
            return Err(WikiError::environment(
                "OAH_WIKI_MISSING",
                format!(
                    "{} does not exist. Run `oah init` to create the wiki, or set [wiki] dir in .oah/config.toml.",
                    self.dir.display()
                ),
            ));
        }
        Ok(())
    }
}

pub(crate) struct WikiSession<'a> {
    wiki: &'a Wiki,
    state: PathBuf,
    guard: StateLock,
}

struct Summaries {
    finish: FinishScan,
    baseline: Json,
}

impl WikiSession<'_> {
    pub(crate) fn verify_lock(&self) -> Result<(), WikiError> {
        self.guard
            .verify_named(&self.state, OsStr::new(LOCK))
            .map_err(|error| WikiError::storage(&self.wiki.state.join(LOCK), error))
    }

    pub(crate) fn state_path(&self, name: &str) -> PathBuf {
        self.state.join(name)
    }

    pub(crate) fn publish_state_file(&self, name: &str, bytes: &[u8]) -> Result<bool, WikiError> {
        self.verify_lock()?;
        rollover::publish_new(&self.state_path(name), bytes)
    }

    pub(crate) fn archive_state_file(
        &self,
        folder: &str,
        name: &str,
        bytes: &[u8],
    ) -> Result<PathBuf, WikiError> {
        self.verify_lock()?;
        let parent = self.state_path(folder);
        match fs::create_dir(&parent) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(WikiError::storage(&parent, os_error(&error, &parent))),
        }
        if paths::canonical_folder(&parent).ok().as_ref() != Some(&parent) {
            return Err(WikiError::storage(
                &parent,
                "resolved journal directory is a link",
            ));
        }
        let path = parent.join(name);
        if !rollover::publish_new(&path, bytes)? {
            return Err(WikiError::storage(&path, "resolved journal already exists"));
        }
        rollover::sync_folder(&self.state)?;
        Ok(self.wiki.state.join(folder).join(name))
    }

    pub(crate) fn plan_marked_log(
        &self,
        wiki_dir: &Path,
        data: &[u8],
        marker: &str,
        title: &str,
        body: &str,
        date: LogDate,
    ) -> Result<Option<Vec<u8>>, WikiError> {
        use markdown::{FenceTracker, strip_eol};

        let title = log::validate_title(title)?;
        let (updated, _) = add_entry(data, title, &format!("{marker}\n{body}"), date)?;
        let archives = rollover::archives(wiki_dir)?;
        let mut present = false;
        for (name, bytes) in std::iter::once(("log.md", data)).chain(
            archives
                .values()
                .map(|(name, bytes)| (name.as_str(), bytes.as_slice())),
        ) {
            for entry in parse_log(bytes, name)?.entries {
                let text = std::str::from_utf8(&entry.data).expect("parsed log is UTF-8");
                let mut fences = FenceTracker::default();
                present |= text.split_inclusive('\n').any(|line| {
                    !fences.feed(line) && strip_eol(line).trim_end_matches(python_space) == marker
                });
            }
        }
        if present {
            return Ok(None);
        }
        Ok(Some(updated))
    }

    pub(crate) fn clear_state_file(&self, name: &str, expected: &[u8]) -> Result<(), WikiError> {
        self.verify_state_file(name, expected)?;
        let path = self.state_path(name);
        fs::remove_file(&path)
            .map_err(|error| WikiError::storage(&path, os_error(&error, &path)))?;
        rollover::sync_folder(&self.state)
    }

    pub(crate) fn verify_state_file(&self, name: &str, expected: &[u8]) -> Result<(), WikiError> {
        self.verify_lock()?;
        let path = self.state_path(name);
        if read_state(&path, &path)?.as_deref() != Some(expected) {
            return Err(WikiError::storage(
                &path,
                "state file changed during publication",
            ));
        }
        Ok(())
    }

    pub(crate) fn scan_for_finish(&self, now: SystemTime) -> Result<FinishScan, WikiError> {
        self.wiki.require_task_pages()?;
        Ok(self.wiki.summaries(&self.state, now)?.finish)
    }
}

impl Wiki {
    fn require_task_pages(&self) -> Result<(), WikiError> {
        for name in ["log.md", "index.md"] {
            let path = self.dir.join(name);
            if !path.is_file() {
                return Err(WikiError::environment(
                    "OAH_WIKI_MISSING",
                    format!(
                        "{} does not exist. Run `oah init` to scaffold the wiki files, then retry.",
                        path.display()
                    ),
                ));
            }
        }
        Ok(())
    }

    fn summaries(&self, state: &Path, now: SystemTime) -> Result<Summaries, WikiError> {
        self.summaries_with_inventory(state, now, None)
    }

    fn summaries_with_inventory(
        &self,
        state: &Path,
        now: SystemTime,
        inventory: Option<&FinishWikiInventory>,
    ) -> Result<Summaries, WikiError> {
        let now = epoch_seconds(now);
        let normal = match inventory {
            Some(inventory) => lint::scan_inventory(self, now, &inventory.files, &inventory.links),
            None => lint::scan(self, now),
        }?;
        let lint = normal.summary();
        let mut counts = normal.counts();
        let index = lint::scan_index(self, normal)?;
        counts.add_index(&index.counts());
        let config = json!(&self.settings);
        let previous = read_state(&state.join(BASELINE), &self.state.join(BASELINE))
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice::<Json>(&bytes).ok());
        let previous = previous
            .as_ref()
            .filter(|value| value.get("config") == Some(&config))
            .and_then(|value| value.get("counts"));
        let mut parts = Vec::new();
        for (name, count) in counts.iter() {
            let delta = previous
                .and_then(|value| value.get(name))
                .and_then(json_integer)
                .map_or_else(
                    || "n/a".into(),
                    |before| format!("{:+}", count as i128 - before),
                );
            parts.push(format!("{name}={count}({delta})"));
        }
        Ok(Summaries {
            finish: FinishScan {
                lint,
                hygiene: format!("OAH_WIKI_HYGIENE {}", parts.join(" ")),
            },
            baseline: json!({ "version": 1, "config": config, "counts": counts }),
        })
    }
}

impl WikiSession<'_> {
    fn publish(&self, name: &str, value: &Json) -> Result<(), WikiError> {
        let path = self.state.join(name);
        let display = self.wiki.state.join(name);
        self.guard
            .verify_named(&self.state, OsStr::new(LOCK))
            .map_err(|error| WikiError::storage(&display, error))?;
        match fs::symlink_metadata(&path) {
            Ok(metadata) if !metadata.is_file() || metadata.file_type().is_symlink() => {
                return Err(WikiError::storage(
                    &display,
                    "expected a regular wiki state file",
                ));
            }
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(WikiError::storage(&display, os_error(&error, &display)));
            }
            _ => {}
        }
        let mut bytes =
            serde_json::to_vec_pretty(value).expect("wiki state contains only JSON values");
        bytes.push(b'\n');
        fsx::write_atomic(&path, &bytes).map_err(|error| fsx_error(&display, &error))?;
        Ok(())
    }
}

fn posix(path: &Path) -> String {
    path.iter()
        .map(OsStr::to_string_lossy)
        .collect::<Vec<_>>()
        .join("/")
}

fn git(env: &Env, cwd: &Path, args: &[&str]) -> Result<Output, WikiError> {
    let git = paths::find_git(env)
        .map_err(|_| WikiError::environment("OAH_GIT_MISSING", "git was not found on PATH"))?;
    proc::run_args_in(
        env,
        &git,
        args,
        Duration::from_secs(30),
        64 * 1024 * 1024,
        Some(cwd),
        None,
    )
    .map_err(|error| {
        WikiError::environment(
            "OAH_GIT_FAILED",
            format!(
                "git {} failed in {}: {error}. Check the repository, then retry.",
                args[0],
                cwd.display()
            ),
        )
    })
}

fn git_path(env: &Env, cwd: &Path, args: &[&str]) -> Result<Option<PathBuf>, WikiError> {
    let result = git(env, cwd, args)?;
    let path = result.stdout.trim_ascii();
    if !result.status.success() || path.is_empty() {
        return Ok(None);
    }
    paths::native_git_path(path)
        .map(Some)
        .map_err(|error| WikiError::environment(error.code(), error.message()))
}

fn os_message(error: &io::Error) -> String {
    let text = error.to_string();
    if let Some((message, _)) = text.rsplit_once(" (os error ") {
        message.into()
    } else {
        text
    }
}

pub(crate) fn os_error(error: &io::Error, path: &Path) -> String {
    error.raw_os_error().map_or_else(
        || error.to_string(),
        |number| {
            format!(
                "[Errno {number}] {}: {}",
                os_message(error),
                crate::intent::python_repr(&path.to_string_lossy())
            )
        },
    )
}

fn fsx_error(path: &Path, error: &fsx::FsxError) -> WikiError {
    WikiError::storage(
        path,
        error
            .io_error()
            .map_or_else(|| error.detail().into(), |error| os_error(error, path)),
    )
}

fn read_state(path: &Path, display: &Path) -> Result<Option<Vec<u8>>, WikiError> {
    fsx::read_regular_optional(path)
        .map(|entry| entry.map(|(bytes, _)| bytes))
        .map_err(|error| fsx_error(display, &error))
}

fn epoch_seconds(now: SystemTime) -> f64 {
    now.duration_since(UNIX_EPOCH).map_or_else(
        |error| -error.duration().as_secs_f64(),
        |duration| duration.as_secs_f64(),
    )
}

fn stamp(now: SystemTime) -> String {
    rfc3339_utc(now).replace('Z', "+00:00")
}

fn json_integer(value: &Json) -> Option<i128> {
    value
        .as_i64()
        .map(i128::from)
        .or_else(|| value.as_u64().map(i128::from))
        .or_else(|| value.as_bool().map(i128::from))
}

fn json_truth(value: &Json) -> bool {
    match value {
        Json::Null => false,
        Json::Bool(value) => *value,
        Json::String(value) => !value.is_empty(),
        Json::Number(value) => value.as_f64().is_some_and(|n| n != 0.0),
        Json::Array(value) => !value.is_empty(),
        Json::Object(value) => !value.is_empty(),
    }
}

fn json_str(value: &Json) -> String {
    match value {
        Json::String(text) => text.to_owned(),
        Json::Null => "None".into(),
        Json::Bool(true) => "True".into(),
        Json::Bool(false) => "False".into(),
        _ => value.to_string(),
    }
}
