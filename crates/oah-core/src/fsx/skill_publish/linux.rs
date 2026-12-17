use super::native::{Dir, FileAccess, Kind, LockAttempt};
use super::{ObjectId, PublishError};
use rustix::fs::{self as rx, AtFlags, FileType, Mode, OFlags, RenameFlags, Statx, StatxFlags};
use rustix::io::Errno;
use std::ffi::{OsStr, OsString};
use std::fs::{File, TryLockError};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, PublishError>;

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

// Local Linux filesystems that enforce handle-anchored `openat`/`O_NOFOLLOW`,
// atomic `renameat2(RENAME_NOREPLACE | RENAME_EXCHANGE)`, `flock`, and `statx`.
// Network (NFS/CIFS/SMB/9P/Ceph), FUSE/virtiofs, FAT/exFAT, and virtual
// filesystems (procfs/sysfs) are refused as `Unsupported`.
const EXT4_SUPER_MAGIC: rx::FsWord = 0xef53;
const XFS_SUPER_MAGIC: rx::FsWord = 0x5846_5342;
const BTRFS_SUPER_MAGIC: rx::FsWord = 0x9123_683e;
const F2FS_SUPER_MAGIC: rx::FsWord = 0xf2f5_2010;
const BCACHEFS_SUPER_MAGIC: rx::FsWord = 0xca45_1a4e;
const TMPFS_MAGIC: rx::FsWord = 0x0102_1994;
const OVERLAYFS_SUPER_MAGIC: rx::FsWord = 0x794c_7630;

fn is_supported_local_fs(fs_type: rx::FsWord) -> bool {
    matches!(
        fs_type,
        EXT4_SUPER_MAGIC
            | XFS_SUPER_MAGIC
            | BTRFS_SUPER_MAGIC
            | F2FS_SUPER_MAGIC
            | BCACHEFS_SUPER_MAGIC
            | TMPFS_MAGIC
            | OVERLAYFS_SUPER_MAGIC
    )
}

fn native(err: Errno) -> PublishError {
    match err {
        Errno::LOOP | Errno::NOTDIR => PublishError::UnsafePath,
        Errno::XDEV | Errno::NOTSUP | Errno::NOSYS => PublishError::Unsupported,
        _ => io::Error::from(err).into(),
    }
}

fn rename_native(err: Errno) -> PublishError {
    match err {
        Errno::INVAL => PublishError::Unsupported,
        other => native(other),
    }
}

fn object_id_from_statx(stat: &Statx) -> Result<ObjectId> {
    let required = StatxFlags::BASIC_STATS | StatxFlags::BTIME;
    if !StatxFlags::from_bits_retain(stat.stx_mask).contains(required) || stat.stx_ino == 0 {
        return Err(PublishError::Unsupported);
    }
    let birth_seconds =
        u64::try_from(stat.stx_btime.tv_sec).map_err(|_| PublishError::Unsupported)?;
    Ok(ObjectId {
        volume: u64::from(rx::makedev(stat.stx_dev_major, stat.stx_dev_minor)),
        index: stat.stx_ino,
        birth_seconds,
        birth_nanos: stat.stx_btime.tv_nsec,
    })
}

pub(super) fn root(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(PublishError::UnsafePath);
    }
    Ok(PathBuf::from("/"))
}

pub(super) fn open_root(path: &Path) -> Result<File> {
    rx::open(path, DIRECTORY, Mode::empty())
        .map(File::from)
        .map_err(native)
}

pub(super) fn qualify(file: &File) -> Result<()> {
    let stat = rx::fstatfs(file).map_err(native)?;
    if !is_supported_local_fs(stat.f_type) {
        return Err(PublishError::Unsupported);
    }
    Ok(())
}

pub(super) fn identity(file: &File) -> Result<ObjectId> {
    let stat = rx::statx(
        file,
        "",
        AtFlags::EMPTY_PATH,
        StatxFlags::BASIC_STATS | StatxFlags::BTIME,
    )
    .map_err(native)?;
    object_id_from_statx(&stat)
}

pub(super) fn check_named(parent: &Dir, dir: &Dir) -> Result<()> {
    let name = dir.path().file_name().ok_or(PublishError::UnsafePath)?;
    let stat = rx::statx(
        parent.file(),
        name,
        AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT,
        StatxFlags::BASIC_STATS | StatxFlags::BTIME,
    )
    .map_err(native)?;
    if FileType::from_raw_mode(u32::from(stat.stx_mode)) != FileType::Directory {
        return Err(PublishError::UnsafePath);
    }
    let Ok(observed) = object_id_from_statx(&stat) else {
        return Err(PublishError::UnsafePath);
    };
    if &observed != dir.id() {
        return Err(PublishError::UnsafePath);
    }
    Ok(())
}

