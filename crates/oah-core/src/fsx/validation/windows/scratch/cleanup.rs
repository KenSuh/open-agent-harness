use super::super::ffi::{TokenOwner, invalid_data};
use super::super::handle::{
    WinId, is_plain_dir, is_plain_file, mark_delete_on_close, retry_removal,
};
use super::super::{Private, acl, private_folder_rule, verified_dir};
use crate::fsx::windows_handle;
use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::mem::offset_of;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::Foundation::ERROR_NO_MORE_FILES;
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_READONLY, FILE_DISPOSITION_FLAG_DELETE,
    FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    FILE_DISPOSITION_INFO_EX, FILE_ID_BOTH_DIR_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfoEx, FileIdBothDirectoryInfo,
    FileIdBothDirectoryRestartInfo, GetFileInformationByHandleEx, READ_CONTROL, SYNCHRONIZE,
    SetFileInformationByHandle,
};

pub(super) fn remove(private: &Private, folder: &File, token_owner: &TokenOwner) {
    let _ = retry_removal(|| {
        if verified_dir(folder, &private.path, private.dir_id, &private.base.user)
            && acl::read_security(folder, &private.path, &private.base.user)
                .is_ok_and(|security| private_folder_rule(&security).is_ok())
        {
            remove_tree(private, folder.try_clone()?, token_owner)?;
        }
        Ok(())
    });
}

struct Entry {
    name: OsString,
    index: u64,
    attributes: u64,
}

struct Directory {
    handle: File,
    entries: std::vec::IntoIter<Entry>,
    empty: bool,
}

impl Directory {
    fn read(handle: File) -> io::Result<Self> {
        let entries = list_entries(&handle)?.into_iter();
        Ok(Self {
            handle,
            entries,
            empty: true,
        })
    }
}

fn remove_tree(private: &Private, root: File, token_owner: &TokenOwner) -> io::Result<()> {
    let mut stack = vec![Directory::read(root)?];
    while let Some(parent) = stack.last_mut() {
        let Some(entry) = parent.entries.next() else {
            let complete = stack.pop().expect("directory on the stack");
            if complete.empty {
                mark_delete_on_close(&complete.handle)?;
            } else if let Some(parent) = stack.last_mut() {
                parent.empty = false;
            }
            continue;
        };
        let directory = is_plain_dir(entry.attributes);
        if !directory && !is_plain_file(entry.attributes) {
            parent.empty = false;
            continue;
        }
        let mut access = DELETE | READ_CONTROL | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
        if directory {
            access |= FILE_LIST_DIRECTORY;
        }
        let child = match windows_handle::open_child(
            &parent.handle,
            &entry.name,
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
        ) {
            Ok(child) => child,
            Err(error) => {
                let error = error.into_io();
                if error.kind() == io::ErrorKind::NotFound {
                    continue;
                }
                return Err(error);
            }
        };
        let info = winapi_util::file::information(&child)?;
        let expected = WinId {
            volume: private.dir_id.volume,
            index: entry.index,
        };
        let attributes = info.file_attributes();
        let plain = if directory {
            is_plain_dir(attributes)
        } else {
            is_plain_file(attributes) && info.number_of_links() == 1
        };
        if WinId::of(&info) != expected
            || !plain
            || !acl::scratch_cleanup_allowed(&child, &private.path, &private.base.user, token_owner)
        {
            parent.empty = false;
        } else if directory {
            stack.push(Directory::read(child)?);
        } else if attributes & u64::from(FILE_ATTRIBUTE_READONLY) != 0 {
            remove_readonly_file(&child)?;
        } else {
            mark_delete_on_close(&child)?;
        }
    }
    Ok(())
}

fn remove_readonly_file(file: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE
            | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
            | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    };
    // SAFETY: file has DELETE access and info is initialized for the specified class and size.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfoEx,
            (&raw const info).cast(),
            size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn list_entries(folder: &File) -> io::Result<Vec<Entry>> {
    #[repr(align(8))]
    struct Buffer([u8; 16 * 1024]);
    let mut buffer = Buffer([0; 16 * 1024]);
    let mut class = FileIdBothDirectoryRestartInfo;
    let mut entries = Vec::new();
    loop {
        // SAFETY: folder is live and the aligned buffer holds its stated writable size.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                folder.as_raw_handle(),
                class,
                buffer.0.as_mut_ptr().cast(),
                buffer.0.len() as u32,
            )
        };
        if ok == 0 {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                Ok(entries)
            } else {
                Err(error)
            };
        }
        append_entries(&buffer.0, &mut entries)?;
        class = FileIdBothDirectoryInfo;
    }
}

fn append_entries(mut bytes: &[u8], entries: &mut Vec<Entry>) -> io::Result<()> {
    const NAME: usize = offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
    let malformed = || invalid_data("malformed Windows scratch directory listing");
    loop {
        if bytes.len() < NAME {
            return Err(malformed());
        }
        let info = bytes.as_ptr().cast::<FILE_ID_BOTH_DIR_INFO>();
        // SAFETY: the checked prefix covers these integer fields even if this record is unaligned.
        let (next, length, attributes, index) = unsafe {
            (
                (&raw const (*info).NextEntryOffset).read_unaligned() as usize,
                (&raw const (*info).FileNameLength).read_unaligned() as usize,
                u64::from((&raw const (*info).FileAttributes).read_unaligned()),
                (&raw const (*info).FileId).read_unaligned().cast_unsigned(),
            )
        };
        let record = if next == 0 {
            bytes
        } else {
            bytes.get(..next).ok_or_else(malformed)?
        };
        let name = record
            .get(NAME..)
            .and_then(|tail| tail.get(..length))
            .filter(|name| !name.is_empty() && name.len().is_multiple_of(2))
            .ok_or_else(malformed)?;
        let wide: Vec<_> = name
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_ne_bytes)
            .collect();
        let name = OsString::from_wide(&wide);
        if name != "." && name != ".." {
            entries.push(Entry {
                name,
                index,
                attributes,
            });
        }
        if next == 0 {
            return Ok(());
        }
        bytes = &bytes[next..];
    }
}
