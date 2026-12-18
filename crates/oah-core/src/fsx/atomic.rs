// 원자적 바이트 쓰기: 같은 폴더의 임시 파일에 쓰고 디스크에 내린 뒤 바꿔 넣고, 되읽어 같은지 확인한다.
use super::error::{FsxError, FsxErrorKind};
#[cfg(not(unix))]
pub(super) use access::Access;
#[cfg(unix)]
pub(crate) use access::Access;
#[cfg(windows)]
pub(crate) use access::FileIdentity;
pub(crate) use access::file_identity;
use sha2::{Digest, Sha256};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[path = "access.rs"]
mod access;
mod checked;
pub(crate) use checked::{CheckedStage, ObservedFile};

/// How long a replace or read retries a transient Windows sharing failure (another process has the file open).
const RETRY_FOR: Duration = Duration::from_secs(2);
const RETRY_SLEEP: Duration = Duration::from_millis(50);

/// The SHA-256 of a file's bytes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fingerprint([u8; 32]);

impl Fingerprint {
    pub fn of(bytes: &[u8]) -> Self {
        let digest = Sha256::digest(bytes);
        let mut out = [0u8; 32];
        out.copy_from_slice(&digest);
        Fingerprint(out)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Lowercase hexadecimal, 64 characters.
    pub fn to_hex(self) -> String {
        hex(&self.0)
    }

    /// Reads back the form [`Fingerprint::to_hex`] writes: exactly 64 lowercase hexadecimal characters.
    pub fn from_hex(text: &str) -> Option<Self> {
        let digit = |byte: u8| match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            _ => None,
        };
        let text = text.as_bytes();
        if text.len() != 64 {
            return None;
        }
        let mut out = [0u8; 32];
        for (index, byte) in out.iter_mut().enumerate() {
            *byte = (digit(text[2 * index])? << 4) | digit(text[2 * index + 1])?;
        }
        Some(Fingerprint(out))
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Fingerprint({})", self.to_hex())
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Proof that a write landed: the path and the fingerprint of the bytes read back from it.
///
/// Only [`write_atomic`] and [`publish_new`] create one, after the read-back matched, so holding a receipt means
/// the write was verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteReceipt {
    path: PathBuf,
    fingerprint: Fingerprint,
    len: u64,
}

impl WriteReceipt {
    /// The receipt of a write whose publisher already read `bytes` back from `path` through its own handles.
    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn verified(path: &Path, bytes: &[u8]) -> Self {
        WriteReceipt {
            path: path.to_path_buf(),
            fingerprint: Fingerprint::of(bytes),
            len: bytes.len() as u64,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn fingerprint(&self) -> &Fingerprint {
        &self.fingerprint
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Reads a whole file; a file that does not exist is `None`. Never creates anything.
pub fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, FsxError> {
    optional_read(path, || fs::read(path))
}

/// Reads a regular file without following its final link, with the metadata of the same opened file; a file that
/// does not exist is `None`.
pub(crate) fn read_regular_optional(
    path: &Path,
) -> Result<Option<(Vec<u8>, fs::Metadata)>, FsxError> {
    optional_read(path, || read_regular_with_metadata(path, u64::MAX))
}

fn read_regular(path: &Path, expected_len: usize) -> io::Result<Vec<u8>> {
    let limit = u64::try_from(expected_len)
        .map_err(io::Error::other)?
        .saturating_add(1);
    read_regular_with_metadata(path, limit).map(|(bytes, _)| bytes)
}

fn read_regular_with_metadata(path: &Path, limit: u64) -> io::Result<(Vec<u8>, fs::Metadata)> {
    let (file, metadata) = open_regular(path).map_err(|error| match error {
        RegularOpenError::Inspect(error) | RegularOpenError::Open(error) => error,
    })?;
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes)?;
    Ok((bytes, metadata))
}

pub(crate) enum RegularOpenError {
    Inspect(io::Error),
    Open(io::Error),
}

/// Opens a regular file without following its final link and returns metadata from that file handle.
pub(crate) fn open_regular(path: &Path) -> Result<(fs::File, fs::Metadata), RegularOpenError> {
    let file = open_regular_file(path)?;
    let metadata = regular_file_metadata(&file).map_err(RegularOpenError::Open)?;
    Ok((file, metadata))
}

/// Call `regular_file_metadata` on the returned handle before reading it.
pub(crate) fn open_regular_file(path: &Path) -> Result<fs::File, RegularOpenError> {
    fs::symlink_metadata(path)
        .and_then(|metadata| require_regular(&metadata))
        .map_err(RegularOpenError::Inspect)?;
    open_without_following(path).map_err(RegularOpenError::Open)
}

pub(crate) fn regular_file_metadata(file: &fs::File) -> io::Result<fs::Metadata> {
    let metadata = file.metadata()?;
    require_regular(&metadata)?;
    Ok(metadata)
}

fn optional_read<T>(
    path: &Path,
    operation: impl FnMut() -> io::Result<T>,
) -> Result<Option<T>, FsxError> {
    match retry_sharing(operation) {
        Ok(read) => Ok(Some(read)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(FsxError::io(FsxErrorKind::Io, path, "cannot read", error)),
    }
}

fn require_regular(metadata: &fs::Metadata) -> io::Result<()> {
    #[cfg(windows)]
    let is_reparse = {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    };
    #[cfg(not(windows))]
    let is_reparse = false;

    if metadata.is_file() && !is_reparse {
        Ok(())
    } else {
        Err(not_regular())
    }
}

fn not_regular() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "entry is not a regular file")
}

#[cfg(unix)]
fn open_without_following(path: &Path) -> io::Result<fs::File> {
    use rustix::fs::{Mode, OFlags, open};
    use rustix::io::Errno;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    match open(path, flags, Mode::empty()) {
        Ok(file) => Ok(fs::File::from(file)),
        Err(Errno::LOOP) => Err(not_regular()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(windows)]
fn open_without_following(path: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

#[cfg(not(any(unix, windows)))]
fn open_without_following(_path: &Path) -> io::Result<fs::File> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Replaces `path` with `bytes` atomically and verifies the result.
///
/// The bytes go to a new temporary file in the same folder, which is flushed to disk and renamed over `path`.
/// On Unix the folder is then synced so the rename itself is durable; Windows cannot sync a folder, so there the
/// rename relies on the file system's own journal. Finally the file is read back and compared.
///
/// The folder must exist. On a failure before the rename the temporary file is removed and the destination is
/// untouched ([`FsxErrorKind::Io`]). A failure after the rename is [`FsxErrorKind::Unverified`]: the new bytes may
/// or may not be in place, and nothing is rolled back.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<WriteReceipt, FsxError> {
    let folder = parent_of(path)?;
    let temp = write_temp(&folder, path, bytes)?;
    install_replacement(path, &temp, || Ok(()))?;
    verify(path, bytes, || fs::read(path))
}

/// Publishes a private state file without reading back a potentially newer concurrent write.
pub(crate) fn write_private_atomic(path: &Path, bytes: &[u8]) -> Result<(), FsxError> {
    let folder = parent_of(path)?;
    let temp = create_temp(&folder, path, bytes, TempUse::Private)?;
    install_replacement(path, &temp, || Ok(()))
}

pub(crate) fn write_private_atomic_until(
    path: &Path,
    bytes: &[u8],
    deadline: Instant,
    check_original: impl FnMut() -> io::Result<()>,
) -> Result<(), FsxError> {
    let folder = parent_of(path)?;
    let temp = create_temp(&folder, path, bytes, TempUse::Private)?;
    install_replacement_until(path, &temp, Some(deadline), check_original)
}

pub(crate) fn check_preservable_access(file: &fs::File) -> io::Result<()> {
    Access::read(file).map(|_| ())
}

pub(crate) fn write_atomic_preserving_access(
    path: &Path,
    bytes: &[u8],
    original: (&[u8], fs::File),
) -> Result<WriteReceipt, FsxError> {
    write_atomic_preserving_access_checked(path, bytes, original, || Ok(()))
}

pub(crate) fn write_atomic_preserving_access_checked(
    path: &Path,
    bytes: &[u8],
    original: (&[u8], fs::File),
    mut before_publish: impl FnMut() -> io::Result<()>,
) -> Result<WriteReceipt, FsxError> {
    let folder = parent_of(path)?;
    let (contents, original) = original;
    let (identity, access) = file_identity(&original)
        .and_then(|identity| Ok((identity, Access::read(&original)?)))
        .map_err(|error| {
            FsxError::io(
                FsxErrorKind::Io,
                path,
                "cannot preserve the original file access",
                error,
            )
        })?;
    drop(original);
    let temp = create_temp(&folder, path, bytes, TempUse::Protected(&access))?;
    install_replacement(path, &temp, || {
        before_publish()?;
        let (current, metadata) = open_regular(path).map_err(|error| match error {
            RegularOpenError::Inspect(error) | RegularOpenError::Open(error) => error,
        })?;
        let len = u64::try_from(contents.len()).map_err(io::Error::other)?;
        if metadata.len() == len
            && identity == file_identity(&current)?
            && access == Access::read(&current)?
        {
            let mut current_contents = Vec::new();
            current
                .take(len.saturating_add(1))
                .read_to_end(&mut current_contents)?;
            if current_contents == contents {
                return Ok(());
            }
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "original file or its access protection changed",
        ))
    })?;
    verify(path, bytes, || read_regular(path, bytes.len()))
}

fn install_replacement(
    path: &Path,
    temp: &Path,
    check_original: impl FnMut() -> io::Result<()>,
) -> Result<(), FsxError> {
    install_replacement_until(path, temp, None, check_original)
}

fn install_replacement_until(
    path: &Path,
    temp: &Path,
    deadline: Option<Instant>,
    mut check_original: impl FnMut() -> io::Result<()>,
) -> Result<(), FsxError> {
    let folder = parent_of(path)?;
    if let Err(error) = retry_sharing_until(deadline, || {
        check_original()?;
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        fs::rename(temp, path)
    }) {
        let _ = fs::remove_file(temp);
        return Err(FsxError::io(
            FsxErrorKind::Io,
            path,
            "cannot replace",
            error,
        ));
    }
    sync_folder(&folder).map_err(|error| {
        FsxError::io(
            FsxErrorKind::Unverified,
            path,
            "replaced, but the folder could not be synced",
            error,
        )
    })
}

/// Writes a file that must not exist yet, never replacing one that does.
///
/// The bytes are written and flushed to a temporary sibling, then hard-linked into place, which fails rather
/// than overwrite. On a file system without hard links the file is created exclusively and written in place;
/// an interruption there can leave a partial file, which a later [`publish_new`] reports as existing.
pub fn publish_new(path: &Path, bytes: &[u8]) -> Result<WriteReceipt, FsxError> {
    let folder = parent_of(path)?;
    if fs::symlink_metadata(path).is_ok() {
        return Err(FsxError::new(
            FsxErrorKind::Exists,
            path,
            "already exists and is never overwritten",
        ));
    }
    let temp = write_temp(&folder, path, bytes)?;
    let linked = fs::hard_link(&temp, path);
    let _ = fs::remove_file(&temp);
    match linked {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Err(FsxError::new(
                FsxErrorKind::Exists,
                path,
                "already exists and is never overwritten",
            ));
        }
        Err(_) => write_exclusive(path, bytes)?,
    }
    sync_folder(&folder).map_err(|error| {
        FsxError::io(
            FsxErrorKind::Unverified,
            path,
            "written, but the folder could not be synced",
            error,
        )
    })?;
    verify(path, bytes, || fs::read(path))
}

/// Writes a new private file (`0600` without extended ACLs on Unix; protected user-only DACL on
/// Windows) that must not exist yet, never replacing one that does.
#[cfg(test)]
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) fn publish_new_private(path: &Path, bytes: &[u8]) -> Result<WriteReceipt, FsxError> {
    publish_new_private_checked(path, bytes, || Ok(()))
}

#[cfg(any(not(unix), test))]
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) fn publish_new_private_checked(
    path: &Path,
    bytes: &[u8],
    mut before_publish: impl FnMut() -> io::Result<()>,
) -> Result<WriteReceipt, FsxError> {
    let folder = parent_of(path)?;
    if fs::symlink_metadata(path).is_ok() {
        return Err(FsxError::new(
            FsxErrorKind::Exists,
            path,
            "already exists and is never overwritten",
        ));
    }
    let temp = create_temp(&folder, path, bytes, TempUse::VerifiedPrivate)?;
    let moved = retry_sharing(|| {
        before_publish()?;
        super::rename_new(&temp, path)
    });
    match moved {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(&temp);
            return Err(FsxError::new(
                FsxErrorKind::Exists,
                path,
                "already exists and is never overwritten",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::Unsupported => {
            let linked = before_publish().and_then(|()| fs::hard_link(&temp, path));
            let _ = fs::remove_file(&temp);
            match linked {
                Ok(()) => {}
                Err(link_err) if link_err.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(FsxError::new(
                        FsxErrorKind::Exists,
                        path,
                        "already exists and is never overwritten",
                    ));
                }
                Err(link_err) => {
                    return Err(FsxError::io(
                        FsxErrorKind::Io,
                        path,
                        "cannot publish new private file",
                        link_err,
                    ));
                }
            }
        }
        Err(error) => {
            let _ = fs::remove_file(&temp);
            return Err(FsxError::io(
                FsxErrorKind::Io,
                path,
                "cannot publish new private file",
                error,
            ));
        }
    }
    sync_folder(&folder).map_err(|error| {
        FsxError::io(
            FsxErrorKind::Unverified,
            path,
            "written, but the folder could not be synced",
            error,
        )
    })?;
    verify(path, bytes, || read_regular_private(path, bytes.len()))
}

#[cfg(any(not(unix), test))]
#[cfg_attr(target_os = "linux", allow(dead_code))]
fn read_regular_private(path: &Path, expected_len: usize) -> io::Result<Vec<u8>> {
    let limit = u64::try_from(expected_len)
        .map_err(io::Error::other)?
        .saturating_add(1);
    let (file, _) = open_regular(path).map_err(|error| match error {
        RegularOpenError::Inspect(error) | RegularOpenError::Open(error) => error,
    })?;
    Access::verify_private(&file, path)?;
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(unix)]
pub(crate) fn open_regular_at(
    dir: &fs::File,
    name: &std::ffi::OsStr,
) -> Result<(fs::File, fs::Metadata), RegularOpenError> {
    use rustix::fs::{self as rx, AtFlags, FileType, Mode, OFlags};
    use rustix::io::Errno;

    let stat = rx::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)
        .map_err(|err| RegularOpenError::Inspect(err.into()))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(RegularOpenError::Inspect(not_regular()));
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match rx::openat(dir, name, flags, Mode::empty()) {
        Ok(fd) => fs::File::from(fd),
        Err(Errno::LOOP) => return Err(RegularOpenError::Open(not_regular())),
        Err(err) => return Err(RegularOpenError::Open(err.into())),
    };
    let metadata = regular_file_metadata(&file).map_err(RegularOpenError::Open)?;
    Ok((file, metadata))
}

#[cfg(unix)]
fn create_temp_at_dir(
    dir: &fs::File,
    path: &Path,
    name: &std::ffi::OsStr,
    bytes: &[u8],
    usage: TempUse<'_>,
) -> Result<std::ffi::OsString, FsxError> {
    use rustix::fs::{self as rx, AtFlags, Mode, OFlags};
    use rustix::io::Errno;

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let display_name = name.to_string_lossy();
    let prefix = if cfg!(target_os = "macos")
        && matches!(usage, TempUse::Protected(_) | TempUse::VerifiedPrivate)
    {
        "oah-"
    } else {
        "."
    };
    let parent = path.parent().unwrap_or_else(|| Path::new("/"));
    let flags = OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mode = Mode::from_raw_mode(0o600);
    let mut attempt = 0;
    loop {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos())
            .unwrap_or(0);
        let temp_name = std::ffi::OsString::from(format!(
            "{prefix}{display_name}.{}.{nanos:08x}{:04x}{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed) & 0xffff,
            usage.suffix()
        ));
        match rx::openat(dir, &temp_name, flags, mode) {
            Ok(fd) => {
                let mut file = fs::File::from(fd);
                let temp_display = parent.join(&temp_name);
                let prepared = match usage {
                    TempUse::Protected(access) => access.prepare(&file),
                    TempUse::VerifiedPrivate => Access::verify_private(&file, &temp_display),
                    TempUse::Data | TempUse::Private | TempUse::Executable => Ok(()),
                };
                let written = prepared
                    .map_err(|error| ("cannot match the temporary file access protection", error))
                    .and_then(|()| {
                        file.write_all(bytes)
                            .map_err(|error| ("cannot write the temporary file", error))
                    })
                    .and_then(|()| {
                        file.sync_all()
                            .map_err(|error| ("cannot write the temporary file", error))
                    });
                drop(file);
                return match written {
                    Ok(()) => Ok(temp_name),
                    Err((what, error)) => {
                        let _ = rx::unlinkat(dir, &temp_name, AtFlags::empty());
                        Err(FsxError::io(FsxErrorKind::Io, path, what, error))
                    }
                };
            }
            Err(Errno::EXIST) if attempt < 16 => {
                attempt += 1;
            }
            Err(error) => {
                return Err(FsxError::io(
                    FsxErrorKind::Io,
                    path,
                    "cannot create a temporary file beside it",
                    error.into(),
                ));
            }
        }
    }
}