pub(super) fn open_dir(dir: &Dir, name: &OsStr) -> Result<File> {
    rx::openat(dir.file(), name, DIRECTORY, Mode::empty())
        .map(File::from)
        .map_err(native)
}

pub(super) fn verify_user_skill_directory(dir: &Dir, above_home: bool) -> Result<()> {
    crate::fsx::validation::verify_user_skill_directory(dir.file(), dir.path(), above_home)
        .map_err(PublishError::UntrustedDirectory)
}

pub(super) fn names(dir: &Dir) -> Result<Vec<OsString>> {
    let entries = rx::Dir::read_from(dir.file()).map_err(native)?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(native)?;
        let name = entry.file_name().to_bytes();
        if !matches!(name, b"." | b"..") {
            names.push(OsStr::from_bytes(name).to_owned());
        }
    }
    Ok(names)
}

pub(super) fn mkdir(dir: &Dir, name: &str) -> Result<()> {
    rx::mkdirat(dir.file(), name, Mode::RWXU).map_err(native)
}

pub(super) fn regular(dir: &Dir, name: &str, access: FileAccess) -> Result<File> {
    let flags = match access {
        FileAccess::Read | FileAccess::ReadShared | FileAccess::Remove => OFlags::RDONLY,
        FileAccess::Create => OFlags::RDWR | OFlags::CREATE | OFlags::EXCL,
        FileAccess::Lock => OFlags::RDWR | OFlags::CREATE,
    } | OFlags::NOFOLLOW
        | OFlags::CLOEXEC
        | OFlags::NONBLOCK;
    let file =
        File::from(rx::openat(dir.file(), name, flags, Mode::RUSR | Mode::WUSR).map_err(native)?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(PublishError::UnsafePath);
    }
    Ok(file)
}

pub(super) fn rename_new(
    dir: &Dir,
    name: &str,
    dest: &Dir,
    to: &str,
    expected: &ObjectId,
) -> Result<()> {
    let source = open_dir(dir, name.as_ref())?;
    if identity(&source)? != *expected {
        return Err(PublishError::Changed);
    }
    rx::renameat_with(dir.file(), name, dest.file(), to, RenameFlags::NOREPLACE)
        .map_err(rename_native)?;
    let landed = open_dir(dest, to.as_ref()).and_then(|file| identity(&file));
    if !landed.is_ok_and(|id| id == *expected) {
        return Err(PublishError::MovedUnverified {
            path: dest.path().join(to),
        });
    }
    Ok(())
}

pub(super) fn sync_dir(dir: &Dir) -> Result<()> {
    rx::fsync(dir.file()).map_err(native)
}

pub(super) fn permissions(file: &File) -> Result<u32> {
    Ok(file.metadata()?.mode() & 0o7777)
}

const SYSTEM_SELINUX: &[u8] = b"security.selinux\0";

fn classify_flistxattr(result: std::result::Result<usize, Errno>, names: &[u8]) -> Result<()> {
    // Allow only an empty xattr list or the sole kernel-managed SELinux MAC label;
    // separate `Errno::NOTSUP` into `Unsupported` and refuse user xattrs, extended
    // POSIX ACLs, file capabilities, and any other attached metadata.
    match result {
        Ok(0) => Ok(()),
        Ok(n) if names.get(..n) == Some(SYSTEM_SELINUX) => Ok(()),
        Err(Errno::NOTSUP) => Err(PublishError::Unsupported),
        Ok(_) | Err(Errno::RANGE) => Err(PublishError::Changed),
        Err(err) => Err(native(err)),
    }
}

pub(super) fn plain_payload(file: &File) -> Result<()> {
    let mut names = [0u8; SYSTEM_SELINUX.len()];
    classify_flistxattr(rx::flistxattr(file, &mut names[..]), &names)
}

pub(super) fn remove_file(dir: &Dir, name: &str, file: &File) -> Result<()> {
    let current = regular(dir, name, FileAccess::Read)?;
    if identity(&current)? != identity(file)? {
        return Err(PublishError::Changed);
    }
    rx::unlinkat(dir.file(), name, AtFlags::empty()).map_err(native)
}

pub(super) fn remove_empty(dir: &Dir, name: &str, expected: &ObjectId) -> Result<()> {
    let file = open_dir(dir, name.as_ref())?;
    if identity(&file)? != *expected {
        return Err(PublishError::Changed);
    }
    plain_payload(&file)?;
    rx::unlinkat(dir.file(), name, AtFlags::REMOVEDIR).map_err(native)
}

