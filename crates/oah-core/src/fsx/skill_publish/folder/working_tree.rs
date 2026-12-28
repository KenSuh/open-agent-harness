use std::ffi::OsStr;
use std::path::{Component, Path};

use super::{Content, Folder, PublishError, Result};

pub(super) fn component(name: &str) -> Result<()> {
    if name.contains('\0')
        || !Path::new(name)
            .components()
            .eq([Component::Normal(OsStr::new(name))])
    {
        return Err(PublishError::UnsafePath);
    }
    #[cfg(windows)]
    if !windows_leaf(name) {
        return Err(PublishError::UnsafePath);
    }
    Ok(())
}

#[cfg(windows)]
fn windows_leaf(name: &str) -> bool {
    if name.ends_with(['.', ' ']) || name.contains(['<', '>', ':', '"', '|', '?', '*', '\0']) {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|unit| {
            matches!(
                unit,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    !device
}

impl Folder {
    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn open_working_file(&self, name: &str) -> Result<std::fs::File> {
        self.check()?;
        match self.working_entry_type(name)? {
            Some(super::EntryType::File) => {}
            None => return Err(std::io::Error::from(std::io::ErrorKind::NotFound).into()),
            _ => return Err(PublishError::UnsafePath),
        }
        let file = self.dir.regular(name, super::FileAccess::ReadShared)?;
        self.check()?;
        Ok(file)
    }

    pub(crate) fn working_folder(&self, name: &str) -> Result<Self> {
        component(name)?;
        Ok(Self {
            dir: self.dir.child(name)?,
        })
    }

    pub(crate) fn link_targets_directory(&self, name: &str) -> Result<bool> {
        component(name)?;
        self.check()?;
        // Match glob's directory predicate only. Never open the target or
        // descend through it, even when its metadata says it is a folder.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let result = {
            use rustix::fs::{AtFlags, FileType, statat};
            use rustix::io::Errno;
            match statat(self.dir.file(), name, AtFlags::empty()) {
                Ok(stat) => FileType::from_raw_mode(stat.st_mode) == FileType::Directory,
                Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => false,
                Err(err) => return Err(std::io::Error::from(err).into()),
            }
        };
        #[cfg(windows)]
        let result = {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
            self.dir
                .path()
                .join(name)
                .symlink_metadata()?
                .file_attributes()
                & FILE_ATTRIBUTE_DIRECTORY
                != 0
        };
        self.check()?;
        Ok(result)
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn working_file_size(&self, name: &str) -> Option<u64> {
        component(name).ok()?;
        #[cfg(target_os = "macos")]
        {
            use rustix::fs::{AtFlags, FileType, statat};

            let stat = statat(self.dir.file(), name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
            if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
                return None;
            }
            u64::try_from(stat.st_size).ok()
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

            let meta = self.dir.path().join(name).symlink_metadata().ok()?;
            (meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
                .then_some(meta.len())
        }
    }

    pub(crate) fn read_working_file(&self, name: &str, limit: u64) -> Result<Content> {
        component(name)?;
        self.check()?;
        let data = self.read_regular(name, limit)?;
        self.check()?;
        Ok(data)
    }

    /// Verify a working-tree file is a safe regular file (no symlink/hardlink/cross-volume bypass)
    /// without reading its contents.
    pub(crate) fn check_working_file(&self, name: &str) -> Result<()> {
        component(name)?;
        self.check()?;
        let _file = self.dir.regular(name, super::FileAccess::ReadShared)?;
        self.check()?;
        Ok(())
    }

    /// Stream-hash a regular working-tree file with SHA-256 without buffering the full file in RAM.
    /// Returns `Ok(None)` if the file exceeds `limit` bytes.
    pub(crate) fn sha256_working_file(&self, name: &str, limit: u64) -> Result<Option<String>> {
        use sha2::{Digest, Sha256};
        use std::io::Read;

        component(name)?;
        self.check()?;
        let mut file = self.dir.regular(name, super::FileAccess::ReadShared)?;
        if file.metadata()?.len() > limit {
            self.check()?;
            return Ok(None);
        }
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut read_total: u64 = 0;
        loop {
            let n = match file.read(&mut buf) {
                Ok(n) => n,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err.into()),
            };
            if n == 0 {
                break;
            }
            read_total = read_total.saturating_add(n as u64);
            if read_total > limit {
                self.check()?;
                return Ok(None);
            }
            hasher.update(&buf[..n]);
        }
        self.check()?;
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(digest.len() * 2);
        for byte in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{byte:02x}");
        }
        Ok(Some(hex))
    }
}

#[cfg(target_os = "macos")]
mod checked_read {
    use std::fs::File;
    use std::io::{self, Read};

    use rustix::fs::{AtFlags, FileType, Stat, fstat, statat};

    use super::{Folder, PublishError, Result};
    use crate::fsx::skill_publish::EntryKind;

    pub(crate) struct CheckedRead<'a> {
        folder: &'a Folder,
        name: &'a str,
        file: File,
        stamp: Stat,
        pub(crate) bytes: Vec<u8>,
    }

    impl Folder {
        pub(crate) fn read_checked<'a>(
            &'a self,
            name: &'a str,
            limit: usize,
        ) -> Result<CheckedRead<'a>> {
            check_name(self, name, EntryKind::File)?;
            let mut file = self.open_working_file(name)?;
            let stamp = fstat(&file).map_err(io::Error::from)?;
            let size = usize::try_from(stamp.st_size).map_err(|_| PublishError::UnsafePath)?;
            if !plain(&stamp) || size > limit {
                return Err(PublishError::UnsafePath);
            }
            let mut bytes = Vec::new();
            (&mut file)
                .take((size as u64).saturating_add(1))
                .read_to_end(&mut bytes)?;
            if bytes.len() != size {
                return Err(PublishError::Changed);
            }
            Ok(CheckedRead {
                folder: self,
                name,
                file,
                stamp,
                bytes,
            })
        }

        pub(crate) fn check_directory_name(&self, name: &str) -> Result<()> {
            check_name(self, name, EntryKind::Folder)
        }
    }

    impl CheckedRead<'_> {
        pub(crate) fn check(&self) -> Result<()> {
            check_name(self.folder, self.name, EntryKind::File)?;
            let named = statat(self.folder.handle(), self.name, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(io::Error::from)?;
            let held = fstat(&self.file).map_err(io::Error::from)?;
            if !same(&self.stamp, &held) || !same(&self.stamp, &named) {
                return Err(PublishError::Changed);
            }
            self.folder.check()
        }
    }

    fn check_name(folder: &Folder, name: &str, kind: EntryKind) -> Result<()> {
        match folder.lookup(name)? {
            Some(entry) if entry.name == name && entry.kind == kind => Ok(()),
            Some(_) => Err(PublishError::UnsafePath),
            None => Err(io::Error::from(io::ErrorKind::NotFound).into()),
        }
    }

    fn plain(stat: &Stat) -> bool {
        FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile && stat.st_nlink == 1
    }

    fn same(a: &Stat, b: &Stat) -> bool {
        plain(b)
            && a.st_dev == b.st_dev
            && a.st_ino == b.st_ino
            && a.st_mode == b.st_mode
            && a.st_size == b.st_size
            && a.st_mtime == b.st_mtime
            && a.st_mtime_nsec == b.st_mtime_nsec
            && a.st_ctime == b.st_ctime
            && a.st_ctime_nsec == b.st_ctime_nsec
    }
}
