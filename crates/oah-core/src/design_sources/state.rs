use std::fmt;
use std::fs::{self, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::fsx::{RegularOpenError, open_regular};
use crate::intent::io_description;
use crate::lease_document::source_decode_reason;
use crate::review::json::sha256_hex;

use super::model::hex_digest;

const LIMIT: usize = 1 << 20;
const BLOB_LIMIT: usize = 8 << 20;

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

impl State {
    pub(super) fn new(cwd: PathBuf, state_dir: PathBuf) -> Self {
        Self {
            cwd,
            root: state_dir.join("sources"),
        }
    }

    fn read(&self, rel: &str, limit: usize) -> Result<Option<Vec<u8>>, StateError> {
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

    pub(super) fn record(
        &self,
        kind: &str,
        digest: &str,
    ) -> Result<Option<(String, Value)>, StateError> {
        let hash =
            hex_digest(digest).ok_or_else(|| StateError::bad(digest, "is not a sha256 digest"))?;
        let rel = format!("{kind}/{}/{hash}.json", &hash[..2]);
        let Some(bytes) = self.read(&rel, LIMIT)? else {
            return Ok(None);
        };
        if sha256_hex(&bytes) != hash {
            return Err(StateError::bad(
                &rel,
                "holds other bytes than its name says",
            ));
        }
        let value = decode(&bytes, &rel)?;
        if !value.is_object() {
            return Err(StateError::bad(&rel, "is not a JSON object"));
        }
        Ok(Some((rel, value)))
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

fn decode(bytes: &[u8], rel: &str) -> Result<Value, StateError> {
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
