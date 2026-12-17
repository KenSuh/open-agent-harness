mod offer_publication;
mod publication;
mod wait_command;
mod wait_report;

pub(crate) use offer_publication::{offer_parent_safe, publish_native_offer};
pub(crate) use publication::UNVERIFIED;
pub use wait_command::{WAIT_LIMIT, wait};
pub use wait_report::{TerminalStatus, WaitReport, WaitState};

use crate::Coded;
use crate::fsx::{RegularOpenError, open_regular};
use crate::intent::{io_description, python_repr, valid_id};
use crate::lease_document::{json_tokens, resolve_with_missing, source_decode_reason};
use regex::Regex;
use serde_json::value::RawValue;
use std::fmt;
use std::fs::{self, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

const RESULT: &str = "result.json";
const RETRY_LIMIT: Duration = Duration::from_secs(2);
const RETRY_STEP: Duration = Duration::from_millis(50);

#[derive(Debug)]
pub struct SavedRun {
    id: String,
    task: String,
    root: PathBuf,
    path: PathBuf,
}

#[derive(Debug)]
pub struct RunRecord {
    requested_id: String,
    raw: Box<RawValue>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitErrorKind {
    InvalidRunId,
    InvalidTask,
    NotFound,
    UnsafePath,
    Corrupt,
    Storage,
    Deadline,
    Environment(&'static str),
}

#[derive(Debug)]
pub struct WaitError {
    pub kind: WaitErrorKind,
    message: String,
}

impl Coded for WaitError {
    fn code(&self) -> &'static str {
        match self.kind {
            WaitErrorKind::InvalidRunId => "OAH_RUN_ID_INVALID",
            WaitErrorKind::InvalidTask => "OAH_TASK_INVALID",
            WaitErrorKind::NotFound => "OAH_RUN_NOT_FOUND",
            WaitErrorKind::UnsafePath => "OAH_RUN_PATH_UNSAFE",
            WaitErrorKind::Corrupt => "OAH_RUN_CORRUPT",
            WaitErrorKind::Storage => "OAH_STATE_IO",
            WaitErrorKind::Deadline => "OAH_WAIT_TIMEOUT",
            WaitErrorKind::Environment(code) => code,
        }
    }

    fn message(&self) -> String {
        self.message.clone()
    }
}

impl fmt::Display for WaitError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}: {}", self.code(), self.message)
    }
}

impl std::error::Error for WaitError {}

impl WaitError {
    fn new(kind: WaitErrorKind, message: String) -> Self {
        Self { kind, message }
    }

    fn timeout(id: &str) -> Self {
        Self::new(
            WaitErrorKind::Deadline,
            format!("the wait budget expired; call `oah wait {id}` again"),
        )
    }

    fn check_deadline(id: &str, deadline: Option<Instant>) -> Result<(), Self> {
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Err(Self::timeout(id));
        }
        Ok(())
    }

    fn corrupt(detail: &str) -> Self {
        Self::new(
            WaitErrorKind::Corrupt,
            format!(
                "the recorded {RESULT} {detail}; nothing was sent and the earlier record is kept; prepare again"
            ),
        )
    }

    fn storage(path: &Path, error: io::Error) -> Self {
        let detail = io_description(&error, Some(path));
        Self::new(
            WaitErrorKind::Storage,
            format!(
                "cannot access {}: {detail}. Check permissions and free disk space, then retry.",
                path.display()
            ),
        )
    }

    fn unsafe_path(path: &Path, root: &Path) -> Self {
        Self::new(
            WaitErrorKind::UnsafePath,
            format!(
                "{} is linked or outside {}; remove the linked path and retry with run storage inside the state folder",
                path.display(),
                root.display()
            ),
        )
    }
}

/// Finds a unique matching directory. Record contents do not participate in lookup.
pub fn find_run(state_dir: &Path, run_id: &str) -> Result<SavedRun, WaitError> {
    find_run_until(state_dir, run_id, None)
}

fn find_run_until(
    state_dir: &Path,
    run_id: &str,
    deadline: Option<Instant>,
) -> Result<SavedRun, WaitError> {
    WaitError::check_deadline(run_id, deadline)?;
    static RUN_ID: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\Ar[0-9]{8}T[0-9]{6}Z-[0-9a-f]{8}\z").unwrap());
    if !RUN_ID.is_match(run_id) {
        return Err(WaitError::new(
            WaitErrorKind::InvalidRunId,
            format!(
                "{} is not a run id; `oah call` prints ids like r20261023T120000Z-1a2b3c4d",
                python_repr(run_id)
            ),
        ));
    }
    let root = std::path::absolute(state_dir)
        .and_then(|path| resolve_with_missing(&path))
        .map_err(|error| WaitError::storage(state_dir, error))?;
    let runs = root.join("runs");
    let mut found = None;
    let mut duplicate = false;
    if directory(&runs, &root)? {
        let entries = fs::read_dir(&runs).map_err(|error| WaitError::storage(&runs, error))?;
        let mut parents = Vec::new();
        for entry in entries {
            WaitError::check_deadline(run_id, deadline)?;
            parents.push(
                entry
                    .map_err(|error| WaitError::storage(&runs, error))?
                    .path(),
            );
        }
        #[cfg(windows)]
        parents.sort_by_cached_key(|path| path.to_string_lossy().to_lowercase());
        #[cfg(not(windows))]
        parents.sort_unstable();
        for parent in parents {
            WaitError::check_deadline(run_id, deadline)?;
            if !directory(&parent, &root)? {
                continue;
            }
            let task = parent
                .file_name()
                .expect("directory entry has a name")
                .to_string_lossy();
            if !valid_id(&task) {
                return Err(WaitError::new(
                    WaitErrorKind::InvalidTask,
                    format!(
                        "task {} must match [A-Za-z0-9][A-Za-z0-9._-]{{0,63}}; choose a valid task name",
                        python_repr(&task)
                    ),
                ));
            }
            let path = parent.join(run_id);
            if directory(&path, &root)? {
                duplicate |= found.replace((task.into_owned(), path)).is_some();
            }
        }
    }
    WaitError::check_deadline(run_id, deadline)?;
    match found {
        Some((task, path)) if !duplicate => Ok(SavedRun {
            id: run_id.into(),
            task,
            root,
            path,
        }),
        _ => Err(WaitError::new(
            WaitErrorKind::NotFound,
            format!(
                "no run {run_id} in {}; check the id `oah call` printed",
                runs.display()
            ),
        )),
    }
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.is_symlink()
}

