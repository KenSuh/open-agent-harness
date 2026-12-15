use std::ffi::OsStr;
use std::path::{Component, Path};

use super::{Content, Folder, PublishError, Result};

fn component(name: &str) -> Result<()> {
    if !Path::new(name)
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
    pub(crate) fn working_folder(&self, name: &str) -> Result<Self> {
        component(name)?;
        Ok(Self {
            dir: self.dir.child(name)?,
        })
    }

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
                .then(|| meta.len())
        }
    }

    pub(crate) fn read_working_file(&self, name: &str, limit: u64) -> Result<Content> {
        component(name)?;
        self.check()?;
        let data = self.read_regular(name, limit)?;
        self.check()?;
        Ok(data)
    }
}
