#[cfg(unix)]
mod platform {
    use crate::fsx::{Access, file_identity, regular_file_metadata};
    use rustix::fs::{self as rx, AtFlags, Mode, OFlags};
    use std::{
        fs::File,
        io::{self, Read, Write},
        path::{Path, PathBuf},
    };

    pub(in crate::init::session_start) struct AgentTarget {
        root: PathBuf,
        directory: File,
    }

    impl AgentTarget {
        pub(in crate::init::session_start) fn open(root: &Path) -> io::Result<Self> {
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let mut directory = rx::open("/", flags, Mode::empty())?;
            let relative = root.strip_prefix("/").map_err(io::Error::other)?;
            for component in relative.components() {
                directory = rx::openat(&directory, component.as_os_str(), flags, Mode::empty())?;
            }
            for name in [".claude", "agents"] {
                directory = rx::openat(&directory, name, flags, Mode::empty())?;
            }
            Ok(Self {
                root: root.to_path_buf(),
                directory: directory.into(),
            })
        }

        fn open_file(&self, name: &str) -> io::Result<File> {
            let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
            let file = File::from(rx::openat(&self.directory, name, flags, Mode::empty())?);
            regular_file_metadata(&file)?;
            Ok(file)
        }

        pub(in crate::init::session_start) fn snapshot(
            &self,
            name: &str,
        ) -> io::Result<(Vec<u8>, File)> {
            let mut file = self.open_file(name)?;
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            Ok((bytes, file))
        }

        pub(in crate::init::session_start) fn replace(
            &self,
            name: &str,
            original: (&[u8], File),
            after: &[u8],
        ) -> bool {
            self.write(name, original, after).is_ok()
        }

        fn write(
            &self,
            name: &str,
            (before, original): (&[u8], File),
            after: &[u8],
        ) -> io::Result<()> {
            let identity = file_identity(&original)?;
            let access = Access::read(&original)?;
            let mut nonce = [0u8; 16];
            getrandom::fill(&mut nonce).map_err(io::Error::other)?;
            let stage = format!(".{name}.{:032x}.tmp", u128::from_ne_bytes(nonce));
            let flags =
                OFlags::WRONLY | OFlags::EXCL | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NOFOLLOW;
            let mut file = File::from(rx::openat(
                &self.directory,
                &stage,
                flags,
                Mode::RUSR | Mode::WUSR,
            )?);
            let install = (|| {
                file.write_all(after)?;
                access.prepare(&file)?;
                file.sync_all()?;
                let target = Self::open(&self.root)?;
                let current = target.open_file(name)?;
                let mut bytes = Vec::new();
                (&current)
                    .take((before.len() as u64).saturating_add(1))
                    .read_to_end(&mut bytes)?;
                if file_identity(&target.directory)? != file_identity(&self.directory)?
                    || identity != file_identity(&current)?
                    || access != Access::read(&current)?
                    || bytes != before
                {
                    return Err(io::Error::other("original agent file changed"));
                }
                rx::renameat(&self.directory, &stage, &self.directory, name)?;
                Ok(())
            })();
            if install.is_err() {
                let _ = rx::unlinkat(&self.directory, &stage, AtFlags::empty());
            }
            install?;
            self.directory.sync_all()
        }
    }
}

#[cfg(windows)]
mod platform {
    use crate::fsx::{RegularOpenError, open_regular, write_atomic_preserving_access};
    use crate::init::plan_files::pin_directories;
    use std::{
        fs::File,
        io::{self, Read},
        path::{Path, PathBuf},
    };

    pub(in crate::init::session_start) struct AgentTarget {
        directory: PathBuf,
        _pins: Vec<File>,
    }

    impl AgentTarget {
        pub(in crate::init::session_start) fn open(root: &Path) -> io::Result<Self> {
            let directory = root.join(".claude").join("agents");
            let pins = pin_directories(&directory)?;
            Ok(Self {
                directory,
                _pins: pins,
            })
        }

        pub(in crate::init::session_start) fn snapshot(
            &self,
            name: &str,
        ) -> io::Result<(Vec<u8>, File)> {
            let (mut file, _) =
                open_regular(&self.directory.join(name)).map_err(|error| match error {
                    RegularOpenError::Open(error) | RegularOpenError::Inspect(error) => error,
                })?;
            let mut before = Vec::new();
            file.read_to_end(&mut before)?;
            Ok((before, file))
        }

        pub(in crate::init::session_start) fn replace(
            &self,
            name: &str,
            original: (&[u8], File),
            after: &[u8],
        ) -> bool {
            write_atomic_preserving_access(&self.directory.join(name), after, original).is_ok()
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod platform {
    use std::{fs::File, io, path::Path};

    pub(in crate::init::session_start) struct AgentTarget;

    impl AgentTarget {
        pub(in crate::init::session_start) fn open(_root: &Path) -> io::Result<Self> {
            Err(io::ErrorKind::Unsupported.into())
        }

        pub(in crate::init::session_start) fn snapshot(
            &self,
            _name: &str,
        ) -> io::Result<(Vec<u8>, File)> {
            Err(io::ErrorKind::Unsupported.into())
        }

        pub(in crate::init::session_start) fn replace(
            &self,
            _name: &str,
            _original: (&[u8], File),
            _after: &[u8],
        ) -> bool {
            false
        }
    }
}

pub(super) use platform::AgentTarget;

#[cfg(all(test, unix))]
mod tests {
    use super::AgentTarget;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn refresh_checks_identity_and_preserves_file_mode() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let agents = root.join(".claude/agents");
        fs::create_dir_all(&agents).unwrap();
        let name = "oah-low.md";
        let path = agents.join(name);
        fs::write(&path, b"old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let target = AgentTarget::open(&root).unwrap();
        let (bytes, original) = target.snapshot(name).unwrap();
        assert!(target.replace(name, (&bytes, original), b"updated"));
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );

        let (bytes, original) = target.snapshot(name).unwrap();
        let swapped = agents.join("swapped.md");
        fs::write(&swapped, &bytes).unwrap();
        fs::set_permissions(&swapped, fs::Permissions::from_mode(0o640)).unwrap();
        fs::rename(&swapped, &path).unwrap();
        assert!(!target.replace(name, (&bytes, original), b"unwanted"));
        assert_eq!(fs::read(&path).unwrap(), b"updated");

        let (bytes, original) = target.snapshot(name).unwrap();
        fs::remove_file(&path).unwrap();
        assert!(!target.replace(name, (&bytes, original), b"unwanted"));
        assert_eq!(fs::read_dir(&agents).unwrap().count(), 0);
    }
}
