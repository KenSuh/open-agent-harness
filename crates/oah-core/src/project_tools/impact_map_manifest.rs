//! Capture the current v2 inputs of a selected Git worktree. The capture has no
//! published side effects and accepts only two matching observations.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::app::Ctx;
use crate::error::{Coded, codes};
use crate::fsx::skill_publish::{Content, EntryType, Folder, PublishError};
use crate::tasks::CancelToken;

use super::canonical_json::sha256_hex;
use super::impact_map_store::{self as store, Acquired, Observation, State, Worktree};
pub use super::impact_map_validate::Decision;
use super::impact_map_validate::{ExpectedManifest, Judgment, ManifestKind, MapRead, validate};
use super::wiki_source_rules::lower_hex;

mod build_data;
pub use build_data::build_data;
pub mod cli_query;
pub mod default_branch;
pub(crate) mod desktop;
mod git;
mod ledger;
pub mod live_query;
mod revision;
pub use revision::{RevisionMap, RevisionMapInfo, resolve_rev, snapshot};
mod settings;

pub mod query_rows;

const DEADLINE: Duration = Duration::from_secs(300);
const MAX_PATH_BYTES: usize = 4096;
const MAX_PATH_DEPTH: usize = 64;
const MAX_RECORDS: usize = 200_000;
const CONFIG_LIMIT: usize = 1 << 20;
const CONTENT_LIMIT: usize = store::MAP_LIMIT;
const BINARY_HASH_LIMIT: u64 = 512 << 20;
const EXCLUDED: &str = "excluded-symlink";

/// Returns `true` for well-known binary media, font, archive, and compiled asset extensions
/// whose raw bytes are never lexically scanned by Impact Map. SVG is intentionally excluded
/// because it is XML text and may contain references.
pub(super) fn is_binary_asset_path(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    let Some((stem, ext)) = file.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() || ext.is_empty() || ext.len() > 10 {
        return false;
    }
    matches!(
        ext.to_ascii_lowercase().as_str(),
        // Video
        "mp4" | "mov" | "webm" | "mkv" | "avi" | "m4v" | "flv" | "wmv" | "ogv"
        // Audio
        | "mp3" | "wav" | "flac" | "aac" | "m4a" | "ogg" | "opus" | "wma"
        // Raster images & icons
        | "png" | "jpg" | "jpeg" | "webp" | "gif" | "ico" | "bmp" | "tif" | "tiff"
        | "avif" | "heic" | "heif" | "psd" | "icns"
        // Fonts
        | "otf" | "ttf" | "woff" | "woff2" | "eot"
        // Documents, archives, installers & compiled binaries
        | "pdf" | "zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "7z" | "rar"
        | "dmg" | "exe" | "msi" | "deb" | "rpm" | "appimage" | "pkg" | "apk" | "ipa"
        | "wasm" | "so" | "dylib" | "dll" | "a" | "lib" | "o" | "obj" | "pyc" | "class"
        | "jar" | "bin" | "dat" | "sqlite" | "db" | "glb" | "fbx" | "blend"
        | "lottie"
    )
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Selection(store::Error),
    Cancelled,
    TimedOut,
    Limit,
    ChangedDuringCapture,
    UnsafePath,
    UnsafeGitConfig,
    Config,
    ConfigValue(crate::config::ConfigError),
    GitUnavailable,
    GitFailed,
    GitOutput,
    NoCommit,
    BadRef(String),
    Io,
}

