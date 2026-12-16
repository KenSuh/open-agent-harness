use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::Coded;
use crate::intent::io_description;
#[cfg(windows)]
use crate::intent::python_repr;

use super::{
    DOCUMENT_LIMIT, JOURNAL_LIMIT, LeaseDocumentError, LeaseDocumentV1, LeaseExpiryError,
    LeaseJournalError, LeaseStatusEntry, project_lease_status, read_document, read_lease_journal,
};

const RETRY_FOR: Duration = Duration::from_secs(2);
const RETRY_SLEEP: Duration = Duration::from_millis(50);

#[derive(Debug)]
pub struct LeaseSnapshot {
    raw: Option<Vec<u8>>,
}

impl LeaseSnapshot {
    /// The exact validated bytes, or `None` when `leases.json` was absent.
    pub fn raw(&self) -> Option<&[u8]> {
        self.raw.as_deref()
    }
}

#[derive(Debug)]
pub struct LeaseSnapshotError {
    path: PathBuf,
    kind: SnapshotErrorKind,
    document_reason: Option<String>,
    io_stage: IoStage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IoStage {
    Metadata,
    Open,
    Read,
}

#[derive(Debug)]
enum SnapshotErrorKind {
    Pending,
    TooLarge { limit: usize },
    Document(LeaseDocumentError),
    Journal(LeaseJournalError),
    Io(io::Error),
}

impl LeaseSnapshotError {
    fn at(path: &Path, kind: SnapshotErrorKind) -> Self {
        Self {
            path: path.to_path_buf(),
            kind,
            document_reason: None,
            io_stage: IoStage::Metadata,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn status_diagnostic(mut self, state_override: Option<&Path>) -> String {
        if let Some(dir) = state_override {
            let normalized: PathBuf = dir
                .components()
                .filter(|c| *c != std::path::Component::CurDir)
                .collect();
            self.path = normalized.join(self.path.file_name().expect("state file"));
            #[cfg(unix)]
            {
                let bytes = dir.as_os_str().as_encoded_bytes();
                if bytes.starts_with(b"//") && !bytes.starts_with(b"///") {
                    let mut displayed = std::ffi::OsString::from("/");
                    displayed.push(self.path.as_os_str());
                    self.path = displayed.into();
                }
            }
        }
        let path = self.path.display();
        let reason = match &self.kind {
            SnapshotErrorKind::Document(LeaseDocumentError::Record { .. }) => {
                return format!(
                    "{}: {path} holds a malformed lease record; repair the record before running the command again",
                    self.code()
                );
            }
            SnapshotErrorKind::Document(LeaseDocumentError::InvalidUtf8) => "not UTF-8",
            SnapshotErrorKind::Document(LeaseDocumentError::Version) => {
                "not a version-1 lease list"
            }
            SnapshotErrorKind::Document(_) if self.document_reason.is_some() => {
                self.document_reason.as_deref().unwrap()
            }
            SnapshotErrorKind::Io(error) => {
                let detail = status_io_description(error, &self.path, self.io_stage);
                return format!(
                    "{}: cannot access {path}: {detail}. Check permissions and free disk space, then retry.",
                    self.code()
                );
            }
            _ => return self.to_string(),
        };
        format!("{}: {}", self.code(), unreadable_lease(&self.path, reason))
    }
}

fn status_io_description(error: &io::Error, path: &Path, stage: IoStage) -> String {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};

        const CRT_PERMISSION_DENIED: &str = "[Errno 13] Permission denied";
        match (stage, error.raw_os_error().map(|code| code as u32)) {
            (IoStage::Open, _) if retryable_permission(error) => {
                return format!(
                    "{CRT_PERMISSION_DENIED}: {}",
                    python_repr(&path.to_string_lossy())
                );
            }
            (IoStage::Read, Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)) => {
                return CRT_PERMISSION_DENIED.to_owned();
            }
            _ => {}
        }
    }

    let filename =
        (stage != IoStage::Read || error.kind() == io::ErrorKind::IsADirectory).then_some(path);
    io_description(error, filename)
}

