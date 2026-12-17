use std::borrow::Cow;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::Coded;
use crate::fsx::{
    FsxErrorKind, LockOptions, RegularOpenError, open_regular, publish_new, write_atomic,
};
use crate::intent::io_description;
use crate::lease_document::{StateLock, source_decode_reason};
use crate::review::json::{pretty_bytes, record_bytes, sha256_hex};

use super::model::hex_digest;

const LIMIT: usize = 1 << 20;
const BLOB_LIMIT: usize = 8 << 20;
const LOCK: &str = "sources.lock";

pub(super) enum StateError {
    Corrupt(String),
    Io(String),
}

impl StateError {
    pub(super) fn bad(rel: &str, detail: impl fmt::Display) -> Self {
        Self::Corrupt(format!(
            "{rel}: {detail}; oah never repairs or resets it. Move the file aside to start that part again"
        ))
    }
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Corrupt(problem) => write!(f, "OAH_SOURCES_STATE_CORRUPT: {problem}"),
            Self::Io(problem) => f.write_str(problem),
        }
    }
}

pub(super) struct State {
    cwd: PathBuf,
    root: PathBuf,
}

pub(super) trait RecordBytes {
    fn as_record_bytes(&self) -> Cow<'_, str>;
}

impl RecordBytes for str {
    fn as_record_bytes(&self) -> Cow<'_, str> {
        Cow::Borrowed(self)
    }
}

impl RecordBytes for String {
    fn as_record_bytes(&self) -> Cow<'_, str> {
        self.as_str().as_record_bytes()
    }
}

impl RecordBytes for Value {
    fn as_record_bytes(&self) -> Cow<'_, str> {
        Cow::Owned(record_bytes(self))
    }
}

impl State {
    pub(super) fn new(cwd: PathBuf, state_dir: PathBuf) -> Self {
        Self {
            cwd,
            root: state_dir.join("sources"),
        }
    }

    pub(super) fn state_dir(&self) -> &Path {
        self.root.parent().expect("sources directory has a parent")
    }

    fn path(&self, rel: &str) -> Result<PathBuf, StateError> {
        let mut path = self.root.clone();
        if is_link(&self.cwd, &path)? {
            return Err(StateError::bad("sources", "is a symbolic link"));
        }
        for name in rel.split('/') {
            path.push(name);
            if is_link(&self.cwd, &path)? {
                return Err(StateError::bad(rel, "is or passes through a symbolic link"));
            }
        }
        Ok(path)
    }

    pub(super) fn read(&self, rel: &str, limit: usize) -> Result<Option<Vec<u8>>, StateError> {
        let path = self.path(rel)?;
        let (file, meta) = match open_regular(&self.cwd.join(&path)) {
            Ok(opened) => opened,
            Err(RegularOpenError::Open(error) | RegularOpenError::Inspect(error)) => {
                if error.kind() == io::ErrorKind::NotFound {
                    return Ok(None);
                }
                if is_link(&self.cwd, &path)? {
                    return Err(StateError::bad(rel, "is a symbolic link"));
                }
                if error.kind() == io::ErrorKind::InvalidData {
                    return Err(StateError::bad(rel, "is not a regular file"));
                }
                return Err(StateError::Io(format!(
                    "OAH_STATE_IO: cannot access {}: {}. Check permissions and free disk space, then retry.",
                    path.display(),
                    io_description(&error, Some(&path))
                )));
            }
        };
        let too_large = || StateError::bad(rel, format!("is larger than {limit} bytes"));
        if meta.len() > limit as u64 {
            return Err(too_large());
        }
        let mut data = Vec::new();
        file.take(limit as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|error| io_error(&error, None))?;
        if data.len() > limit {
            return Err(too_large());
        }
        Ok(Some(data))
    }

    pub(super) fn json(&self, rel: &str, limit: usize) -> Result<Option<Value>, StateError> {
        self.read(rel, limit)?
            .map(|bytes| decode(&bytes, rel))
            .transpose()
            .map(|value| value.filter(|value| !value.is_null()))
    }

