//! Read-only wiki index acquisition. The caller must already have authenticated
//! the local per-user state directory and its ancestry. The root handle is
//! authoritative even if its original path is renamed.
//!
//! Pass the index ID derived from the caller's existing verified canonical Git
//! worktree snapshot. The released ID is the first 16 lowercase hexadecimal
//! digits of SHA-256 over the canonical path's native bytes (POSIX bytes or
//! little-endian UTF-16 on Windows), as implemented by `paths::folder_id`.
//! Acquisition validates the ID's format and uses it directly for selection.
//!
//! Only handoff exposes bytes. This is an observation, not a lock. The manifest
//! still needs validation against the current record and the held generation.

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub(super) fn acquire(
    _trusted_state: &std::fs::File,
    _index_id: &str,
) -> Result<std::convert::Infallible, std::io::ErrorKind> {
    Err(std::io::ErrorKind::Unsupported)
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub use native::*;

#[cfg(windows)]
pub(super) use platform::{open_state, open_state_ancestor, released_id};

#[cfg(any(target_os = "macos", windows))]
pub(crate) use platform::same_directory;

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "wiki_state_acquisition/posix.rs"]
mod platform;
#[cfg(windows)]
#[path = "wiki_state_acquisition/windows.rs"]
mod platform;

#[cfg(any(target_os = "macos", windows))]
#[path = "wiki_state_acquisition/native/query.rs"]
pub(crate) mod query;

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
mod native {
    use std::fs::File;
    use std::io::{self, Read};

    use super::super::wiki_active_generation::select_records;
    use super::super::wiki_state_decode::{DecodeError, decode_state_record};

    use super::platform::{Pin, check_absent, check_root};

    pub(crate) const INDEX_FOLDER: &str = "wiki-index";

