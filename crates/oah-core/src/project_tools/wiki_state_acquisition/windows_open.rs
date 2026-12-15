use std::ffi::OsStr;
use std::fs::File;
use windows_sys::Win32::Foundation::{
    STATUS_ACCESS_DENIED, STATUS_DELETE_PENDING, STATUS_NO_SUCH_FILE, STATUS_OBJECT_NAME_NOT_FOUND,
    STATUS_SHARING_VIOLATION,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_GENERIC_READ, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
};

use super::{Error, Result};
use crate::fsx::windows_handle::{self, ChildOpenError};

pub(super) fn child(parent: &File, name: impl AsRef<OsStr>, directory: bool) -> Result<File> {
    let (access, share) = if directory {
        (
            FILE_GENERIC_READ | FILE_TRAVERSE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
        )
    } else {
        (FILE_GENERIC_READ, FILE_SHARE_READ)
    };
    child_with_access(parent, name.as_ref(), access, share)
}

pub(super) fn child_with_access(
    parent: &File,
    name: &OsStr,
    access: u32,
    share: u32,
) -> Result<File> {
    windows_handle::open_child(parent, name, access, share).map_err(|error| match error {
        ChildOpenError::Status(STATUS_OBJECT_NAME_NOT_FOUND | STATUS_NO_SUCH_FILE) => {
            Error::Missing
        }
        ChildOpenError::Status(STATUS_ACCESS_DENIED) => Error::AccessDenied,
        ChildOpenError::Status(STATUS_DELETE_PENDING) => Error::Changed,
        ChildOpenError::Status(STATUS_SHARING_VIOLATION) => Error::Io(error.into_io().kind()),
        ChildOpenError::Invalid | ChildOpenError::Status(_) => Error::Refused,
    })
}

pub(super) fn fixed_ntfs(root: &File, require_volume_root: bool) -> Result<()> {
    windows_handle::fixed_ntfs(root, require_volume_root)
        .then_some(())
        .ok_or(Error::Refused)
}