#[cfg(unix)]
pub(crate) fn write_atomic_preserving_access_at_dir(
    dir: &fs::File,
    path: &Path,
    name: &std::ffi::OsStr,
    bytes: &[u8],
    original: (&[u8], fs::File),
    mut before_publish: impl FnMut() -> io::Result<()>,
) -> Result<WriteReceipt, FsxError> {
    use rustix::fs::{self as rx, AtFlags};

    let (contents, original) = original;
    let (identity, access) = file_identity(&original)
        .and_then(|identity| Ok((identity, Access::read(&original)?)))
        .map_err(|error| {
            FsxError::io(
                FsxErrorKind::Io,
                path,
                "cannot preserve the original file access",
                error,
            )
        })?;
    drop(original);
    let temp_name = create_temp_at_dir(dir, path, name, bytes, TempUse::Protected(&access))?;

    let publish_step = (|| -> io::Result<()> {
        before_publish()?;
        let (current, metadata) = open_regular_at(dir, name).map_err(|error| match error {
            RegularOpenError::Inspect(error) | RegularOpenError::Open(error) => error,
        })?;
        let len = u64::try_from(contents.len()).map_err(io::Error::other)?;
        if metadata.len() == len
            && identity == file_identity(&current)?
            && access == Access::read(&current)?
        {
            let mut current_contents = Vec::new();
            current
                .take(len.saturating_add(1))
                .read_to_end(&mut current_contents)?;
            if current_contents == contents {
                rx::renameat(dir, &temp_name, dir, name).map_err(io::Error::from)?;
                return Ok(());
            }
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "original file or its access protection changed",
        ))
    })();
    if let Err(error) = publish_step {
        let _ = rx::unlinkat(dir, &temp_name, AtFlags::empty());
        return Err(FsxError::io(
            FsxErrorKind::Io,
            path,
            "cannot replace",
            error,
        ));
    }
    rx::fsync(dir).map_err(|error| {
        FsxError::io(
            FsxErrorKind::Unverified,
            path,
            "replaced, but the folder could not be synced",
            error.into(),
        )
    })?;
    verify(path, bytes, || {
        let limit = u64::try_from(bytes.len())
            .map_err(io::Error::other)?
            .saturating_add(1);
        let (file, _) = open_regular_at(dir, name).map_err(|error| match error {
            RegularOpenError::Inspect(error) | RegularOpenError::Open(error) => error,
        })?;
        let mut actual = Vec::new();
        file.take(limit).read_to_end(&mut actual)?;
        Ok(actual)
    })
}

