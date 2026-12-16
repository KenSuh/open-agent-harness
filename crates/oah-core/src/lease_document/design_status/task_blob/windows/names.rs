use std::fs::File;
use std::io;
use std::mem::offset_of;
use std::os::windows::io::AsRawHandle;

use windows_sys::Win32::Foundation::ERROR_NO_MORE_FILES;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ID_BOTH_DIR_INFO, FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo,
    GetFileInformationByHandleEx,
};

use super::{PublishError, Result, UNSUPPORTED_ATTRIBUTES};
use crate::review::identity::portable_component_key;

const ENTRY_LIMIT: usize = 200_000;
const NAME_OFFSET: usize = offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);

pub(super) fn exact_index(parent: &File, name: &str) -> Result<u64> {
    #[repr(align(8))]
    struct Buffer([u8; 16 * 1024]);
    let mut buffer = Buffer([0; 16 * 1024]);
    let mut class = FileIdBothDirectoryRestartInfo;
    let mut seen = 0;
    let mut index = None;
    let key = portable_component_key(name);
    loop {
        buffer.0.fill(0);
        // SAFETY: parent is live and the output buffer has the required alignment and capacity.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                parent.as_raw_handle(),
                class,
                buffer.0.as_mut_ptr().cast(),
                buffer.0.len() as u32,
            )
        };
        if ok == 0 {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                index.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound).into())
            } else {
                Err(error.into())
            };
        }
        let mut bytes = &buffer.0[..];
        loop {
            let entry = parse_entry(bytes)?;
            seen += 1;
            if seen > ENTRY_LIMIT {
                return Err(PublishError::UnsafePath);
            }
            if portable_component_key(&entry.name) == key {
                if entry.name != name
                    || index.is_some()
                    || entry.index == 0
                    || entry.attributes & UNSUPPORTED_ATTRIBUTES != 0
                {
                    return Err(PublishError::UnsafePath);
                }
                index = Some(entry.index);
            }
            if entry.next == 0 {
                break;
            }
            bytes = &bytes[entry.next..];
        }
        class = FileIdBothDirectoryInfo;
    }
}

struct Entry {
    next: usize,
    name: String,
    index: u64,
    attributes: u32,
}

fn parse_entry(bytes: &[u8]) -> Result<Entry> {
    if bytes.len() < NAME_OFFSET {
        return Err(PublishError::UnsafePath);
    }
    let info = bytes.as_ptr().cast::<FILE_ID_BOTH_DIR_INFO>();
    // SAFETY: the checked prefix covers these integer fields up to the inline UTF-16 name.
    let (next, length, index, attributes) = unsafe {
        (
            (&raw const (*info).NextEntryOffset).read_unaligned() as usize,
            (&raw const (*info).FileNameLength).read_unaligned() as usize,
            (&raw const (*info).FileId).read_unaligned().cast_unsigned(),
            (&raw const (*info).FileAttributes).read_unaligned(),
        )
    };
    if next != 0 && (!next.is_multiple_of(8) || next >= bytes.len()) {
        return Err(PublishError::UnsafePath);
    }
    let end = if next == 0 { bytes.len() } else { next };
    let name = bytes
        .get(NAME_OFFSET..end)
        .and_then(|tail| tail.get(..length))
        .filter(|name| !name.is_empty() && name.len() <= 510 && name.len().is_multiple_of(2))
        .ok_or(PublishError::UnsafePath)?;
    let wide: Vec<_> = name
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .collect();
    let name = String::from_utf16(&wide).map_err(|_| PublishError::UnsafePath)?;
    Ok(Entry {
        next,
        name,
        index,
        attributes,
    })
}