fn unreadable_lease(path: &Path, reason: &str) -> String {
    format!(
        "{} is not a readable version-1 lease file ({reason}); oah never resets it. Repair it by hand, then run the command again",
        path.display()
    )
}

impl Coded for LeaseSnapshotError {
    fn code(&self) -> &'static str {
        match &self.kind {
            SnapshotErrorKind::Pending => "OAH_STATE_PENDING",
            SnapshotErrorKind::TooLarge { .. } => "OAH_STATE_CORRUPT",
            SnapshotErrorKind::Document(error) => error.code(),
            SnapshotErrorKind::Journal(error) => error.code(),
            SnapshotErrorKind::Io(_) => "OAH_STATE_IO",
        }
    }

    fn message(&self) -> String {
        let path = self.path.display();
        match &self.kind {
            SnapshotErrorKind::Pending => format!(
                "{path} needs recovery. The next mutating oah command replays it under the state lock."
            ),
            SnapshotErrorKind::TooLarge { limit } => {
                format!("{path} is over the {limit}-byte limit; oah never truncates it")
            }
            SnapshotErrorKind::Document(error) => unreadable_lease(&self.path, &error.message()),
            SnapshotErrorKind::Journal(_) => format!("{path} is a malformed lease transaction"),
            SnapshotErrorKind::Io(error) => format!(
                "cannot access {path}: {error}. Check permissions and free disk space, then retry."
            ),
        }
    }
}

impl fmt::Display for LeaseSnapshotError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for LeaseSnapshotError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.kind {
            SnapshotErrorKind::Document(error) => Some(error),
            SnapshotErrorKind::Journal(error) => Some(error),
            SnapshotErrorKind::Io(error) => Some(error),
            SnapshotErrorKind::Pending | SnapshotErrorKind::TooLarge { .. } => None,
        }
    }
}

/// Read a snapshot from the caller's directory of ordinary state files without taking a lock.
/// A transaction created and cleared between the two journal checks can go unobserved.
pub fn read_lease_snapshot(state_dir: &Path) -> Result<LeaseSnapshot, LeaseSnapshotError> {
    read_snapshot_with(state_dir, read_bounded)
}

fn read_snapshot_with(
    state_dir: &Path,
    mut read: impl FnMut(&Path, usize) -> Result<Option<Vec<u8>>, LeaseSnapshotError>,
) -> Result<LeaseSnapshot, LeaseSnapshotError> {
    let journal = state_dir.join("transaction.json");
    check_journal(&journal, &mut read)?;

    let leases = state_dir.join("leases.json");
    let raw = read(&leases, DOCUMENT_LIMIT)?;
    validate_document(&leases, raw.as_deref())?;

    check_journal(&journal, &mut read)?;
    Ok(LeaseSnapshot { raw })
}

#[derive(Debug)]
pub struct LeaseStatusSnapshot {
    raw: Option<Vec<u8>>,
    entries: Vec<LeaseStatusSnapshotEntry>,
}

impl LeaseStatusSnapshot {
    /// The exact validated bytes, or `None` when `leases.json` was absent.
    pub fn raw(&self) -> Option<&[u8]> {
        self.raw.as_deref()
    }

    /// Staleness and byte ranges in the original document order.
    pub fn entries(&self) -> &[LeaseStatusSnapshotEntry] {
        &self.entries
    }
}

#[derive(Debug)]
pub struct LeaseStatusSnapshotEntry {
    /// Half-open byte range of this record in [`LeaseStatusSnapshot::raw`].
    pub record_span: Range<usize>,
    pub stale: bool,
}

#[derive(Debug)]
pub enum LeaseStatusSnapshotError {
    Storage(LeaseSnapshotError),
    Comparison(LeaseExpiryError),
}

impl fmt::Display for LeaseStatusSnapshotError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Storage(error) => fmt::Display::fmt(error, formatter),
            Self::Comparison(error) => fmt::Display::fmt(error, formatter),
        }
    }
}

impl std::error::Error for LeaseStatusSnapshotError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Storage(error) => Some(error),
            Self::Comparison(error) => Some(error),
        }
    }
}

