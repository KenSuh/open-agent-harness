mod schema;

use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{COMPATIBILITY, Error, Redactor, shape, string};
use crate::fsx::{
    Access, CheckedStage, ObservedFile, RegularOpenError, open_regular, open_state_directory,
};
use crate::review_records::digest;

const IO: Error = Error("OAH_STATE_IO");
const CHANGED: Error = Error("OAH_FIX_STATE_CHANGED");
const MANIFEST_INVALID: Error = Error("OAH_FIX_MANIFEST_INVALID");

pub(super) fn directory(path: &Path) -> Result<bool, Error> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => {
            open_state_directory(path).map_err(|_| COMPATIBILITY)?;
            Ok(true)
        }
        Ok(_) => Err(COMPATIBILITY),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            directory(path.parent().ok_or(COMPATIBILITY)?)?;
            Ok(false)
        }
        Err(_) => Err(IO),
    }
}

fn locate(state: &Path, id: &str) -> Result<Option<PathBuf>, Error> {
    let runs = state.join("runs");
    if !directory(&runs)? {
        return Ok(None);
    }
    let mut found = None;
    for entry in fs::read_dir(runs).map_err(|_| IO)? {
        let entry = entry.map_err(|_| IO)?;
        let kind = entry.file_type().map_err(|_| IO)?;
        if kind.is_symlink() {
            return Err(COMPATIBILITY);
        }
        if !kind.is_dir() {
            continue;
        }
        if !entry
            .file_name()
            .to_str()
            .is_some_and(crate::intent::valid_id)
        {
            return Err(COMPATIBILITY);
        }
        let candidate = entry.path().join(id);
        if directory(&candidate)? && found.replace(candidate).is_some() {
            return Err(COMPATIBILITY);
        }
    }
    Ok(found)
}

#[derive(PartialEq)]
struct Snapshot {
    path: PathBuf,
    identity: (u64, u64),
    access: Access,
    bytes: Vec<u8>,
}

impl Snapshot {
    fn read(path: PathBuf) -> Result<Option<Self>, Error> {
        const LIMIT: u64 = 1024 * 1024;
        let (file, meta) = match open_regular(&path) {
            Ok(opened) => opened,
            Err(RegularOpenError::Inspect(error) | RegularOpenError::Open(error))
                if error.kind() == io::ErrorKind::NotFound =>
            {
                return Ok(None);
            }
            Err(_) => return Err(IO),
        };
        let access = Access::read(&file).map_err(|_| COMPATIBILITY)?;
        if meta.uid() != rustix::process::geteuid().as_raw()
            || meta.mode() & 0o022 != 0
            || meta.nlink() != 1
        {
            return Err(COMPATIBILITY);
        }
        let mut bytes = Vec::new();
        file.take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| IO)?;
        if bytes.len() as u64 > LIMIT {
            return Err(COMPATIBILITY);
        }
        Ok(Some(Self {
            path,
            identity: (meta.dev(), meta.ino()),
            access,
            bytes,
        }))
    }

    fn json(&self) -> Result<Value, Error> {
        serde_json::from_slice(&self.bytes).map_err(|_| Error("OAH_STATE_CORRUPT"))
    }
}

struct RunFile<'a> {
    state: &'a Path,
    task: &'a str,
    id: &'a str,
    name: &'static str,
    folder: Option<PathBuf>,
    file: Option<Snapshot>,
}

impl<'a> RunFile<'a> {
    fn capture(
        state: &'a Path,
        task: &'a str,
        id: &'a str,
        name: &'static str,
    ) -> Result<Self, Error> {
        let folder = locate(state, id)?;
        let file = match &folder {
            Some(path) if owns(path, task) => Snapshot::read(path.join(name))?,
            _ => None,
        };
        Ok(Self {
            state,
            task,
            id,
            name,
            folder,
            file,
        })
    }

    fn unchanged(&self) -> Result<bool, Error> {
        let current = Self::capture(self.state, self.task, self.id, self.name).map_err(|e| {
            if e.code() == COMPATIBILITY.code() {
                CHANGED
            } else {
                e
            }
        })?;
        Ok(current.folder == self.folder && current.file == self.file)
    }
}

fn owns(path: &Path, task: &str) -> bool {
    path.parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == task)
}

pub(super) struct Manifest<'a> {
    file: Option<RunFile<'a>>,
    data: Value,
}

impl Manifest<'_> {
    pub(super) fn unchanged(&self) -> Result<bool, Error> {
        self.file.as_ref().map_or(Ok(true), RunFile::unchanged)
    }

    pub(super) fn new_file_digests(&self) -> &[Value] {
        self.data["new_file_digests"]
            .as_array()
            .map_or(&[], Vec::as_slice)
    }
}

