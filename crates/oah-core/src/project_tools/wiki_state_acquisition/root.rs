//! Read the selected Desktop worktree's saved index. Only the session supplies
//! paths. Neither the project configuration nor its shared Git state selects a root.

use std::fs::File;
use std::path::{Component, Path, PathBuf};

use crate::app::{ProjectPin, Session};
use crate::fsx::skill_publish::Folder;
use crate::paths::{self, ProjectKind};

use super::wiki_active_generation::select_records;
pub use super::wiki_state_acquisition::{Error, Generation, State};
use super::wiki_state_acquisition::{RECORD_LIMIT, decode_for_status};
use super::wiki_state_decode::decode_state_record;

#[path = "index_location.rs"]
mod location;
pub(super) use location::Location;
use location::LocationError;

type Record = serde_json::Map<String, serde_json::Value>;

impl State {
    /// Project only stored pointer fields on request. This does not establish
    /// freshness or manifest integrity. Acquisition itself keeps pending bytes opaque.
    pub fn record_views(&self) -> Result<(Option<Record>, Option<Record>), Error> {
        let decode = |record: &Option<Vec<u8>>| {
            record
                .as_deref()
                .map(|bytes| decode_state_record(bytes, RECORD_LIMIT))
                .transpose()
                .map_err(|_| Error::Refused)
        };
        let current = decode(&self.current)?;
        let pending = decode(&self.pending)?;
        let records = select_records(current.as_ref(), pending.as_ref(), |_| {
            self.generation.is_some()
        });
        Ok((records.active_view(), records.pending_view()))
    }
}

/// Read through the original project pin and a newly authenticated state handle.
/// The request ID is only a selection guard. It is never used as a path component.
pub fn read(session: &Session, project_id: &str) -> Result<State, Error> {
    read_selected(session, project_id, false)
}

impl State {
    pub(super) fn status_records(
        &self,
    ) -> Result<(Option<serde_json::Value>, Option<serde_json::Value>), Error> {
        let decode = |record: &Option<Vec<u8>>| {
            record
                .as_deref()
                .map(decode_for_status)
                .transpose()
                .map(Option::flatten)
        };
        Ok((decode(&self.current)?, decode(&self.pending)?))
    }
}

pub(super) fn read_for_status(session: &Session, project_id: &str) -> Result<State, Error> {
    read_selected(session, project_id, true)
}

fn read_selected(session: &Session, project_id: &str, describe: bool) -> Result<State, Error> {
    Location::for_read(session, project_id)
        .and_then(|location| location.read(describe))
        .map_err(LocationError::into_state)
}

pub(super) fn with_selected_state<T, E: From<Error>>(
    session: &Session,
    project_id: &str,
    run: impl FnOnce(&Path, &File, &str) -> Result<T, E>,
) -> Result<T, E> {
    let location = Location::for_read(session, project_id).map_err(LocationError::into_state)?;
    let result = run(
        &location.state_path(),
        location.state(),
        location.index_id(),
    );
    location.check().map_err(LocationError::into_state)?;
    result
}

struct Selected<'a> {
    session: &'a Session,
    held: ProjectPin,
    folder: Folder,
    released_id: String,
}

impl Selected<'_> {
    fn check(&self) -> Result<(), Error> {
        check_selection(self.session, &self.held, &self.folder)
    }
}

fn check_selection(session: &Session, held: &ProjectPin, folder: &Folder) -> Result<(), Error> {
    if !session.holds_selection(held.selection, &held.project_id) || folder.check().is_err() {
        return Err(Error::Changed);
    }
    git_marker(&held.root).map(drop)
}

fn select<'a>(session: &'a Session, project_id: &str) -> Result<Selected<'a>, Error> {
    let held = session.project_pin().ok_or(Error::Refused)?;
    if held.project_id != project_id {
        return Err(Error::Changed);
    }
    let opened = session.project().ok_or(Error::Changed)?;
    if !matches!(opened.project.kind, ProjectKind::Git { .. }) {
        return Err(Error::Refused);
    }
    let pin = held.pin.as_ref().map_err(|_| Error::Refused)?;
    let folder = pin.folder().map_err(|_| Error::Changed)?;
    check_selection(session, &held, &folder)?;
    let canonical = paths::canonical_folder(&held.root).map_err(|_| Error::Changed)?;
    let selected_id = paths::folder_id(&canonical);
    if selected_id != held.project_id {
        return Err(Error::Changed);
    }
    #[cfg(windows)]
    let selected_id = released_id(&held.root, &canonical);
    Ok(Selected {
        session,
        held,
        folder,
        released_id: selected_id,
    })
}

fn user_state_path(session: &Session) -> Result<PathBuf, Error> {
    #[cfg(windows)]
    if let Some(raw) = session.env().var("OAH_HOME").map(Path::new)
        && (raw.components().any(|c| c == Component::ParentDir)
            || (!raw.is_absolute()
                && matches!(
                    raw.components().next(),
                    Some(Component::Prefix(_) | Component::RootDir)
                )))
    {
        return Err(Error::Refused);
    }
    let root = paths::user_state_dir(session.env()).map_err(|_| Error::Refused)?;
    if !root.is_absolute() || root.components().any(|c| c == Component::ParentDir) {
        return Err(Error::Refused);
    }
    Ok(root)
}

pub(super) fn git_marker(root: &Path) -> Result<std::fs::Metadata, Error> {
    let marker = root
        .join(".git")
        .symlink_metadata()
        .map_err(|_| Error::Changed)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if marker.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(Error::Refused);
        }
    }
    if !marker.is_dir() && !marker.is_file() {
        return Err(Error::Changed);
    }
    Ok(marker)
}

#[cfg(target_os = "macos")]
pub(super) fn open_state(root: &Path) -> Result<File, Error> {
    crate::fsx::open_state_directory(root).map_err(|err| {
        if err
            .io_error()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            Error::Missing
        } else {
            Error::Refused
        }
    })
}

#[cfg(windows)]
pub(super) use super::wiki_state_acquisition::open_state;
#[cfg(windows)]
use super::wiki_state_acquisition::open_state_ancestor;
#[cfg(windows)]
use super::wiki_state_acquisition::released_id;

#[cfg(target_os = "macos")]
use self::open_state as open_state_ancestor;
