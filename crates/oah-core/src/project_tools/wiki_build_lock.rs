use std::fs::File;
use std::io;

use super::wiki_state_acquisition::{BuildIndex, Error as StateError};

#[derive(Debug)]
pub(super) enum Error {
    /// The released `OAH_WIKI_INDEX_BUSY` refusal.
    Busy,
    State(StateError),
    Io(io::Error),
}

pub(super) struct Guard<'a> {
    file: File,
    index: BuildIndex<'a>,
}

impl Guard<'_> {
    pub(super) fn check(&self) -> Result<(), Error> {
        self.checked_index().map(|_| ()).map_err(Error::State)
    }

    pub(super) fn checked_index(&self) -> Result<&BuildIndex<'_>, StateError> {
        self.index.check(&self.file)?;
        Ok(&self.index)
    }
}

/// `index_id` comes from the verified canonical worktree, and `state` from
/// wiki state root authentication. Build uses a zero wait in the release, so
/// try once. The persistent name coordinates all opens of the same file.
pub(super) fn acquire<'a>(state: &'a File, index_id: &'a str) -> Result<Guard<'a>, Error> {
    let index = BuildIndex::open(state, index_id).map_err(Error::State)?;
    let file = index.open_lock().map_err(Error::Io)?;
    index.check(&file).map_err(Error::State)?;
    if !try_lock(&file).map_err(Error::Io)? {
        return Err(Error::Busy);
    }
    let guard = Guard { file, index };
    guard.check()?;
    Ok(guard)
}

#[cfg(unix)]
fn try_lock(file: &File) -> io::Result<bool> {
    use rustix::fs::{FlockOperation, flock};
    use rustix::io::Errno;

    match flock(file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(true),
        Err(Errno::AGAIN | Errno::ACCESS) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

#[cfg(unix)]
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        use rustix::fs::{FlockOperation, flock};

        // Explicitly unlock the open file description before closing so a concurrently
        // forked child holding a transient O_CLOEXEC duplicate cannot keep flock alive.
        let _ = flock(&self.file, FlockOperation::Unlock);
    }
}

#[cfg(windows)]
fn try_lock(file: &File) -> io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
    use windows_sys::Win32::Storage::FileSystem::LockFile;

    // SAFETY: the live synchronous handle locks byte zero, as in msvcrt.locking.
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

#[cfg(windows)]
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::UnlockFile;

        // SAFETY: only a successfully acquired handle is put in a Guard.
        unsafe { UnlockFile(self.file.as_raw_handle(), 0, 0, 1, 0) };
    }
}

#[cfg(test)]
mod tests;
