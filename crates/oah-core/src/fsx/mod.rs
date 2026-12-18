// 파일 시스템 기본 동작: 원자적 쓰기와 되읽기, 파일별 짧은 잠금, 링크·정션 관리, 자기 쓰기 기록을 한곳에 둔다.
//! File-system primitives every OAH writer shares.
//!
//! * [`write_atomic`] replaces a file through a temporary sibling, flushes it to disk and reads it back;
//!   [`publish_new`] does the same for a file that must not exist yet and is never overwritten;
//!   [`publish_executable`] runs a caller's check on the temporary executable before it may replace the file.
//! * `validate_private_copy` runs a caller's check on a private copy of executable bytes in a new folder of
//!   its own inside the operating system's per-user location, never under `OAH_HOME` (CONTRACTS C7).
//! * [`FileLock`] is the short per-file writer lock on `<file>.lock`. Readers never lock.
//! * [`links`] creates, inspects and removes managed links: symlinks, Windows directory junctions and the copy
//!   fallback.
//! * [`SelfWrites`] remembers OAH's own verified writes so a later watcher can tell them from external edits.
//!
//! [`skill_publish`] owns project skill acquisitions and reports transaction failures through its
//! [`skill_publish::PublishError`]. The other primitives return [`FsxError`].

mod atomic;
mod error;
mod identity;
pub(crate) use identity::rename_new;
pub mod links;
mod lock;
mod ownership;
pub mod scratch;
mod selfwrite;
pub mod skill_publish;
mod staging;
mod validation;
#[cfg(windows)]
pub(crate) mod windows_handle;
#[cfg(windows)]
pub(crate) mod windows_path;

#[cfg(unix)]
pub(crate) use atomic::Access;
#[cfg(windows)]
pub(crate) use atomic::FileIdentity;
pub(crate) use atomic::file_identity;
#[cfg(unix)]
pub(crate) use atomic::{
    open_regular_at, publish_new_private_at_dir, write_atomic_preserving_access_at_dir,
};
#[cfg(not(unix))]
pub(crate) use atomic::{
    publish_new_private_checked, write_atomic_preserving_access_checked,
};
pub(crate) use atomic::{
    CheckedStage, ObservedFile, RegularOpenError, check_preservable_access, open_regular,
    open_regular_file, read_regular_optional, regular_file_metadata,
    write_atomic_preserving_access, write_private_atomic, write_private_atomic_until,
};
pub use atomic::{
    Fingerprint, WriteReceipt, publish_executable, publish_new, read_optional, write_atomic,
};
pub use error::{FsxError, FsxErrorKind};
pub use lock::{FileLock, LockOptions};
pub use selfwrite::{SelfWriteMatch, SelfWrites};
#[cfg(target_os = "macos")]
pub(crate) use validation::open_state_directory;
pub(crate) use validation::validate_private_copy;
#[cfg(windows)]
pub(crate) use validation::{create_private_directory_at, open_or_create_private_lock_at};
#[cfg(all(test, windows))]
pub(crate) use validation::{create_test_private_directory, create_test_private_file};
#[cfg(windows)]
pub(crate) use validation::{current_user_sid, process_uses_current_user};