impl Coded for Error {
    fn code(&self) -> &'static str {
        match self {
            Self::Selection(err) => err.code(),
            Self::Cancelled => codes::TASK_CANCELLED,
            Self::TimedOut => "OAH_IMPACT_GIT_TIMEOUT",
            Self::Limit => "OAH_IMPACT_INPUT_LIMIT",
            Self::ChangedDuringCapture => "OAH_IMPACT_SNAPSHOT_CHANGED",
            Self::UnsafePath => "OAH_IMPACT_UNSAFE_INPUT",
            Self::UnsafeGitConfig => "OAH_PROJECT_TOOLS_UNSAFE_CONFIG",
            Self::Config | Self::ConfigValue(_) => "OAH_CONFIG_INVALID",
            Self::GitUnavailable => "OAH_PROJECT_TOOLS_GIT_UNSUPPORTED",
            Self::GitFailed => "OAH_IMPACT_GIT_FAILED",
            Self::GitOutput => "OAH_IMPACT_GIT_OUTPUT",
            Self::NoCommit => "OAH_IMPACT_NO_COMMIT",
            Self::BadRef(_) => "OAH_IMPACT_BAD_REF",
            Self::Io => "OAH_PROJECT_TOOLS_IO",
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Selection(err) => return err.message(),
            Self::Cancelled => "The Impact Map capture was cancelled.",
            Self::TimedOut => "The Impact Map inputs could not be captured before the deadline.",
            Self::Limit => {
                "The Impact Map inputs exceed the capture limits (64 MiB text / 512 MiB per binary file). Exclude large non-code paths with [impact] exclude_globs in .oah/config.toml."
            }
            Self::ChangedDuringCapture => {
                "The Impact Map inputs changed during capture. Retry in a stable worktree."
            }
            Self::UnsafePath => "An Impact Map input uses an unsupported path or file type.",
            Self::UnsafeGitConfig => {
                "User, system or repository Git settings are outside the native capture profile."
            }
            Self::Config | Self::ConfigValue(_) => {
                "The selected worktree's Impact Map settings are invalid or unsupported."
            }
            Self::GitUnavailable => {
                "An installed Git 2.31 or newer outside the selected project is required."
            }
            Self::GitFailed => "Git could not read the selected worktree's Impact Map inputs.",
            Self::GitOutput => "Git returned an unsupported Impact Map input record.",
            Self::NoCommit => "The selected repository has no commit.",
            Self::BadRef(rev) => {
                return format!(
                    "{rev:?} is not a commit in this repository; check the name with git log"
                );
            }
            Self::Io => "An Impact Map input could not be read.",
        }
        .into()
    }
}

impl From<store::Error> for Error {
    fn from(err: store::Error) -> Self {
        Self::Selection(err)
    }
}

/// Supplied by the caller's generator policy. The generator identity never
/// comes from a persisted map or repository configuration.
#[derive(Debug, Clone, Copy)]
pub enum Generator {
    Oah1_7_14,
    /// A build-owned identity that changes when the native generator changes.
    Rust {
        revision: &'static str,
    },
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Manifest {
    pub worktree: String,
    pub head: String,
    pub index: String,
    pub dirty: BTreeMap<String, String>,
    pub untracked: BTreeMap<String, String>,
    pub ledgers: BTreeMap<String, String>,
    pub excluded_paths: BTreeSet<String>,
    pub config: Option<String>,
    pub tool: String,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Current {
    pub manifest: Manifest,
    pub inputs: BTreeMap<String, String>,
    #[serde(skip)]
    admin_stamp: git::AdminStamp,
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    #[serde(skip)]
    pub(super) graph_file: String,
}

#[derive(Debug)]
pub struct Comparison {
    pub current: Current,
    pub saved: Acquired,
    pub decision: Decision,
}

pub fn capture(ctx: &Ctx<'_>, project_id: &str, generator: Generator) -> Result<Current, Error> {
    let worktree = selected(ctx, project_id)?;
    let (current, _, ()) = acquire(ctx, &worktree, generator, |_| Ok(()))?;
    Ok(current)
}

/// Judge the saved v2 map and current inputs under one held selection.
pub fn compare(ctx: &Ctx<'_>, project_id: &str, generator: Generator) -> Result<Comparison, Error> {
    compare_with(ctx, project_id, generator, |comparison, _, _, _, _| {
        comparison
    })
}

pub fn read_status(
    ctx: &Ctx<'_>,
    project_id: &str,
    generator: Generator,
) -> Result<(Decision, Option<serde_json::Value>), Error> {
    compare_with(
        ctx,
        project_id,
        generator,
        |comparison, judgment, _, _, _| (comparison.decision, judgment.stored),
    )
}

#[cfg(any(target_os = "macos", windows))]
pub(crate) fn read_init_status(
    ctx: &Ctx<'_>,
    project_id: &str,
) -> Result<(Decision, Option<serde_json::Value>), Error> {
    let generator = Generator::Oah1_7_14;
    let worktree = selected(ctx, project_id)?;
    let state = worktree.state()?;
    let missing = matches!(
        state.read(&worktree.digest)?.observation,
        Observation::Missing
    );
    if !missing {
        return read_status(ctx, project_id, generator);
    }
    let gate = Gate {
        worktree: &worktree,
        cancel: ctx.cancel,
        deadline: Instant::now() + DEADLINE,
    };
    let mut budget = Budget {
        gate: &gate,
        remaining_bytes: CONTENT_LIMIT,
        remaining_entries: MAX_RECORDS,
    };
    read_settings(&gate, generator, &mut budget)?;
    state.check(&worktree.state()?)?;
    gate.check()?;
    Ok((Decision::Missing, None))
}

fn compare_with<T>(
    ctx: &Ctx<'_>,
    project_id: &str,
    generator: Generator,
    project: impl FnOnce(Comparison, Judgment, &Folder, &settings::Settings, bool) -> T,
) -> Result<T, Error> {
    let worktree = selected(ctx, project_id)?;
    let (current, settings, (saved, oversized)) = acquire(ctx, &worktree, generator, |state| {
        state.read_with_size(&worktree.digest)
    })?;
    let read = match &saved.observation {
        Observation::Missing => MapRead::Missing,
        Observation::Unreadable => MapRead::Unreadable,
        Observation::Bytes(bytes) => MapRead::Bytes(bytes),
    };
    let values = serde_json::to_value(&current.manifest).map_err(|_| Error::Limit)?;
    let expected = ExpectedManifest::new(
        values
            .as_object()
            .expect("manifest serializes to an object"),
        ManifestKind::Worktree,
    )
    .expect("current manifest has the v2 identity fields");
    let judgment = validate(read, expected, store::MAP_LIMIT);
    let decision = judgment.decision().clone();
    let result = project(
        Comparison {
            current,
            saved,
            decision,
        },
        judgment,
        &worktree.folder,
        &settings,
        oversized,
    );
    worktree.check()?;
    if ctx.cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    Ok(result)
}

struct Gate<'a> {
    worktree: &'a Worktree<'a>,
    cancel: &'a CancelToken,
    deadline: Instant,
}

impl Gate<'_> {
    fn remaining(&self) -> Result<Duration, Error> {
        if self.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or(Error::TimedOut)
    }

