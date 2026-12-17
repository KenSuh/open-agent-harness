//! Read and publish the released worktree map through the session's selection.

use crate::app::Session;
use crate::error::{Coded, codes};
use crate::fsx::Fingerprint;
use crate::fsx::skill_publish::{Content, EntryKind, Folder, PublishError};
use crate::paths::{self, ProjectKind};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

mod refresh;
pub(super) use refresh::files::{Lock, ensure_child, ensure_state, map_revision};
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub(super) use refresh::refresh_worktree;
pub use refresh::{Prior, RefreshAction, RefreshError, RefreshResult, refresh, refresh_map};

pub const MAP_LIMIT: usize = 64 << 20;
const POINTER_LIMIT: u64 = 4096;
const STATE_ENV: &str = "OAH_STATE_DIR";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    NoProject,
    ProjectChanged,
    RootInvalid,
    GitLayout,
    RootMismatch,
    UnsafeStore,
    Io,
}

impl Coded for Error {
    fn code(&self) -> &'static str {
        match self {
            Self::NoProject => codes::PROJECT_NOT_OPEN,
            Self::ProjectChanged => codes::PROJECT_CHANGED,
            Self::RootInvalid => "OAH_PROJECT_TOOLS_ROOT_INVALID",
            Self::GitLayout => "OAH_PROJECT_TOOLS_GIT_LAYOUT",
            Self::RootMismatch => "OAH_PROJECT_TOOLS_ROOT_MISMATCH",
            Self::UnsafeStore => "OAH_PROJECT_TOOLS_UNSAFE_STORE",
            Self::Io => "OAH_PROJECT_TOOLS_IO",
        }
    }

    fn message(&self) -> String {
        match self {
            Self::NoProject => "Open a project folder first.",
            Self::ProjectChanged => "Open the intended project and repeat the action.",
            Self::RootInvalid => "The selected project folder could not be pinned.",
            Self::GitLayout => "Open a main Git worktree or a standard linked worktree.",
            Self::RootMismatch => {
                "The selected worktree and its reported Git common directory disagree."
            }
            Self::UnsafeStore => {
                "Use a supported absolute store with plain directories, map and lock."
            }
            Self::Io => "The Impact Map store could not be inspected.",
        }
        .into()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreSource {
    GitCommonDir,
    Environment,
}

impl StoreSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GitCommonDir => "git-common-dir",
            Self::Environment => STATE_ENV,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Observation {
    Missing,
    Unreadable,
    Bytes(Vec<u8>),
}

#[derive(Debug)]
pub struct Acquired {
    pub path: PathBuf,
    pub source: StoreSource,
    pub worktree_digest: String,
    pub observation: Observation,
}

/// Acquire one bounded snapshot of the selected worktree's map. The request ID
/// guards the selection. The opened project and session environment supply the paths.
pub fn read(session: &Session, project_id: &str) -> Result<Acquired, Error> {
    let worktree = Worktree::open(session, project_id)?;
    let result = worktree
        .state()
        .and_then(|state| state.read(&worktree.digest));
    worktree.check()?;
    result
}

pub(super) struct Worktree<'a> {
    session: &'a Session,
    project_id: &'a str,
    selection: u64,
    pub(super) root: PathBuf,
    pub(super) folder: Folder,
    pub(super) common_path: PathBuf,
    pub(super) common: Folder,
    linked: Option<String>,
    pub(super) digest: String,
}

impl<'a> Worktree<'a> {
    pub(super) fn open(session: &'a Session, project_id: &'a str) -> Result<Self, Error> {
        let held = session.project_pin().ok_or(Error::NoProject)?;
        if held.project_id != project_id {
            return Err(Error::ProjectChanged);
        }
        let opened = session.project().ok_or(Error::ProjectChanged)?;
        if opened.id != held.project_id || opened.project.root != held.root {
            return Err(Error::ProjectChanged);
        }
        let ProjectKind::Git { common_dir } = opened.project.kind else {
            return Err(Error::GitLayout);
        };
        let root_folder = held
            .pin
            .map_err(|_| Error::RootInvalid)?
            .folder()
            .map_err(|_| Error::ProjectChanged)?;
        if !session.holds_selection(held.selection, project_id) {
            return Err(Error::ProjectChanged);
        }
        let root = paths::canonical_folder(&held.root).map_err(|_| Error::RootInvalid)?;
        if paths::folder_id(&root) != project_id {
            return Err(Error::ProjectChanged);
        }
        let worktree = native_spelling(&held.root, &root).ok_or(Error::RootInvalid)?;
        let digest = Fingerprint::of(worktree.as_bytes()).to_hex();

        let common_path = pointer_path(Path::new(""), &common_dir).ok_or(Error::RootMismatch)?;
        let linked = linked_admin(&root_folder, &root, &common_path)?;
        let common = Folder::open_checked(&common_path).map_err(|_| Error::GitLayout)?;
        let worktree = Self {
            session,
            project_id,
            selection: held.selection,
            root,
            folder: root_folder,
            common_path,
            common,
            linked,
            digest,
        };
        worktree.check()?;
        Ok(worktree)
    }

