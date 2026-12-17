// 프로젝트 안 실제 폴더 핸들: 링크·정션을 따라가지 않고 나열·읽기·새 폴더·새 파일 게시만 한다.
//! A real folder inside a selected project, held open.
//!
//! [`ProjectRoot::folder`] gives the project folder; [`Folder::folder`] steps into a child. Public methods take one
//! portable component resolved against the open handle, so a symbolic link, a junction, another reparse point, a
//! hard-linked file or a different volume is refused instead of followed.

use super::{ProjectRoot, PublishError};

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
use super::FileRevision;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
use super::native::{self, FileAccess, Kind};
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
use crate::review::identity::portable_paths;

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
mod working_tree;

type Result<T> = std::result::Result<T, PublishError>;

/// [`Folder::lookup`] reads at most this many names of one folder.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
const LOOKUP_ENTRIES_MAX: usize = 200_000;

/// What the listing says a name is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EntryKind {
    Folder,
    File,
    /// A symbolic link, a junction or another reparse point, a device, or a name that is not Unicode.
    Other,
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryType {
    Folder,
    File,
    Link,
    Special,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Entry {
    pub name: String,
    pub kind: EntryKind,
}

/// The names of a folder in byte order, and whether it holds more than the limit asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub entries: Vec<Entry>,
    pub truncated: bool,
}

/// A complete [`Listing`] by portable key: what [`Folder::lookup`] answers for any name of that folder, built once
/// for a caller that already holds the listing (a walk that decides, for every entry, whether a lookup reaches it).
#[derive(Debug, Clone)]
pub(crate) struct Lookup<'a> {
    /// The one entry with each key, or `None` when two or more entries share it.
    by_key: std::collections::BTreeMap<String, Option<&'a Entry>>,
}

impl Listing {
    /// The lookup rule over this listing. Every entry counts, whatever its kind (a folder, a file, a link or a name
    /// that is not Unicode), hidden or not. An error when the listing is truncated: a name past the limit could share
    /// a key, so no name can be proven unique.
    pub(crate) fn lookup(&self) -> Result<Lookup<'_>> {
        self.view(None)
    }

    /// [`Listing::lookup`], keeping only the key of `only` when it is given: one linear pass that holds at most the
    /// entries sharing that key, for a single name.
    fn view(&self, only: Option<&str>) -> Result<Lookup<'_>> {
        use crate::review::identity::portable_component_key;

        if self.truncated {
            return Err(PublishError::Io(std::io::Error::other(
                "the folder holds too many entries to look a name up in",
            )));
        }
        let only = only.map(portable_component_key);
        let mut by_key = std::collections::BTreeMap::new();
        for entry in &self.entries {
            let key = portable_component_key(&entry.name);
            if only.as_ref().is_some_and(|only| *only != key) {
                continue;
            }
            by_key
                .entry(key)
                .and_modify(|found| *found = None)
                .or_insert(Some(entry));
        }
        Ok(Lookup { by_key })
    }
}

impl<'a> Lookup<'a> {
    /// The entry `name` names on a file system that ignores case and Unicode form, with its spelling on disk.
    /// `UnsafePath` when two entries share the name that way.
    pub(crate) fn get(&self, name: &str) -> Result<Option<&'a Entry>> {
        match self
            .by_key
            .get(&crate::review::identity::portable_component_key(name))
        {
            None => Ok(None),
            Some(Some(entry)) => Ok(Some(*entry)),
            Some(None) => Err(PublishError::UnsafePath),
        }
    }

    /// Whether a lookup of `entry`'s own name answers `entry` itself: no other entry shares its key.
    pub(crate) fn reaches(&self, entry: &Entry) -> bool {
        matches!(self.get(&entry.name), Ok(Some(found)) if found == entry)
    }
}

/// A bounded read: the whole file, or only the fact that it is larger than the limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    Bytes(Vec<u8>),
    TooLarge,
}

#[derive(Debug, Clone)]
pub struct Folder {
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    dir: native::Dir,
}

