//! A checked private index takes precedence for its worktree once provisioned.
//! Its canonical ID lives under `OAH_HOME/state/wiki-native-v1/wiki-index`.

use std::ffi::OsStr;
use std::fmt;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use crate::app::Session;

use super::super::wiki_state_acquisition::{
    INDEX_FOLDER, IndexFolders, acquire_for_status, acquire_from_owned_state, check_private_state,
    io_error, open_private_directory, probe_released_index, same_directory,
};
use super::{Error, Selected, State, open_state, open_state_ancestor, select, user_state_path};

const REBUILD_ROOT: &str = "wiki-native-v1";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    Build,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LocationError {
    ApplicationState(Error),
    Index(Error),
    #[cfg(windows)]
    BlockedLegacy(Error),
}

impl LocationError {
    pub(super) fn into_state(self) -> Error {
        let error = match self {
            Self::ApplicationState(error) | Self::Index(error) => error,
            #[cfg(windows)]
            Self::BlockedLegacy(error) => error,
        };
        #[cfg(windows)]
        let error = error.reader_refusal();
        error
    }
}

impl fmt::Display for LocationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ApplicationState(Error::Changed) | Self::Index(Error::Changed) => {
                f.write_str("The selected Wiki location changed. Retry the action.")
            }
            Self::ApplicationState(_) => f.write_str(
                "Cannot use the Wiki state directory. Select a verified, writable OAH_HOME owned by your account.",
            ),
            #[cfg(windows)]
            Self::BlockedLegacy(_) => f.write_str(
                "The released Wiki index is inaccessible. Run Build to create a private index.",
            ),
            Self::Index(_) => f.write_str("Cannot check the selected Wiki index."),
        }
    }
}

impl std::error::Error for LocationError {}

pub(crate) struct Location<'a> {
    selected: Selected<'a>,
    application: File,
    application_path: PathBuf,
    rebuild: Option<File>,
    folders: IndexFolders,
}

impl<'a> Location<'a> {
    #[allow(dead_code, reason = "Desktop native Build dispatch is a separate lane")]
    pub(crate) fn for_build(session: &'a Session, project_id: &str) -> Result<Self, LocationError> {
        Self::select(session, project_id, Access::Build)
    }

    pub(crate) fn for_read(session: &'a Session, project_id: &str) -> Result<Self, LocationError> {
        Self::select(session, project_id, Access::Read)
    }

    fn select(
        session: &'a Session,
        project_id: &str,
        access: Access,
    ) -> Result<Self, LocationError> {
        let selected = select(session, project_id).map_err(LocationError::Index)?;
        let application_path = user_state_path(session).map_err(LocationError::ApplicationState)?;
        let application = application_state(&application_path, access).map_err(|error| {
            if error == Error::Missing && access == Access::Read {
                LocationError::Index(error)
            } else {
                LocationError::ApplicationState(error)
            }
        });
        selected.check().map_err(LocationError::Index)?;
        let application = application?;
        let folders = select_folders(&application, &selected, access);
        selected.check().map_err(LocationError::Index)?;
        let (folders, rebuild) = folders?;
        let location = Self {
            selected,
            application,
            application_path,
            rebuild,
            folders,
        };
        location.check()?;
        Ok(location)
    }

    pub(crate) fn state(&self) -> &File {
        self.rebuild.as_ref().unwrap_or(&self.application)
    }

    pub(crate) fn index_id(&self) -> &str {
        if self.rebuild.is_some() {
            &self.selected.held.project_id
        } else {
            &self.selected.released_id
        }
    }

    pub(crate) fn state_path(&self) -> PathBuf {
        if self.rebuild.is_some() {
            self.application_path.join(REBUILD_ROOT)
        } else {
            self.application_path.clone()
        }
    }

    #[cfg(test)]
    fn index_path(&self) -> PathBuf {
        self.state_path().join(INDEX_FOLDER).join(self.index_id())
    }

    pub(crate) fn check(&self) -> Result<(), LocationError> {
        let named = owned_state(&self.application_path)
            .map_err(Error::changed_if_missing)
            .map_err(LocationError::ApplicationState)?;
        same_directory(&self.application, &named).map_err(LocationError::ApplicationState)?;
        if let Some(rebuild) = &self.rebuild {
            let named = open_rebuild_root(&self.application)
                .map_err(Error::changed_if_missing)
                .map_err(LocationError::Index)?;
            same_directory(rebuild, &named).map_err(LocationError::Index)?;
        }
        self.folders
            .check(self.state(), self.index_id())
            .map_err(LocationError::Index)?;
        self.selected.check().map_err(LocationError::Index)
    }

    pub(crate) fn read(&self, describe: bool) -> Result<State, LocationError> {
        self.check()?;
        let acquire = if describe {
            acquire_for_status
        } else {
            acquire_from_owned_state
        };
        let result = acquire(self.state(), self.index_id()).and_then(|held| held.handoff());
        self.check()?;
        result.map_err(LocationError::Index)
    }
}

