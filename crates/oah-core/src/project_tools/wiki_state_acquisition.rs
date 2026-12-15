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

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(super) fn acquire(
    _trusted_state: &std::fs::File,
    _index_id: &str,
) -> Result<std::convert::Infallible, std::io::ErrorKind> {
    // The project-folder API excludes user state. No path-based Windows fallback.
    Err(std::io::ErrorKind::Unsupported)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) use native::*;

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod native {
    use std::fs::File;
    use std::io::{self, Read};

    use rustix::fs::{self as fs, AtFlags, FileType, Mode, OFlags, Stat};
    use rustix::io::Errno;
    use rustix::process::{geteuid, getuid};

    use super::super::wiki_active_generation::select_records;
    use super::super::wiki_state_decode::decode_state_record;

    pub(crate) const RECORD_LIMIT: usize = 1024 * 1024;
    pub(crate) const MANIFEST_LIMIT: usize = 8 * 1024 * 1024;

    #[derive(Debug, PartialEq, Eq)]
    pub(crate) enum Error {
        Missing,
        Refused,
        TooLarge,
        Changed,
        Io(io::ErrorKind),
    }

    type Result<T> = std::result::Result<T, Error>;

    pub(crate) struct State {
        pub(crate) current: Option<Vec<u8>>,
        pub(crate) pending: Option<Vec<u8>>,
        pub(crate) generation: Option<Generation>,
    }

    pub(crate) struct Generation {
        pub(crate) directory: File,
        pub(crate) manifest: Vec<u8>,
    }

    pub(crate) struct Acquisition<'a> {
        root: &'a File,
        indexes: Pin,
        index_id: &'a str,
        index: Pin,
        current: Option<Record>,
        pending: Option<Record>,
        generation: Option<Selected>,
    }

    struct Selected {
        generations: Pin,
        name: String,
        directory: Pin,
        manifest: Record,
    }

    pub(crate) fn acquire<'a>(
        trusted_state: &'a File,
        index_id: &'a str,
    ) -> Result<Acquisition<'a>> {
        if index_id.len() != 16
            || !index_id
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            || getuid() != geteuid()
        {
            return Err(Error::Refused);
        }
        check_root(trusted_state)?;
        let indexes = Pin::directory(trusted_state, "wiki-index")?;
        let index = Pin::directory(&indexes.file, index_id)?;
        let current = Record::optional(&index.file, "current.json")?;
        let pending = Record::optional(&index.file, "pending.json")?;
        let generation = current
            .as_ref()
            .map(|record| Selected::open(&index.file, &record.bytes))
            .transpose()?;
        Ok(Acquisition {
            root: trusted_state,
            indexes,
            index_id,
            index,
            current,
            pending,
            generation,
        })
    }

    impl Selected {
        fn open(index: &File, bytes: &[u8]) -> Result<Self> {
            let current = decode_state_record(bytes, RECORD_LIMIT).map_err(|_| Error::Refused)?;
            let mut selected = Err(Error::Refused);
            // The existing selector calls this predicate only for a valid current generation.
            select_records(Some(&current), None, |name| {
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
            check_root(self.root)?;
            self.indexes.check(self.root, "wiki-index")?;
            self.index.check(&self.indexes.file, self.index_id)?;
            let generation = self
                .generation
                .map(|selected| selected.handoff(&self.index.file))
                .transpose()?;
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
            let pin = Pin::open(parent, name, FileType::RegularFile)?;
            let len = usize::try_from(pin.stat.st_size).map_err(|_| Error::TooLarge)?;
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
            Ok(Self { pin, bytes })
        }

        fn handoff(record: Option<Self>, parent: &File, name: &str) -> Result<Option<Vec<u8>>> {
            if let Some(record) = record {
                record.pin.check(parent, name)?;
                return Ok(Some(record.bytes));
            }
            match fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
                Err(Errno::NOENT) => Ok(None),
                Ok(_) => Err(Error::Changed),
                Err(err) => Err(native_error(err)),
            }
        }
    }

    struct Pin {
        file: File,
        stat: Stat,
    }

    impl Pin {
        fn directory(parent: &File, name: &str) -> Result<Self> {
            Self::open(parent, name, FileType::Directory)
        }

        fn open(parent: &File, name: &str, kind: FileType) -> Result<Self> {
            let named = fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|err| {
                if err == Errno::NOENT {
                    Error::Missing
                } else {
                    native_error(err)
                }
            })?;
            validate(&named, kind)?;
            if named.st_dev != fs::fstat(parent).map_err(native_error)?.st_dev {
                return Err(Error::Refused);
            }
            let mut flags = OFlags::RDONLY
                | OFlags::CLOEXEC
                | OFlags::NOFOLLOW
                | OFlags::NOCTTY
                | OFlags::NONBLOCK;
            if kind == FileType::Directory {
                flags |= OFlags::DIRECTORY;
            }
            let file =
                File::from(fs::openat(parent, name, flags, Mode::empty()).map_err(native_error)?);
            let stat = fs::fstat(&file).map_err(native_error)?;
            if !same(&named, &stat) {
                return Err(Error::Changed);
            }
            let pin = Self { file, stat };
            pin.check(parent, name)?;
            Ok(pin)
        }

        fn check(&self, parent: &File, name: &str) -> Result<()> {
            no_acl(&self.file, &self.stat)?;
            let named =
                fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(native_error)?;
            if !same(&self.stat, &named) {
                return Err(Error::Changed);
            }
            Ok(())
        }
    }

    fn same(a: &Stat, b: &Stat) -> bool {
        a.st_dev == b.st_dev
            && a.st_ino == b.st_ino
            && a.st_uid == b.st_uid
            && a.st_gid == b.st_gid
            && a.st_mode == b.st_mode
            && a.st_nlink == b.st_nlink
            && a.st_size == b.st_size
            && a.st_mtime == b.st_mtime
            && a.st_mtime_nsec == b.st_mtime_nsec
            && a.st_ctime == b.st_ctime
            && a.st_ctime_nsec == b.st_ctime_nsec
    }

    fn check_root(root: &File) -> Result<()> {
        let stat = fs::fstat(root).map_err(native_error)?;
        validate(&stat, FileType::Directory)?;
        no_acl(root, &stat)
    }

    fn validate(stat: &Stat, kind: FileType) -> Result<()> {
        let mode = Mode::from_raw_mode(stat.st_mode);
        let compatible = match kind {
            FileType::Directory => mode == Mode::RWXU,
            // Released atomic JSON writes use 0666 minus umask inside the private directory.
            FileType::RegularFile => {
                stat.st_nlink == 1
                    && mode.contains(Mode::RUSR)
                    && Mode::from_raw_mode(0o644).contains(mode)
            }
            _ => false,
        };
        if !compatible
            || stat.st_ino == 0
            || stat.st_uid != geteuid().as_raw()
            || FileType::from_raw_mode(stat.st_mode) != kind
        {
            return Err(Error::Refused);
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn no_acl(file: &File, stat: &Stat) -> Result<()> {
        let directory = FileType::from_raw_mode(stat.st_mode) == FileType::Directory;
        for name in ["system.posix_acl_access", "system.posix_acl_default"]
            .into_iter()
            .take(if directory { 2 } else { 1 })
        {
            match fs::fgetxattr_query(file, name) {
                Err(Errno::NODATA) => {}
                Ok(_) => return Err(Error::Refused),
                Err(err) => return Err(native_error(err)),
            }
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn no_acl(file: &File, _stat: &Stat) -> Result<()> {
        use std::ffi::{c_int, c_void};
        use std::os::fd::AsRawFd;

        const ACL_TYPE_EXTENDED: c_int = 0x100;
        unsafe extern "C" {
            fn acl_get_fd_np(fd: c_int, kind: c_int) -> *mut c_void;
            fn acl_free(acl: *mut c_void) -> c_int;
        }
        // SAFETY: the file keeps the descriptor open and the returned list is owned.
        let acl = unsafe { acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED) };
        if !acl.is_null() {
            // SAFETY: release this allocation exactly once, without accessing its entries.
            unsafe { acl_free(acl) };
            return Err(Error::Refused);
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(Errno::NOENT.raw_os_error()) {
            Ok(())
        } else {
            Err(io_error(err))
        }
    }

    fn native_error(err: Errno) -> Error {
        match err {
            Errno::NOENT | Errno::LOOP | Errno::NOTDIR => Error::Changed,
            _ => io_error(err.into()),
        }
    }

    fn io_error(err: io::Error) -> Error {
        match err.kind() {
            io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported => Error::Refused,
            kind => Error::Io(kind),
        }
    }
}