pub(super) fn entries(dir: &Dir, limit: usize) -> Result<(Vec<(OsString, Kind)>, bool)> {
    let mut found = Vec::new();
    for entry in rx::Dir::read_from(dir.file()).map_err(native)? {
        let entry = entry.map_err(native)?;
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        if found.len() == limit {
            return Ok((found, true));
        }
        let kind = match entry.file_type() {
            rx::FileType::Directory => Kind::Dir,
            rx::FileType::RegularFile => Kind::File,
            rx::FileType::Unknown => {
                match rx::statat(dir.file(), name, AtFlags::SYMLINK_NOFOLLOW)
                    .map(|stat| rx::FileType::from_raw_mode(stat.st_mode))
                {
                    Ok(rx::FileType::Directory) => Kind::Dir,
                    Ok(rx::FileType::RegularFile) => Kind::File,
                    _ => Kind::Other,
                }
            }
            _ => Kind::Other,
        };
        found.push((OsStr::from_bytes(name.to_bytes()).to_owned(), kind));
    }
    Ok((found, false))
}

pub(super) fn mkdir_shared(dir: &Dir, name: &str) -> Result<()> {
    // The process umask applies, as it does to a folder the standard library makes.
    rx::mkdirat(dir.file(), name, Mode::from_raw_mode(0o777)).map_err(native)
}

pub(super) fn stage(dir: &Dir, name: &str, private: bool) -> Result<File> {
    let flags = OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mode = Mode::from_raw_mode(if private { 0o600 } else { 0o666 });
    rx::openat(dir.file(), name, flags, mode)
        .map(File::from)
        .map_err(native)
}

pub(super) fn copy_permissions(from: &File, to: &File) -> io::Result<()> {
    to.set_permissions(from.metadata()?.permissions())
}

pub(super) fn open_file(dir: &Dir, name: &str, _hold: bool) -> Result<File> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    for _ in 0..8 {
        let file = File::from(rx::openat(dir.file(), name, flags, Mode::empty()).map_err(native)?);
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(PublishError::UnsafePath);
        }
        match meta.nlink() {
            1 => return Ok(file),
            // Replaced between the open and this look: the name now has its successor, so open that.
            0 => {}
            _ => return Err(PublishError::UnsafePath),
        }
    }
    Err(PublishError::Busy)
}

/// Whether `name` in `dir` is, without following a link, the open `file`.
fn is_entry(dir: &Dir, name: &str, file: &File) -> Result<bool> {
    let held = identity(file)?;
    match rx::statx(
        dir.file(),
        name,
        AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT,
        StatxFlags::BASIC_STATS | StatxFlags::BTIME,
    ) {
        Ok(stat) => Ok(object_id_from_statx(&stat).is_ok_and(|observed| observed == held)),
        Err(Errno::NOENT) => Ok(false),
        Err(err) => Err(native(err)),
    }
}

pub(super) fn try_lock(dir: &Dir, name: &str) -> Result<LockAttempt> {
    let flags =
        OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let file = match rx::openat(dir.file(), name, flags, Mode::from_raw_mode(0o666)) {
        Ok(file) => File::from(file),
        // The holder removed the lock file between the lookup and the open of this create-or-open.
        Err(Errno::NOENT) => return Ok(LockAttempt::Retry),
        Err(err) => return Err(native(err)),
    };
    let metadata = file.metadata()?;
    if metadata.nlink() == 0 {
        return Ok(LockAttempt::Retry);
    }
    if !metadata.is_file() || metadata.nlink() != 1 || metadata.len() != 0 {
        return Err(PublishError::UnsafePath);
    }
    match file.try_lock() {
        // A releasing holder removes the name before unlocking, so only a lock on the file the name still has
        // counts.
        Ok(()) if is_entry(dir, name, &file)? => Ok(LockAttempt::Held(file)),
        Ok(()) => Ok(LockAttempt::Retry),
        Err(TryLockError::WouldBlock) => Ok(LockAttempt::Busy),
        Err(TryLockError::Error(err)) => Err(err.into()),
    }
}

pub(super) fn unlock(dir: &Dir, name: &str, file: File) -> Result<()> {
    let removed = match is_entry(dir, name, &file) {
        Ok(true) => rx::unlinkat(dir.file(), name, AtFlags::empty()).map_err(native),
        Ok(false) => Ok(()),
        Err(err) => Err(err),
    };
    drop(file);
    removed
}

