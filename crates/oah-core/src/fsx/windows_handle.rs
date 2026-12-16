//! Windows opens relative to a directory handle and verifies the underlying local volume.

use std::ffi::{OsStr, c_void};
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    HANDLE, INVALID_HANDLE_VALUE, NTSTATUS, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE,
    RtlNtStatusToDosError, STATUS_SUCCESS, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    FILE_NAME_OPENED, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, GetDriveTypeW,
    GetFinalPathNameByHandleW, GetVolumeInformationByHandleW, VOLUME_NAME_GUID,
};

const FILE_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_DIRECTORY_FILE: u32 = 0x1;
const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x20;
const FILE_NON_DIRECTORY_FILE: u32 = 0x40;
const FILE_CREATE: u32 = 2;
const FILE_OPEN_IF: u32 = 3;
const FILE_PERSISTENT_ACLS: u32 = 8;
const DRIVE_FIXED: u32 = 3;
const VOLUME_PREFIX: &[u8; 11] = br"\\?\Volume{";
const VOLUME_ROOT_LEN: usize = VOLUME_PREFIX.len() + 36 + 2;

// NtOpenFile's WDK types are outside the enabled windows-sys features.
#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root_directory: HANDLE,
    object_name: *const UNICODE_STRING,
    attributes: u32,
    security_descriptor: *const c_void,
    security_quality_of_service: *const c_void,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtOpenFile(
        handle: *mut HANDLE,
        access: u32,
        attributes: *const ObjectAttributes,
        io_status: *mut [usize; 2],
        share: u32,
        options: u32,
    ) -> NTSTATUS;
    fn NtCreateFile(
        handle: *mut HANDLE,
        access: u32,
        attributes: *const ObjectAttributes,
        io_status: *mut [usize; 2],
        allocation_size: *const i64,
        file_attributes: u32,
        share: u32,
        disposition: u32,
        options: u32,
        ea_buffer: *const c_void,
        ea_length: u32,
    ) -> NTSTATUS;
}

pub(crate) enum ChildOpenError {
    Invalid,
    Status(NTSTATUS),
}

impl ChildOpenError {
    pub(crate) fn into_io(self) -> io::Error {
        match self {
            Self::Invalid => io::Error::new(io::ErrorKind::InvalidInput, "invalid directory entry"),
            Self::Status(status) => {
                // SAFETY: the status translation takes only a scalar.
                let code = unsafe { RtlNtStatusToDosError(status) };
                io::Error::from_raw_os_error(i32::try_from(code).unwrap_or(i32::MAX))
            }
        }
    }
}

/// Opens one entry without resolving a reparse point. `access` includes `SYNCHRONIZE`.
/// The caller must verify the returned handle's type and any security policy it requires.
pub(crate) fn open_child(
    parent: &File,
    name: &OsStr,
    access: u32,
    share: u32,
) -> Result<File, ChildOpenError> {
    open_entry(parent, name, access, share, OpenMode::Existing)
}

/// Opens an existing file or creates a new one with `descriptor`. The open never
/// replaces the entry and Windows applies the descriptor only on creation.
///
/// # Safety
/// `descriptor` must point to a valid security descriptor that lives through the call.
pub(crate) unsafe fn open_or_create_file(
    parent: &File,
    name: &OsStr,
    descriptor: *const c_void,
) -> Result<File, ChildOpenError> {
    open_entry(
        parent,
        name,
        FILE_GENERIC_READ | FILE_GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        OpenMode::File(descriptor),
    )
}

/// Creates one new directory without following a reparse point or replacing an entry.
///
/// # Safety
/// `descriptor` must point to a valid security descriptor that lives through the call.
pub(crate) unsafe fn create_directory(
    parent: &File,
    name: &OsStr,
    descriptor: *const c_void,
) -> Result<File, ChildOpenError> {
    open_entry(
        parent,
        name,
        FILE_GENERIC_READ | FILE_TRAVERSE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        OpenMode::Directory(descriptor),
    )
}

enum OpenMode {
    Existing,
    File(*const c_void),
    Directory(*const c_void),
}

