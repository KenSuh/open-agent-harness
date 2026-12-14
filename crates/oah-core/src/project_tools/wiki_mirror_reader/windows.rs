//! Windows fixtures use `ProjectRoot::folder` on fixed local NTFS. Its protected
//! home-metadata policy excludes the session home's `.oah/state`. Authenticated
//! generation lookup must supply a pinned folder from a read-only trusted-state
//! API with the appropriate ownership and ACL checks before production use.
//!
//! `Folder::read` holds the ancestor chain and checks the opened leaf, including
//! its volume and link count. The canonical lowercase name uses native case
//! resolution, so its spelling on disk can differ on case-insensitive NTFS.
//! Writers can still change the bytes. Only the shared digest check accepts them.

use std::io::ErrorKind;

pub(super) use oah_core::fsx::skill_publish::Folder as Directory;
use oah_core::fsx::skill_publish::{Content, PublishError};

use super::{ReadError, check_id, read_limit};

pub(super) fn read_note(
    directory: &Directory,
    id: &str,
    max_file_bytes: u64,
    remaining: &mut u64,
) -> Result<Vec<u8>, ReadError> {
    check_id(id)?;
    let (limit, exceeded) = read_limit(max_file_bytes, *remaining);
    match directory.read(&format!("{id}.md"), limit) {
        Ok(Content::Bytes(bytes)) => {
            *remaining -= bytes.len() as u64;
            Ok(bytes)
        }
        Ok(Content::TooLarge) => Err(exceeded),
        Err(PublishError::Io(err)) => Err(match err.kind() {
            ErrorKind::NotFound => ReadError::Missing,
            ErrorKind::IsADirectory => ReadError::UnsafeFile,
            // Windows can deny the open before a directory handle exists to inspect.
            kind => ReadError::Io(kind),
        }),
        Err(PublishError::UnsafePath | PublishError::Unsupported) => Err(ReadError::UnsafeFile),
        Err(_) => Err(ReadError::Io(ErrorKind::Other)),
    }
}