    pub(super) fn check(&self) -> Result<(), Error> {
        self.check_selection()?;
        if linked_admin(&self.folder, &self.root, &self.common_path)? != self.linked {
            return Err(Error::GitLayout);
        }
        self.common.check().map_err(|_| Error::GitLayout)?;
        check_layout(
            &self.root,
            &self.common_path,
            &self.common,
            self.linked.as_deref(),
        )?;
        self.check_selection()
    }

    pub(super) fn check_selection(&self) -> Result<(), Error> {
        if !self
            .session
            .holds_selection(self.selection, self.project_id)
            || self.folder.check().is_err()
        {
            return Err(Error::ProjectChanged);
        }
        Ok(())
    }

    pub(super) fn admin(&self) -> Result<Folder, Error> {
        match &self.linked {
            Some(name) => self
                .common
                .git_worktree_admin(name)
                .map_err(|_| Error::GitLayout),
            None => Ok(self.common.clone()),
        }
    }

    pub(super) fn state(&self) -> Result<State, Error> {
        let (path, folder, source) = match self.session.env().non_empty(STATE_ENV) {
            Some(raw) => {
                let (path, folder) = resolve_override(Path::new(raw))?;
                (path, folder, StoreSource::Environment)
            }
            None => (
                self.common_path.join("oah"),
                child(&self.common, "oah")?,
                StoreSource::GitCommonDir,
            ),
        };
        Ok(State {
            path,
            folder,
            source,
        })
    }
}

pub(super) struct State {
    pub(super) path: PathBuf,
    pub(super) folder: Option<Folder>,
    source: StoreSource,
}

impl State {
    pub(super) fn prefix(&self, root: &Path) -> Result<Option<PathBuf>, Error> {
        let path = lexical_path(&self.path).ok_or(Error::UnsafeStore)?;
        let root = lexical_path(root).ok_or(Error::RootInvalid)?;
        Ok(path
            .strip_prefix(root)
            .ok()
            .filter(|prefix| !prefix.as_os_str().is_empty())
            .map(Path::to_owned))
    }

    pub(super) fn check(&self, now: &Self) -> Result<(), Error> {
        if self.path != now.path || self.folder.is_some() != now.folder.is_some() {
            return Err(Error::UnsafeStore);
        }
        if let Some(folder) = &self.folder {
            folder.check().map_err(store_error)?;
        }
        Ok(())
    }

    pub(super) fn read(&self, worktree_digest: &str) -> Result<Acquired, Error> {
        self.read_with_size(worktree_digest).map(|(saved, _)| saved)
    }

    pub(super) fn read_with_size(&self, worktree_digest: &str) -> Result<(Acquired, bool), Error> {
        let name = map_name(worktree_digest);
        let (observation, oversized) = match &self.folder {
            Some(state) => read_store(state, &name)?,
            None => (Observation::Missing, false),
        };
        Ok((
            Acquired {
                path: self.map_path(&name),
                source: self.source,
                worktree_digest: worktree_digest.to_owned(),
                observation,
            },
            oversized,
        ))
    }

    fn map_path(&self, name: &str) -> PathBuf {
        self.path.join("impact").join("maps").join(name)
    }

    pub(super) fn default_map(&self, worktree_digest: &str) -> Result<Observation, Error> {
        match &self.folder {
            Some(folder) => {
                read_store(folder, &default_map_name(worktree_digest)).map(|(map, _)| map)
            }
            None => Ok(Observation::Missing),
        }
    }
}

fn map_name(worktree_digest: &str) -> String {
    format!("{}.json", &worktree_digest[..16])
}

pub(super) fn default_map_name(worktree_digest: &str) -> String {
    format!("{}.default-branch.json", &worktree_digest[..16])
}