/// Read and project status from the caller's directory of ordinary state files.
///
/// After the first journal check, call `now` once for an aware timestamp as in
/// [super::lease_expired]. Validate and project the leases before the second journal
/// check. The reads take no lock and can miss a transaction created and cleared
/// between the two checks.
pub fn read_lease_status_snapshot<T: AsRef<[u8]>>(
    state_dir: &Path,
    now: impl FnOnce() -> T,
) -> Result<LeaseStatusSnapshot, LeaseStatusSnapshotError> {
    read_status_snapshot_with(state_dir, now, read_bounded)
}

#[doc(hidden)]
pub fn with_lease_status_entries<T: AsRef<[u8]>, R>(
    state_dir: &Path,
    now: impl FnOnce() -> T,
    project: impl FnOnce(&LeaseDocumentV1<'_>, &[LeaseStatusEntry<'_, '_>]) -> R,
) -> Result<R, LeaseStatusSnapshotError> {
    read_status_with(state_dir, now, read_bounded, project).map(|(_, projected)| projected)
}

pub(super) fn with_regular_lease_status_entries<T: AsRef<[u8]>, R>(
    state_dir: &Path,
    now: impl FnOnce() -> T,
    project: impl FnOnce(&LeaseDocumentV1<'_>, &[LeaseStatusEntry<'_, '_>]) -> R,
) -> Result<R, LeaseStatusSnapshotError> {
    read_status_with(state_dir, now, read_regular_state_file, project)
        .map(|(_, projected)| projected)
}

#[cfg(any(target_os = "macos", windows))]
pub(crate) fn with_desktop_lease_entries<T: AsRef<[u8]>, R>(
    state_dir: &Path,
    now: impl FnOnce() -> T,
    mut read: impl FnMut(&str, usize) -> io::Result<Option<Vec<u8>>>,
    project: impl FnOnce(&[LeaseStatusEntry<'_, '_>]) -> R,
) -> Result<R, LeaseStatusSnapshotError> {
    read_status_with(
        state_dir,
        now,
        |path, _limit| {
            let name = if path.ends_with("transaction.json") {
                "transaction.json"
            } else {
                "leases.json"
            };
            let raw = read(name, DOCUMENT_LIMIT)
                .map_err(|error| LeaseSnapshotError::at(path, SnapshotErrorKind::Io(error)))?;
            if name == "transaction.json" && raw.is_some() {
                return Err(LeaseSnapshotError::at(path, SnapshotErrorKind::Pending));
            }
            Ok(raw)
        },
        |_, entries| project(entries),
    )
    .map(|(_, projected)| projected)
}

fn read_status_snapshot_with<T: AsRef<[u8]>>(
    state_dir: &Path,
    now: impl FnOnce() -> T,
    read: impl FnMut(&Path, usize) -> Result<Option<Vec<u8>>, LeaseSnapshotError>,
) -> Result<LeaseStatusSnapshot, LeaseStatusSnapshotError> {
    let (raw, entries) = read_status_with(state_dir, now, read, |_, entries| {
        entries
            .iter()
            .map(|entry| LeaseStatusSnapshotEntry {
                record_span: entry.record.span.clone(),
                stale: entry.stale,
            })
            .collect()
    })?;
    Ok(LeaseStatusSnapshot { raw, entries })
}

fn read_status_with<T: AsRef<[u8]>, R>(
    state_dir: &Path,
    now: impl FnOnce() -> T,
    mut read: impl FnMut(&Path, usize) -> Result<Option<Vec<u8>>, LeaseSnapshotError>,
    project: impl FnOnce(&LeaseDocumentV1<'_>, &[LeaseStatusEntry<'_, '_>]) -> R,
) -> Result<(Option<Vec<u8>>, R), LeaseStatusSnapshotError> {
    use LeaseStatusSnapshotError::{Comparison, Storage};

    let journal = state_dir.join("transaction.json");
    check_journal(&journal, &mut read).map_err(Storage)?;
    let captured_time = now();
    let comparison_time = captured_time.as_ref();

    let leases = state_dir.join("leases.json");
    let raw = read(&leases, DOCUMENT_LIMIT).map_err(Storage)?;
    let document = validate_document(&leases, raw.as_deref()).map_err(Storage)?;
    let entries = project_lease_status(&document, comparison_time).map_err(Comparison)?;

    check_journal(&journal, &mut read).map_err(Storage)?;
    let projected = project(&document, &entries);
    Ok((raw, projected))
}

fn validate_document<'a>(
    path: &Path,
    raw: Option<&'a [u8]>,
) -> Result<LeaseDocumentV1<'a>, LeaseSnapshotError> {
    read_document(raw).map_err(|error| {
        let mut snapshot = LeaseSnapshotError::at(path, SnapshotErrorKind::Document(error.kind));
        snapshot.document_reason = error.reason;
        snapshot
    })
}

fn check_journal(
    path: &Path,
    read: &mut impl FnMut(&Path, usize) -> Result<Option<Vec<u8>>, LeaseSnapshotError>,
) -> Result<(), LeaseSnapshotError> {
    let raw = read(path, JOURNAL_LIMIT)?;
    let journal = read_lease_journal(raw.as_deref())
        .map_err(|error| LeaseSnapshotError::at(path, SnapshotErrorKind::Journal(error)))?;
    if journal.is_some() {
        return Err(LeaseSnapshotError::at(path, SnapshotErrorKind::Pending));
    }
    Ok(())
}

fn read_bounded(path: &Path, limit: usize) -> Result<Option<Vec<u8>>, LeaseSnapshotError> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

        // Match CPython's binary open through the Windows C runtime.
        options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    }
    read_bounded_with(
        path,
        limit,
        || fs::metadata(path).map(|metadata| metadata.len()),
        || options.open(path),
    )
}

