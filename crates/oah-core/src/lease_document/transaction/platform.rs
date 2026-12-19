//! The Python state lock is a permanent name. Only the OS lock has a lifetime.

use std::ffi::OsStr;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::path::Path;
use std::time::Instant;

use oah_core::fsx::LockOptions;

use super::Error;

#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
#[cfg(windows)]
use std::os::windows::{
    fs::{MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
    LockFile, UnlockFile,
};

fn ordinary(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return false;
    }
    !metadata.is_symlink()
}

pub(super) fn check_directory(dir: &Path) -> io::Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() && ordinary(&meta) => Ok(()),
        Ok(_) => Err(io::Error::other("expected an ordinary lease directory")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub(super) fn provision_directory(dir: &Path, common_dir: &Path) -> io::Result<()> {
    check_directory(dir)?;
    fs::create_dir_all(dir)?;
    // Sync up to the known Git directory, or to the root for an override outside it.
    // Another writer can see an entry between mkdir and fsync, so sync existing parents too.
    if cfg!(unix) {
        for parent in dir.ancestors().skip(1) {
            File::open(parent)?.sync_all()?;
            if parent == common_dir {
                break;
            }
        }
    }
    Ok(())
}

/// Refuse redirected state, including aliases of a file we might append to or lock.
pub(crate) fn regular(path: &Path, options: &mut OpenOptions) -> io::Result<File> {
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        options.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    #[cfg(windows)]
    options
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    let file = options.open(path)?;
    let meta = file.metadata()?;
    #[cfg(unix)]
    let single = meta.nlink() == 1;
    #[cfg(windows)]
    let single = {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the open file outlives the call and info is a writable Win32 output.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        info.nNumberOfLinks == 1
    };
    if !meta.is_file() || !ordinary(&meta) || !single {
        return Err(io::Error::other("expected a single regular state file"));
    }
    Ok(file)
}

pub(super) fn open_events(path: &Path) -> io::Result<File> {
    let mut open = OpenOptions::new();
    open.read(true).write(true).create(true).truncate(false);
    // On Windows append mode strips FILE_WRITE_DATA even with write(true).
    // FlushFileBuffers requires GENERIC_WRITE. The lock covers the seek to EOF.
    #[cfg(unix)]
    open.append(true);
    regular(path, &mut open)
}

pub(crate) struct Guard {
    lock: File,
    directory: File,
}

impl Guard {
    pub(super) fn acquire(dir: &Path, options: LockOptions) -> Result<Self, Error> {
        Self::acquire_named(dir, OsStr::new(".lock"), options)
    }

    pub(crate) fn acquire_named(
        dir: &Path,
        name: &OsStr,
        options: LockOptions,
    ) -> Result<Self, Error> {
        Self::acquire_file(dir, name, options, true)
    }

    pub(crate) fn acquire_existing(
        dir: &Path,
        name: &OsStr,
        options: LockOptions,
    ) -> Result<Self, Error> {
        Self::acquire_file(dir, name, options, false)
    }

    fn acquire_file(
        dir: &Path,
        name: &OsStr,
        options: LockOptions,
        create: bool,
    ) -> Result<Self, Error> {
        debug_assert_eq!(Path::new(name).file_name(), Some(name));
        check_directory(dir).map_err(Error::StateRoot)?;
        let mut folder = OpenOptions::new();
        folder.read(true);
        #[cfg(unix)]
        {
            use rustix::fs::OFlags;
            folder.custom_flags((OFlags::DIRECTORY | OFlags::NOFOLLOW).bits() as i32);
        }
        #[cfg(windows)]
        folder
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        let directory = folder.open(dir).map_err(Error::StateRoot)?;
        let mut open = OpenOptions::new();
        open.read(true).write(true).create(create).truncate(false);
        #[cfg(unix)]
        open.mode(0o600);
        let lock = regular(&dir.join(name), &mut open)?;
        let start = Instant::now();
        while !try_lock(&lock)? {
            let remaining = options.wait.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return Err(Error::Timeout);
            }
            std::thread::sleep(options.poll.min(remaining));
        }
        let guard = Self { lock, directory };
        guard.verify_named(dir, name)?;
        Ok(guard)
    }

    pub(super) fn verify(&self, dir: &Path) -> io::Result<()> {
        self.verify_named(dir, OsStr::new(".lock"))
    }

    pub(crate) fn verify_named(&self, dir: &Path, name: &OsStr) -> io::Result<()> {
        #[cfg(unix)]
        for (file, name) in [
            (&self.directory, dir.to_owned()),
            (&self.lock, dir.join(name)),
        ] {
            let held = file.metadata()?;
            let named = fs::symlink_metadata(name)?;
            if (held.dev(), held.ino()) != (named.dev(), named.ino()) {
                return Err(io::Error::other("lease directory or lock changed"));
            }
        }
        #[cfg(windows)]
        {
            let _ = name;
            // Both handles deny delete sharing for the entire transaction.
            check_directory(dir)?;
            if !ordinary(&self.directory.metadata()?) {
                return Err(io::Error::other("lease directory is a reparse point"));
            }
        }
        Ok(())
    }

    pub(super) fn sync_directory(&self) -> io::Result<()> {
        // As in atomic._fsync_folder and fsx, Windows relies on the filesystem journal.
        #[cfg(unix)]
        self.directory.sync_all()?;
        Ok(())
    }
}

#[cfg(unix)]
fn try_lock(file: &File) -> io::Result<bool> {
    use rustix::fs::{FlockOperation, flock};
    use rustix::io::Errno;

    match flock(file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(true),
        Err(Errno::AGAIN | Errno::ACCESS) => Ok(false),
        #[cfg(target_os = "linux")]
        Err(Errno::DEADLOCK) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

#[cfg(windows)]
fn try_lock(file: &File) -> io::Result<bool> {
    use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;

    // SAFETY: synchronous open handle, exclusive nonblocking range [0, 1), as in msvcrt.locking.
    if unsafe { LockFile(file.as_raw_handle(), 0, 0, 1, 0) } != 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
        Ok(false)
    } else {
        Err(error)
    }
}

#[cfg(unix)]
impl Drop for Guard {
    fn drop(&mut self) {
        use rustix::fs::{FlockOperation, flock};

        // Explicitly unlock the open file description before closing so a concurrently
        // forked child holding a transient O_CLOEXEC duplicate cannot keep flock alive.
        let _ = flock(&self.lock, FlockOperation::Unlock);
    }
}

#[cfg(windows)]
impl Drop for Guard {
    fn drop(&mut self) {
        // SAFETY: this handle still owns exactly the byte locked by try_lock. Close follows.
        unsafe { UnlockFile(self.lock.as_raw_handle(), 0, 0, 1, 0) };
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn drop_releases_flock_even_when_a_duplicate_descriptor_outlives_guard() {
        let dir = tempfile::tempdir().unwrap();
        let zero_wait = LockOptions {
            wait: Duration::ZERO,
            poll: Duration::ZERO,
        };
        let guard = Guard::acquire_named(dir.path(), OsStr::new(".lock"), zero_wait).unwrap();
        // Models another thread's fork/posix_spawn transiently duplicating the open file
        // description before exec closes O_CLOEXEC descriptors.
        let inherited = guard.lock.try_clone().unwrap();
        drop(guard);
        let reacquired = Guard::acquire_named(dir.path(), OsStr::new(".lock"), zero_wait)
            .expect("explicit flock unlock on drop must release lock before duplicate fd closes");
        drop(reacquired);
        drop(inherited);
    }
}
