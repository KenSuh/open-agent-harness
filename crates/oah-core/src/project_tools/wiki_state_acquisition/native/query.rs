use std::fs::{File, TryLockError};
use std::thread;
use std::time::{Duration, Instant};

use oah_core::tasks::CancelToken;

use super::native::{Error, State, StatePolicy, acquire_from_owned_state, open_index};
use super::platform::{Pin, check_lock, check_root, open_lock};

const LOCK_NAME: &str = "query.lock";
const WAIT: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(50);

pub(crate) enum LockError {
    Busy,
    Cancelled,
    State,
}

pub(crate) struct QueryLock<'a> {
    root: &'a File,
    indexes: Pin,
    index_id: &'a str,
    index: Pin,
    file: File,
}

impl<'a> QueryLock<'a> {
    pub(crate) fn acquire(
        root: &'a File,
        index_id: &'a str,
        cancel: &CancelToken,
    ) -> Result<Self, LockError> {
        if cancel.is_cancelled() {
            return Err(LockError::Cancelled);
        }
        let (indexes, index) =
            open_index(root, index_id, StatePolicy::OwnedAncestor, Pin::directory)
                .map_err(|_| LockError::State)?;
        let file = open_lock(&index.file, LOCK_NAME).map_err(|_| LockError::State)?;
        let guard = Self {
            root,
            indexes,
            index_id,
            index,
            file,
        };
        let deadline = Instant::now() + WAIT;
        loop {
            if cancel.is_cancelled() {
                return Err(LockError::Cancelled);
            }
            guard.check().map_err(|_| LockError::State)?;
            // flock on macOS. The Windows range includes byte zero, where
            // released msvcrt.locking callers take their exclusive lock.
            match guard.file.try_lock() {
                Ok(()) => {
                    guard.check().map_err(|_| LockError::State)?;
                    return Ok(guard);
                }
                Err(TryLockError::WouldBlock) => {
                    let wait = deadline.saturating_duration_since(Instant::now());
                    if wait.is_zero() {
                        return Err(LockError::Busy);
                    }
                    thread::sleep(POLL.min(wait));
                }
                Err(TryLockError::Error(_)) => return Err(LockError::State),
            }
        }
    }

    pub(crate) fn read(&self) -> Result<State, Error> {
        self.check()?;
        let state = acquire_from_owned_state(self.root, self.index_id)?.handoff()?;
        self.check()?;
        Ok(state)
    }

    pub(crate) fn check(&self) -> Result<(), Error> {
        check_root(self.root, StatePolicy::OwnedAncestor)?;
        self.indexes
            .check_directory_identity(self.root, "wiki-index")?;
        self.index
            .check_directory_identity(&self.indexes.file, self.index_id)?;
        check_lock(&self.index.file, LOCK_NAME, &self.file)
    }
}
