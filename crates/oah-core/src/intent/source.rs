use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::Path;
use std::time::SystemTime;

use crate::fsx::{RegularOpenError, open_regular_file, regular_file_metadata};

use super::{Problem, python_repr};

const MAX_BYTES: u64 = 1024 * 1024;

pub(crate) fn committed_text(bytes: &[u8]) -> Option<String> {
    if bytes.len() as u64 >= MAX_BYTES {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    Some(text.strip_prefix('\u{feff}').unwrap_or(text).to_owned())
}
const INVALID: &str = "OAH_INTENT_SOURCE_INVALID";
const MISSING: &str = "OAH_INTENT_SOURCE_MISSING";
const UNREADABLE: &str = "OAH_INTENT_SOURCE_UNREADABLE";

enum ReadStage {
    Inspect,
    Open,
    Handle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    Link,
    Other,
    Regular(Stamp),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    size: u64,
    modified: SystemTime,
    volume: u64,
    index: u128,
}

impl Stamp {
    fn matches(self, entry: Entry) -> bool {
        self.index != 0 && entry == Entry::Regular(self)
    }
}

pub(crate) fn read_source(path: &Path) -> Result<String, Problem> {
    inspect_source(path, path)?.read_at(path)
}

#[cfg(test)]
fn read_source_with(
    path: &Path,
    open: impl FnOnce(&Path) -> Result<File, RegularOpenError>,
) -> Result<String, Problem> {
    inspect_source(path, path)?.read_with(path, open)
}

pub(crate) struct InspectedSource<'a> {
    path: &'a Path,
    spelling: &'a Path,
    stamp: Stamp,
}

pub(crate) fn inspect_source<'a>(
    path: &'a Path,
    spelling: &'a Path,
) -> Result<InspectedSource<'a>, Problem> {
    let before = match inspect(path) {
        Err(error) if missing_entry(&error) => {
            return Err(Problem::new(
                MISSING,
                format!("{} does not exist", spelling.display()),
            ));
        }
        Err(error) => return Err(inspection_error(spelling, &error)),
        Ok(Entry::Link) => {
            return Err(invalid(
                spelling,
                "is a symbolic link; point oah at the real file",
            ));
        }
        Ok(Entry::Other) => return Err(invalid(spelling, "is not a regular file")),
        Ok(Entry::Regular(stamp)) => stamp,
    };
    if before.size >= MAX_BYTES {
        return Err(invalid(
            spelling,
            &format!(
                "is {} bytes; a packet must be under {MAX_BYTES} bytes (1 MiB)",
                before.size
            ),
        ));
    }
    Ok(InspectedSource {
        path,
        spelling,
        stamp: before,
    })
}

fn invalid(path: &Path, reason: &str) -> Problem {
    Problem::new(INVALID, format!("{} {reason}", path.display()))
}

pub(crate) fn inspection_error(path: &Path, error: &io::Error) -> Problem {
    unreadable(path, error, ReadStage::Inspect)
}

fn unreadable(path: &Path, error: &io::Error, stage: ReadStage) -> Problem {
    Problem::new(
        UNREADABLE,
        format!(
            "cannot read {}: {}",
            path.display(),
            read_description(error, path, stage)
        ),
    )
}