#[cfg(unix)]
pub(crate) fn publish_new_private_at_dir(
    dir: &fs::File,
    path: &Path,
    name: &std::ffi::OsStr,
    bytes: &[u8],
    mut before_publish: impl FnMut() -> io::Result<()>,
) -> Result<WriteReceipt, FsxError> {
    use rustix::fs::{self as rx, AtFlags};

    if rx::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).is_ok() {
        return Err(FsxError::new(
            FsxErrorKind::Exists,
            path,
            "already exists and is never overwritten",
        ));
    }
    let temp_name = create_temp_at_dir(dir, path, name, bytes, TempUse::VerifiedPrivate)?;
    if let Err(error) = before_publish() {
        let _ = rx::unlinkat(dir, &temp_name, AtFlags::empty());
        return Err(FsxError::io(
            FsxErrorKind::Io,
            path,
            "cannot publish new private file",
            error,
        ));
    }
    let moved = rename_new_at_dir(dir, &temp_name, name);
    match moved {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let _ = rx::unlinkat(dir, &temp_name, AtFlags::empty());
            return Err(FsxError::new(
                FsxErrorKind::Exists,
                path,
                "already exists and is never overwritten",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::Unsupported => {
            let linked =
                rx::linkat(dir, &temp_name, dir, name, AtFlags::empty()).map_err(io::Error::from);
            let _ = rx::unlinkat(dir, &temp_name, AtFlags::empty());
            match linked {
                Ok(()) => {}
                Err(link_err) if link_err.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(FsxError::new(
                        FsxErrorKind::Exists,
                        path,
                        "already exists and is never overwritten",
                    ));
                }
                Err(link_err) => {
                    return Err(FsxError::io(
                        FsxErrorKind::Io,
                        path,
                        "cannot publish new private file",
                        link_err,
                    ));
                }
            }
        }
        Err(error) => {
            let _ = rx::unlinkat(dir, &temp_name, AtFlags::empty());
            return Err(FsxError::io(
                FsxErrorKind::Io,
                path,
                "cannot publish new private file",
                error,
            ));
        }
    }
    rx::fsync(dir).map_err(|error| {
        FsxError::io(
            FsxErrorKind::Unverified,
            path,
            "written, but the folder could not be synced",
            error.into(),
        )
    })?;
    verify(path, bytes, || {
        let limit = u64::try_from(bytes.len())
            .map_err(io::Error::other)?
            .saturating_add(1);
        let (file, _) = open_regular_at(dir, name).map_err(|error| match error {
            RegularOpenError::Inspect(error) | RegularOpenError::Open(error) => error,
        })?;
        Access::verify_private(&file, path)?;
        let mut actual = Vec::new();
        file.take(limit).read_to_end(&mut actual)?;
        Ok(actual)
    })
}

