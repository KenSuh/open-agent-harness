use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, Prefix};

use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ,
    FILE_NAME_NORMALIZED, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, GetDriveTypeW,
    GetFinalPathNameByHandleW, VOLUME_NAME_GUID,
};

use super::{Error, Policy, Result, Stamp, StatePolicy, check_root, open, private};

// On pinned local drives, Python realpath preserves the input prefix while
// Desktop canonicalization chooses the prefix by length.
pub(crate) fn released_id(root: &Path, canonical: &Path) -> String {
    fn prefix(path: &Path) -> Option<Prefix<'_>> {
        match path.components().next() {
            Some(Component::Prefix(p)) => Some(p.kind()),
            _ => None,
        }
    }
    let units = canonical.as_os_str().encode_wide();
    let native = match (prefix(root), prefix(canonical)) {
        (Some(Prefix::Disk(_)), Some(Prefix::VerbatimDisk(_))) => units.skip(4).collect::<Vec<_>>(),
        (Some(Prefix::VerbatimDisk(_)), Some(Prefix::Disk(_))) => {
            r"\\?\".encode_utf16().chain(units).collect()
        }
        _ => return crate::paths::folder_id(canonical),
    };
    crate::paths::folder_id(Path::new(&OsString::from_wide(&native)))
}

pub(crate) fn open_state(path: &Path) -> Result<File> {
    open_state_path(path, true)
}

pub(crate) fn open_state_ancestor(path: &Path) -> Result<File> {
    open_state_path(path, false)
}

fn open_state_path(path: &Path, owned: bool) -> Result<File> {
    let mut parts = path.components();
    let (Some(Component::Prefix(prefix)), Some(Component::RootDir)) = (parts.next(), parts.next())
    else {
        return Err(Error::Refused);
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return Err(Error::Refused);
    };
    let drive = [u16::from(letter), 58, 92, 0];
    // SAFETY: drive is a terminated X:\ root. Prove the opened handle is a
    // volume root too, so a substituted directory cannot hide its ancestors.
    if unsafe { GetDriveTypeW(drive.as_ptr()) } != 3 {
        return Err(Error::Refused);
    }
    let mut parent = File::options()
        .access_mode(FILE_GENERIC_READ | FILE_TRAVERSE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(OsString::from_wide(&drive[..3]))
        .map_err(|_| Error::Refused)?;
    let volume = Stamp::read(&parent, true)?.volume;
    open::fixed_ntfs(&parent, true)?;
    private(&parent, Policy::Ancestor { volume_root: true })?;

    let mut parts = parts.peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(Error::Refused);
        };
        validate_name(name)?;
        let child = open::child(&parent, name, true).map_err(Error::reader_refusal)?;
        if Stamp::read(&child, true)?.volume != volume || !same_name(&child, name)? {
            return Err(Error::Refused);
        }
        if owned && parts.peek().is_none() {
            check_root(&child, StatePolicy::OwnedAncestor)?;
            return Ok(child);
        }
        private(&child, Policy::Ancestor { volume_root: false })?;
        parent = child;
    }
    if owned {
        Err(Error::Refused)
    } else {
        Ok(parent)
    }
}

fn validate_name(name: &OsStr) -> Result<()> {
    let bytes = name.as_encoded_bytes();
    if bytes.ends_with(b".")
        || bytes.ends_with(b" ")
        || bytes.iter().any(|b| *b < 32 || b"<>:\"/\\|?*".contains(b))
    {
        return Err(Error::Refused);
    }
    let stem = bytes
        .split(|b| *b == b'.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    if matches!(
        stem.as_slice(),
        b"CON" | b"PRN" | b"AUX" | b"NUL" | b"CONIN$" | b"CONOUT$"
    ) || matches!(
        stem.as_slice(),
        [b'C', b'O', b'M', b'0'..=b'9'] | [b'L', b'P', b'T', b'0'..=b'9']
    ) {
        return Err(Error::Refused);
    }
    Ok(())
}

fn same_name(file: &File, requested: &OsStr) -> Result<bool> {
    let mut units = vec![0u16; 32768];
    // SAFETY: the handle is live and the buffer has capacity for the stated
    // UTF-16 units. Use the normalized component only to reject short aliases.
    let len = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            units.as_mut_ptr(),
            units.len() as u32,
            VOLUME_NAME_GUID | FILE_NAME_NORMALIZED,
        )
    } as usize;
    if len == 0 || len >= units.len() {
        return Err(Error::Refused);
    }
    let name = units[..len]
        .rsplit(|&unit| unit == 92)
        .next()
        .ok_or(Error::Refused)?;
    Ok(OsString::from_wide(name).eq_ignore_ascii_case(requested))
}
