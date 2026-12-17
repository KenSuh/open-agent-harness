use super::{Dir, FileWrite, ObjectId, PublishError, Result, commit_file, open_bound_file, os};
#[cfg(any(target_os = "macos", windows))]
use super::{FileAccess, read_file};
use std::fs::File;

/// Identity and contents observed together through a checked open file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FileRevision {
    identity: ObjectId,
    bytes: Vec<u8>,
}

impl FileRevision {
    pub(crate) fn from_file(file: &File, bytes: Vec<u8>) -> Result<Self> {
        Ok(Self {
            identity: os::identity(file)?,
            bytes,
        })
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

pub(in crate::fsx::skill_publish) fn write_observed<E: From<PublishError>>(
    dir: &Dir,
    name: &str,
    expected: Option<&FileRevision>,
    bytes: Vec<u8>,
    check: impl FnOnce(&File) -> std::result::Result<(), E>,
) -> std::result::Result<FileRevision, E> {
    let before = match expected {
        Some(expected) => {
            let old = open_bound_file(dir, name, true, Some(expected.bytes.len()))?
                .ok_or(PublishError::Changed)?;
            if os::identity(&old.file)? != expected.identity || old.bytes != expected.bytes {
                return Err(PublishError::Changed.into());
            }
            super::check_writable(&old.file)?;
            Some(old)
        }
        None if dir.contains(name)? => return Err(PublishError::Changed.into()),
        None => None,
    };
    let write = FileWrite {
        before,
        data: &bytes,
        private: true,
        init: false,
    };
    let identity = commit_file(dir, name, write, check)?;
    Ok(FileRevision { identity, bytes })
}

#[cfg(any(target_os = "macos", windows))]
pub(in crate::fsx::skill_publish) fn remove_observed<E: From<PublishError>>(
    dir: &Dir,
    name: &str,
    expected: &FileRevision,
    check: impl FnOnce(&File) -> std::result::Result<(), E>,
) -> std::result::Result<(), E> {
    dir.check()?;
    if !dir.contains(name)? {
        return Err(PublishError::Changed.into());
    }
    let mut file = dir.regular(name, FileAccess::Remove)?;
    check(&file)?;
    if os::identity(&file)? != expected.identity
        || read_file(&mut file, Some(expected.bytes.len()))? != expected.bytes
    {
        return Err(PublishError::Changed.into());
    }
    os::remove_file(dir, name, &file)?;
    drop(file);
    dir.sync().map_err(|cause| PublishError::AtDestination {
        path: dir.path().join(name),
        cause: Box::new(cause),
    })?;
    if !matches!(dir.contains(name), Ok(false)) {
        return Err(PublishError::MovedUnverified {
            path: dir.path().join(name),
        }
        .into());
    }
    Ok(())
}