#[cfg(unix)]
fn rename_new_at_dir(
    dir: &fs::File,
    from: &std::ffi::OsStr,
    to: &std::ffi::OsStr,
) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    {
        use rustix::fs::{RenameFlags, renameat_with};
        renameat_with(dir, from, dir, to, RenameFlags::NOREPLACE)?;
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    {
        let _ = (dir, from, to);
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// Publishes an executable at `path` only after `check` accepted it (CONTRACTS C7).
///
/// The bytes go to a new temporary sibling, whose name ends in `.exe` on Windows, and are flushed; on Unix it
/// gets mode `0755`. Then `check` runs on the temporary path, before any rename. A rejection removes the
/// temporary file, leaves `path` untouched and is returned as `Ok(Err(rejection))`. An accepted file is renamed
/// over `path`, the folder synced and the result read back, with the classes of [`write_atomic`]: `Io` before
/// the rename (destination untouched, temporary file removed), `Unverified` after it.
pub fn publish_executable<E>(
    path: &Path,
    bytes: &[u8],
    check: impl FnOnce(&Path) -> Result<(), E>,
) -> Result<Result<WriteReceipt, E>, FsxError> {
    let folder = parent_of(path)?;
    let temp = create_temp(&folder, path, bytes, TempUse::Executable)?;
    if let Err(rejection) = check(&temp) {
        let _ = fs::remove_file(&temp);
        return Ok(Err(rejection));
    }
    if let Err(error) = retry_sharing(|| fs::rename(&temp, path)) {
        let _ = fs::remove_file(&temp);
        return Err(FsxError::io(
            FsxErrorKind::Io,
            path,
            "cannot replace",
            error,
        ));
    }
    sync_folder(&folder).map_err(|error| {
        FsxError::io(
            FsxErrorKind::Unverified,
            path,
            "replaced, but the folder could not be synced",
            error,
        )
    })?;
    verify(path, bytes, || read_regular(path, bytes.len())).map(Ok)
}

fn write_exclusive(path: &Path, bytes: &[u8]) -> Result<(), FsxError> {
    let mut file = match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Err(FsxError::new(
                FsxErrorKind::Exists,
                path,
                "already exists and is never overwritten",
            ));
        }
        Err(error) => return Err(FsxError::io(FsxErrorKind::Io, path, "cannot create", error)),
    };
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    if let Err(error) = written {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(FsxError::io(FsxErrorKind::Io, path, "cannot write", error));
    }
    Ok(())
}