pub(super) fn manifest<'a>(
    state: &'a Path,
    task: &'a str,
    start: &'a Value,
    redact: &Redactor<impl Fn(&str) -> String>,
) -> Result<Manifest<'a>, Error> {
    if start["manual"] == true {
        return Ok(Manifest {
            file: None,
            data: Value::Null,
        });
    }
    let id = start["run_id"].as_str().ok_or(MANIFEST_INVALID)?;
    let file = RunFile::capture(state, task, id, "correction.json")?;
    let data = file.file.as_ref().ok_or(MANIFEST_INVALID)?.json()?;
    if data["attempt_id"] != start["attempt_id"]
        || data["before_head"] != start["before_head"]
        || data["outcome"] != "applied"
        || !shape::is_digest(string(&data["changes_sha256"]))
        || ![
            "changed",
            "new_files",
            "user_files",
            "commands",
            "out_of_scope",
        ]
        .iter()
        .all(|key| {
            data[key]
                .as_array()
                .is_some_and(|items| items.iter().all(|item| !string(item).is_empty()))
        })
        || !data["new_file_digests"].as_array().is_some_and(|digests| {
            Some(digests.len()) == data["new_files"].as_array().map(Vec::len)
                && digests.iter().all(|item| schema::hex(string(item), 64))
        })
    {
        return Err(MANIFEST_INVALID);
    }
    if redact.sensitive(&data) {
        return Err(Error("OAH_FIX_SENSITIVE_INPUT"));
    }
    Ok(Manifest {
        file: Some(file),
        data,
    })
}

pub(super) struct SavedRun<'a> {
    pub(super) status: &'static str,
    source: Option<RunFile<'a>>,
    update: Option<Vec<u8>>,
}

impl SavedRun<'_> {
    pub(super) fn check(&self) -> Result<(), Error> {
        if let Some(source) = &self.source
            && !source.unchanged()?
        {
            return Err(CHANGED);
        }
        Ok(())
    }

    pub(super) fn mark_lost(self, recheck: impl Fn() -> Result<(), Error>) -> Result<(), Error> {
        let Some(bytes) = &self.update else {
            return Ok(());
        };
        let file = self
            .source
            .as_ref()
            .and_then(|source| source.file.as_ref())
            .ok_or(IO)?;
        self.check()?;
        let original = ObservedFile::open(&file.path, &file.bytes).map_err(|_| IO)?;
        let staged = CheckedStage::new(&file.path, bytes, Some(&original)).map_err(|_| IO)?;
        let mut diagnosis = IO;
        staged
            .replace(&file.path, || {
                (|| {
                    recheck()?;
                    self.check()
                })()
                .map_err(|error| {
                    diagnosis = error;
                    io::Error::other("correction state changed")
                })?;
                original.check(&file.path)
            })
            .map_err(|_| diagnosis)?;
        staged
            .sync_parent()
            .and_then(|()| staged.verify(&file.path))
            .map_err(|_| IO)
    }
}

pub(super) fn abort<'a>(
    state: &'a Path,
    task: &'a str,
    start: &'a Value,
    redact: &Redactor<impl Fn(&str) -> String>,
) -> Result<SavedRun<'a>, Error> {
    let Some(id) = start["run_id"].as_str() else {
        return Ok(SavedRun {
            status: "unknown",
            source: None,
            update: None,
        });
    };
    let source = RunFile::capture(state, task, id, "result.json")?;
    if source
        .folder
        .as_deref()
        .is_some_and(|path| !owns(path, task))
    {
        return Err(Error("OAH_FIX_HISTORY_INVALID"));
    }
    let Some(mut data) = source
        .file
        .as_ref()
        .map(Snapshot::json)
        .transpose()?
        .filter(Value::is_object)
    else {
        return Ok(SavedRun {
            status: "missing",
            source: Some(source),
            update: None,
        });
    };
    let task_digest = digest(task.as_bytes());
    if (data["task"] != task && data["task"] != task_digest)
        || data["run_id"] != id
        || data["engine"] != "codex"
        || start["engine"] != "codex"
        || data["stage"] != "correction"
    {
        return Err(Error("OAH_FIX_HISTORY_INVALID"));
    }
    if redact.sensitive(&data) {
        return Err(Error("OAH_FIX_SENSITIVE_INPUT"));
    }
    let status = schema::status(&data)?;
    let update = if schema::TERMINAL.contains(&status) {
        None
    } else {
        data["task"] = json!(task_digest);
        data["status"] = json!("lost");
        data["error"] = json!("OAH_RUN_LOST");
        schema::prepare_lost(&mut data)?;
        if redact.sensitive(&data) {
            return Err(Error("OAH_FIX_SENSITIVE_INPUT"));
        }
        let mut bytes = serde_json::to_vec_pretty(&data).map_err(|_| IO)?;
        bytes.push(b'\n');
        Some(bytes)
    };
    Ok(SavedRun {
        status,
        source: Some(source),
        update,
    })
}