    pub(super) fn lock(&self) -> Result<StateLock, StateError> {
        let path = self.path(LOCK)?;
        let root = self.cwd.join(&self.root);
        fs::create_dir_all(&root).map_err(|error| io_error(&error, Some(&self.root)))?;
        StateLock::acquire_named(&root, OsStr::new(LOCK), LockOptions::default()).map_err(|error| {
            if error.code() == "OAH_STATE_LOCK_TIMEOUT" {
                StateError::Io(format!(
                    "OAH_STATE_LOCK_TIMEOUT: another oah command holds {}; waited 10s",
                    path.display()
                ))
            } else {
                StateError::Io(format!(
                    "OAH_SOURCES_IO: {}. Check permissions and free disk space, then retry.",
                    error.message()
                ))
            }
        })
    }

    pub(super) fn write(&self, lock: &StateLock, rel: &str, data: &[u8]) -> Result<(), StateError> {
        let path = self.path(rel)?;
        lock.verify_named(&self.cwd.join(&self.root), OsStr::new(LOCK))
            .map_err(|error| io_error(&error, Some(&path)))?;
        write_atomic(&self.cwd.join(&path), data).map_err(|error| {
            let detail = error.io_error().map_or_else(
                || error.detail().to_owned(),
                |error| io_description(error, Some(&path)),
            );
            StateError::Io(format!(
                "OAH_STATE_IO: cannot access {}: {detail}. Check permissions and free disk space, then retry.",
                path.display()
            ))
        })?;
        Ok(())
    }

    pub(super) fn write_head(
        &self,
        lock: &StateLock,
        id: &str,
        head: &Value,
    ) -> Result<(), StateError> {
        let rel = format!("heads/{id}.json");
        self.ensure_parent(&rel)?;
        self.write(lock, &rel, pretty_bytes(head, 2).as_bytes())
    }

    pub(super) fn put_observation(&self, record: &Value) -> Result<String, StateError> {
        self.put_record("observations", record)
    }

    pub(super) fn put_record(
        &self,
        kind: &str,
        record: &(impl RecordBytes + ?Sized),
    ) -> Result<String, StateError> {
        let bytes = record.as_record_bytes();
        let hash = sha256_hex(bytes.as_bytes());
        let rel = format!("{kind}/{}/{hash}.json", &hash[..2]);
        self.put_immutable(&rel, bytes.as_bytes(), LIMIT)?;
        Ok(format!("sha256:{hash}"))
    }

    pub(super) fn put_blob(&self, bytes: &[u8]) -> Result<String, StateError> {
        let hash = sha256_hex(bytes);
        let rel = format!("blobs/{}/{hash}", &hash[..2]);
        self.put_immutable(&rel, bytes, BLOB_LIMIT)?;
        Ok(hash)
    }

    fn put_immutable(&self, rel: &str, bytes: &[u8], limit: usize) -> Result<(), StateError> {
        let path = self.ensure_parent(rel)?;
        match publish_new(&self.cwd.join(&path), bytes) {
            Ok(_) => {}
            Err(error) if error.kind() == FsxErrorKind::Exists => {
                if self.read(rel, limit)?.as_deref() != Some(bytes) {
                    return Err(StateError::bad(rel, "holds other bytes than its name says"));
                }
            }
            Err(error) => return Err(StateError::Io(error.to_string())),
        }
        Ok(())
    }

    fn ensure_parent(&self, rel: &str) -> Result<PathBuf, StateError> {
        let path = self.path(rel)?;
        let parent = path.parent().expect("source state file has a parent");
        fs::create_dir_all(self.cwd.join(parent))
            .map_err(|error| io_error(&error, Some(parent)))?;
        Ok(path)
    }