fn parent_of(path: &Path) -> Result<PathBuf, FsxError> {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => Ok(parent.to_path_buf()),
        _ => Err(FsxError::new(
            FsxErrorKind::Io,
            path,
            "has no parent folder; use an absolute path",
        )),
    }
}

/// Creates a uniquely named temporary file beside `path`, writes `bytes`, flushes them to disk and returns its
/// path. The temporary file is removed again on any failure.
fn write_temp(folder: &Path, path: &Path, bytes: &[u8]) -> Result<PathBuf, FsxError> {
    create_temp(folder, path, bytes, TempUse::Data)
}

#[derive(Clone, Copy)]
enum TempUse<'a> {
    Data,
    Private,
    VerifiedPrivate,
    Protected(&'a Access),
    Executable,
}

impl TempUse<'_> {
    fn suffix(self) -> &'static str {
        match self {
            TempUse::Executable if cfg!(windows) => ".tmp.exe",
            TempUse::Data
            | TempUse::Private
            | TempUse::VerifiedPrivate
            | TempUse::Protected(_)
            | TempUse::Executable => ".tmp",
        }
    }
}

#[cfg(unix)]
fn set_temp_mode(file: &fs::File, usage: TempUse<'_>) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    match usage {
        TempUse::Executable => file.set_permissions(fs::Permissions::from_mode(0o755)),
        TempUse::Data | TempUse::Private | TempUse::VerifiedPrivate | TempUse::Protected(_) => {
            Ok(())
        }
    }
}