fn linked_admin(root_folder: &Folder, root: &Path, common: &Path) -> Result<Option<String>, Error> {
    let inspect = |name| root_folder.entry_kind(name).map_err(|_| Error::GitLayout);
    // A bare-looking folder changes how the released map store invokes Git.
    if matches!(inspect("HEAD")?, Some(EntryKind::File | EntryKind::Other))
        && matches!(
            inspect("objects")?,
            Some(EntryKind::Folder | EntryKind::Other)
        )
    {
        return Err(Error::GitLayout);
    }
    match inspect(".git")? {
        Some(EntryKind::Folder) if lexical_path(&root.join(".git")).as_deref() == Some(common) => {
            Ok(None)
        }
        Some(EntryKind::Folder) => Err(Error::RootMismatch),
        Some(EntryKind::File) => {
            let pointer = pointer_text(root_folder.read_git_pointer(POINTER_LIMIT))?;
            let target = pointer.strip_prefix("gitdir: ").ok_or(Error::GitLayout)?;
            let target = pointer_path(root, Path::new(target)).ok_or(Error::GitLayout)?;
            let name = target
                .strip_prefix(common.join("worktrees"))
                .ok()
                .filter(|relative| relative.components().count() == 1)
                .and_then(Path::to_str)
                .ok_or(Error::RootMismatch)?;
            Ok(Some(name.to_owned()))
        }
        _ => Err(Error::GitLayout),
    }
}

fn check_layout(
    root: &Path,
    path: &Path,
    common: &Folder,
    linked: Option<&str>,
) -> Result<(), Error> {
    if let Some(name) = linked {
        let admin = common
            .git_worktree_admin(name)
            .map_err(|_| Error::GitLayout)?;
        let base = path.join("worktrees").join(name);
        let points_to = |name, expected: &Path| {
            pointer_text(admin.read(name, POINTER_LIMIT)).is_ok_and(|value| {
                pointer_path(&base, Path::new(&value))
                    .is_some_and(|target| lexical_path(expected).as_ref() == Some(&target))
            })
        };
        if !points_to("commondir", path) || !points_to("gitdir", &root.join(".git")) {
            return Err(Error::GitLayout);
        }
        admin.check().map_err(|_| Error::GitLayout)?;
    } else if common
        .entry_kind("commondir")
        .map_err(|_| Error::GitLayout)?
        .is_some()
    {
        return Err(Error::GitLayout);
    }
    Ok(())
}

fn pointer_text(content: Result<Content, PublishError>) -> Result<String, Error> {
    let Ok(Content::Bytes(bytes)) = content else {
        return Err(Error::GitLayout);
    };
    let text = std::str::from_utf8(&bytes).map_err(|_| Error::GitLayout)?;
    let text = text.trim_end_matches(['\r', '\n']);
    if text.is_empty() || text.contains(['\r', '\n', '\0']) {
        return Err(Error::GitLayout);
    }
    Ok(text.to_owned())
}

fn read_store(state: &Folder, name: &str) -> Result<(Observation, bool), Error> {
    let result = if let Some(impact) = child(state, "impact")? {
        let maps = child(&impact, "maps")?;
        let entry = maps
            .as_ref()
            .map(|folder| regular_entry(folder, name))
            .transpose()?;
        regular_entry(&impact, ".lock")?;
        let result = match (maps.as_ref(), entry) {
            (Some(maps), Some(true)) => match maps.read(name, MAP_LIMIT as u64) {
                Ok(Content::Bytes(bytes)) => (Observation::Bytes(bytes), false),
                Err(PublishError::Io(err)) if err.kind() == ErrorKind::NotFound => {
                    (Observation::Missing, false)
                }
                Ok(Content::TooLarge) => (Observation::Unreadable, true),
                Err(PublishError::Io(_)) => (Observation::Unreadable, false),
                Err(err) => return Err(store_error(err)),
            },
            _ => (Observation::Missing, false),
        };
        if let Some(maps) = maps {
            maps.check().map_err(store_error)?;
        }
        impact.check().map_err(store_error)?;
        result
    } else {
        (Observation::Missing, false)
    };
    state.check().map_err(store_error)?;
    Ok(result)
}

fn child(parent: &Folder, name: &str) -> Result<Option<Folder>, Error> {
    match parent.entry_kind(name).map_err(store_error)? {
        Some(EntryKind::Folder) => parent.folder(name).map(Some).map_err(store_error),
        Some(_) => Err(Error::UnsafeStore),
        None => Ok(None),
    }
}