    fn check(&self) -> Result<(), Error> {
        self.remaining()?;
        self.worktree.check()?;
        Ok(())
    }
}

fn selected<'a>(ctx: &Ctx<'a>, project_id: &'a str) -> Result<Worktree<'a>, Error> {
    if ctx.cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    Ok(Worktree::open(ctx.session, project_id)?)
}

fn acquire<T>(
    ctx: &Ctx<'_>,
    worktree: &Worktree<'_>,
    generator: Generator,
    acquire_saved: impl FnOnce(&State) -> Result<T, store::Error>,
) -> Result<(Current, settings::Settings, T), Error> {
    let deadline = Instant::now() + DEADLINE;
    let gate = Gate {
        worktree,
        cancel: ctx.cancel,
        deadline,
    };
    let state = worktree.state()?;
    let prefix = state.prefix(&worktree.root)?;
    let git = git::Git::open(&gate, ctx.session.env())?;
    let (first, first_settings, _) = sample(&gate, &git, prefix.as_deref(), generator, false)?;
    let saved = acquire_saved(&state)?;
    let (second, settings, _) = sample(&gate, &git, prefix.as_deref(), generator, false)?;
    state.check(&worktree.state()?)?;
    gate.check()?;
    if first != second || first_settings != settings {
        return Err(Error::ChangedDuringCapture);
    }
    Ok((second, settings, saved))
}

fn sample(
    gate: &Gate<'_>,
    git: &git::Git<'_>,
    state: Option<&Path>,
    generator: Generator,
    history: bool,
) -> Result<(Current, settings::Settings, Vec<u8>), Error> {
    gate.check()?;
    let root = &gate.worktree.folder;
    let mut budget = Budget {
        gate,
        remaining_bytes: CONTENT_LIMIT,
        remaining_entries: MAX_RECORDS,
    };
    let (settings, config_digest) = read_settings(gate, generator, &mut budget)?;
    let excludes = settings.exclude_matcher()?;
    let observed = git.observe(settings.timeout, history.then_some(settings.history_limit))?;
    let keep = |path: &str| {
        !state.is_some_and(|prefix| Path::new(path).starts_with(prefix))
            && !excludes.as_ref().is_some_and(|re| re.is_match(path))
    };

    let mut inputs = index_inputs(&observed.index, observed.head.len(), keep)?;
    let (dirty_paths, untracked_paths) = status_paths(&observed.status)?;
    let mut dirty = BTreeMap::new();
    let mut untracked = BTreeMap::new();
    let mut excluded_paths = BTreeSet::new();
    for path in dirty_paths.into_iter().filter(|path| keep(path)) {
        match working_key(root, path, &mut budget)? {
            Some(key) => {
                inputs.insert(path.to_owned(), key.clone());
                dirty.insert(path.to_owned(), key);
            }
            None => {
                dirty.insert(path.to_owned(), "deleted".into());
                inputs.remove(path);
            }
        }
    }
    for path in untracked_paths.into_iter().filter(|path| keep(path)) {
        if let Some(key) = working_key(root, path, &mut budget)? {
            inputs.insert(path.to_owned(), key.clone());
            untracked.insert(path.to_owned(), key);
        }
    }
    // A clean tracked link has a blob key in ls-files; its live path is
    // still excluded. A deleted path can have a missing ordinary parent.
    let mut rejected = Vec::new();
    for path in inputs.keys() {
        budget.visit(1)?;
        match locate(root, path)? {
            Located::Link => rejected.push(path.clone()),
            Located::Special if !dirty.contains_key(path) => return Err(Error::UnsafePath),
            _ => {}
        }
    }
    for path in rejected {
        inputs.remove(&path);
        excluded_paths.insert(path);
    }
    let ledgers = ledger::read(root, &settings.ledger_globs, &mut budget)?;
    excluded_paths.extend(
        ledgers
            .iter()
            .filter(|(_, key)| key.as_str() == EXCLUDED)
            .map(|(path, _)| path.clone()),
    );
    let manifest = Manifest {
        worktree: gate.worktree.digest.clone(),
        head: observed.head,
        index: sha256_hex(&observed.index),
        dirty,
        untracked,
        ledgers,
        excluded_paths,
        config: config_digest,
        tool: settings.tool.clone(),
    };
    Ok((
        Current {
            manifest,
            inputs,
            admin_stamp: observed.admin_stamp,
            #[cfg(any(target_os = "macos", target_os = "linux", windows))]
            graph_file: settings.graph_file.clone(),
        },
        settings,
        observed.history,
    ))
}