fn select_folders(
    application: &File,
    selected: &Selected<'_>,
    access: Access,
) -> Result<(IndexFolders, Option<File>), LocationError> {
    let id = &selected.held.project_id;
    let private = match open_rebuild_root(application) {
        Ok(root) => match IndexFolders::open(&root, id) {
            Ok(folders) => return Ok((folders, Some(root))),
            Err(Error::Missing) => Ok(root),
            Err(err) => return Err(LocationError::Index(err)),
        },
        Err(err @ (Error::Missing | Error::Refused)) => Err(err),
        Err(err) => return Err(LocationError::Index(err)),
    };

    #[cfg(target_os = "macos")]
    let legacy = if access == Access::Read {
        IndexFolders::open(application, &selected.released_id).map(|folders| (folders, false))
    } else {
        probe_released_index(application, &selected.released_id)
    };
    #[cfg(windows)]
    let legacy = probe_released_index(application, &selected.released_id);

    match legacy {
        Ok((_, true)) if access == Access::Build => rebuild_index(application, private, id),
        Ok((folders, _)) => Ok((folders, None)),
        Err(Error::Missing) if access == Access::Build => provision_index(
            application,
            &selected.released_id,
            LocationError::ApplicationState,
        )
        .map(|folders| (folders, None)),
        #[cfg(windows)]
        Err(error @ (Error::OwnedByAdministrators | Error::AccessDenied)) => {
            if access == Access::Build {
                rebuild_index(application, private, id)
            } else {
                match private {
                    Ok(_) | Err(Error::Missing) => Err(LocationError::BlockedLegacy(error)),
                    Err(err) => Err(LocationError::Index(err)),
                }
            }
        }
        Err(error) => Err(LocationError::Index(error)),
    }
}

fn open_rebuild_root(application: &File) -> Result<File, Error> {
    let root = open_private_directory(application, REBUILD_ROOT);
    #[cfg(windows)]
    let root = root.map_err(|error| match error {
        Error::OwnedByAdministrators => Error::Refused,
        other => other,
    });
    let root = root?;
    check_private_state(&root)?;
    Ok(root)
}

fn rebuild_index(
    application: &File,
    private: Result<File, Error>,
    id: &str,
) -> Result<(IndexFolders, Option<File>), LocationError> {
    let root = match private {
        Ok(root) => root,
        Err(Error::Missing) => {
            let root =
                ensure_private_child(application, REBUILD_ROOT, LocationError::ApplicationState)?;
            check_private_state(&root).map_err(LocationError::Index)?;
            root
        }
        Err(error) => return Err(LocationError::Index(error)),
    };
    let folders = provision_index(&root, id, LocationError::Index)?;
    Ok((folders, Some(root)))
}

fn owned_state(path: &Path) -> Result<File, Error> {
    let root = open_state(path)?;
    #[cfg(target_os = "macos")]
    super::super::wiki_state_acquisition::check_owned_state(&root)?;
    Ok(root)
}

fn application_state(path: &Path, access: Access) -> Result<File, Error> {
    match owned_state(path) {
        Err(Error::Missing) if access == Access::Build => {}
        result => return result,
    }
    let home = path.parent().ok_or(Error::Refused)?;
    let parent = match owned_state(home) {
        Err(Error::Missing) => {
            let ancestor = open_state_ancestor(home.parent().ok_or(Error::Refused)?)?;
            create_app_child(&ancestor, home, open_state_ancestor)?
        }
        result => result?,
    };
    create_app_child(&parent, path, owned_state)
}

fn create_app_child(
    parent: &File,
    path: &Path,
    open_parent: fn(&Path) -> Result<File, Error>,
) -> Result<File, Error> {
    let created = create_directory(parent, path.file_name().ok_or(Error::Refused)?)?;
    let named = owned_state(path).map_err(Error::changed_if_missing)?;
    let named_parent =
        open_parent(path.parent().ok_or(Error::Refused)?).map_err(Error::changed_if_missing)?;
    same_directory(parent, &named_parent)?;
    if let Some(created) = created {
        same_directory(&created, &named)?;
    }
    Ok(named)
}

#[cfg(test)]
#[path = "location_tests.rs"]
mod tests;

fn provision_index(
    root: &File,
    id: &str,
    creation_error: fn(Error) -> LocationError,
) -> Result<IndexFolders, LocationError> {
    let indexes = ensure_private_child(root, INDEX_FOLDER, creation_error)?;
    let index = ensure_private_child(&indexes, id, LocationError::Index)?;
    let folders = IndexFolders::open(root, id)
        .map_err(Error::changed_if_missing)
        .map_err(LocationError::Index)?;
    folders
        .confirm_created(&indexes, &index)
        .map_err(LocationError::Index)?;
    Ok(folders)
}

fn ensure_private_child(
    parent: &File,
    name: &str,
    creation_error: fn(Error) -> LocationError,
) -> Result<File, LocationError> {
    match open_private_directory(parent, name) {
        Err(Error::Missing) => {}
        result => return result.map_err(LocationError::Index),
    }
    let created = create_directory(parent, OsStr::new(name)).map_err(creation_error)?;
    let named = open_private_directory(parent, name)
        .map_err(Error::changed_if_missing)
        .map_err(LocationError::Index)?;
    if let Some(created) = created {
        same_directory(&created, &named).map_err(LocationError::Index)?;
    }
    Ok(named)
}

fn create_directory(parent: &File, name: &OsStr) -> Result<Option<File>, Error> {
    #[cfg(windows)]
    let created = crate::fsx::create_private_directory_at(parent, name).map(Some);
    #[cfg(target_os = "macos")]
    let created = rustix::fs::mkdirat(parent, name, rustix::fs::Mode::RWXU)
        .map(|()| None)
        .map_err(io::Error::from);
    match created {
        Ok(held) => Ok(held),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(None),
        Err(error) => Err(io_error(error)),
    }
}