#[cfg(not(unix))]
fn set_temp_mode(_file: &fs::File, _usage: TempUse<'_>) -> io::Result<()> {
    Ok(())
}

fn create_temp(
    folder: &Path,
    path: &Path,
    bytes: &[u8],
    usage: TempUse<'_>,
) -> Result<PathBuf, FsxError> {
    create_temp_file(folder, path, bytes, usage, false).map(|(path, _)| path)
}

fn create_temp_file(
    folder: &Path,
    path: &Path,
    bytes: &[u8],
    usage: TempUse<'_>,
    keep_open: bool,
) -> Result<(PathBuf, fs::File), FsxError> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    // On macOS exFAT gives a dot-prefixed file a native hidden flag at creation.
    let prefix = if cfg!(target_os = "macos")
        && matches!(usage, TempUse::Protected(_) | TempUse::VerifiedPrivate)
    {
        "oah-"
    } else {
        "."
    };
    let mut attempt = 0;
    loop {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos())
            .unwrap_or(0);
        let temp = folder.join(format!(
            "{prefix}{name}.{}.{nanos:08x}{:04x}{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed) & 0xffff,
            usage.suffix()
        ));
        let opened = open_temp_candidate(&temp, usage, keep_open);
        match opened {
            Ok(mut file) => {
                let prepared = match usage {
                    TempUse::Protected(access) => access.prepare(&file),
                    TempUse::VerifiedPrivate => Access::verify_private(&file, &temp),
                    TempUse::Data | TempUse::Private | TempUse::Executable => Ok(()),
                };
                let written = prepared
                    .map_err(|error| ("cannot match the temporary file access protection", error))
                    .and_then(|()| {
                        file.write_all(bytes)
                            .map_err(|error| ("cannot write the temporary file", error))
                    })
                    .and_then(|()| {
                        set_temp_mode(&file, usage)
                            .map_err(|error| ("cannot set the temporary file permissions", error))
                    })
                    .and_then(|()| {
                        file.sync_all()
                            .map_err(|error| ("cannot write the temporary file", error))
                    });
                return match written {
                    Ok(()) => Ok((temp, file)),
                    Err((what, error)) => {
                        if keep_open {
                            let _ = checked::remove_named(&temp, &file);
                        } else {
                            drop(file);
                            let _ = fs::remove_file(&temp);
                        }
                        Err(FsxError::io(FsxErrorKind::Io, path, what, error))
                    }
                };
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempt < 16 => {
                attempt += 1;
            }
            Err(error) => {
                return Err(FsxError::io(
                    FsxErrorKind::Io,
                    path,
                    "cannot create a temporary file beside it",
                    error,
                ));
            }
        }
    }
}