fn open_entry(
    parent: &File,
    name: &OsStr,
    access: u32,
    share: u32,
    mode: OpenMode,
) -> Result<File, ChildOpenError> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name
            .as_encoded_bytes()
            .iter()
            .any(|c| b"/\\:\0".contains(c))
    {
        return Err(ChildOpenError::Invalid);
    }
    let mut wide: Vec<_> = name.encode_wide().collect();
    let bytes = u16::try_from(size_of_val(wide.as_slice())).map_err(|_| ChildOpenError::Invalid)?;
    let component = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: wide.as_mut_ptr(),
    };
    let (creation, descriptor) = match mode {
        OpenMode::Existing => (None, null()),
        OpenMode::File(descriptor) => (
            Some((FILE_OPEN_IF, FILE_NON_DIRECTORY_FILE, FILE_ATTRIBUTE_NORMAL)),
            descriptor,
        ),
        OpenMode::Directory(descriptor) => (
            Some((FILE_CREATE, FILE_DIRECTORY_FILE, FILE_ATTRIBUTE_DIRECTORY)),
            descriptor,
        ),
    };
    let attributes = ObjectAttributes {
        length: size_of::<ObjectAttributes>() as u32,
        root_directory: parent.as_raw_handle(),
        object_name: &component,
        attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        security_descriptor: descriptor,
        security_quality_of_service: null(),
    };
    let mut raw = null_mut();
    let mut io_status = [0; 2];
    let options = FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
    // SAFETY: the parent, counted string and optional descriptor live through the synchronous
    // call. IO_STATUS_BLOCK is a pointer-sized union and ULONG_PTR, both writable here.
    let status = unsafe {
        if let Some((disposition, kind, file_attributes)) = creation {
            NtCreateFile(
                &mut raw,
                access,
                &attributes,
                &mut io_status,
                null(),
                file_attributes,
                share,
                disposition,
                options | kind,
                null(),
                0,
            )
        } else {
            NtOpenFile(
                &mut raw,
                access,
                &attributes,
                &mut io_status,
                share,
                options,
            )
        }
    };
    match status {
        STATUS_SUCCESS if !raw.is_null() && raw != INVALID_HANDLE_VALUE => {
            // SAFETY: the call transferred one live, synchronous file handle.
            Ok(unsafe { File::from_raw_handle(raw) })
        }
        STATUS_SUCCESS => Err(ChildOpenError::Invalid),
        status => Err(ChildOpenError::Status(status)),
    }
}

/// Requires fixed local NTFS with persistent ACLs. A volume root check also rejects a substituted subfolder.
pub(crate) fn fixed_ntfs(root: &File, require_volume_root: bool) -> bool {
    fixed_ntfs_volume(root, require_volume_root, 0).is_some()
}

pub(crate) fn fixed_ntfs_volume(
    root: &File,
    require_volume_root: bool,
    extra_flags: u32,
) -> Option<[u16; VOLUME_ROOT_LEN]> {
    let mut fs = [0u16; 32];
    let mut flags = 0;
    // SAFETY: root is live and both outputs are writable for the stated lengths.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            root.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            fs.as_mut_ptr(),
            fs.len() as u32,
        )
    };
    let required = FILE_PERSISTENT_ACLS | extra_flags;
    if ok == 0 || !fs.starts_with(&b"NTFS\0".map(u16::from)) || flags & required != required {
        return None;
    }

    // Use the volume GUID to classify the handle, without reopening a path from it.
    let mut path = vec![0u16; 32768];
    // SAFETY: path holds the supplied capacity in UTF-16 units.
    let len = unsafe {
        GetFinalPathNameByHandleW(
            root.as_raw_handle(),
            path.as_mut_ptr(),
            path.len() as u32,
            VOLUME_NAME_GUID | FILE_NAME_OPENED,
        )
    } as usize;
    let prefix = VOLUME_PREFIX.map(u16::from);
    let end = VOLUME_ROOT_LEN - 2;
    if len >= path.len()
        || len < end + 2
        || (require_volume_root && len != end + 2)
        || !path.starts_with(&prefix)
        || path[end..end + 2] != br"}\".map(u16::from)
    {
        return None;
    }
    path[end + 2] = 0;
    // SAFETY: path now contains a terminated volume GUID root with a trailing slash.
    if unsafe { GetDriveTypeW(path.as_ptr()) } != DRIVE_FIXED {
        return None;
    }
    path[..VOLUME_ROOT_LEN].try_into().ok()
}