/// One portable path component: no separator, no device or reserved name, no trailing dot or space.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn leaf(name: &str) -> Result<()> {
    if name.contains('/') || portable_paths(std::slice::from_ref(&name.to_owned())).is_err() {
        return Err(PublishError::UnsafePath);
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
impl ProjectRoot {
    /// The project folder, after checking again that it is the folder that was selected.
    pub fn folder(&self) -> Result<Folder> {
        self.with_project(|dir| Ok(Folder { dir: dir.clone() }))
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
impl Folder {
    #[cfg(target_os = "macos")]
    pub(crate) fn probe_local_apfs(path: &std::path::Path) -> Result<Option<std::fs::File>> {
        let held = super::os::open_root(path)?;
        Ok(super::os::local_apfs(&held)?.then_some(held))
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn open_bound(path: &std::path::Path, held: std::fs::File) -> Result<Self> {
        let (_, dir) = native::Selection::open(path)?;
        Ok(Self {
            dir: dir.bind_file(held)?,
        })
    }

    pub(crate) fn handle(&self) -> &std::fs::File {
        self.dir.file()
    }

    pub(crate) fn create_staging_folder(&self, name: &str) -> Result<Self> {
        leaf(name)?;
        let dir = self.dir.create_dir(name)?;
        #[cfg(windows)]
        let dir = dir.bind_file(super::os::open_dir_for_security_check(&dir)?)?;
        Ok(Self { dir })
    }

    /// Opens a qualified absolute directory without following links in its path.
    pub(crate) fn open_checked(path: &std::path::Path) -> Result<Self> {
        Ok(Self {
            dir: native::Dir::open(path)?,
        })
    }

    /// Inspects one name without following it or opening its contents.
    pub(crate) fn entry_kind(&self, name: &str) -> Result<Option<EntryKind>> {
        Ok(self.entry_type(name)?.map(|kind| match kind {
            EntryType::Folder => EntryKind::Folder,
            EntryType::File => EntryKind::File,
            EntryType::Link | EntryType::Special => EntryKind::Other,
        }))
    }

    pub(crate) fn entry_type(&self, name: &str) -> Result<Option<EntryType>> {
        if name != ".git" {
            leaf(name)?;
        }
        self.inspect_entry(name)
    }

    pub(crate) fn working_entry_type(&self, name: &str) -> Result<Option<EntryType>> {
        #[cfg(windows)]
        {
            self.entry_type(name)
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            working_tree::component(name)?;
            self.inspect_entry(name)
        }
    }

    fn inspect_entry(&self, name: &str) -> Result<Option<EntryType>> {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            use rustix::fs::{AtFlags, FileType, statat};
            use rustix::io::Errno;
            match statat(self.dir.file(), name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => Ok(Some(match FileType::from_raw_mode(stat.st_mode) {
                    FileType::Directory => EntryType::Folder,
                    FileType::RegularFile => EntryType::File,
                    FileType::Symlink => EntryType::Link,
                    _ => EntryType::Special,
                })),
                Err(Errno::NOENT) => Ok(None),
                Err(err) => Err(std::io::Error::from(err).into()),
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            // The pinned Windows directory and its ancestors deny delete sharing.
            match self.dir.path().join(name).symlink_metadata() {
                Ok(meta) => Ok(Some(
                    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                        EntryType::Link
                    } else if meta.is_dir() {
                        EntryType::Folder
                    } else if meta.is_file() {
                        EntryType::File
                    } else {
                        EntryType::Special
                    },
                )),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(err) => Err(err.into()),
            }
        }
    }

    pub(crate) fn read_git_pointer(&self, limit: u64) -> Result<Content> {
        self.read_regular(".git", limit)
    }

    pub(crate) fn git_worktree_admin(&self, name: &str) -> Result<Self> {
        let worktrees = self.folder("worktrees")?;
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\0']) {
                return Err(PublishError::UnsafePath);
            }
            Ok(Self {
                dir: worktrees.dir.child(name)?,
            })
        }
        #[cfg(windows)]
        {
            worktrees.folder(name)
        }
    }

    pub(crate) fn git_folder(&self) -> Result<Self> {
        Ok(Self {
            dir: self.dir.child(".git")?,
        })
    }

    /// A digest of the identity of this folder and of every folder above it. It changes when any of them is
    /// replaced, and stays the same across processes while they are not.
    pub fn stamp(&self) -> Result<String> {
        self.dir.stamp()
    }

    /// Fails when this folder or one above it is no longer the object that was opened under its name.
    pub fn check(&self) -> Result<()> {
        self.dir.check()
    }

    pub fn list(&self, limit: usize) -> Result<Listing> {
        let (found, truncated) = self.dir.entries(limit)?;
        let mut entries: Vec<Entry> = found
            .into_iter()
            .map(|(name, kind)| match name.into_string() {
                Ok(name) => Entry {
                    name,
                    kind: match kind {
                        Kind::Dir => EntryKind::Folder,
                        Kind::File => EntryKind::File,
                        Kind::Other => EntryKind::Other,
                    },
                },
                Err(name) => Entry {
                    name: name.to_string_lossy().into_owned(),
                    kind: EntryKind::Other,
                },
            })
            .collect();
        entries.sort();
        Ok(Listing { entries, truncated })
    }

    /// The entry `name` names on a file system that ignores case and Unicode form, with its spelling on disk.
    /// `UnsafePath` when two entries share the name that way. The rule is [`Listing::lookup`] over at most
    /// [`LOOKUP_ENTRIES_MAX`] names.
    pub fn lookup(&self, name: &str) -> Result<Option<Entry>> {
        leaf(name)?;
        let listing = self.list(LOOKUP_ENTRIES_MAX)?;
        Ok(listing.view(Some(name))?.get(name)?.cloned())
    }

    /// Opens the real child folder spelled exactly `name`, on the same volume.
    pub fn folder(&self, name: &str) -> Result<Folder> {
        leaf(name)?;
        Ok(Folder {
            dir: self.dir.child(name)?,
        })
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn folder_for_security_check(&self, name: &str) -> Result<Self> {
        let folder = self.folder(name)?;
        #[cfg(windows)]
        let folder = Self {
            dir: folder
                .dir
                .bind_file(super::os::open_dir_for_security_check(&folder.dir)?)?,
        };
        Ok(folder)
    }

    /// Makes the child folder `name`. `Occupied` when the name is taken.
    pub fn create_folder(&self, name: &str) -> Result<Folder> {
        leaf(name)?;
        Ok(Folder {
            dir: self.dir.create_shared_dir(name)?,
        })
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn create_init_state_folder(&self, name: &str) -> Result<Self> {
        leaf(name)?;
        #[cfg(target_os = "macos")]
        let dir = self.dir.create_dir(name)?;
        #[cfg(windows)]
        let dir = {
            let parent = super::os::open_dir_for_security_check(&self.dir)?;
            self.dir.check()?;
            let created = crate::fsx::create_private_directory_at(&parent, name.as_ref())?;
            self.dir.child(name)?.bind_file(created)?
        };
        Ok(Self { dir })
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn verify_init_state_folder(&self, path: &std::path::Path) -> Result<()> {
        self.dir.check()?;
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::fs::MetadataExt;
            let held =
                crate::fsx::open_state_directory(path).map_err(PublishError::UntrustedDirectory)?;
            let metadata = held.metadata()?;
            if metadata.mode() & 0o7777 != 0o700
                || metadata.uid() != rustix::process::getuid().as_raw()
            {
                return Err(PublishError::UnsafePath);
            }
            self.dir.bind_file(held)?;
        }
        #[cfg(windows)]
        {
            let held = super::os::open_dir_for_security_check(&self.dir)?;
            crate::fsx::validation::verify_private_state_folder(&held, path)
                .map_err(PublishError::UntrustedDirectory)?;
            self.dir.bind_file(held)?;
        }
        Ok(())
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn publish_init_file(&self, name: &str, bytes: &[u8]) -> Result<()> {
        leaf(name)?;
        native::write_init_file(&self.dir, name, None, bytes)
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn replace_init_file(&self, name: &str, before: &[u8], bytes: &[u8]) -> Result<()> {
        leaf(name)?;
        native::write_init_file(&self.dir, name, Some(before), bytes)
    }

    #[cfg(windows)]
    pub(crate) fn preflight_init_replacement(
        &self,
        name: &str,
        before: &[u8],
        scratch: &std::path::Path,
    ) -> Result<bool> {
        native::preflight_init_replacement(&self.dir, name, before, scratch)
    }

    #[cfg(windows)]
    pub(crate) fn check_init_handoff(path: &std::path::Path, before: &[u8]) -> Result<()> {
        native::check_init_handoff(path, before)
    }

    /// Reads the regular file spelled exactly `name` when it holds at most `limit` bytes. Other programs can keep
    /// writing or renaming the file meanwhile; a caller that needs exact bytes compares a digest.
    pub fn read(&self, name: &str, limit: u64) -> Result<Content> {
        leaf(name)?;
        self.read_regular(name, limit)
    }

    fn read_regular(&self, name: &str, limit: u64) -> Result<Content> {
        let file = self.dir.regular(name, FileAccess::ReadShared)?;
        let length = file.metadata()?.len();
        Self::read_limited(file, length, limit)
    }

    pub(crate) fn read_with_modified(
        &self,
        name: &str,
        limit: u64,
    ) -> Result<(Content, std::time::SystemTime)> {
        leaf(name)?;
        let file = self.dir.regular(name, FileAccess::ReadShared)?;
        let metadata = file.metadata()?;
        let modified = metadata.modified()?;
        Self::read_limited(file, metadata.len(), limit).map(|content| (content, modified))
    }

    fn read_limited(file: std::fs::File, length: u64, limit: u64) -> Result<Content> {
        use std::io::Read;

        if length > limit {
            return Ok(Content::TooLarge);
        }
        let mut bytes = Vec::new();
        file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
        if u64::try_from(bytes.len()).is_ok_and(|len| len <= limit) {
            Ok(Content::Bytes(bytes))
        } else {
            Ok(Content::TooLarge)
        }
    }

    /// Writes the complete new file `name`, through a temporary sibling and a rename that never replaces.
    /// `Occupied` when the name is taken; the existing file is not opened.
    pub fn publish_new(&self, name: &str, bytes: &[u8]) -> Result<()> {
        leaf(name)?;
        self.dir.publish_new(name, bytes, false)
    }

    /// Publishes into a folder the caller has already verified as private.
    pub(crate) fn publish_private_new(&self, name: &str, bytes: &[u8]) -> Result<()> {
        leaf(name)?;
        self.dir.publish_new(name, bytes, true)
    }

    pub(crate) fn with_writer_lock<T>(&self, name: &str, write: impl FnOnce() -> T) -> Result<T> {
        use crate::fsx::LockOptions;

        self.dir.contains(name)?;
        let options = LockOptions::default();
        let _held = native::lock_at(&self.dir, name, options.wait, options.poll)?;
        Ok(write())
    }

    pub(crate) fn check_writable(&self, name: &str) -> Result<()> {
        leaf(name)?;
        native::check_writable(&self.dir.regular(name, FileAccess::ReadShared)?)
    }

    pub(crate) fn replace_if_bytes(&self, name: &str, reviewed: &[u8], bytes: &[u8]) -> Result<()> {
        leaf(name)?;
        native::replace_if_bytes(&self.dir, name, reviewed, bytes)
    }

    /// Publish in a private folder after comparing an observed file or observed absence.
    /// The caller holds the writer lock and checks related state after staging.
    pub(crate) fn write_observed<E: From<PublishError>>(
        &self,
        name: &str,
        expected: Option<&FileRevision>,
        bytes: Vec<u8>,
        check: impl FnOnce(&std::fs::File) -> std::result::Result<(), E>,
    ) -> std::result::Result<FileRevision, E> {
        leaf(name)?;
        native::write_observed(&self.dir, name, expected, bytes, check)
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn remove_observed<E: From<PublishError>>(
        &self,
        name: &str,
        expected: &FileRevision,
        check: impl FnOnce(&std::fs::File) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        leaf(name)?;
        native::remove_observed(&self.dir, name, expected, check)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
impl ProjectRoot {
    pub fn folder(&self) -> Result<Folder> {
        Err(PublishError::Unsupported)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
impl Folder {
    pub fn stamp(&self) -> Result<String> {
        Err(PublishError::Unsupported)
    }
    pub fn check(&self) -> Result<()> {
        Err(PublishError::Unsupported)
    }
    pub fn list(&self, _: usize) -> Result<Listing> {
        Err(PublishError::Unsupported)
    }
    pub fn lookup(&self, _: &str) -> Result<Option<Entry>> {
        Err(PublishError::Unsupported)
    }
    pub fn folder(&self, _: &str) -> Result<Folder> {
        Err(PublishError::Unsupported)
    }
    pub fn create_folder(&self, _: &str) -> Result<Folder> {
        Err(PublishError::Unsupported)
    }
    pub fn read(&self, _: &str, _: u64) -> Result<Content> {
        Err(PublishError::Unsupported)
    }
    pub fn publish_new(&self, _: &str, _: &[u8]) -> Result<()> {
        Err(PublishError::Unsupported)
    }
    pub(crate) fn with_writer_lock<T>(&self, _: &str, _: impl FnOnce() -> T) -> Result<T> {
        Err(PublishError::Unsupported)
    }
    pub(crate) fn check_writable(&self, _: &str) -> Result<()> {
        Err(PublishError::Unsupported)
    }
    pub(crate) fn replace_if_bytes(&self, _: &str, _: &[u8], _: &[u8]) -> Result<()> {
        Err(PublishError::Unsupported)
    }
}