fn open_temp_candidate(temp: &Path, usage: TempUse<'_>, keep_open: bool) -> io::Result<fs::File> {
    #[cfg(windows)]
    if matches!(usage, TempUse::VerifiedPrivate) {
        let _ = keep_open;
        return crate::fsx::validation::create_private_file(temp);
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    // A checked stage holds its handle across the rename. Windows must share delete
    // access for that rename and read access for the identity check on the new name.
    if matches!(
        usage,
        TempUse::Private | TempUse::VerifiedPrivate | TempUse::Protected(_)
    ) && !(cfg!(windows) && keep_open)
    {
        Access::configure(&mut options);
    }
    options.open(temp)
}

fn verify(
    path: &Path,
    expected: &[u8],
    read: impl FnMut() -> io::Result<Vec<u8>>,
) -> Result<WriteReceipt, FsxError> {
    let actual = retry_sharing(read).map_err(|error| {
        FsxError::io(
            FsxErrorKind::Unverified,
            path,
            "written, but it cannot be read back",
            error,
        )
    })?;
    if actual != expected {
        return Err(FsxError::new(
            FsxErrorKind::Unverified,
            path,
            "written, but the bytes read back differ from the bytes written",
        ));
    }
    Ok(WriteReceipt {
        path: path.to_path_buf(),
        fingerprint: Fingerprint::of(&actual),
        len: actual.len() as u64,
    })
}

#[cfg(unix)]
fn sync_folder(folder: &Path) -> io::Result<()> {
    fs::File::open(folder)?.sync_all()
}

#[cfg(not(unix))]
fn sync_folder(_folder: &Path) -> io::Result<()> {
    // Windows cannot open a folder for syncing through the standard library; NTFS journals the rename.
    Ok(())
}

/// Retries an operation for a short while when Windows reports a sharing violation (another process has the
/// file open), which clears by itself. Elsewhere it runs once.
fn retry_sharing<T>(operation: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    retry_sharing_until(None, operation)
}

fn retry_sharing_until<T>(
    deadline: Option<Instant>,
    mut operation: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    let retry_until = Instant::now() + RETRY_FOR;
    let stop = deadline.map_or(retry_until, |deadline| deadline.min(retry_until));
    loop {
        match operation() {
            Err(error) if cfg!(windows) && is_transient_sharing(&error) => {
                let remaining = stop.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(error);
                }
                std::thread::sleep(RETRY_SLEEP.min(remaining));
            }
            other => return other,
        }
    }
}

