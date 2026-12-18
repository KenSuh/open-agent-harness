use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

use platform::Protection;

#[derive(PartialEq, Eq)]
pub(crate) struct Access(Protection);

impl Access {
    pub(crate) fn read(file: &File) -> io::Result<Self> {
        Protection::read(file).map(Self)
    }

    pub(crate) fn verify_private(file: &File, path: &Path) -> io::Result<()> {
        Protection::verify_private(file, path)
    }

    pub(super) fn configure(options: &mut OpenOptions) {
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(options, 0);
        #[cfg(not(any(unix, windows)))]
        let _ = options;
    }

    pub(crate) fn prepare(&self, empty: &File) -> io::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        self.0.prepare(empty)?;
        if *self == Self::read(empty)? {
            Ok(())
        } else {
            Err(refusal(
                "temporary file access protection differs from the original",
            ))
        }
    }

    #[cfg(windows)]
    pub(crate) fn copy_probe_dacl(&self, probe: &File) -> io::Result<()> {
        self.0.copy_probe_dacl(probe)
    }

    #[cfg(windows)]
    pub(crate) fn check_init_handoff(&self) -> io::Result<()> {
        self.0.check_init_handoff()
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct FileIdentity(u64, u64);

#[cfg(unix)]
pub(crate) fn file_identity(file: &File) -> io::Result<FileIdentity> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata()?;
    Ok(FileIdentity(metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
pub(crate) fn file_identity(file: &File) -> io::Result<FileIdentity> {
    let information = winapi_util::file::information(file)?;
    Ok(FileIdentity(
        information.volume_serial_number(),
        information.file_index(),
    ))
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn file_identity(_file: &File) -> io::Result<FileIdentity> {
    Err(io::ErrorKind::Unsupported.into())
}

fn refusal(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, reason)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod platform {
    use super::{File, io, refusal};
    use rustix::io::Errno;
    use std::fs::Permissions;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    #[derive(PartialEq, Eq)]
    pub(super) struct Protection {
        owner: u32,
        group: u32,
        mode: u32,
        #[cfg(target_os = "macos")]
        protection_class: Option<i32>,
    }

    impl Protection {
        pub(super) fn read(file: &File) -> io::Result<Self> {
            let metadata = file.metadata()?;
            let mode = metadata.mode() & 0o7777;
            if mode & 0o7000 != 0 {
                return Err(refusal("settings have special permission bits"));
            }
            #[cfg(target_os = "linux")]
            match rustix::fs::flistxattr_query(file) {
                Ok(0) | Err(Errno::NOTSUP) => {}
                Ok(_) => return Err(refusal("settings have extended file attributes")),
                Err(error) => return Err(error.into()),
            }
            #[cfg(target_os = "macos")]
            let protection_class = darwin_protection_class(file, &metadata)?;
            Ok(Self {
                owner: metadata.uid(),
                group: metadata.gid(),
                mode,
                #[cfg(target_os = "macos")]
                protection_class,
            })
        }

        pub(super) fn prepare(&self, empty: &File) -> io::Result<()> {
            let staged = Self::read(empty)?;
            if (staged.owner, staged.group) != (self.owner, self.group) {
                return Err(refusal(
                    "temporary file ownership differs from the original",
                ));
            }
            if staged.mode != self.mode {
                empty.set_permissions(Permissions::from_mode(self.mode))?;
            }
            Ok(())
        }

        pub(super) fn verify_private(file: &File, _path: &std::path::Path) -> io::Result<()> {
            let staged = Self::read(file)?;
            let expected_uid = rustix::process::geteuid().as_raw();
            if staged.owner != expected_uid {
                return Err(refusal("new private file is not owned by this user"));
            }
            if staged.mode != 0o600 {
                return Err(refusal(
                    "new private file effective permissions are not 0600",
                ));
            }
            Ok(())
        }
    }

    #[cfg(target_os = "macos")]
    fn darwin_protection_class(
        file: &File,
        metadata: &std::fs::Metadata,
    ) -> io::Result<Option<i32>> {
        use std::ffi::{c_int, c_void};
        use std::os::fd::AsRawFd;
        use std::os::macos::fs::MetadataExt;

        const ACL_TYPE_EXTENDED: c_int = 0x100;
        const F_GETPROTECTIONCLASS: c_int = 63;
        unsafe extern "C" {
            fn acl_get_fd_np(fd: c_int, kind: c_int) -> *mut c_void;
            fn acl_free(acl: *mut c_void) -> c_int;
            fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
        }

        if metadata.st_flags() != 0 {
            return Err(refusal("settings have native file flags"));
        }
        for name in [
            "com.apple.macl",
            "com.apple.rootless",
            "com.apple.quarantine",
        ] {
            match rustix::fs::fgetxattr_query(file, name) {
                Err(Errno::NOATTR) => {}
                Ok(_) => return Err(refusal("settings have a protection attribute")),
                Err(error) => return Err(error.into()),
            }
        }
        let fd = file.as_raw_fd();
        // SAFETY: `file` keeps the descriptor open; a non-null ACL is owned until freed below.
        let acl = unsafe { acl_get_fd_np(fd, ACL_TYPE_EXTENDED) };
        if !acl.is_null() {
            // SAFETY: `acl` is the fresh allocation from acl_get_fd_np and is freed exactly once.
            if unsafe { acl_free(acl) } != 0 {
                return Err(io::Error::last_os_error());
            }
            return Err(refusal("settings have an extended access control list"));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(Errno::NOENT.raw_os_error()) {
            return Err(error);
        }

        // SAFETY: the file handle is live, and F_GETPROTECTIONCLASS takes no third argument.
        let class = unsafe { fcntl(fd, F_GETPROTECTIONCLASS) };
        if class >= 0 {
            return Ok(Some(class));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(Errno::NOTSUP.raw_os_error()) {
            Ok(None)
        } else {
            Err(error)
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::{File, io, refusal};
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::AsRawHandle;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows_sys::Win32::Security::{
        ACL, ATTRIBUTE_SECURITY_INFORMATION, DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION,
        GetKernelObjectSecurity, GetSecurityDescriptorSacl, LABEL_SECURITY_INFORMATION,
        OWNER_SECURITY_INFORMATION, SCOPE_SECURITY_INFORMATION, SetKernelObjectSecurity,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_READONLY,
    };

    // WinNT.h also defines these flags for the access-affecting portions of a system ACL.
    const PROCESS_TRUST_LABEL_SECURITY_INFORMATION: u32 = 0x80;
    const ACCESS_FILTER_SECURITY_INFORMATION: u32 = 0x100;
    const ACCESS_INFORMATION: u32 = OWNER_SECURITY_INFORMATION
        | GROUP_SECURITY_INFORMATION
        | DACL_SECURITY_INFORMATION
        | LABEL_SECURITY_INFORMATION
        | ATTRIBUTE_SECURITY_INFORMATION
        | SCOPE_SECURITY_INFORMATION
        | PROCESS_TRUST_LABEL_SECURITY_INFORMATION
        | ACCESS_FILTER_SECURITY_INFORMATION;

    #[derive(PartialEq, Eq)]
    pub(super) struct Protection(Vec<u32>);

    impl Protection {
        pub(super) fn read(file: &File) -> io::Result<Self> {
            if file.metadata()?.file_attributes()
                & (FILE_ATTRIBUTE_ENCRYPTED | FILE_ATTRIBUTE_READONLY)
                != 0
            {
                return Err(refusal("settings are encrypted or read-only"));
            }
            let handle = file.as_raw_handle();
            let mut needed = 0;
            // SAFETY: the handle is live; a null buffer with zero capacity is the documented size query.
            let queried = unsafe {
                GetKernelObjectSecurity(handle, ACCESS_INFORMATION, null_mut(), 0, &mut needed)
            };
            let error = io::Error::last_os_error();
            if queried != 0 || error.raw_os_error() != i32::try_from(ERROR_INSUFFICIENT_BUFFER).ok()
            {
                return Err(error);
            }
            if needed == 0 || needed > 1 << 20 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid access descriptor size",
                ));
            }
            let size = usize::try_from(needed).map_err(io::Error::other)?;
            let mut descriptor = vec![0_u32; size.div_ceil(size_of::<u32>())];
            // SAFETY: the DWORD-aligned buffer is initialized and writable for at least `needed` bytes.
            if unsafe {
                GetKernelObjectSecurity(
                    handle,
                    ACCESS_INFORMATION,
                    descriptor.as_mut_ptr().cast(),
                    needed,
                    &mut needed,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(descriptor))
        }

        pub(super) fn check_init_handoff(&self) -> io::Result<()> {
            let (mut present, mut defaulted, mut acl) = (0, 0, null_mut::<ACL>());
            // SAFETY: the aligned descriptor was read by Windows and stays live while the ACL is inspected.
            let ok = unsafe {
                GetSecurityDescriptorSacl(
                    self.0.as_ptr().cast_mut().cast(),
                    &mut present,
                    &mut acl,
                    &mut defaulted,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            // The compatibility writer copies owner and effective DACL only, so system ACL
            // entries such as mandatory integrity labels make the handoff unsafe.
            if present != 0 && !acl.is_null() && unsafe { (*acl).AceCount } != 0 {
                return Err(refusal(
                    "compatibility replacement cannot preserve the file's system access protection",
                ));
            }
            Ok(())
        }

        pub(super) fn copy_probe_dacl(&self, probe: &File) -> io::Result<()> {
            // SAFETY: the handle is live and the aligned security descriptor was read by Windows.
            // This call consumes only the DACL and leaves the input descriptor untouched.
            if unsafe {
                SetKernelObjectSecurity(
                    probe.as_raw_handle(),
                    DACL_SECURITY_INFORMATION,
                    self.0.as_ptr().cast_mut().cast(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub(super) fn verify_private(file: &File, path: &std::path::Path) -> io::Result<()> {
            let _ = Self::read(file)?;
            crate::fsx::validation::verify_private_file(file, path)
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod platform {
    use super::{File, io};

    #[derive(PartialEq, Eq)]
    pub(super) struct Protection;

    impl Protection {
        pub(super) fn read(_file: &File) -> io::Result<Self> {
            Err(io::ErrorKind::Unsupported.into())
        }

        pub(super) fn verify_private(_file: &File, _path: &std::path::Path) -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "private file access cannot be verified on this platform",
            ))
        }
    }
}