fn read_settings(
    gate: &Gate<'_>,
    generator: Generator,
    budget: &mut Budget<'_>,
) -> Result<(settings::Settings, Option<String>), Error> {
    let config = match locate(&gate.worktree.folder, ".oah/config.toml")? {
        Located::Absent => None,
        Located::File(dir, name) => Some(budget.read(&dir, name, CONFIG_LIMIT)?),
        _ => return Err(Error::Config),
    };
    let digest = config.as_deref().map(file_key);
    let path = config
        .as_ref()
        .map(|_| gate.worktree.root.join(".oah").join("config.toml"));
    let settings = settings::read(config.unwrap_or_default(), generator, path.as_deref())?;
    Ok((settings, digest))
}

struct Budget<'a> {
    gate: &'a Gate<'a>,
    remaining_bytes: usize,
    remaining_entries: usize,
}

impl Budget<'_> {
    fn visit(&mut self, count: usize) -> Result<(), Error> {
        self.gate.remaining()?;
        self.remaining_entries = self
            .remaining_entries
            .checked_sub(count)
            .ok_or(Error::Limit)?;
        Ok(())
    }

    fn read(&mut self, dir: &Folder, name: &str, limit: usize) -> Result<Vec<u8>, Error> {
        self.gate.remaining()?;
        dir.check().map_err(input_error)?;
        let Content::Bytes(bytes) = dir
            .read_working_file(name, limit.min(self.remaining_bytes) as u64)
            .map_err(input_error)?
        else {
            return Err(Error::Limit);
        };
        self.remaining_bytes -= bytes.len();
        dir.check().map_err(input_error)?;
        self.gate.remaining()?;
        Ok(bytes)
    }

    fn hash_binary(&self, dir: &Folder, name: &str) -> Result<String, Error> {
        self.gate.remaining()?;
        dir.check().map_err(input_error)?;
        let Some(hex) = dir
            .sha256_working_file(name, BINARY_HASH_LIMIT)
            .map_err(input_error)?
        else {
            return Err(Error::Limit);
        };
        dir.check().map_err(input_error)?;
        self.gate.remaining()?;
        Ok(format!("sha256:{hex}"))
    }
}

fn input_error(err: PublishError) -> Error {
    match err {
        PublishError::Io(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Error::ChangedDuringCapture
        }
        PublishError::Io(_) => Error::Io,
        _ => Error::UnsafePath,
    }
}

fn file_key(bytes: &[u8]) -> String {
    format!("sha256:{}", sha256_hex(bytes))
}

enum Located<'a> {
    Absent,
    Blocked,
    Link,
    Special,
    Folder,
    File(Folder, &'a str),
}

fn names(path: &str) -> Result<impl Iterator<Item = &str>, Error> {
    check_path(path)?;
    Ok(path.split('/'))
}

fn check_path(path: &str) -> Result<(), Error> {
    if path.len() > MAX_PATH_BYTES || path.split('/').count() > MAX_PATH_DEPTH {
        return Err(Error::Limit);
    }
    if path.split('/').any(|part| {
        part.is_empty()
            || part == "."
            || part == ".."
            || part.eq_ignore_ascii_case(".git")
            || part.contains('\0')
            || (cfg!(windows) && part.contains(['\\', ':']))
    }) {
        return Err(Error::UnsafePath);
    }
    Ok(())
}