    pub(super) fn retire_head(&self, id: &str) -> Result<(), StateError> {
        let rel = format!("heads/{id}.json");
        let Some(bytes) = self.read(&rel, 256 * 1024)? else {
            return Ok(());
        };
        let token = sha256_hex(&bytes);
        let source = self.path(&rel)?;
        let target = self.path(&format!("heads/removed/{id}.{}.json", &token[..16]))?;
        let parent = target.parent().expect("removed heads directory");
        fs::create_dir_all(self.cwd.join(parent))
            .map_err(|error| io_error(&error, Some(parent)))?;
        let source_path = self.cwd.join(&source);
        let target_path = self.cwd.join(&target);
        fs::rename(source_path, target_path).map_err(|error| io_error(&error, Some(&source)))
    }

    pub(super) fn record(
        &self,
        kind: &str,
        digest: &str,
    ) -> Result<Option<(String, Value)>, StateError> {
        self.record_bytes(kind, digest, LIMIT)?
            .map(|(rel, bytes)| decode_record(&bytes, &rel).map(|record| (rel, record)))
            .transpose()
    }

    pub(super) fn record_bytes(
        &self,
        kind: &str,
        digest: &str,
        limit: usize,
    ) -> Result<Option<(String, Vec<u8>)>, StateError> {
        let hash =
            hex_digest(digest).ok_or_else(|| StateError::bad(digest, "is not a sha256 digest"))?;
        let rel = format!("{kind}/{}/{hash}.json", &hash[..2]);
        let Some(bytes) = self.read(&rel, limit)? else {
            return Ok(None);
        };
        if sha256_hex(&bytes) != hash {
            return Err(StateError::bad(
                &rel,
                "holds other bytes than its name says",
            ));
        }
        Ok(Some((rel, bytes)))
    }

    pub(super) fn blob(&self, hash: &str) -> Result<Option<Vec<u8>>, StateError> {
        if !super::model::hex(hash, 64) {
            return Ok(None);
        }
        let rel = format!("blobs/{}/{hash}", &hash[..2]);
        match self.read(&rel, BLOB_LIMIT) {
            Ok(bytes) => Ok(bytes.filter(|bytes| sha256_hex(bytes) == hash)),
            Err(StateError::Corrupt(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

pub(super) fn decode_record(bytes: &[u8], rel: &str) -> Result<Value, StateError> {
    let record = decode(bytes, rel)?;
    if !record.is_object() {
        return Err(StateError::bad(rel, "is not a JSON object"));
    }
    Ok(record)
}

fn io_error(error: &io::Error, path: Option<&Path>) -> StateError {
    StateError::Io(format!(
        "OAH_SOURCES_IO: {}. Check permissions and free disk space, then retry.",
        io_description(error, path)
    ))
}

fn is_link(cwd: &Path, path: &Path) -> Result<bool, StateError> {
    match fs::symlink_metadata(cwd.join(path)) {
        Ok(meta) => Ok(meta.is_symlink() || is_reparse(&meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(io_error(&error, Some(path))),
    }
}

fn is_reparse(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        false
    }
}

pub(super) fn decode(bytes: &[u8], rel: &str) -> Result<Value, StateError> {
    let text = std::str::from_utf8(bytes).map_err(|_| StateError::bad(rel, "is not UTF-8"))?;
    let invalid = |reason: &str| {
        StateError::bad(
            rel,
            format!(
                "is not valid JSON ({})",
                reason.chars().take(80).collect::<String>()
            ),
        )
    };
    if let Some(reason) = source_decode_reason(text) {
        return Err(invalid(&reason));
    }
    let too_deep = || StateError::bad(rel, "nests deeper than 32 levels");
    let value: Value = serde_json::from_str(text).map_err(|error| {
        if error.to_string().starts_with("recursion limit exceeded") {
            too_deep()
        } else {
            invalid(&error.to_string())
        }
    })?;
    let mut pending = vec![(&value, 1)];
    while let Some((item, depth)) = pending.pop() {
        if depth > 32 {
            return Err(too_deep());
        }
        match item {
            Value::Object(map) => pending.extend(map.values().map(|child| (child, depth + 1))),
            Value::Array(items) => pending.extend(items.iter().map(|child| (child, depth + 1))),
            _ => {}
        }
    }
    Ok(value)
}
