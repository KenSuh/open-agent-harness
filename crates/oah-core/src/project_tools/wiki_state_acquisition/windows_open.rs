use std::ffi::{OsStr, c_void};
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    HANDLE, INVALID_HANDLE_VALUE, NTSTATUS, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE,
    RtlNtStatusToDosError, STATUS_DELETE_PENDING, STATUS_NO_SUCH_FILE,
    STATUS_OBJECT_NAME_NOT_FOUND, STATUS_SHARING_VIOLATION, STATUS_SUCCESS, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_GENERIC_READ, FILE_NAME_OPENED, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
    GetDriveTypeW, GetFinalPathNameByHandleW, GetVolumeInformationByHandleW, VOLUME_NAME_GUID,
};

use super::{Error, Result};

const FILE_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x20;
const FILE_PERSISTENT_ACLS: u32 = 8;
const DRIVE_FIXED: u32 = 3;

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
}

pub(super) fn child(parent: &File, name: impl AsRef<OsStr>, directory: bool) -> Result<File> {
    // A single relative component keeps every lookup on the caller's chain of handles.
    let name = name.as_ref();
    if name.is_empty()
        || name == "."
        || name == ".."
        || name
            .as_encoded_bytes()
            .iter()
            .any(|c| b"/\\:\0".contains(c))
    {
        return Err(Error::Refused);
    }
    let mut wide: Vec<_> = name.encode_wide().collect();
    let bytes = u16::try_from(size_of_val(wide.as_slice())).map_err(|_| Error::Refused)?;
    let component = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: wide.as_mut_ptr(),
    };
    let attributes = ObjectAttributes {
        length: size_of::<ObjectAttributes>() as u32,
        root_directory: parent.as_raw_handle(),
        object_name: &component,
        attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        security_descriptor: null(),
        security_quality_of_service: null(),
    };
    let (access, share) = if directory {
        (
            FILE_GENERIC_READ | FILE_TRAVERSE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
        )
    } else {
        (FILE_GENERIC_READ, FILE_SHARE_READ)
    };
    let mut raw = null_mut();
    // SAFETY: parent and counted string live through this synchronous call.
    // IO_STATUS_BLOCK consists of a pointer-sized union and ULONG_PTR.
    let status = unsafe {
        NtOpenFile(
            &mut raw,
            access,
            &attributes,
            &mut [0; 2],
            share,
            FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
        )
    };
    match status {
        STATUS_SUCCESS if !raw.is_null() && raw != INVALID_HANDLE_VALUE => {
            // SAFETY: NtOpenFile transferred one live, synchronous file handle.
            Ok(unsafe { File::from_raw_handle(raw) })
        }
        STATUS_OBJECT_NAME_NOT_FOUND | STATUS_NO_SUCH_FILE => Err(Error::Missing),
        STATUS_DELETE_PENDING => Err(Error::Changed),
        STATUS_SHARING_VIOLATION => {
            // SAFETY: the status translation takes only a scalar.
            let code = unsafe { RtlNtStatusToDosError(status) };
            Err(Error::Io(io::Error::from_raw_os_error(code as i32).kind()))
        }
        _ => Err(Error::Refused),
    }
}

pub(super) fn fixed_ntfs(root: &File, require_volume_root: bool) -> Result<()> {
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
    if ok == 0 || !fs.starts_with(&b"NTFS\0".map(u16::from)) || flags & FILE_PERSISTENT_ACLS == 0 {
        return Err(Error::Refused);
    }

    // Only use the volume GUID for classification. Never reopen a path from the handle.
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
    let prefix = br"\\?\Volume{".map(u16::from);
    let end = prefix.len() + 36;
    if len >= path.len()
        || len < end + 2
        || (require_volume_root && len != end + 2)
        || !path.starts_with(&prefix)
        || path[end..end + 2] != br"}\".map(u16::from)
    {
        return Err(Error::Refused);
    }
    path[end + 2] = 0;
    // SAFETY: path now contains a terminated volume GUID root with a trailing slash.
    if unsafe { GetDriveTypeW(path.as_ptr()) } != DRIVE_FIXED {
        return Err(Error::Refused);
    }
    Ok(())
}
