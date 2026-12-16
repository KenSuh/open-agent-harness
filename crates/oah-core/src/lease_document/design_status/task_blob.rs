use std::borrow::Cow;
use std::io::{self, Write};
use std::path::{Component, Path};

use base64::{Engine, engine::general_purpose::STANDARD};
use num_bigint::{BigInt, Sign};
use serde::Serialize;
use serde_json::{Value, ser::Formatter, value::RawValue};

use super::digest;
#[cfg(target_os = "macos")]
use crate::fsx::skill_publish::Folder;
use crate::fsx::skill_publish::PublishError;
use crate::intent::python_repr;
use crate::lease_document::{json, validation};
#[cfg(windows)]
use crate::paths::Env;
use crate::paths::Project;
#[cfg(target_os = "macos")]
use crate::paths::canonical_folder;

#[cfg(windows)]
mod windows;

const DATA_DIR: &str = ".oah-design-data";
const BUNDLE_LIMIT: usize = 4 * 1024 * 1024;
const CHUNK_LIMIT: usize = 32_768;

type ReadError = (u8, String);
type Operands<'a> = Result<(&'a str, usize), ReadError>;

pub fn read_task_design_blob(
    #[cfg(windows)] env: &Env,
    project: &Project,
    task: &str,
    run: &str,
    manifest: Option<&str>,
    blob: &str,
    [offset, length]: [Option<BigInt>; 2],
) -> Result<Option<String>, ReadError> {
    let offset = offset.unwrap_or_default();
    let operands = validate_operands(task, manifest, blob, &offset, length);
    #[cfg(target_os = "macos")]
    let selection = match probe_macos_root(&project.root) {
        Ok(Some(selection)) => Ok(selection),
        Ok(None) => return Ok(None),
        Err(error) => Err(error),
    };
    #[cfg(target_os = "macos")]
    crate::wiki::design_read_dir(&project.root)
        .map_err(|error| (error.exit_code(), error.to_string()))?;
    #[cfg(windows)]
    let Some(root) = windows::WindowsDesignBlobRoot::open(env, project, &operands)? else {
        return Ok(None);
    };
    #[cfg(windows)]
    root.check_config()?;
    let (manifest, length) = operands?;

    #[cfg(target_os = "macos")]
    let (root, data_dir, folder) = {
        let root = open_macos_root(&project.root, selection)?;
        root.check_directory_name(DATA_DIR).map_err(storage_error)?;
        let data_dir = root.folder(DATA_DIR).map_err(storage_error)?;
        data_dir
            .check_directory_name(manifest)
            .map_err(storage_error)?;
        let folder = data_dir.folder(manifest).map_err(storage_error)?;
        (root, data_dir, folder)
    };
    #[cfg(windows)]
    let data_dir = root.project().folder(DATA_DIR).map_err(storage_error)?;
    #[cfg(windows)]
    let folder = data_dir.held.folder(manifest).map_err(storage_error)?;
    #[cfg(target_os = "macos")]
    let members = &folder;
    #[cfg(windows)]
    let members = &folder.held;
    let plan = members
        .read_checked(manifest, BUNDLE_LIMIT)
        .map_err(|err| member_error(manifest, err))?;
    plan.check().map_err(storage_error)?;
    if &digest(&plan.bytes)[7..] != manifest {
        return Err(refused("the read plan does not match its name"));
    }
    let full_sha256 = format!("sha256:{blob}");
    let size = member_size(&plan.bytes, task, run, blob, &full_sha256)?;
    let payload = members
        .read_checked(blob, size)
        .map_err(|err| member_error(blob, err))?;
    if payload.bytes.len() != size || digest(&payload.bytes) != full_sha256 {
        #[cfg(windows)]
        return Err(refused("the blob does not match its plan entry"));
        #[cfg(target_os = "macos")]
        return Err(refused(format_args!(
            "blob {blob} does not match its plan entry"
        )));
    }

    let start = usize::try_from(&offset).unwrap_or(usize::MAX).min(size);
    let piece = &payload.bytes[start..(start + length).min(size)];
    let (encoding, data) = match std::str::from_utf8(piece) {
        Ok(text) => ("utf-8", Cow::Borrowed(text)),
        Err(_) => ("base64", Cow::Owned(STANDARD.encode(piece))),
    };
    let chunk = Chunk {
        version: 1,
        run,
        manifest,
        item: blob,
        offset: RawValue::from_string(offset.to_string())
            .map_err(|_| refused("the checked offset cannot be encoded as JSON"))?,
        length: piece.len(),
        full_bytes: size,
        full_sha256,
        slice_sha256: digest(piece),
        encoding,
        data,
    };
    let output = chunk.render()?;
    #[cfg(target_os = "macos")]
    {
        root.check_directory_name(DATA_DIR).map_err(storage_error)?;
        data_dir
            .check_directory_name(manifest)
            .map_err(storage_error)?;
    }
    plan.check().map_err(storage_error)?;
    payload.check().map_err(storage_error)?;
    #[cfg(windows)]
    {
        folder.check().map_err(storage_error)?;
        data_dir.check().map_err(storage_error)?;
        root.check().map_err(storage_error)?;
    }
    Ok(Some(output))
}