pub(super) fn read_regular_state_file(
    path: &Path,
    limit: usize,
) -> Result<Option<Vec<u8>>, LeaseSnapshotError> {
    use crate::fsx::{RegularOpenError, open_regular};

    read_bounded_with(
        path,
        limit,
        || fs::symlink_metadata(path).map(|metadata| metadata.len()),
        || {
            open_regular(path)
                .map(|(file, _)| file)
                .map_err(|error| match error {
                    RegularOpenError::Inspect(error) | RegularOpenError::Open(error) => error,
                })
        },
    )
}

fn read_bounded_with<R: Read>(
    path: &Path,
    limit: usize,
    size: impl FnOnce() -> io::Result<u64>,
    mut open: impl FnMut() -> io::Result<R>,
) -> Result<Option<Vec<u8>>, LeaseSnapshotError> {
    let at_path = |kind| LeaseSnapshotError::at(path, kind);
    match size() {
        Ok(size) if size > limit as u64 => {
            return Err(at_path(SnapshotErrorKind::TooLarge { limit }));
        }
        Ok(_) => {}
        // A file absent at stat may exist when opened. Only the read decides absence.
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(at_path(SnapshotErrorKind::Io(error))),
    }

    let mut stage = IoStage::Open;
    let read = retry_permission(RETRY_FOR, || {
        stage = IoStage::Open;
        let file = open()?;
        stage = IoStage::Read;
        let mut bytes = Vec::new();
        file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
        Ok(bytes)
    });
    match read {
        Ok(bytes) if bytes.len() > limit => Err(at_path(SnapshotErrorKind::TooLarge { limit })),
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => {
            let mut error = at_path(SnapshotErrorKind::Io(error));
            error.io_stage = stage;
            Err(error)
        }
    }
}

fn retry_permission<T>(
    window: Duration,
    mut operation: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    let deadline = Instant::now() + window;
    loop {
        match operation() {
            Err(error) if retryable_permission(&error) && Instant::now() < deadline => {
                std::thread::sleep(RETRY_SLEEP);
            }
            result => return result,
        }
    }
}

fn retryable_permission(error: &io::Error) -> bool {
    // Win32 sharing and byte-range lock violations are permission failures in CPython.
    error.kind() == io::ErrorKind::PermissionDenied
        || (cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33)))
}

#[cfg(test)]
mod tests;
