use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::fsx::{
    CheckedStage, ObservedFile, RegularOpenError, file_identity, links, open_regular,
};
use crate::review::json::pretty_bytes;

pub(super) const FILE_LIMIT: u64 = 1_048_576;

pub(super) fn read(path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let file = match open_regular(path) {
        Ok((file, _)) => file,
        Err(RegularOpenError::Inspect(error) | RegularOpenError::Open(error)) => {
            return if error.kind() == io::ErrorKind::NotFound {
                Ok(None)
            } else {
                Err(error)
            };
        }
    };
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

pub(super) fn object(raw: &[u8]) -> Option<Value> {
    let text = std::str::from_utf8(raw).ok()?;
    if raw.len() as u64 > FILE_LIMIT || crate::lease_document::source_decode_reason(text).is_some()
    {
        return None;
    }
    let value: Value = serde_json::from_str(text).ok()?;
    value.is_object().then_some(value)
}

pub(super) struct RunDirectory {
    path: PathBuf,
    parents: Vec<(PathBuf, File)>,
}

impl RunDirectory {
    pub(super) fn open(state: &Path, path: &Path) -> io::Result<Self> {
        let mut parents = Vec::new();
        for parent in path.ancestors() {
            parents.push((parent.to_owned(), open_directory(parent)?));
            if parent == state {
                return Ok(Self {
                    path: path.to_owned(),
                    parents,
                });
            }
        }
        Err(io::Error::other("the run is outside the state directory"))
    }

    pub(super) fn verify(&self) -> io::Result<()> {
        for (path, pinned) in self.parents.iter().rev() {
            if file_identity(pinned)? != file_identity(&open_directory(path)?)? {
                return Err(io::Error::other("the run directory changed"));
            }
        }
        Ok(())
    }

    pub(super) fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    pub(super) fn write(
        &self,
        name: &str,
        record: &Value,
        old: Option<&[u8]>,
        guard: impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        let path = self.file(name);
        let bytes = pretty_bytes(record, 2);
        let bytes = bytes.as_bytes();
        guard()?;
        let original = old.map(|old| ObservedFile::open(&path, old)).transpose()?;
        let stage = CheckedStage::private(&path, bytes).map_err(io::Error::other)?;
        if let Some(original) = original {
            stage.replace(&path, || {
                guard()?;
                original.check(&path)
            })?;
        } else {
            guard()?;
            stage.install_new(&path)?;
        }
        stage.verify(&path)?;
        stage.sync_parent()
    }
}

fn open_directory(path: &Path) -> io::Result<File> {
    if links::inspect(path).map_err(io::Error::other)? != links::Entry::Directory {
        return Err(io::Error::other("run storage is not an ordinary directory"));
    }
    File::open(path)
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::Cell;
    use std::fs;

    #[test]
    fn late_refusal_and_create_collision_preserve_the_first_record() {
        let state = tempfile::tempdir().unwrap();
        let run = state.path().join("run");
        fs::create_dir(&run).unwrap();
        let directory = RunDirectory::open(state.path(), &run).unwrap();
        let record = json!({"receipt": "first"});
        let file = "receipt.json";
        let seen_stage = Cell::new(false);
        let refuse_after_staging = || {
            if fs::read_dir(&run)?.count() > usize::from(directory.file(file).is_file()) {
                seen_stage.set(true);
                return Err(io::ErrorKind::WouldBlock.into());
            }
            Ok(())
        };
        let error = directory
            .write(file, &record, None, refuse_after_staging)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(seen_stage.get());
        assert_eq!(fs::read_dir(&run).unwrap().count(), 0);

        directory.write(file, &record, None, || Ok(())).unwrap();
        let first = fs::read(directory.file(file)).unwrap();
        let other = json!({"receipt": "other"});
        let error = directory.write(file, &other, None, || Ok(())).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        let error = directory
            .write(file, &other, Some(&first), refuse_after_staging)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(fs::read(directory.file(file)).unwrap(), first);
        assert_eq!(fs::read_dir(&run).unwrap().count(), 1);
    }
}