fn validate_operands<'a>(
    task: &str,
    manifest: Option<&'a str>,
    blob: &str,
    offset: &BigInt,
    length: Option<BigInt>,
) -> Operands<'a> {
    if !validation::task_id(task.as_bytes()) {
        return Err((
            1,
            format!(
                "OAH_TASK_INVALID: {}: use letters, digits, '.', '_' or '-' (max 64)",
                python_repr(task)
            ),
        ));
    }
    let manifest = manifest.ok_or_else(|| refused("--blob needs --evidence-plan"))?;
    if ![manifest, blob].into_iter().all(is_digest_name) {
        return Err(refused(
            "the evidence plan and blob are lowercase sha256 hex names",
        ));
    }
    let length = length.map_or(Some(CHUNK_LIMIT), |length| usize::try_from(length).ok());
    let length = length
        .filter(|length| (1..=CHUNK_LIMIT).contains(length) && offset.sign() != Sign::Minus)
        .ok_or_else(|| {
            refused(format_args!(
                "the chunk length must be 1 to {CHUNK_LIMIT} bytes and the offset not negative"
            ))
        })?;
    Ok((manifest, length))
}

fn bounded_root(path: &Path) -> bool {
    let mut parts = path
        .components()
        .filter(|part| !matches!(part, Component::Prefix(_)));
    path.as_os_str().as_encoded_bytes().len() <= 1024
        && parts.clone().count() <= 64
        && !parts.any(|part| part == Component::ParentDir)
}

#[cfg(target_os = "macos")]
type MacosSelection = (std::path::PathBuf, std::fs::File);

#[cfg(target_os = "macos")]
fn probe_macos_root(path: &Path) -> Result<Option<MacosSelection>, ReadError> {
    let root =
        canonical_folder(path).map_err(|_| root_failure("the selected root cannot be resolved"))?;
    let held = Folder::probe_local_apfs(&root)
        .map_err(|_| root_failure("the selected receiving root cannot be anchored"))?;
    Ok(held.map(|held| (root, held)))
}

#[cfg(target_os = "macos")]
fn open_macos_root(
    path: &Path,
    selection: Result<MacosSelection, ReadError>,
) -> Result<Folder, ReadError> {
    if !bounded_root(path) {
        return Err(root_failure("the selected root path exceeds its bound"));
    }
    let (root, held) = selection?;
    if !bounded_root(&root) {
        return Err(root_failure("the resolved root path exceeds its bound"));
    }
    Folder::open_bound(&root, held)
        .map_err(|_| root_failure("the selected receiving root cannot be anchored"))
}