fn directory(path: &Path, root: &Path) -> Result<bool, WaitError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if is_link(&metadata) => Err(WaitError::unsafe_path(path, root)),
        Ok(metadata) => Ok(metadata.is_dir()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(WaitError::storage(path, error)),
    }
}

impl SavedRun {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn task(&self) -> &str {
        &self.task
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads only `result.json`. The deadline bounds starting a read and retrying storage contention.
    pub fn read(&self, deadline: Option<Instant>) -> Result<RunRecord, WaitError> {
        let path = self.path.join(RESULT);
        let retry_until = Instant::now() + RETRY_LIMIT;
        let stop = deadline.map_or(retry_until, |deadline| deadline.min(retry_until));
        let bytes = loop {
            WaitError::check_deadline(&self.id, deadline)?;
            match self.read_bytes(&path) {
                Ok(bytes) => break bytes,
                Err(ReadFailure::LinkedAncestor) => {
                    return Err(WaitError::unsafe_path(&path, &self.root));
                }
                Err(ReadFailure::Io(error)) if access_denied(&error) => {
                    let delay = stop.saturating_duration_since(Instant::now());
                    if delay.is_zero() && deadline.is_none_or(|deadline| Instant::now() < deadline)
                    {
                        return Err(WaitError::corrupt(
                            "cannot be read with the current permissions",
                        ));
                    }
                    std::thread::sleep(delay.min(RETRY_STEP));
                }
                Err(ReadFailure::Io(error)) => return Err(record_io(&path, error)),
            }
        };
        self.parse(&bytes)
    }

    fn parse(&self, bytes: &[u8]) -> Result<RunRecord, WaitError> {
        let text = std::str::from_utf8(bytes).map_err(|_| WaitError::corrupt("is not UTF-8"))?;
        if let Some(reason) = source_decode_reason(text) {
            let reason: String = reason.chars().take(80).collect();
            return Err(WaitError::corrupt(&format!("is not valid JSON ({reason})")));
        }
        if exceeds_depth(text) {
            return Err(WaitError::corrupt("nests deeper than 32 levels"));
        }
        if !text.trim_ascii_start().starts_with('{') {
            return Err(WaitError::corrupt("is not a bounded JSON object"));
        }
        let raw = serde_json::from_str(text)
            .map_err(|error| WaitError::corrupt(&format!("is not valid JSON ({error})")))?;
        Ok(RunRecord {
            requested_id: self.id.clone(),
            raw,
        })
    }

    fn read_bytes(&self, path: &Path) -> Result<Vec<u8>, ReadFailure> {
        let metadata = fs::symlink_metadata(path).map_err(ReadFailure::Io)?;
        if !metadata.is_file() || is_link(&metadata) {
            return Err(ReadFailure::Io(io::ErrorKind::InvalidData.into()));
        }
        self.check_parents()?;
        let (mut file, _) = open_regular(path).map_err(|error| match error {
            RegularOpenError::Inspect(error) | RegularOpenError::Open(error) => {
                ReadFailure::Io(error)
            }
        })?;
        // The source applies a byte limit to skills.json, but result.json only has JSON depth and number limits.
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(ReadFailure::Io)?;
        Ok(bytes)
    }

    fn check_parents(&self) -> Result<(), ReadFailure> {
        for ancestor in [
            self.root.as_path(),
            &self.root.join("runs"),
            &self.root.join("runs").join(&self.task),
            self.path.as_path(),
        ] {
            let metadata = fs::symlink_metadata(ancestor).map_err(ReadFailure::Io)?;
            if is_link(&metadata) {
                return Err(ReadFailure::LinkedAncestor);
            }
        }
        Ok(())
    }
}

enum ReadFailure {
    LinkedAncestor,
    Io(io::Error),
}

fn access_denied(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::PermissionDenied
        || (cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33)))
}

fn record_io(path: &Path, error: io::Error) -> WaitError {
    match error.kind() {
        io::ErrorKind::NotFound => WaitError::corrupt("is missing"),
        io::ErrorKind::InvalidData | io::ErrorKind::NotADirectory | io::ErrorKind::IsADirectory => {
            WaitError::corrupt("is not a regular file")
        }
        _ => {
            let detail = io_description(&error, Some(path));
            WaitError::new(
                WaitErrorKind::Storage,
                format!(
                    "the recorded {RESULT} cannot be read ({detail}); check permissions and free disk space, then retry"
                ),
            )
        }
    }
}

fn exceeds_depth(text: &str) -> bool {
    let mut depth = 0;
    let mut tokens = json_tokens(text).peekable();
    while let Some(token) = tokens.next() {
        match token {
            "[" | "{" => depth += 1,
            "]" | "}" => depth -= 1,
            "," | ":" => (),
            _ if depth == 32 && tokens.peek() != Some(&":") => return true,
            _ => (),
        }
        if depth > 32 {
            return true;
        }
    }
    false
}
