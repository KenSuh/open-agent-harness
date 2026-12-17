use std::time::Instant;

use serde::Serialize;
use serde_json::{Value, json};
use sha1::Sha1;

use crate::fsx::skill_publish::Folder;
use crate::tasks::CancelToken;

use super::super::wiki_active_generation::SelectedRecords;
use super::super::wiki_manifest::validate_manifest;
use super::super::wiki_mirror_content::{blob_oid, git_blob_oid};
use super::super::wiki_mirror_reader::read_note;
use super::super::wiki_source_rules::{RULE, mirror_id};
use super::super::wiki_source_snapshot::{Entry, RELEASED_LIMITS, Snapshot, remaining};
use super::super::wiki_state_acquisition::{MANIFEST_LIMIT, read_generation_manifest};
use super::super::wiki_state_decode::decode_state_record;
use super::Cause;

#[derive(Serialize)]
pub(in crate::project_tools) struct Note<'a> {
    #[serde(flatten)]
    entry: &'a Entry,
    pub(super) id: String,
    #[serde(skip)]
    pub(super) mirror_oid: String,
}

impl<'a> Note<'a> {
    pub(in crate::project_tools) fn new(entry: &'a Entry, salt: &str, data: &[u8]) -> Self {
        Self {
            entry,
            id: mirror_id(salt, &entry.path),
            mirror_oid: blob_oid::<Sha1>(data),
        }
    }
}

pub(in crate::project_tools) fn verify_notes(
    cancel: &CancelToken,
    deadline: Instant,
    mirror: &Folder,
    snapshot: &Snapshot,
    notes: &[Note<'_>],
) -> Result<(), Cause> {
    verify_entries(
        cancel,
        deadline,
        mirror,
        snapshot,
        notes.iter().map(|note| (note.entry, note.id.as_str())),
    )
}

pub(super) fn verify_reopened(
    cancel: &CancelToken,
    deadline: Instant,
    mirror: &Folder,
    snapshot: &Snapshot,
    manifest: &Value,
) -> Result<(), Cause> {
    let records = manifest["entries"].as_array().ok_or(Cause::Manifest)?;
    let mut notes = Vec::with_capacity(records.len());
    for (entry, record) in snapshot.entries.iter().zip(records) {
        if record["path"] != entry.path
            || record["oid"] != entry.oid
            || record["size"] != entry.size
        {
            return Err(Cause::Manifest);
        }
        notes.push((entry, record["id"].as_str().ok_or(Cause::Manifest)?));
    }
    verify_entries(cancel, deadline, mirror, snapshot, notes)
}

fn verify_entries<'a>(
    cancel: &CancelToken,
    deadline: Instant,
    mirror: &Folder,
    snapshot: &Snapshot,
    notes: impl IntoIterator<Item = (&'a Entry, &'a str)>,
) -> Result<(), Cause> {
    #[cfg(unix)]
    let mirror = mirror.handle();
    let mut budget = snapshot.total_bytes;
    for (entry, id) in notes {
        remaining(cancel, deadline)?;
        let data = read_note(mirror, id, entry.size, &mut budget).map_err(Cause::Mirror)?;
        if data.len() as u64 != entry.size
            || git_blob_oid(&data, snapshot.object_format).as_deref() != Some(&entry.oid)
        {
            return Err(Cause::ChangedNote);
        }
    }
    Ok(())
}

pub(super) fn write_and_check(
    directory: &Folder,
    snapshot: &Snapshot,
    worktree: &str,
    salt: &str,
    mirror_commit: &str,
    entries: &[Note<'_>],
) -> Result<Value, Cause> {
    let source = json!({
        "worktree": worktree,
        "commit": snapshot.commit,
        "wiki_dir": snapshot.wiki_dir,
        "exclude": snapshot.exclude,
        "object_format": snapshot.object_format,
    });
    let mut record = json!({
        "schema": 1,
        "rule": RULE,
        "digest": snapshot.digest,
        "salt": salt,
        "mirror_commit": mirror_commit,
        "source": source,
        "entries": entries,
    });
    record.sort_all_objects();
    let mut bytes = serde_json::to_vec_pretty(&record).map_err(|_| Cause::Manifest)?;
    bytes.push(b'\n');
    if bytes.len() > MANIFEST_LIMIT {
        return Err(Cause::Manifest);
    }
    directory.publish_private_new("manifest.json", &bytes)?;
    let found = read_generation_manifest(directory.handle())?;
    if found != bytes {
        return Err(Cause::Manifest);
    }
    check_snapshot(snapshot, &found)
}

pub(super) fn check_snapshot(snapshot: &Snapshot, bytes: &[u8]) -> Result<Value, Cause> {
    let manifest = decode_state_record(bytes, MANIFEST_LIMIT).map_err(|_| Cause::Manifest)?;
    let worktree = snapshot.worktree.to_str().ok_or(Cause::Manifest)?;
    let expectation = json!({
        "schema": 1,
        "rule": RULE,
        "worktree": worktree,
        "commit": snapshot.commit,
        "wiki_dir": snapshot.wiki_dir,
        "exclude": snapshot.exclude,
        "manifest_digest": snapshot.digest,
        "files": snapshot.entries.len(),
        "bytes": snapshot.total_bytes,
    });
    validate_manifest(
        &SelectedRecords {
            active: expectation.as_object(),
            pending: None,
        },
        &manifest,
        worktree,
        &snapshot.wiki_dir,
        RELEASED_LIMITS,
    )
    .map_err(|_| Cause::Manifest)?;
    Ok(manifest)
}