/// Gives the staged `file` the vacant name `name`; never replaces an entry.
pub(super) fn install_file(dir: &Dir, staged: &str, file: &File, name: &str) -> Result<()> {
    if !is_entry(dir, staged, file)? {
        return Err(PublishError::Changed);
    }
    rx::renameat_with(dir.file(), staged, dir.file(), name, RenameFlags::NOREPLACE)
        .map_err(rename_native)?;
    if !is_entry(dir, name, file).is_ok_and(|same| same) {
        return Err(PublishError::MovedUnverified {
            path: dir.path().join(name),
        });
    }
    Ok(())
}

/// Swaps the staged `new` file with the entry `name`, which must be `old`, in one atomic step. `true`: afterwards
/// `name` is `new` and the staged name is `old`, for the caller to check and remove. When another entry had taken `name` just before the swap, it is swapped back.
pub(super) fn exchange_file(
    dir: &Dir,
    staged: &str,
    new: &File,
    name: &str,
    old: &File,
) -> Result<bool> {
    if !is_entry(dir, staged, new)? || !is_entry(dir, name, old)? {
        return Err(PublishError::Changed);
    }
    let swap = || {
        rx::renameat_with(dir.file(), staged, dir.file(), name, RenameFlags::EXCHANGE)
            .map_err(rename_native)
    };
    swap()?;
    let landed = |entry: &str, file: &File| is_entry(dir, entry, file).is_ok_and(|same| same);
    if landed(name, new) && landed(staged, old) {
        return Ok(true);
    }
    if landed(name, new) && swap().is_ok() && landed(staged, new) {
        return Err(PublishError::Changed);
    }
    Err(PublishError::MovedUnverified {
        path: dir.path().join(staged),
    })
}

/// Undoes [`exchange_file`] while both entries are still the ones it left.
pub(super) fn revert_file(
    dir: &Dir,
    staged: &str,
    new: &File,
    name: &str,
    old: &File,
) -> Result<()> {
    let unverified = || PublishError::MovedUnverified {
        path: dir.path().join(staged),
    };
    if !is_entry(dir, name, new).is_ok_and(|same| same)
        || !is_entry(dir, staged, old).is_ok_and(|same| same)
    {
        return Err(unverified());
    }
    rx::renameat_with(dir.file(), staged, dir.file(), name, RenameFlags::EXCHANGE)
        .map_err(|_| unverified())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filesystem_allowlist_accepts_local_posix_and_refuses_network_or_virtual() {
        for supported in [
            EXT4_SUPER_MAGIC,
            XFS_SUPER_MAGIC,
            BTRFS_SUPER_MAGIC,
            F2FS_SUPER_MAGIC,
            BCACHEFS_SUPER_MAGIC,
            TMPFS_MAGIC,
            OVERLAYFS_SUPER_MAGIC,
        ] {
            assert!(is_supported_local_fs(supported), "{supported:#x}");
        }
        const NFS_SUPER_MAGIC: rx::FsWord = 0x6969;
        const FUSE_SUPER_MAGIC: rx::FsWord = 0x6573_5546;
        const SMB2_SUPER_MAGIC: rx::FsWord = 0xfe53_4d42;
        const VFAT_SUPER_MAGIC: rx::FsWord = 0x4d44;
        for unsupported in [
            NFS_SUPER_MAGIC,
            FUSE_SUPER_MAGIC,
            SMB2_SUPER_MAGIC,
            VFAT_SUPER_MAGIC,
            rx::PROC_SUPER_MAGIC,
        ] {
            assert!(!is_supported_local_fs(unsupported), "{unsupported:#x}");
        }
    }

    #[test]
    fn plain_payload_separates_notsup_from_empty_and_sole_selinux() {
        assert!(classify_flistxattr(Ok(0), b"").is_ok());
        assert!(classify_flistxattr(Ok(SYSTEM_SELINUX.len()), SYSTEM_SELINUX).is_ok());
        assert!(matches!(
            classify_flistxattr(Err(Errno::NOTSUP), b""),
            Err(PublishError::Unsupported)
        ));
        assert!(matches!(
            classify_flistxattr(Err(Errno::RANGE), b""),
            Err(PublishError::Changed)
        ));
        assert!(matches!(
            classify_flistxattr(Ok(9), b"user.foo\0"),
            Err(PublishError::Changed)
        ));
    }

    #[test]
    fn rename_native_maps_inval_to_unsupported_without_widening_native() {
        assert!(matches!(
            rename_native(Errno::INVAL),
            PublishError::Unsupported
        ));
        assert!(matches!(
            rename_native(Errno::XDEV),
            PublishError::Unsupported
        ));
        assert!(matches!(
            rename_native(Errno::LOOP),
            PublishError::UnsafePath
        ));
        assert!(matches!(native(Errno::INVAL), PublishError::Io(_)));
    }
}