#[cfg(target_os = "macos")]
fn root_failure(reason: &str) -> ReadError {
    refused(format_args!(
        "{reason}. Check the selected root, its permissions and ancestor directories, then retry"
    ))
}

fn member_size(
    raw: &[u8],
    task: &str,
    run: &str,
    blob: &str,
    digest: &str,
) -> Result<usize, ReadError> {
    #[cfg(target_os = "macos")]
    let invalid = || refused("the read plan is not a valid JSON object");
    #[cfg(windows)]
    let invalid = || storage_error(PublishError::UnsafePath);
    let text = std::str::from_utf8(raw).map_err(|_| invalid())?;
    if !json::strict(text) {
        return Err(invalid());
    }
    let plan: Value = serde_json::from_str(text).map_err(|_| invalid())?;
    if !plan.is_object() {
        return Err(invalid());
    }
    let target = &plan["target_identity"];
    if target["run"].as_str() != Some(run)
        || target["task_identity"]["task_id"].as_str() != Some(task)
    {
        return Err(refused("the read plan belongs to another task or run"));
    }
    let item = plan["files"]
        .as_array()
        .and_then(|files| {
            files
                .iter()
                .find(|entry| entry["id"].as_str() == Some(blob))
        })
        .ok_or_else(|| {
            #[cfg(target_os = "macos")]
            return refused(format_args!("blob {blob} is not in the read plan"));
            #[cfg(windows)]
            return refused("the blob is not a valid bounded read-plan member");
        })?;
    item["bytes"]
        .as_u64()
        .and_then(|size| usize::try_from(size).ok())
        .filter(|&size| size <= BUNDLE_LIMIT && item["sha256"].as_str() == Some(digest))
        .ok_or_else(|| refused("the blob is not a valid bounded read-plan member"))
}

fn is_digest_name(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn refused(reason: impl std::fmt::Display) -> ReadError {
    (1, format!("OAH_DESIGN_REFERENCE_UNAVAILABLE: {reason}"))
}

fn member_error(name: &str, error: PublishError) -> ReadError {
    #[cfg(windows)]
    {
        let _ = name;
        storage_error(error)
    }
    #[cfg(target_os = "macos")]
    match error {
        PublishError::UnsafePath => refused(format_args!("{name} is not a single-link data file")),
        error => storage_error(error),
    }
}

fn storage_error(error: PublishError) -> ReadError {
    #[cfg(windows)]
    {
        let _ = error;
        refused(
            "the native design read cannot be verified; check the selected root and its permissions, then retry",
        )
    }
    #[cfg(target_os = "macos")]
    match error {
        PublishError::Io(error) if error.kind() == io::ErrorKind::NotFound => {
            refused("the design data cannot be read (FileNotFoundError)")
        }
        _ => refused("the design data cannot be verified"),
    }
}

#[derive(Serialize)]
struct Chunk<'a> {
    version: u8,
    run: &'a str,
    manifest: &'a str,
    item: &'a str,
    offset: Box<RawValue>,
    length: usize,
    full_bytes: usize,
    full_sha256: String,
    slice_sha256: String,
    encoding: &'static str,
    data: Cow<'a, str>,
}

impl Chunk<'_> {
    fn render(&self) -> Result<String, ReadError> {
        let mut json = Vec::new();
        self.serialize(&mut serde_json::Serializer::with_formatter(
            &mut json,
            ChunkFormat,
        ))
        .map_err(|_| refused("the checked chunk cannot be encoded as JSON"))?;
        json.push(b'\n');
        String::from_utf8(json).map_err(|_| refused("the checked chunk cannot be encoded as UTF-8"))
    }
}

struct ChunkFormat;

impl Formatter for ChunkFormat {
    fn begin_object_key<W: ?Sized + Write>(&mut self, out: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { out.write_all(b", ") }
    }

    fn begin_object_value<W: ?Sized + Write>(&mut self, out: &mut W) -> io::Result<()> {
        out.write_all(b": ")
    }
}
