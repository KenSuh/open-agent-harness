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
    #[cfg(unix)]
    let mirror = mirror.handle();
    let mut budget = snapshot.total_bytes;
    for note in notes {
        remaining(cancel, deadline)?;
        let data =
            read_note(mirror, &note.id, note.entry.size, &mut budget).map_err(Cause::Mirror)?;
        if data.len() as u64 != note.entry.size
            || git_blob_oid(&data, snapshot.object_format).as_deref() != Some(&note.entry.oid)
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
    let manifest = decode_state_record(&found, MANIFEST_LIMIT).map_err(|_| Cause::Manifest)?;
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
