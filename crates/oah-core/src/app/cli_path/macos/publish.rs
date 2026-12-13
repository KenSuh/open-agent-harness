use super::link::{cleanup_error, remove_ours, still_at};
use super::profile::{ProfileFile, STANZA};
use super::{changed, same, staged_name};
use crate::fsx;
use rustix::fs::{self as rx, Mode, OFlags, RenameFlags};
use std::fs::{File, Metadata};
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;

// Darwin creates a sibling with the effective uid and its parent directory's
// gid. Setting the mode cannot restore either identity.
pub(super) struct StageOwner {
    uid: u32,
    gid: u32,
}

impl StageOwner {
    pub(super) fn in_dir(dir: &File) -> io::Result<Self> {
        Ok(Self {
            uid: rustix::process::geteuid().as_raw(),
            gid: dir.metadata()?.gid(),
        })
    }

    pub(super) fn matches(&self, file: &Metadata) -> bool {
        self.uid == file.uid() && self.gid == file.gid()
    }
}

pub(super) fn publish_profile(
    dir: &File,
    name: &str,
    before: Option<&ProfileFile>,
) -> io::Result<()> {
    let mut bytes = before.map(|old| old.bytes.clone()).unwrap_or_default();
    if !bytes.is_empty() && !bytes.ends_with(b"\n") {
        bytes.push(b'\n');
    }
    bytes.extend_from_slice(STANZA.as_bytes());
    let temp = staged_name();
    let flags = OFlags::RDWR | OFlags::EXCL | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let file = File::from(rx::openat(
        dir,
        temp.as_str(),
        flags,
        Mode::RUSR | Mode::WUSR,
    )?);
    let mut replacement = ProfileFile {
        metadata: file.metadata()?,
        file,
        bytes,
    };
    let id = replacement.metadata.ino();
    let mut landed = false;
    let mut written = false;
    let result = (|| {
        if let Some(old) = before {
            replacement
                .file
                .set_permissions(old.metadata.permissions())?;
            replacement.metadata = replacement.file.metadata()?;
            let owner = StageOwner::in_dir(dir)?;
            if !owner.matches(&old.metadata)
                || !owner.matches(&replacement.metadata)
                || old.metadata.mode() != replacement.metadata.mode()
            {
                return Err(changed());
            }
        }
        fsx::check_preservable_access(&replacement.file)?;
        replacement.file.write_all(&replacement.bytes)?;
        written = true;
        replacement.file.sync_all()?;
        #[cfg(test)]
        tests::interleave(&temp, tests::Point::Staged)?;
        if !replacement.at(dir, &temp)? || !original_at(dir, name, before)? {
            return Err(changed());
        }
        let flags = if before.is_some() {
            RenameFlags::EXCHANGE
        } else {
            RenameFlags::NOREPLACE
        };
        rx::renameat_with(dir, temp.as_str(), dir, name, flags)?;
        landed = true;
        #[cfg(test)]
        tests::interleave(&temp, tests::Point::Renamed)?;
        dir.sync_all()?;
        #[cfg(test)]
        tests::interleave(&temp, tests::Point::Synced)?;
        if !original_at(dir, &temp, before)? || !replacement.at(dir, name)? {
            return Err(changed());
        }
        if let Some(old) = before {
            remove_ours(dir, &temp, old.metadata.ino())?;
        }
        Ok(())
    })();
    result.map_err(|first| {
        let cleanup = (|| {
            if landed {
                if !original_at(dir, &temp, before)? || !replacement.at(dir, name)? {
                    return Ok(());
                }
                if before.is_none() {
                    return remove_ours(dir, name, id);
                }
                rx::renameat_with(dir, temp.as_str(), dir, name, RenameFlags::EXCHANGE)?;
            }
            if (written && replacement.at(dir, &temp)?) || (!written && still_at(dir, &temp, id)?) {
                remove_ours(dir, &temp, id)?;
            }
            Ok(())
        })();
        cleanup_error(first, cleanup)
    })
}

impl ProfileFile {
    fn at(&self, dir: &File, name: &str) -> io::Result<bool> {
        let meta = self.file.metadata()?;
        if meta.nlink() != 1 || !same(&meta, &self.metadata) || !contents(&self.file, &self.bytes)?
        {
            return Ok(false);
        }
        fsx::check_preservable_access(&self.file)?;
        still_at(dir, name, self.metadata.ino())
    }
}

fn original_at(dir: &File, name: &str, original: Option<&ProfileFile>) -> io::Result<bool> {
    match original {
        Some(old) => old.at(dir, name),
        None => Ok(true),
    }
}

fn contents(file: &File, expected: &[u8]) -> io::Result<bool> {
    use std::os::unix::fs::FileExt;
    if file.metadata()?.len() != expected.len() as u64 {
        return Ok(false);
    }
    let mut bytes = vec![0; expected.len()];
    file.read_exact_at(&mut bytes, 0)?;
    Ok(bytes == expected)
}

#[cfg(test)]
mod tests;
