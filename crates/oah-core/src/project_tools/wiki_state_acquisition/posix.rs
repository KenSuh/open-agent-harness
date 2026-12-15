use std::fs::File;
#[cfg(target_os = "macos")]
use std::io;

use rustix::fs::{self as fs, AtFlags, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;
use rustix::process::{geteuid, getuid};

use super::native::{Error, Result, StatePolicy, io_error};

pub(super) fn check_absent(parent: &File, name: &str) -> Result<()> {
    match fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Err(Errno::NOENT) => Ok(()),
        Ok(_) => Err(Error::Changed),
        Err(err) => Err(native_error(err)),
    }
}

pub(super) struct Pin {
    pub(super) file: File,
    stat: Stat,
}

impl Pin {
    pub(super) fn record(parent: &File, name: &str) -> Result<(Self, usize)> {
        let pin = Self::open(parent, name, FileType::RegularFile)?;
        let len = usize::try_from(pin.stat.st_size).map_err(|_| Error::TooLarge)?;
        Ok((pin, len))
    }

    pub(super) fn directory(parent: &File, name: &str) -> Result<Self> {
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
        validate(&named, kind, StatePolicy::Private)?;
        if named.st_dev != fs::fstat(parent).map_err(native_error)?.st_dev {
            return Err(Error::Refused);
        }
        let mut flags =
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NOCTTY | OFlags::NONBLOCK;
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

    pub(super) fn check(&self, parent: &File, name: &str) -> Result<()> {
        no_acl(&self.file, &self.stat)?;
        let named = fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(native_error)?;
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

pub(super) fn check_root(root: &File, policy: StatePolicy) -> Result<()> {
    if getuid() != geteuid() {
        return Err(Error::Refused);
    }
    let stat = fs::fstat(root).map_err(native_error)?;
    validate(&stat, FileType::Directory, policy)?;
    no_acl(root, &stat)
}

fn validate(stat: &Stat, kind: FileType, policy: StatePolicy) -> Result<()> {
    let mode = Mode::from_raw_mode(stat.st_mode);
    let compatible = match kind {
        FileType::Directory => match policy {
            StatePolicy::Private => mode == Mode::RWXU,
            #[cfg(target_os = "macos")]
            StatePolicy::OwnedAncestor => {
                mode.contains(Mode::RUSR | Mode::XUSR) && Mode::from_raw_mode(0o755).contains(mode)
            }
        },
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