fn regular_entry(parent: &Folder, name: &str) -> Result<bool, Error> {
    match parent.entry_kind(name).map_err(store_error)? {
        Some(EntryKind::File) => Ok(true),
        Some(_) => Err(Error::UnsafeStore),
        None => Ok(false),
    }
}

fn store_error(err: PublishError) -> Error {
    match err {
        PublishError::Io(_) => Error::Io,
        _ => Error::UnsafeStore,
    }
}

fn resolve_override(raw: &Path) -> Result<(PathBuf, Option<Folder>), Error> {
    if !raw.is_absolute() {
        return Err(Error::UnsafeStore);
    }
    #[cfg(windows)]
    if !matches!(
        raw.components().next(),
        Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))
    ) {
        return Err(Error::UnsafeStore);
    }
    // The release resolves the trusted override itself. Store children are
    // checked separately. If it is absent, resolve its existing prefix.
    for ancestor in raw.ancestors() {
        match fs::canonicalize(ancestor) {
            Ok(canonical) => {
                let suffix = raw.strip_prefix(ancestor).map_err(|_| Error::UnsafeStore)?;
                if suffix
                    .components()
                    .any(|part| !matches!(part, Component::Normal(_)))
                {
                    return Err(Error::UnsafeStore);
                }
                #[cfg(windows)]
                let canonical =
                    PathBuf::from(native_spelling(raw, &canonical).ok_or(Error::UnsafeStore)?);
                let folder = Folder::open_checked(&canonical).map_err(store_error)?;
                return Ok((
                    canonical.join(suffix),
                    suffix.as_os_str().is_empty().then_some(folder),
                ));
            }
            Err(err) if err.kind() == ErrorKind::NotFound => match ancestor.symlink_metadata() {
                Ok(_) => return Err(Error::UnsafeStore),
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(_) => return Err(Error::Io),
            },
            Err(_) => return Err(Error::Io),
        }
    }
    Err(Error::UnsafeStore)
}

fn pointer_path(base: &Path, pointer: &Path) -> Option<PathBuf> {
    if pointer.as_os_str().is_empty() {
        return None;
    }
    // Relative Git pointers may ascend from their checked base. Refuse
    // collapsing a component supplied by the pointer, which could be a link.
    let mut named = pointer.has_root();
    for part in pointer.components() {
        match part {
            Component::ParentDir if named => return None,
            Component::Normal(_) => named = true,
            _ => {}
        }
    }
    lexical_path(&base.join(pointer))
}

fn lexical_path(path: &Path) -> Option<PathBuf> {
    let spelling = native_spelling(Path::new(""), path)?;
    let mut normalized = PathBuf::new();
    let path = Path::new(&spelling);
    if !path.is_absolute() {
        return None;
    }
    for part in path.components() {
        match part {
            Component::ParentDir if !normalized.pop() => return None,
            Component::ParentDir | Component::CurDir => {}
            _ => normalized.push(part.as_os_str()),
        }
    }
    Some(normalized)
}

fn native_spelling(_input: &Path, resolved: &Path) -> Option<String> {
    let text = resolved.to_str()?;
    #[cfg(windows)]
    {
        Some(windows_spelling(_input.to_str()?, text))
    }
    #[cfg(not(windows))]
    Some(text.to_owned())
}

#[cfg(any(test, windows))]
fn windows_spelling(input: &str, resolved: &str) -> String {
    let resolved = resolved.replace('/', "\\");
    let verbatim = r"\\?\";
    if input.replace('/', "\\").starts_with(verbatim) {
        if resolved.starts_with(verbatim) {
            return resolved;
        }
        if let Some(network) = resolved.strip_prefix(r"\\") {
            return format!(r"\\?\UNC\{network}");
        }
        return format!("{verbatim}{resolved}");
    }
    if let Some(network) = resolved.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{network}");
    }
    if let Some(drive) = resolved.strip_prefix(verbatim)
        && drive.as_bytes().get(1..3) == Some(b":\\")
    {
        return drive.to_owned();
    }
    resolved
}

#[cfg(test)]
#[test]
fn preserves_the_windows_input_prefix_for_the_released_identity() {
    for (input, resolved, expected) in [
        ("C:/Repos/One", r"\\?\C:\Repos\One", r"C:\Repos\One"),
        (r"\\?\C:\Repos\One", r"C:\Repos\One", r"\\?\C:\Repos\One"),
        (
            r"\\server\share\One",
            r"\\?\UNC\server\share\One",
            r"\\server\share\One",
        ),
    ] {
        assert_eq!(windows_spelling(input, resolved), expected);
    }
}