fn is_transient_sharing(error: &io::Error) -> bool {
    // ERROR_ACCESS_DENIED (5), ERROR_SHARING_VIOLATION (32) and ERROR_LOCK_VIOLATION (33).
    error.kind() == io::ErrorKind::PermissionDenied || matches!(error.raw_os_error(), Some(32 | 33))
}

#[cfg(all(test, any(target_os = "macos", windows)))]
#[path = "atomic_access_tests.rs"]
mod access_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(unix, windows))]
    #[cfg_attr(
        windows,
        ignore = "requires permission to create Windows file symlinks"
    )]
    #[test]
    fn opening_without_following_never_returns_the_link_target() {
        #[cfg(unix)]
        use std::os::unix::fs::symlink;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_file as symlink;

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("data");
        let link = dir.path().join("alias");
        fs::write(&target, b"inert data").unwrap();
        symlink(&target, &link).unwrap();

        let handle = open_without_following(&target).unwrap();
        require_regular(&handle.metadata().unwrap()).unwrap();
        if let Ok(handle) = open_without_following(&link) {
            assert!(require_regular(&handle.metadata().unwrap()).is_err());
        }
    }

    #[test]
    fn post_publication_readback_failures_issue_no_receipt_or_self_write() {
        use crate::fsx::{SelfWriteMatch, SelfWrites};
        for replacement in [None, Some(b"external bytes".as_slice())] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config.toml");
            let expected = b"published bytes";
            let temp = write_temp(dir.path(), &path, expected).unwrap();
            fs::rename(&temp, &path).unwrap();
            sync_folder(dir.path()).unwrap();
            match replacement {
                None => fs::remove_file(&path).unwrap(),
                Some(bytes) => fs::write(&path, bytes).unwrap(),
            }
            let registry = SelfWrites::new();
            let result = verify(&path, expected, || fs::read(&path));
            if let Ok(receipt) = &result {
                registry.record(receipt);
            }
            let error = result.unwrap_err();
            assert_eq!(error.kind(), FsxErrorKind::Unverified);
            assert_eq!(error.io_error().is_some(), replacement.is_none());
            assert_eq!(registry.pending(&path), 0);
            assert_eq!(registry.observe(&path, expected), SelfWriteMatch::External);
            assert_eq!(read_optional(&path).unwrap().as_deref(), replacement);
        }
    }

    #[test]
    fn fingerprint_hex_is_the_sha256_of_the_bytes() {
        assert_eq!(
            Fingerprint::of(b"abc").to_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            Fingerprint::of(b"").to_hex(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn a_path_without_a_parent_is_refused_before_any_write() {
        let error = write_atomic(Path::new("relative-name"), b"x").unwrap_err();
        assert_eq!(error.kind(), FsxErrorKind::Io);
        assert!(!Path::new("relative-name").exists());
    }
}
