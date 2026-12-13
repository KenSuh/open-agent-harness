use super::{changed, staged_name};
use rustix::fs::{self as rx, AtFlags, RenameFlags};
use std::fs::File;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

fn identity(dir: &File, name: &str) -> io::Result<u64> {
    Ok(rx::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?.st_ino)
}

pub(super) fn still_at(dir: &File, name: &str, inode: u64) -> io::Result<bool> {
    match identity(dir, name) {
        Ok(current) => Ok(current == inode),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

pub(super) fn remove_ours(dir: &File, name: &str, inode: u64) -> io::Result<()> {
    if !still_at(dir, name, inode)? {
        return Err(changed());
    }
    rx::unlinkat(dir, name, AtFlags::empty())?;
    dir.sync_all()
}

pub(super) fn link_matches(dir: &File, name: &str, target: &Path) -> io::Result<bool> {
    Ok(rx::readlinkat(dir, name, Vec::new())?.as_bytes() == target.as_os_str().as_bytes())
}

pub(super) fn create_link(dir: &File, target: &Path) -> io::Result<u64> {
    let temp = staged_name();
    rx::symlinkat(target, dir, temp.as_str())?;
    let id = identity(dir, &temp)?;
    let mut name = temp.as_str();
    let result = (|| {
        if !link_matches(dir, name, target)? || !still_at(dir, name, id)? {
            return Err(changed());
        }
        rx::renameat_with(dir, name, dir, "oah", RenameFlags::NOREPLACE)?;
        name = "oah";
        dir.sync_all()?;
        if identity(dir, name)? != id || !link_matches(dir, name, target)? {
            return Err(changed());
        }
        Ok(id)
    })();
    result.map_err(|first| {
        let cleanup = still_at(dir, name, id).and_then(|ours| {
            if ours && link_matches(dir, name, target)? {
                remove_ours(dir, name, id)
            } else {
                Ok(())
            }
        });
        cleanup_error(first, cleanup)
    })
}

pub(super) fn cleanup_error(first: io::Error, cleanup: io::Result<()>) -> io::Error {
    match cleanup {
        Ok(()) => first,
        Err(other) => io::Error::new(first.kind(), format!("{first}, cleanup failed: {other}")),
    }
}
