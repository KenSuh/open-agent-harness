use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::fsx::skill_publish::{FileRevision, Folder, PublishError};

use super::super::{Error, State, Worktree, child, regular_entry};
use super::{MAP_LIMIT, RefreshError};

const POLL: Duration = Duration::from_millis(50);

pub(in crate::project_tools) fn ensure_state<E>(
    worktree: &Worktree<'_>,
) -> Result<State, RefreshError<E>> {
    let mut state = worktree.state()?;
    if state.folder.is_some() {
        return Ok(state);
    }
    if state.path == worktree.common_path.join("oah") {
        state.folder = Some(ensure_child(&worktree.common, "oah")?);
    } else {
        let mut missing = Vec::new();
        for path in state.path.ancestors() {
            match Folder::open_checked(path) {
                Ok(mut folder) => {
                    for name in missing.into_iter().rev() {
                        folder = ensure_child(&folder, name)?;
                    }
                    state.folder = Some(folder);
                    break;
                }
                Err(PublishError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {
                    missing.push(
                        path.file_name()
                            .and_then(|name| name.to_str())
                            .ok_or(Error::UnsafeStore)?,
                    );
                }
                Err(err) => return Err(err.into()),
            }
        }
    }
    state.check(&worktree.state()?)?;
    if state.folder.is_none() {
        return Err(Error::UnsafeStore.into());
    }
    Ok(state)
}

pub(in crate::project_tools) fn ensure_child<E>(
    parent: &Folder,
    name: &str,
) -> Result<Folder, RefreshError<E>> {
    parent.check()?;
    if let Some(folder) = child(parent, name)? {
        return Ok(folder);
    }
    match parent.create_folder(name) {
        Ok(folder) => Ok(folder),
        Err(PublishError::Occupied) => child(parent, name)?.ok_or(Error::UnsafeStore.into()),
        Err(err) => Err(err.into()),
    }
}

pub(in crate::project_tools) fn map_revision<E>(
    maps: &Folder,
    name: &str,
) -> Result<Option<FileRevision>, RefreshError<E>> {
    if !regular_entry(maps, name)? {
        return Ok(None);
    }
    let mut file = open(maps, name, false).map_err(PublishError::from)?;
    check_named(maps, name, &file)?;
    if file.metadata().map_err(PublishError::from)?.len() > MAP_LIMIT as u64 {
        return Err(RefreshError::SavedMapTooLarge);
    }
    let mut bytes = Vec::new();
    file.by_ref()
        .take(MAP_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(PublishError::from)?;
    if bytes.len() > MAP_LIMIT {
        return Err(RefreshError::SavedMapTooLarge);
    }
    Ok(Some(FileRevision::from_file(&file, bytes)?))
}

pub(in crate::project_tools) struct Lock<'a> {
    folder: &'a Folder,
    name: &'a str,
    file: File,
}

impl<'a> Lock<'a> {
    pub(in crate::project_tools) fn acquire<E>(
        folder: &'a Folder,
        path: &Path,
        name: &'a str,
        wait: Duration,
        check: impl Fn() -> Result<(), RefreshError<E>>,
    ) -> Result<Self, RefreshError<E>> {
        check()?;
        folder.check()?;
        regular_entry(folder, name)?;
        let file = open(folder, name, true).map_err(PublishError::from)?;
        let start = Instant::now();
        loop {
            check()?;
            check_named(folder, name, &file)?;
            if try_lock(&file).map_err(PublishError::from)? {
                let lock = Self { folder, name, file };
                lock.check()?;
                return Ok(lock);
            }
            let left = wait.saturating_sub(start.elapsed());
            if left.is_zero() {
                return Err(RefreshError::LockTimeout {
                    path: path.join(name),
                    wait,
                });
            }
            std::thread::sleep(POLL.min(left));
        }
    }

    pub(in crate::project_tools) fn check(&self) -> Result<(), PublishError> {
        check_named(self.folder, self.name, &self.file)
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Drop for Lock<'_> {
    fn drop(&mut self) {
        use rustix::fs::{FlockOperation, flock};

        // Explicitly unlock the open file description before closing so a concurrently
        // forked child holding a transient O_CLOEXEC duplicate cannot keep flock alive.
        let _ = flock(&self.file, FlockOperation::Unlock);
    }
}

#[cfg(windows)]
impl Drop for Lock<'_> {
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::UnlockFile;

        // SAFETY: this handle still owns exactly the byte locked by try_lock. Close follows.
        unsafe { UnlockFile(self.file.as_raw_handle(), 0, 0, 1, 0) };
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn open(folder: &Folder, name: &str, create_lock: bool) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, openat};

    let access = if create_lock {
        OFlags::RDWR | OFlags::CREATE
    } else {
        OFlags::RDONLY
    };
    let flags = access | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK;
    Ok(openat(folder.handle(), name, flags, Mode::RUSR | Mode::WUSR)?.into())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn check_named(folder: &Folder, name: &str, file: &File) -> Result<(), PublishError> {
    use rustix::fs::{AtFlags, FileType, fstat, statat};

    folder.check()?;
    let held = fstat(file).map_err(io::Error::from)?;
    let named =
        statat(folder.handle(), name, AtFlags::SYMLINK_NOFOLLOW).map_err(io::Error::from)?;
    if FileType::from_raw_mode(named.st_mode) != FileType::RegularFile
        || named.st_nlink != 1
        || held.st_dev != named.st_dev
        || held.st_ino != named.st_ino
    {
        return Err(PublishError::UnsafePath);
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn try_lock(file: &File) -> io::Result<bool> {
    use rustix::fs::{FlockOperation, flock};
    use rustix::io::Errno;

    match flock(file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(true),
        Err(Errno::AGAIN | Errno::ACCESS) => Ok(false),
        Err(err) => Err(err.into()),
    }
}

#[cfg(windows)]
fn open(folder: &Folder, name: &str, create_lock: bool) -> io::Result<File> {
    use crate::fsx::{open_or_create_private_lock_at, windows_handle};
    use std::ffi::OsStr;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_GENERIC_READ, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    let name = OsStr::new(name);
    if create_lock {
        open_or_create_private_lock_at(folder.handle(), name)
    } else {
        windows_handle::open_child(
            folder.handle(),
            name,
            FILE_GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        )
        .map_err(windows_handle::ChildOpenError::into_io)
    }
}

#[cfg(windows)]
fn check_named(folder: &Folder, name: &str, file: &File) -> Result<(), PublishError> {
    use winapi_util::file::information;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    };

    folder.check()?;
    let held = information(file)?;
    let named = information(&open(folder, name, false)?)?;
    let forbidden =
        u64::from(FILE_ATTRIBUTE_DEVICE | FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT);
    if named.file_attributes() & forbidden != 0
        || named.number_of_links() != 1
        || held.volume_serial_number() != named.volume_serial_number()
        || held.file_index() == 0
        || held.file_index() != named.file_index()
    {
        return Err(PublishError::UnsafePath);
    }
    Ok(())
}

#[cfg(windows)]
fn try_lock(file: &File) -> io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
    use windows_sys::Win32::Storage::FileSystem::LockFile;

    // SAFETY: this synchronous handle stays live until the guard is dropped.
    if unsafe { LockFile(file.as_raw_handle(), 0, 0, 1, 0) } != 0 {
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
        Ok(false)
    } else {
        Err(err)
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;

    #[test]
    fn drop_releases_flock_even_when_a_duplicate_descriptor_outlives_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = crate::paths::canonical_folder(dir.path()).unwrap();
        let folder = Folder::open_checked(&path).unwrap();
        let lock = Lock::acquire::<()>(&folder, &path, ".lock", Duration::ZERO, || Ok(())).unwrap();
        let inherited = lock.file.try_clone().unwrap();
        drop(lock);
        let reacquired = Lock::acquire::<()>(&folder, &path, ".lock", Duration::ZERO, || Ok(()))
            .expect("explicit flock unlock on drop must release lock before duplicate fd closes");
        drop(reacquired);
        drop(inherited);
    }
}
