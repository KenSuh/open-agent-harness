use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path};

use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_FILENAME_EXCED_RANGE, ERROR_INVALID_NAME, ERROR_PATH_NOT_FOUND,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_ID_INFO, FILE_TYPE_DISK, FileIdInfo, GetFileAttributesW, GetFileInformationByHandleEx,
    GetFileType, INVALID_FILE_ATTRIBUTES,
};

use super::{Entry, Stamp, source_metadata};

pub(super) fn metadata_error(path: &Path, error: io::Error) -> io::Error {
    const NTFS_MAX_COMPONENT_UNITS: usize = 255;
    match error.raw_os_error().map(|code| code as u32) {
        // CPython's Windows error table maps this specific length error to ENOENT.
        Some(ERROR_FILENAME_EXCED_RANGE) => return io::ErrorKind::NotFound.into(),
        Some(ERROR_INVALID_NAME) => {}
        _ => return error,
    }
    if !path.components().any(|component| match component {
        Component::Normal(name) => name.encode_wide().nth(NTFS_MAX_COMPONENT_UNITS).is_some(),
        _ => false,
    }) {
        return error;
    }

    // Rust may add a verbatim prefix. CPython probes the original spelling.
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: wide is NUL-terminated and lives through this attributes-only lookup.
    if unsafe { GetFileAttributesW(wide.as_ptr()) } != INVALID_FILE_ATTRIBUTES {
        return error;
    }
    match io::Error::last_os_error()
        .raw_os_error()
        .map(|code| code as u32)
    {
        Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_FILENAME_EXCED_RANGE) => {
            io::ErrorKind::NotFound.into()
        }
        _ => error,
    }
}

pub(super) fn inspect(path: &Path) -> io::Result<Entry> {
    if let Some(kind) = nonregular(&source_metadata(path)?) {
        return Ok(kind);
    }
    // Metadata on a path lacks the stable file index on Windows. Open an attributes-only
    // handle to the final entry and observe its type, timestamp, size and identity together.
    let file = OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    observe_file(&file, &file.metadata()?)
}

pub(super) fn observe_file(file: &File, metadata: &Metadata) -> io::Result<Entry> {
    if let Some(kind) = nonregular(metadata) {
        return Ok(kind);
    }
    // SAFETY: file owns the live handle for the duration of the call.
    if unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK {
        return Ok(Entry::Other);
    }
    let mut id = FILE_ID_INFO::default();
    // SAFETY: id is the aligned FILE_ID_INFO output for FileIdInfo and file owns the live handle.
    let result = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&raw mut id).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Entry::Regular(Stamp {
        size: metadata.len(),
        modified: metadata.modified()?,
        volume: id.VolumeSerialNumber,
        index: u128::from_ne_bytes(id.FileId.Identifier),
    }))
}

fn nonregular(metadata: &Metadata) -> Option<Entry> {
    if metadata.is_symlink() {
        Some(Entry::Link)
    } else if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        Some(Entry::Other)
    } else {
        None
    }
}
