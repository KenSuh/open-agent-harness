#[cfg(all(unix, not(target_os = "macos")))]
mod unix;

use super::Error;
use crate::{fsx, intent::io_description};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const DIRECTORIES: [&str; 2] = [".github", "workflows"];
const NAME: &str = "oah-ci.yml";
const MOVE_HINT: &str =
    "move it away or replace it with a regular file, then run oah ci init again";

pub(super) struct CheckedTarget {
    path: PathBuf,
    #[cfg(windows)]
    blocked_parent: Option<PathBuf>,
}

fn read_error(path: &Path, detail: &str) -> Error {
    Error::new(
        69,
        format!(
            "OAH_CI_TARGET_INVALID: cannot read {} ({detail}); check its permissions, then run oah ci init again",
            path.display()
        ),
    )
}

pub(super) fn checked(root: &Path) -> Result<CheckedTarget, Error> {
    let path = root.join(DIRECTORIES[0]).join(DIRECTORIES[1]).join(NAME);
    let mut part = root.to_owned();
    for name in DIRECTORIES.into_iter().chain([NAME]) {
        part.push(name);
        let metadata = match fs::symlink_metadata(&part) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => break,
            Err(err) => return Err(read_error(&path, &os_message(&err))),
        };
        if is_link(&metadata) {
            return Err(Error::new(
                69,
                format!(
                    "OAH_CI_TARGET_INVALID: {} is a link; oah writes only real files; {MOVE_HINT}",
                    part.display()
                ),
            ));
        }
        if name == NAME && !metadata.is_file() {
            return Err(Error::new(
                69,
                format!(
                    "OAH_CI_TARGET_INVALID: {} exists but is not a file; {MOVE_HINT}",
                    path.display()
                ),
            ));
        }
        if name != NAME && !metadata.is_dir() {
            #[cfg(windows)]
            if metadata.is_file() {
                return Ok(CheckedTarget {
                    path,
                    blocked_parent: Some(part),
                });
            }
            return Err(read_error(&path, "Not a directory"));
        }
    }
    Ok(CheckedTarget {
        path,
        #[cfg(windows)]
        blocked_parent: None,
    })
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.is_symlink()
}

fn os_message(error: &io::Error) -> String {
    let rendered = error.to_string();
    match error.raw_os_error() {
        Some(code) => rendered
            .strip_suffix(&format!(" (os error {code})"))
            .unwrap_or(&rendered)
            .to_owned(),
        None => rendered,
    }
}

pub(super) fn read(target: &CheckedTarget) -> Result<Option<String>, Error> {
    use std::error::Error as _;
    #[cfg(windows)]
    if target.blocked_parent.is_some() {
        return Ok(None);
    }
    let path = &target.path;
    fsx::read_regular_optional(path).map_err(|err| {
        let detail = err.source().and_then(|source| source.downcast_ref::<io::Error>())
            .map_or_else(|| err.detail().to_owned(), os_message);
        read_error(path, &detail)
    })?.map(|(bytes, _)| {
        String::from_utf8(bytes).map_err(|err| Error::new(69, format!(
            "OAH_CI_TARGET_INVALID: {} is not UTF-8 text (byte {}); move it away or save it as UTF-8, then run oah ci init again",
            path.display(), err.utf8_error().valid_up_to()
        )))
    }).transpose()
}

fn changed(path: &Path) -> Error {
    Error::new(
        1,
        format!(
            "OAH_CI_CHANGED: {} changed after it was shown; nothing was written. Run oah ci init again to see the new diff",
            path.display()
        ),
    )
}

fn storage(path: &Path, cause: impl std::fmt::Display) -> Error {
    Error::new(
        69,
        format!(
            "OAH_STATE_IO: cannot access {}: {cause}. Check permissions and free disk space, then retry.",
            path.display()
        ),
    )
}

pub(super) fn canonical(root: &Path, target: &CheckedTarget) -> Result<PathBuf, Error> {
    crate::paths::canonical_folder(root).map_err(|err| storage(&target.path, err))
}

pub(super) fn write(
    root: &Path,
    physical: &Path,
    before: Option<&str>,
    after: &str,
) -> Result<(), Error> {
    let target = checked(root)?;
    if canonical(root, &target)? != physical || read(&target)?.as_deref() != before {
        return Err(changed(&target.path));
    }
    #[cfg(windows)]
    if let Some(parent) = &target.blocked_parent {
        use windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS;
        // Python's recursive mkdir reports the first parent it cannot create.
        let error = io::Error::from_raw_os_error(ERROR_ALREADY_EXISTS as i32);
        return Err(storage(&target.path, io_description(&error, Some(parent))));
    }
    publish(
        physical,
        &target.path,
        before.map(str::as_bytes),
        after.as_bytes(),
    )
}

#[cfg(any(target_os = "macos", windows))]
fn publish(root: &Path, path: &Path, before: Option<&[u8]>, after: &[u8]) -> Result<(), Error> {
    use fsx::skill_publish::{BoundFile, BoundFolder, PublishError};
    let failed = |error| match error {
        PublishError::Changed | PublishError::Occupied => changed(path),
        PublishError::Io(error) => storage(path, io_description(&error, Some(path))),
        other => storage(path, other),
    };
    let mut github = BoundFolder::open(root, DIRECTORIES[0]).map_err(failed)?;
    github.create().map_err(failed)?;
    let mut workflows = github.subfolder(DIRECTORIES[1]).map_err(failed)?;
    workflows.create().map_err(failed)?;
    let current = workflows.hold(NAME).map_err(failed)?;
    if current.as_ref().map(BoundFile::bytes) != before {
        return Err(changed(path));
    }
    match current {
        Some(file) => workflows.replace(NAME, file, after),
        None => workflows.publish_new(NAME, after),
    }
    .map_err(failed)
}

#[cfg(all(unix, not(target_os = "macos")))]
use unix::publish;

#[cfg(not(any(unix, windows)))]
fn publish(_root: &Path, path: &Path, _before: Option<&[u8]>, _after: &[u8]) -> Result<(), Error> {
    Err(storage(
        path,
        "atomic workflow publication is unsupported on this platform",
    ))
}
