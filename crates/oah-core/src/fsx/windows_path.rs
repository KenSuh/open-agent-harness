use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path};

use windows_sys::Win32::Foundation::{ERROR_SUCCESS, MAX_PATH};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};

pub(crate) const CPYTHON_SCANDIR_SUFFIX: &str = r"\*.*";

pub(crate) fn windows_long_paths_enabled() -> bool {
    let key: Vec<_> = r"SYSTEM\CurrentControlSet\Control\FileSystem"
        .encode_utf16()
        .chain([0])
        .collect();
    let name: Vec<_> = "LongPathsEnabled".encode_utf16().chain([0]).collect();
    let mut value = 0u32;
    let mut len = size_of::<u32>() as u32;
    // SAFETY: Both names are NUL-terminated and value and len are writable DWORDs.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut value as *mut u32).cast(),
            &mut len,
        )
    };
    status == ERROR_SUCCESS && value == 1
}

pub(crate) fn exceeds_legacy_path_limit(
    path: &Path,
    long_paths_enabled: bool,
    suffix_units: usize,
) -> io::Result<bool> {
    // Rust inserts verbatim prefixes itself. Apply the limit to the spelling seen by CPython.
    if (long_paths_enabled && path.is_absolute())
        || matches!(path.components().next(), Some(Component::Prefix(p)) if p.kind().is_verbatim())
    {
        return Ok(false);
    }
    let absolute = std::path::absolute(path)?;
    Ok(absolute.as_os_str().encode_wide().count() + suffix_units >= MAX_PATH as usize)
}