    #[cfg(any(target_os = "macos", windows))]
    const BUILD_LOCK: &str = "build.lock";

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn open_private_generation(parent: &File, name: &str) -> Result<File> {
        if !super::super::wiki_active_generation::valid_generation_name(name) {
            return Err(Error::Refused);
        }
        open_private_directory(parent, name)
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn open_private_directory(parent: &File, name: &str) -> Result<File> {
        Pin::directory(parent, name).map(|pin| pin.file)
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn check_generation_child(directory: &File) -> Result<()> {
        #[cfg(target_os = "macos")]
        return check_root(directory, StatePolicy::Private);
        #[cfg(windows)]
        return super::platform::check_generation_child(directory);
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn read_generation_manifest(directory: &File) -> Result<Vec<u8>> {
        let (_, bytes) = observe_generation_manifest(directory)?;
        Ok(bytes)
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn confirm_missing_generation_manifest(directory: &File) -> Result<()> {
        check_generation_child(directory)?;
        check_absent(directory, "manifest.json")
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn observe_generation_manifest(directory: &File) -> Result<ObservedRecord> {
        Record::read(directory, "manifest.json", MANIFEST_LIMIT)?
            .checked(directory, "manifest.json")
    }

    pub(crate) const RECORD_LIMIT: usize = 1024 * 1024;
    pub(crate) const MANIFEST_LIMIT: usize = 8 * 1024 * 1024;

    #[derive(Debug, PartialEq, Eq)]
    pub enum Error {
        Missing,
        Refused,
        #[cfg(windows)]
        AccessDenied,
        /// A proven group-owner mismatch says nothing about the writer or DACL safety.
        #[cfg(windows)]
        OwnedByAdministrators,
        TooLarge,
        Changed,
        Io(io::ErrorKind),
    }

    impl Error {
        #[cfg(windows)]
        pub(crate) fn reader_refusal(self) -> Self {
            match self {
                Self::AccessDenied => Self::Refused,
                other => other,
            }
        }

        #[cfg(any(target_os = "macos", windows))]
        pub(crate) fn changed_if_missing(self) -> Self {
            match self {
                Self::Missing => Self::Changed,
                other => other,
            }
        }
    }

    pub(super) type Result<T> = std::result::Result<T, Error>;

    /// A read-only observation. Absence of a record is distinct from an empty file.
    pub struct State {
        pub current: Option<Vec<u8>>,
        pub pending: Option<Vec<u8>>,
        pub generation: Option<Generation>,
    }

    pub(crate) fn decode_for_status(bytes: &[u8]) -> Result<Option<serde_json::Value>> {
        match decode_state_record(bytes, RECORD_LIMIT) {
            Ok(value) => Ok(Some(value)),
            Err(DecodeError::MalformedJson | DecodeError::InvalidUtf8) => Ok(None),
            Err(_) => Err(Error::Refused),
        }
    }

    /// The selected directory is still open. Its manifest has not been authenticated.
    pub struct Generation {
        pub directory: File,
        pub manifest: Vec<u8>,
    }

    #[derive(Clone, Copy)]
    pub(super) enum StatePolicy {
        Private,
        #[cfg(any(target_os = "macos", windows))]
        OwnedAncestor,
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn check_private_state(directory: &File) -> Result<()> {
        check_root(directory, StatePolicy::Private)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn check_owned_state(directory: &File) -> Result<()> {
        check_root(directory, StatePolicy::OwnedAncestor)
    }

    pub(crate) struct Acquisition<'a> {
        root: &'a File,
        state_policy: StatePolicy,
        indexes: Pin,
        index_id: &'a str,
        index: Pin,
        current: Option<Record>,
        pending: Option<Record>,
        generation: GenerationRead,
    }

    #[cfg(any(target_os = "macos", windows))]
    #[allow(dead_code, reason = "Native Build routing is a later step")]
    pub(crate) struct BuildIndex<'a> {
        root: &'a File,
        index_id: &'a str,
        folders: IndexFolders,
    }

    #[cfg(any(target_os = "macos", windows))]
    #[allow(dead_code, reason = "Native Build routing is a later step")]
    impl<'a> BuildIndex<'a> {
        pub(crate) fn open(root: &'a File, index_id: &'a str) -> Result<Self> {
            Ok(Self {
                root,
                index_id,
                folders: IndexFolders::open(root, index_id)?,
            })
        }

        pub(crate) fn open_lock(&self) -> io::Result<File> {
            super::platform::open_lock(&self.folders.index.file, BUILD_LOCK)
        }

        pub(crate) fn directory(&self) -> (&str, &File) {
            (self.index_id, &self.folders.index.file)
        }

        pub(crate) fn generations(&self) -> Result<File> {
            Pin::build_directory(&self.folders.index.file, "generations").map(|pin| pin.file)
        }

        pub(crate) fn records(&self) -> Result<BuildRecords<'_>> {
            let index = &self.folders.index.file;
            Ok(BuildRecords {
                index,
                current: Record::optional(index, "current.json")?,
                pending: Record::optional(index, "pending.json")?,
            })
        }

        pub(crate) fn current_record(&self) -> Result<Option<ObservedRecord>> {
            let index = &self.folders.index.file;
            BuildRecords::checked_record(
                index,
                "current.json",
                Record::optional(index, "current.json")?,
            )
        }

        pub(crate) fn check_record(&self, file: &File) -> Result<()> {
            super::platform::check_private_record(file)
        }

        pub(crate) fn check(&self, lock: &File) -> Result<()> {
            self.folders.check(self.root, self.index_id)?;
            super::platform::check_lock(&self.folders.index.file, BUILD_LOCK, lock)
        }
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) struct IndexFolders {
        indexes: Pin,
        index: Pin,
    }

    #[cfg(any(target_os = "macos", windows))]
    impl IndexFolders {
        pub(crate) fn open(root: &File, index_id: &str) -> Result<Self> {
            Self::open_with(root, index_id, Pin::build_directory)
        }

        fn open_with(
            root: &File,
            index_id: &str,
            open_directory: fn(&File, &str) -> Result<Pin>,
        ) -> Result<Self> {
            let (indexes, index) =
                open_index(root, index_id, StatePolicy::OwnedAncestor, open_directory)?;
            Ok(Self { indexes, index })
        }

        pub(crate) fn check(&self, root: &File, index_id: &str) -> Result<()> {
            check_root(root, StatePolicy::OwnedAncestor)?;
            self.indexes.check_directory_identity(root, INDEX_FOLDER)?;
            self.index
                .check_directory_identity(&self.indexes.file, index_id)
        }

        pub(crate) fn confirm_created(&self, indexes: &File, index: &File) -> Result<()> {
            super::platform::same_directory(&self.indexes.file, indexes)?;
            super::platform::same_directory(&self.index.file, index)
        }
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn probe_released_index(
        root: &File,
        index_id: &str,
    ) -> Result<(IndexFolders, bool)> {
        #[cfg(target_os = "macos")]
        let (directory, record) = (Pin::build_directory, Pin::record);
        #[cfg(windows)]
        let (directory, record) = (Pin::legacy_directory, Pin::legacy_record);

        let folders = IndexFolders::open_with(root, index_id, directory)?;
        let index = &folders.index.file;
        #[cfg(windows)]
        let lock = Pin::probe_build_lock(index, BUILD_LOCK);
        #[cfg(target_os = "macos")]
        let lock = record(index, BUILD_LOCK).map(drop);
        match lock {
            Ok(()) => {}
            Err(Error::Missing) => check_absent(index, BUILD_LOCK)?,
            Err(err) => return Err(err),
        }

        let generations = match directory(index, "generations") {
            Ok(pin) => Some(pin),
            Err(Error::Missing) => None,
            Err(err) => return Err(err),
        };
        let (current, bad_current) = probe_pointer(index, "current.json", record)?;
        let (pending, bad_pending) = probe_pointer(index, "pending.json", record)?;
        let mut rebuild = bad_current || bad_pending;
        let selected = select_records(current.as_ref(), pending.as_ref(), |_| true);
        if let Some(generations) = generations {
            for entry in [selected.active, selected.pending].into_iter().flatten() {
                let name = entry["generation"].as_str().ok_or(Error::Refused)?;
                let generation = match directory(&generations.file, name) {
                    Ok(pin) => pin,
                    Err(Error::Missing) => {
                        check_absent(&generations.file, name)?;
                        continue;
                    }
                    Err(err) => return Err(err),
                };
                match record(&generation.file, "manifest.json") {
                    Ok((pin, len)) => {
                        pin.check(&generation.file, "manifest.json")
                            .map_err(probe_handoff)?;
                        rebuild |= len > MANIFEST_LIMIT;
                    }
                    Err(Error::Missing) => check_absent(&generation.file, "manifest.json")?,
                    Err(err) => return Err(err),
                }
                generation
                    .check_directory_identity(&generations.file, name)
                    .map_err(probe_handoff)?;
            }
            generations
                .check_directory_identity(index, "generations")
                .map_err(probe_handoff)?;
        } else {
            check_absent(index, "generations")?;
        }
        folders.check(root, index_id).map_err(probe_handoff)?;
        Ok((folders, rebuild))
    }

    #[cfg(any(target_os = "macos", windows))]
    fn probe_pointer(
        index: &File,
        name: &str,
        open_record: fn(&File, &str) -> Result<(Pin, usize)>,
    ) -> Result<(Option<serde_json::Value>, bool)> {
        let (pin, len) = match open_record(index, name) {
            Ok(opened) => opened,
            Err(Error::Missing) => {
                check_absent(index, name)?;
                return Ok((None, false));
            }
            Err(err) => return Err(err),
        };
        let bytes = (len <= RECORD_LIMIT)
            .then(|| Record::read_bytes(&pin, len, RECORD_LIMIT))
            .transpose()
            .map_err(|err| {
                if err == Error::TooLarge {
                    Error::Changed
                } else {
                    err
                }
            })?;
        pin.check(index, name).map_err(probe_handoff)?;
        let value = bytes.and_then(|bytes| decode_state_record(&bytes, RECORD_LIMIT).ok());
        let rebuild = value.is_none();
        Ok((value, rebuild))
    }

    #[cfg(any(target_os = "macos", windows))]
    fn probe_handoff(error: Error) -> Error {
        match error {
            #[cfg(windows)]
            Error::OwnedByAdministrators | Error::AccessDenied => Error::Changed,
            other => other.changed_if_missing(),
        }
    }

    /// Keep both pointer pins (including observed absence) until the Build
    /// decision is complete. Creating a sibling must not invalidate them.
    #[cfg(any(target_os = "macos", windows))]
    #[allow(dead_code, reason = "Native Build routing is a later step")]
    pub(crate) struct BuildRecords<'a> {
        index: &'a File,
        current: Option<Record>,
        pending: Option<Record>,
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) type ObservedRecord = (File, Vec<u8>);

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) type BuildPointers = (Option<ObservedRecord>, Option<ObservedRecord>);

    #[cfg(any(target_os = "macos", windows))]
    #[allow(dead_code, reason = "Native Build routing is a later step")]
    impl BuildRecords<'_> {
        pub(crate) fn current(
            &self,
            rebuild: bool,
        ) -> Result<Option<(serde_json::Value, Option<Generation>)>> {
            let Some(record) = &self.current else {
                return Ok(None);
            };
            let current =
                decode_state_record(&record.bytes, RECORD_LIMIT).map_err(|_| Error::Refused)?;
            let name = select_records(Some(&current), None, |_| true)
                .active
                .and_then(|record| record["generation"].as_str())
                .ok_or(Error::Refused)?;
            let generation = match Selected::read(self.index, name) {
                Ok(selected) => Some(selected.handoff(self.index)?),
                Err(Error::Missing) if rebuild => {
                    self.confirm_incomplete_current(name)?;
                    None
                }
                Err(err) => return Err(err),
            };
            Ok(Some((current, generation)))
        }

        fn confirm_incomplete_current(&self, name: &str) -> Result<()> {
            let generations = match Pin::directory(self.index, "generations") {
                Err(Error::Missing) => return check_absent(self.index, "generations"),
                other => other?,
            };
            let directory = Pin::directory(&generations.file, name);
            generations.check(self.index, "generations")?;
            let directory = match directory {
                Err(Error::Missing) => return check_absent(&generations.file, name),
                other => other?,
            };
            directory.check(&generations.file, name)?;
            confirm_missing_generation_manifest(&directory.file)
        }

        pub(crate) fn pending(&self) -> Option<&[u8]> {
            self.pending.as_ref().map(|record| record.bytes.as_slice())
        }

        pub(crate) fn check(self) -> Result<BuildPointers> {
            let pending = Self::checked_record(self.index, "pending.json", self.pending)?;
            let current = Self::checked_record(self.index, "current.json", self.current)?;
            Ok((current, pending))
        }

        fn checked_record(
            parent: &File,
            name: &str,
            record: Option<Record>,
        ) -> Result<Option<ObservedRecord>> {
            match record {
                Some(record) => record.checked(parent, name).map(Some),
                None => {
                    check_absent(parent, name)?;
                    Ok(None)
                }
            }
        }
    }

    enum GenerationRead {
        Absent,
        Missing(String),
        Present(Box<Selected>),
    }

    struct Selected {
        generations: Pin,
        name: String,
        directory: Pin,
        manifest: Record,
    }

    #[allow(dead_code, reason = "Retained for callers with a private state handle")]
    pub(crate) fn acquire<'a>(
        trusted_state: &'a File,
        index_id: &'a str,
    ) -> Result<Acquisition<'a>> {
        acquire_with_policy(trusted_state, index_id, StatePolicy::Private, false)
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn acquire_from_owned_state<'a>(
        state: &'a File,
        index_id: &'a str,
    ) -> Result<Acquisition<'a>> {
        acquire_with_policy(state, index_id, StatePolicy::OwnedAncestor, false)
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn acquire_for_status<'a>(
        state: &'a File,
        index_id: &'a str,
    ) -> Result<Acquisition<'a>> {
        acquire_with_policy(state, index_id, StatePolicy::OwnedAncestor, true)
    }

    pub(super) fn open_index(
        trusted_state: &File,
        index_id: &str,
        state_policy: StatePolicy,
        open_directory: fn(&File, &str) -> Result<Pin>,
    ) -> Result<(Pin, Pin)> {
        if index_id.len() != 16
            || !index_id
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(Error::Refused);
        }
        check_root(trusted_state, state_policy)?;
        let indexes = open_directory(trusted_state, INDEX_FOLDER)?;
        let index = open_directory(&indexes.file, index_id)?;
        Ok((indexes, index))
    }

    fn acquire_with_policy<'a>(
        trusted_state: &'a File,
        index_id: &'a str,
        state_policy: StatePolicy,
        describe: bool,
    ) -> Result<Acquisition<'a>> {
        let (indexes, index) = open_index(trusted_state, index_id, state_policy, Pin::directory)?;
        let current = Record::optional(&index.file, "current.json")?;
        let pending = Record::optional(&index.file, "pending.json")?;
        let generation = match current.as_ref() {
            Some(record) if describe => GenerationRead::describe(&index.file, &record.bytes)?,
            Some(record) => {
                GenerationRead::Present(Box::new(Selected::open(&index.file, &record.bytes)?))
            }
            None => GenerationRead::Absent,
        };
        Ok(Acquisition {
            root: trusted_state,
            state_policy,
            indexes,
            index_id,
            index,
            current,
            pending,
            generation,
        })
    }

    impl GenerationRead {
        fn describe(index: &File, bytes: &[u8]) -> Result<Self> {
            let current = decode_for_status(bytes)?;
            let mut result = Ok(Self::Absent);
            select_records(current.as_ref(), None, |name| {
                result = match Selected::read(index, name) {
                    Ok(selected) => Ok(Self::Present(Box::new(selected))),
                    Err(Error::Missing) => Ok(Self::Missing(name.to_owned())),
                    Err(err) => Err(err),
                };
                matches!(result, Ok(Self::Present(_)))
            });
            result
        }

        fn handoff(self, index: &File) -> Result<Option<Generation>> {
            match self {
                Self::Absent => Ok(None),
                Self::Present(selected) => selected.handoff(index).map(Some),
                Self::Missing(name) => match Selected::read(index, &name) {
                    Err(Error::Missing) => Ok(None),
                    Ok(_) => Err(Error::Changed),
                    Err(err) => Err(err),
                },
            }
        }
    }

    impl Selected {
        fn open(index: &File, bytes: &[u8]) -> Result<Self> {
            let current = decode_state_record(bytes, RECORD_LIMIT).map_err(|_| Error::Refused)?;
            Self::from_record(index, &current)
        }

        fn from_record(index: &File, current: &serde_json::Value) -> Result<Self> {
            let mut selected = Err(Error::Refused);
            // The existing selector calls this predicate only for a valid current generation.
            select_records(Some(current), None, |name| {
                selected = Self::read(index, name);
                selected.is_ok()
            });
            selected
        }

        fn read(index: &File, name: &str) -> Result<Self> {
            let generations = Pin::directory(index, "generations")?;
            let directory = Pin::directory(&generations.file, name)?;
            let manifest = Record::read(&directory.file, "manifest.json", MANIFEST_LIMIT)?;
            Ok(Self {
                generations,
                name: name.to_owned(),
                directory,
                manifest,
            })
        }

        fn handoff(self, index: &File) -> Result<Generation> {
            self.generations.check(index, "generations")?;
            self.directory.check(&self.generations.file, &self.name)?;
            self.manifest
                .pin
                .check(&self.directory.file, "manifest.json")?;
            Ok(Generation {
                directory: self.directory.file,
                manifest: self.manifest.bytes,
            })
        }
    }

    impl Acquisition<'_> {
        pub(crate) fn handoff(self) -> Result<State> {
            check_root(self.root, self.state_policy)?;
            self.indexes.check(self.root, INDEX_FOLDER)?;
            self.index.check(&self.indexes.file, self.index_id)?;
            let generation = self.generation.handoff(&self.index.file)?;
            let pending = Record::handoff(self.pending, &self.index.file, "pending.json")?;
            let current = Record::handoff(self.current, &self.index.file, "current.json")?;
            Ok(State {
                current,
                pending,
                generation,
            })
        }
    }

    struct Record {
        pin: Pin,
        bytes: Vec<u8>,
    }

    impl Record {
        fn optional(index: &File, name: &str) -> Result<Option<Self>> {
            match Self::read(index, name, RECORD_LIMIT) {
                Err(Error::Missing) => Ok(None),
                other => other.map(Some),
            }
        }

        fn read(parent: &File, name: &str, limit: usize) -> Result<Self> {
            let (pin, len) = Pin::record(parent, name)?;
            let bytes = Self::read_bytes(&pin, len, limit)?;
            Ok(Self { pin, bytes })
        }

        fn read_bytes(pin: &Pin, len: usize, limit: usize) -> Result<Vec<u8>> {
            if len > limit {
                return Err(Error::TooLarge);
            }
            let mut bytes = Vec::with_capacity(len);
            (&pin.file)
                .take(limit as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(io_error)?;
            if bytes.len() > limit {
                return Err(Error::TooLarge);
            }
            if bytes.len() != len {
                return Err(Error::Changed);
            }
            Ok(bytes)
        }

        #[cfg(any(target_os = "macos", windows))]
        fn checked(self, parent: &File, name: &str) -> Result<ObservedRecord> {
            self.pin.check(parent, name)?;
            Ok((self.pin.file, self.bytes))
        }

        fn handoff(record: Option<Self>, parent: &File, name: &str) -> Result<Option<Vec<u8>>> {
            if let Some(record) = record {
                record.pin.check(parent, name)?;
                return Ok(Some(record.bytes));
            }
            check_absent(parent, name)?;
            Ok(None)
        }
    }

    pub(crate) fn io_error(err: io::Error) -> Error {
        match err.kind() {
            io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported => Error::Refused,
            kind => Error::Io(kind),
        }
    }
}
