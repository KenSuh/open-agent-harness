//! Only a caller-authenticated directory on fixed local NTFS can anchor a read.
//! Strict acquisition requires a protected root DACL. Both entry points check
//! every descendant, including inherited grants. Directory pins deny delete
//! sharing and record pins also deny writers.
//! Reopen each single name at handoff to detect even POSIX-style replacements.

use std::fs::File;
use std::os::windows::io::AsRawHandle;

use winapi_util::file::{information, typ};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO,
    FileBasicInfo, GetFileInformationByHandleEx,
};

use super::native::{Error, Result, StatePolicy};
#[path = "windows_open.rs"]
mod open;
#[path = "windows_root.rs"]
mod root;
#[path = "windows_security.rs"]
mod security;
pub(crate) use root::{open_state, released_id};
use security::{Policy, private};

pub(super) fn check_root(root: &File, state_policy: StatePolicy) -> Result<()> {
    Stamp::read(root, true)?;
    open::fixed_ntfs(root, false)?;
    let policy = match state_policy {
        StatePolicy::Private => Policy::Root,
        StatePolicy::OwnedAncestor => Policy::OwnedAncestor,
    };
    private(root, policy).map_err(|err| match err {
        Error::OwnedByAdministrators => Error::Refused,
        other => other,
    })
}

pub(super) fn check_generation_child(directory: &File) -> Result<()> {
    Stamp::read(directory, true)?;
    private(directory, Policy::Generation)
}

pub(super) fn check_absent(parent: &File, name: &str) -> Result<()> {
    match open::child(parent, name, false) {
        Err(Error::Missing) => Ok(()),
        Ok(_) => Err(Error::Changed),
        Err(err) => Err(err),
    }
}

pub(super) struct Pin {
    pub(super) file: File,
    stamp: Stamp,
}

impl Pin {
    pub(super) fn directory(parent: &File, name: &str) -> Result<Self> {
        Self::open(parent, name, true)
    }

    pub(super) fn record(parent: &File, name: &str) -> Result<(Self, usize)> {
        let pin = Self::open(parent, name, false)?;
        let len = usize::try_from(pin.stamp.size).map_err(|_| Error::TooLarge)?;
        Ok((pin, len))
    }

    fn open(parent: &File, name: &str, directory: bool) -> Result<Self> {
        let file = open::child(parent, name, directory)?;
        let stamp = Stamp::read(&file, directory)?;
        let parent_info = information(parent).map_err(|_| Error::Refused)?;
        if stamp.volume != parent_info.volume_serial_number() {
            return Err(Error::Refused);
        }
        let policy = if name.starts_with("g-") || name == "manifest.json" {
            Policy::Generation
        } else {
            Policy::Child
        };
        private(&file, policy)?;
        Ok(Self { file, stamp })
    }

    pub(super) fn check(&self, parent: &File, name: &str) -> Result<()> {
        let directory = self.stamp.attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        let held = Stamp::read(&self.file, directory)?;
        let named = Self::open(parent, name, directory).map_err(|err| match err {
            Error::Missing => Error::Changed,
            other => other,
        })?;
        if held != self.stamp || named.stamp != self.stamp {
            return Err(Error::Changed);
        }
        Ok(())
    }
}

#[derive(PartialEq, Eq)]
struct Stamp {
    volume: u64,
    index: u64,
    attributes: u32,
    links: u64,
    size: u64,
    created: i64,
    written: i64,
    changed: i64,
}

impl Stamp {
    fn read(file: &File, directory: bool) -> Result<Self> {
        if !typ(file).is_ok_and(|kind| kind.is_disk()) {
            return Err(Error::Refused);
        }
        let info = information(file).map_err(|_| Error::Refused)?;
        let mut basic = FILE_BASIC_INFO::default();
        // SAFETY: file is live and the output and size match FileBasicInfo.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileBasicInfo,
                (&raw mut basic).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        if ok == 0
            || info.file_index() == 0
            || basic.CreationTime == 0
            || basic.ChangeTime == 0
            || info.file_attributes() != u64::from(basic.FileAttributes)
            || basic.FileAttributes & (FILE_ATTRIBUTE_DEVICE | FILE_ATTRIBUTE_REPARSE_POINT) != 0
            || (basic.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
            || (!directory && info.number_of_links() != 1)
        {
            return Err(Error::Refused);
        }
        Ok(Self {
            volume: info.volume_serial_number(),
            index: info.file_index(),
            attributes: basic.FileAttributes,
            links: info.number_of_links(),
            size: info.file_size(),
            created: basic.CreationTime,
            written: basic.LastWriteTime,
            changed: basic.ChangeTime,
        })
    }
}
