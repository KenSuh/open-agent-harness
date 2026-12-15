use crate::Error;
use crate::dto::JevResult;
use crate::fsx::{RegularOpenError, open_regular, write_private_atomic};
use crate::paths::{Env, user_state_dir};
use crate::tasks::CancelToken;
use serde::Deserialize;
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

const FILE: &str = "auto.json";
const LIMIT: u64 = 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preference {
    schema: u32,
    enabled: bool,
}

pub(crate) fn preference(
    env: &Env,
    cancel: &CancelToken,
    update: Option<bool>,
) -> Result<JevResult, Error> {
    cancel.check()?;
    let folder = device_folder(env);
    cancel.check()?;
    let enabled = match (folder, update) {
        (Some(folder), Some(enabled)) => write_auto(&folder, enabled).then_some(enabled),
        (Some(folder), None) => read_auto(&folder),
        (None, _) => None,
    };
    Ok(match enabled {
        Some(enabled) => JevResult {
            auto_enabled: Some(enabled),
            ..JevResult::new(true, "ok")
        },
        None => JevResult::new(false, "device-state"),
    })
}

pub(crate) fn device_folder(env: &Env) -> Option<PathBuf> {
    if env
        .non_empty("OAH_HOME")
        .is_some_and(|home| !Path::new(home).is_absolute())
    {
        return None;
    }
    let folder = user_state_dir(env).ok()?.join("jev");
    resolve_folder(&folder, 40).ok()
}

fn resolve_folder(path: &Path, links_left: u8) -> io::Result<PathBuf> {
    match fs::canonicalize(path) {
        Ok(path) => return Ok(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let parent = path.parent().ok_or(io::ErrorKind::NotFound)?;
    let mut parent = resolve_folder(parent, links_left)?;
    match path.components().next_back() {
        Some(Component::ParentDir) => {
            parent.pop();
            Ok(parent)
        }
        Some(Component::Normal(name)) => {
            let entry = parent.join(name);
            match fs::read_link(&entry) {
                Ok(target) if links_left > 0 => {
                    resolve_folder(&parent.join(target), links_left - 1)
                }
                Ok(_) => Err(io::ErrorKind::InvalidData.into()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(entry),
                Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
                    fs::canonicalize(entry)
                }
                Err(error) => Err(error),
            }
        }
        _ => Err(io::ErrorKind::NotFound.into()),
    }
}

/// Reads from a device folder already checked against project ownership by the caller, if applicable.
pub(crate) fn read_auto(folder: &Path) -> Option<bool> {
    match read_auto_file(&folder.join(FILE)) {
        Ok(enabled) => Some(enabled),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

fn open_preference(path: &Path) -> io::Result<(fs::File, fs::Metadata)> {
    open_regular(path).map_err(|error| match error {
        RegularOpenError::Inspect(error) | RegularOpenError::Open(error) => error,
    })
}

fn read_auto_file(path: &Path) -> io::Result<bool> {
    let invalid = io::ErrorKind::InvalidData;
    #[cfg(unix)]
    let before = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    let (before, _) = open_preference(path)?;
    let (file, opened) = open_preference(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (before.dev(), before.ino()) != (opened.dev(), opened.ino())
            || opened.uid() != rustix::process::getuid().as_raw()
            || opened.mode() & 0o022 != 0
        {
            return Err(invalid.into());
        }
    }
    #[cfg(windows)]
    {
        use winapi_util::file::information;
        let before = information(&before)?;
        let opened = information(&file)?;
        if (before.volume_serial_number(), before.file_index())
            != (opened.volume_serial_number(), opened.file_index())
        {
            return Err(invalid.into());
        }
    }
    if opened.len() > LIMIT {
        return Err(invalid.into());
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(invalid.into());
    }
    let decoded = decode_preference(&bytes).ok_or(invalid)?;
    if !decoded
        .trim_start_matches([' ', '\t', '\n', '\r'])
        .starts_with('{')
    {
        return Err(invalid.into());
    }
    let result: Preference = serde_json::from_str(&decoded).map_err(|_| invalid)?;
    (result.schema == 1)
        .then_some(result.enabled)
        .ok_or(invalid.into())
}

fn decode_preference(bytes: &[u8]) -> Option<std::borrow::Cow<'_, str>> {
    let (bytes, width, little_endian) = match bytes {
        [0, 0, 0xfe, 0xff, rest @ ..] => (rest, 4, false),
        [0xff, 0xfe, 0, 0, rest @ ..] => (rest, 4, true),
        [0xfe, 0xff, rest @ ..] => (rest, 2, false),
        [0xff, 0xfe, rest @ ..] => (rest, 2, true),
        [0, 0, 0, _, ..] => (bytes, 4, false),
        [_, 0, 0, 0, ..] => (bytes, 4, true),
        [0, _, ..] => (bytes, 2, false),
        [_, 0, ..] => (bytes, 2, true),
        _ => {
            let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
            return std::str::from_utf8(bytes).ok().map(Into::into);
        }
    };
    let chunks = bytes.chunks_exact(width);
    if !chunks.remainder().is_empty() {
        return None;
    }
    // Every valid token in this schema uses ASCII, including JSON escapes.
    let mut text = String::with_capacity(chunks.len());
    for unit in chunks {
        let (ascii, high) = if little_endian {
            unit.split_first()?
        } else {
            unit.split_last()?
        };
        if high.iter().any(|byte| *byte != 0) || !ascii.is_ascii() {
            return None;
        }
        text.push(char::from(*ascii));
    }
    Some(text.into())
}

fn write_auto(folder: &Path, enabled: bool) -> bool {
    let Some(parent) = folder.parent() else {
        return false;
    };
    if fs::create_dir_all(parent).is_err() {
        return false;
    }
    let directory = fs::DirBuilder::new();
    #[cfg(unix)]
    let directory = {
        use std::os::unix::fs::DirBuilderExt;
        let mut directory = directory;
        directory.mode(0o700);
        directory
    };
    if let Err(error) = directory.create(folder)
        && !(error.kind() == io::ErrorKind::AlreadyExists && folder.is_dir())
    {
        return false;
    }
    let bytes = format!("{{\n  \"enabled\": {enabled},\n  \"schema\": 1\n}}\n");
    write_private_atomic(&folder.join(FILE), bytes.as_bytes()).is_ok()
}