impl InspectedSource<'_> {
    pub(crate) fn read_at(self, resolved: &Path) -> Result<String, Problem> {
        self.read_with(resolved, open_regular_file)
    }

    fn read_with(
        self,
        resolved: &Path,
        open: impl FnOnce(&Path) -> Result<File, RegularOpenError>,
    ) -> Result<String, Problem> {
        let Self {
            path,
            spelling,
            stamp: before,
        } = self;
        let invalid = |reason| invalid(spelling, reason);
        let unreadable = |error: &io::Error, stage| unreadable(spelling, error, stage);
        let changed = || invalid("changed while it was read; run the command again");
        let acquisition_error = |error: io::Error, stage| {
            // fsx folds a final-link refusal into its nonregular-entry error.
            let refused_type =
                error.kind() == io::ErrorKind::InvalidData && error.raw_os_error().is_none();
            if is_link_loop(&error)
                || (refused_type
                    && fs::symlink_metadata(resolved).is_ok_and(|meta| meta.is_symlink()))
            {
                invalid("became a symbolic link")
            } else if refused_type || error.kind() == io::ErrorKind::NotFound {
                changed()
            } else {
                unreadable(&error, stage)
            }
        };
        let mut file = open(resolved).map_err(|error| match error {
            RegularOpenError::Inspect(error) => acquisition_error(error, ReadStage::Inspect),
            RegularOpenError::Open(error) => acquisition_error(error, ReadStage::Open),
        })?;
        let opened = regular_file_metadata(&file)
            .map_err(|error| acquisition_error(error, ReadStage::Handle))?;
        let handle_unreadable = |error| unreadable(&error, ReadStage::Handle);
        if !before.matches(observe_file(&file, &opened).map_err(handle_unreadable)?) {
            return Err(changed());
        }

        let mut bytes = Vec::new();
        (&mut file)
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(handle_unreadable)?;
        let after = file
            .metadata()
            .and_then(|meta| observe_file(&file, &meta))
            .map_err(handle_unreadable)?;
        // Keep the opened file alive through the last observation of its name.
        let named = inspect(path).map_err(|_| changed())?;
        if bytes.len() as u64 != before.size || !before.matches(after) || !before.matches(named) {
            return Err(changed());
        }
        drop(file);

        let mut text =
            String::from_utf8(bytes).map_err(|_| invalid("is not UTF-8 text; save it as UTF-8"))?;
        if text.starts_with('\u{feff}') {
            text.remove(0);
        }
        Ok(text)
    }
}

pub(super) fn missing_entry(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

pub(super) fn source_metadata(path: &Path) -> io::Result<Metadata> {
    let metadata = fs::symlink_metadata(path);
    #[cfg(windows)]
    let metadata = metadata.map_err(|error| windows::metadata_error(path, error));
    metadata
}

fn is_link_loop(_error: &io::Error) -> bool {
    #[cfg(unix)]
    return _error.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error());
    #[cfg(not(unix))]
    false
}

fn read_description(error: &io::Error, path: &Path, stage: ReadStage) -> String {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
        if matches!(stage, ReadStage::Open)
            && error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32)
        {
            // CPython's CRT open reports a Windows sharing refusal as EACCES.
            return format!(
                "[Errno 13] Permission denied: {}",
                python_repr(&path.to_string_lossy())
            );
        }
    }
    let filename = match stage {
        ReadStage::Inspect | ReadStage::Open => Some(path),
        ReadStage::Handle => None,
    };
    io_description(error, filename)
}

pub(crate) fn io_description(error: &io::Error, filename: Option<&Path>) -> String {
    let text = error.to_string();
    let Some(number) = error.raw_os_error() else {
        return text;
    };
    let message = text
        .strip_suffix(&format!(" (os error {number})"))
        .unwrap_or(&text);
    let (family, message) = if cfg!(windows) {
        (
            "WinError",
            message.trim_end_matches(|c| c <= ' ' || c == '.'),
        )
    } else {
        ("Errno", message)
    };
    let mut detail = format!("[{family} {number}] {message}");
    if let Some(filename) = filename {
        detail.push_str(": ");
        detail.push_str(&python_repr(&filename.to_string_lossy()));
    }
    detail
}

#[cfg(unix)]
fn inspect(path: &Path) -> io::Result<Entry> {
    observe_metadata(&source_metadata(path)?)
}

#[cfg(unix)]
fn observe_file(_file: &File, metadata: &Metadata) -> io::Result<Entry> {
    observe_metadata(metadata)
}

#[cfg(unix)]
fn observe_metadata(metadata: &Metadata) -> io::Result<Entry> {
    use std::os::unix::fs::MetadataExt;
    Ok(if metadata.is_symlink() {
        Entry::Link
    } else if metadata.is_file() {
        Entry::Regular(Stamp {
            size: metadata.len(),
            modified: metadata.modified()?,
            volume: metadata.dev(),
            index: u128::from(metadata.ino()),
        })
    } else {
        Entry::Other
    })
}

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::{inspect, observe_file};

#[cfg(not(any(unix, windows)))]
fn inspect(_path: &Path) -> io::Result<Entry> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(any(unix, windows)))]
fn observe_file(_file: &File, _metadata: &Metadata) -> io::Result<Entry> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests;