fn locate<'a>(root: &Folder, path: &'a str) -> Result<Located<'a>, Error> {
    let mut parts = names(path)?.peekable();
    let mut dir = root.clone();
    while let Some(part) = parts.next() {
        let last = parts.peek().is_none();
        match dir.working_entry_type(part).map_err(input_error)? {
            None => return Ok(Located::Absent),
            Some(EntryType::Link) => return Ok(Located::Link),
            Some(EntryType::Folder) if last => return Ok(Located::Folder),
            Some(EntryType::Folder) => dir = dir.working_folder(part).map_err(input_error)?,
            Some(EntryType::File) if last => return Ok(Located::File(dir, part)),
            Some(EntryType::Special) if last => return Ok(Located::Special),
            Some(_) => return Ok(Located::Blocked),
        }
    }
    Err(Error::UnsafePath)
}

fn working_key(
    root: &Folder,
    path: &str,
    budget: &mut Budget<'_>,
) -> Result<Option<String>, Error> {
    budget.visit(1)?;
    match locate(root, path)? {
        Located::File(dir, name) if is_binary_asset_path(path) => {
            Ok(Some(budget.hash_binary(&dir, name)?))
        }
        Located::File(dir, name) => Ok(Some(file_key(&budget.read(&dir, name, CONTENT_LIMIT)?))),
        Located::Link => Ok(Some(EXCLUDED.into())),
        Located::Absent | Located::Blocked | Located::Folder | Located::Special => Ok(None),
    }
}

fn records(bytes: &[u8]) -> Result<impl Iterator<Item = &str>, Error> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::GitOutput)?;
    let body = if text.is_empty() {
        ""
    } else {
        text.strip_suffix('\0').ok_or(Error::GitOutput)?
    };
    if body.split('\0').take(MAX_RECORDS + 1).count() > MAX_RECORDS {
        return Err(Error::Limit);
    }
    Ok(body
        .split('\0')
        .take(if text.is_empty() { 0 } else { MAX_RECORDS }))
}

fn index_inputs(
    bytes: &[u8],
    oid_width: usize,
    keep: impl Fn(&str) -> bool,
) -> Result<BTreeMap<String, String>, Error> {
    let mut inputs = BTreeMap::new();
    let mut previous = None;
    for record in records(bytes)? {
        let (meta, path) = record.split_once('\t').ok_or(Error::GitOutput)?;
        let mut fields = meta.split(' ');
        let mode = fields.next().ok_or(Error::GitOutput)?;
        let oid = fields.next().ok_or(Error::GitOutput)?;
        let stage = fields.next().ok_or(Error::GitOutput)?;
        if fields.next().is_some()
            || path.is_empty()
            || !lower_hex(oid, oid_width)
            || !matches!(mode, "100644" | "100755" | "120000" | "160000")
            || !matches!(stage, "0" | "1" | "2" | "3")
            || previous.is_some_and(|(p, s)| (p, s) >= (path, stage))
        {
            return Err(Error::GitOutput);
        }
        previous = Some((path, stage));
        if mode != "160000" && keep(path) {
            inputs.insert(path.to_owned(), format!("blob:{oid}"));
        }
    }
    Ok(inputs)
}

fn status_paths(bytes: &[u8]) -> Result<(BTreeSet<&str>, BTreeSet<&str>), Error> {
    let (mut dirty, mut untracked) = (BTreeSet::new(), BTreeSet::new());
    for record in records(bytes)? {
        let (kind, body) = record.split_once(' ').ok_or(Error::GitOutput)?;
        let (set, path) = match kind {
            "1" | "u" => {
                let fields = body
                    .splitn(if kind == "1" { 8 } else { 10 }, ' ')
                    .collect::<Vec<_>>();
                if fields.len() != if kind == "1" { 8 } else { 10 } || fields[0].len() != 2 {
                    return Err(Error::GitOutput);
                }
                if kind == "1" && fields[0].as_bytes()[1] == b'.' {
                    continue;
                }
                (&mut dirty, *fields.last().ok_or(Error::GitOutput)?)
            }
            "?" if body.ends_with('/') => continue,
            "?" => (&mut untracked, body),
            _ => return Err(Error::GitOutput),
        };
        if path.is_empty() || !set.insert(path) {
            return Err(Error::GitOutput);
        }
    }
    Ok((dirty, untracked))
}
