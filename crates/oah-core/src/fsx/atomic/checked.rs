use super::{
    Access, FsxError, TempUse, create_temp_file, file_identity, open_regular, parent_of,
    retry_sharing, sync_folder,
};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// The index that was open before staging, pinned across publication.
pub(crate) struct ObservedFile<'a> {
    file: File,
    bytes: &'a [u8],
    access: Access,
}

impl<'a> ObservedFile<'a> {
    pub(crate) fn open(path: &Path, bytes: &'a [u8]) -> io::Result<Self> {
        let (file, _) = open(path)?;
        let access = Access::read(&file)?;
        let observed = Self {
            file,
            bytes,
            access,
        };
        observed.check(path)?;
        Ok(observed)
    }

    pub(crate) fn check(&self, path: &Path) -> io::Result<()> {
        let current = matching(path, &self.file, self.bytes)?;
        if Access::read(&current)? == self.access {
            Ok(())
        } else {
            Err(changed())
        }
    }
}

/// A flushed sibling whose open handle proves which file this attempt created.
pub(crate) struct CheckedStage<'a> {
    temporary: PathBuf,
    file: File,
    bytes: &'a [u8],
}

impl<'a> CheckedStage<'a> {
    pub(crate) fn new(
        path: &Path,
        bytes: &'a [u8],
        preserve: Option<&ObservedFile<'_>>,
    ) -> Result<Self, FsxError> {
        let usage = preserve.map_or(TempUse::Data, |old| TempUse::Protected(&old.access));
        Self::with_usage(path, bytes, usage)
    }

    pub(crate) fn private(path: &Path, bytes: &'a [u8]) -> Result<Self, FsxError> {
        Self::with_usage(path, bytes, TempUse::Private)
    }

    fn with_usage(path: &Path, bytes: &'a [u8], usage: TempUse<'_>) -> Result<Self, FsxError> {
        let (temporary, file) = create_temp_file(&parent_of(path)?, path, bytes, usage, true)?;
        Ok(Self {
            temporary,
            file,
            bytes,
        })
    }

    pub(crate) fn install_new(&self, path: &Path) -> io::Result<()> {
        retry_sharing(|| {
            matching(&self.temporary, &self.file, self.bytes)?;
            super::super::rename_new(&self.temporary, path)
        })
    }

    /// The caller verifies and syncs the result after this returns. On error the caller must
    /// still check its old index before deciding whether rollback is safe.
    pub(crate) fn replace(
        &self,
        path: &Path,
        mut check: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        retry_sharing(|| {
            matching(&self.temporary, &self.file, self.bytes)?;
            check()?;
            fs::rename(&self.temporary, path)
        })
    }

    pub(crate) fn verify(&self, path: &Path) -> io::Result<()> {
        retry_sharing(|| matching(path, &self.file, self.bytes)).map(drop)
    }

    pub(crate) fn remove(&self, path: &Path) -> io::Result<()> {
        self.verify(path)?;
        remove_named(path, &self.file)
    }

    pub(crate) fn sync_parent(&self) -> io::Result<()> {
        sync_folder(
            self.temporary
                .parent()
                .expect("staged sibling has a parent"),
        )
    }
}

impl Drop for CheckedStage<'_> {
    fn drop(&mut self) {
        let _ = remove_named(&self.temporary, &self.file);
    }
}

pub(super) fn remove_named(path: &Path, file: &File) -> io::Result<()> {
    same_file(path, file)?;
    fs::remove_file(path)
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "named file or its contents changed",
    )
}

fn open(path: &Path) -> io::Result<(File, fs::Metadata)> {
    open_regular(path).map_err(|error| match error {
        super::RegularOpenError::Inspect(error) | super::RegularOpenError::Open(error) => error,
    })
}

fn same_file(path: &Path, file: &File) -> io::Result<(File, fs::Metadata)> {
    let (named, metadata) = open(path)?;
    if file_identity(&named)? != file_identity(file)? {
        return Err(changed());
    }
    Ok((named, metadata))
}

fn matching(path: &Path, file: &File, bytes: &[u8]) -> io::Result<File> {
    let (mut named, metadata) = same_file(path, file)?;
    let length = bytes.len() as u64;
    let mut actual = Vec::new();
    if metadata.len() == length {
        (&mut named)
            .take(length.saturating_add(1))
            .read_to_end(&mut actual)?;
        if actual == bytes {
            return Ok(named);
        }
    }
    Err(changed())
}
