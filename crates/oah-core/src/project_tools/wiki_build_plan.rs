//! A Build decision borrows the writer lock. Only Fresh reserves an empty
//! directory. Discard and pointer changes are intents for the publication step,
//! which must recheck identities before acting. As for the mirror writer, no
//! other same-user writer may change Git's named paths during the handoff.

use std::collections::hash_map::RandomState;
use std::fmt::Write;
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::fsx::Fingerprint;
use crate::fsx::skill_publish::{Folder, PublishError};

use super::wiki_active_generation::{SelectedRecords, select_records};
use super::wiki_build_lock::Guard;
use super::wiki_manifest::validate_manifest;
use super::wiki_ollama_metadata::CheckedModel;
use super::wiki_source_rules::RULE;
use super::wiki_source_snapshot::{RELEASED_LIMITS, Snapshot};
use super::wiki_state::open_state;
use super::wiki_state_acquisition::{
    Error as StateError, MANIFEST_LIMIT, RECORD_LIMIT, check_generation_child,
    confirm_missing_generation_manifest, open_private_generation, read_generation_manifest,
};
use super::wiki_state_decode::decode_state_record;

pub(super) mod publication;

#[derive(Debug)]
pub(super) enum Error {
    State(StateError),
    Filesystem(PublishError),
    WrongIndex,
    InvalidPending,
    UnverifiedInputs,
    UnverifiedManifest,
}

impl From<StateError> for Error {
    fn from(err: StateError) -> Self {
        Self::State(err)
    }
}

impl From<PublishError> for Error {
    fn from(err: PublishError) -> Self {
        Self::Filesystem(err)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Decision {
    Reuse,
    Resume { record: Value },
    Fresh,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum PendingAction {
    Keep,
    Remove,
    Write,
}

pub(super) struct Plan<'a> {
    guard: &'a Guard<'a>,
    folder: Folder,
    index: Folder,
    path: PathBuf,
    source: &'a Snapshot,
    pointers: publication::Pointers,
    pub(super) fingerprint: String,
    pub(super) decision: Decision,
    pub(super) pending: PendingAction,
    pub(super) discard: Option<String>,
}

impl Plan<'_> {
    fn name(&self) -> Result<&str, Error> {
        self.path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| StateError::Refused.into())
    }

    pub(super) fn checked_path(&self) -> Result<&Path, Error> {
        self.checked_directory()?;
        Ok(&self.path)
    }

    fn checked_directory(&self) -> Result<Folder, Error> {
        let index = self.guard.checked_index()?;
        let directory = open_private_generation(&index.generations()?, self.name()?)?;
        let named = Folder::open_bound(&self.path, directory)?;
        if named.stamp()? != self.folder.stamp()? {
            return Err(StateError::Changed.into());
        }
        self.folder.check()?;
        check_generation_child(self.folder.handle())?;
        Ok(named)
    }
}

fn fingerprint(wiki_dir: &str, digest: &str, model: &CheckedModel<'_>) -> String {
    // The released sorted JSON has spaces after both separators. serde_json
    // quotes controls, but Python also escapes DEL and non-ASCII UTF-16 units.
    let text = format!(
        r#"{{"dimensions": {}, "manifest": {}, "model": {}, "model_digest": {}, "rule": {RULE}, "wiki_dir": {}}}"#,
        model.dimensions,
        json!(digest),
        json!(model.model.resolved),
        json!(model.model.digest),
        json!(wiki_dir),
    );
    let mut ascii = String::with_capacity(text.len());
    for unit in text.encode_utf16() {
        if unit < 0x7f {
            ascii.push(unit as u8 as char);
        } else {
            write!(ascii, "\\u{unit:04x}").expect("writing to a string");
        }
    }
    Fingerprint::of(ascii.as_bytes()).to_hex()
}

pub(super) fn prepare<'a>(
    guard: &'a Guard<'_>,
    state_path: &Path,
    source: &'a Snapshot,
    model: &CheckedModel<'_>,
    rebuild: bool,
) -> Result<Plan<'a>, Error> {
    let index = guard.checked_index()?;
    let (id, held) = index.directory();
    if !source.matches_index(id) {
        return Err(Error::WrongIndex);
    }
    let worktree = source.worktree.to_str().ok_or(Error::UnverifiedInputs)?;
    let path = state_path.join("wiki-index").join(id);
    let parent = Folder::open_bound(&path, held.try_clone().map_err(PublishError::from)?)?;
    let records = index.records()?;
    let (current, generation) = records.current(rebuild)?.unzip();
    let generation = generation.flatten();
    let pending = records
        .pending()
        .map(|bytes| decode_state_record(bytes, RECORD_LIMIT).map_err(|_| Error::InvalidPending))
        .transpose()?;
    let selected = select_records(current.as_ref(), pending.as_ref(), |_| generation.is_some());
    if pending.is_some()
        && selected.pending.is_none()
        && select_records(None, pending.as_ref(), |_| false)
            .pending
            .is_none()
    {
        return Err(Error::InvalidPending);
    }

    let current_name = current
        .as_ref()
        .and_then(|record| record["generation"].as_str());
    let pending_name = selected.pending.and_then(|p| p["generation"].as_str());
    if current_name
        .zip(pending_name)
        .is_some_and(|(a, p)| a.eq_ignore_ascii_case(p))
    {
        return Err(Error::InvalidPending);
    }
    let fingerprint = fingerprint(&source.wiki_dir, &source.digest, model);
    let path = path.join("generations");
    let generations = generations(guard, &parent, &path)?;
    let active = match generation {
        Some(held) => {
            let name = current_name.ok_or(StateError::Refused)?;
            let folder = Folder::open_bound(&path.join(name), held.directory)?;
            Some((name, folder, held.manifest))
        }
        None => None,
    };
    let stopped = pending_folder(&path, &generations, pending_name)?;
    if let (Some((_, current, _)), Some(other)) = (&active, &stopped)
        && current.stamp()? == other.stamp()?
    {
        return Err(Error::InvalidPending);
    }
    let mut discard = stopped.as_ref().and(pending_name).map(str::to_owned);
    let (name, folder, decision, action) = if let (Some(record), Some((name, folder, manifest))) =
        (selected.active, active)
        && !rebuild
        && record.get("fingerprint").and_then(Value::as_str) == Some(&fingerprint)
    {
        let saved = &record["model"];
        if saved["resolved"] != model.model.resolved.as_ref()
            || saved["digest"] != model.model.digest
            || saved["dimensions"] != model.dimensions
        {
            return Err(Error::UnverifiedInputs);
        }
        check_manifest(&selected, &manifest, source, worktree)?;
        let action = if pending_name.is_some() {
            PendingAction::Remove
        } else {
            PendingAction::Keep
        };
        (name.to_owned(), folder, Decision::Reuse, action)
    } else if let (Some(record), Some(name), Some(folder)) =
        (selected.pending, pending_name, stopped)
        && record["fingerprint"] == fingerprint
        && can_resume(record, &folder, source, worktree, rebuild)?
    {
        discard = None;
        let resume = Decision::Resume {
            record: Value::Object(record.clone()),
        };
        (name.to_owned(), folder, resume, PendingAction::Write)
    } else {
        guard.checked_index()?;
        let (name, folder) = reserve(&generations, [current_name, pending_name], || {
            RandomState::new().hash_one(std::process::id())
        })?;
        (name, folder, Decision::Fresh, PendingAction::Write)
    };
    let plan = Plan {
        guard,
        folder,
        index: parent,
        path: path.join(name),
        source,
        pointers: publication::Pointers::from_records(records.check()?)?,
        fingerprint,
        decision,
        pending: action,
        discard,
    };
    plan.checked_path()?;
    Ok(plan)
}

fn pending_folder(
    path: &Path,
    generations: &Folder,
    name: Option<&str>,
) -> Result<Option<Folder>, Error> {
    let Some(name) = name else { return Ok(None) };
    match open_private_generation(generations.handle(), name) {
        Ok(file) => Ok(Some(Folder::open_bound(&path.join(name), file)?)),
        Err(StateError::Missing) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

fn generations(guard: &Guard<'_>, parent: &Folder, path: &Path) -> Result<Folder, Error> {
    let index = guard.checked_index()?;
    let held = match index.generations() {
        Ok(held) => held,
        Err(StateError::Missing) => {
            let created = parent.create_staging_folder("generations")?;
            let held = index.generations()?;
            created.check()?;
            held
        }
        Err(err) => return Err(err.into()),
    };
    let folder = Folder::open_bound(path, held)?;
    open_state(path)?;
    Ok(folder)
}

fn reserve(
    generations: &Folder,
    referenced: [Option<&str>; 2],
    mut nonce: impl FnMut() -> u64,
) -> Result<(String, Folder), Error> {
    for _ in 0..16 {
        let name = format!("g-{:016x}", nonce());
        if referenced
            .iter()
            .flatten()
            .any(|p| p.eq_ignore_ascii_case(&name))
        {
            continue;
        }
        let folder = match generations.create_staging_folder(&name) {
            Ok(folder) => folder,
            Err(PublishError::Occupied) => continue,
            Err(err) => return Err(err.into()),
        };
        check_generation_child(folder.handle())?;
        let contents = folder.list(1)?;
        if contents.truncated || !contents.entries.is_empty() {
            return Err(PublishError::Occupied.into());
        }
        return Ok((name, folder));
    }
    Err(PublishError::Occupied.into())
}

fn can_resume(
    record: &serde_json::Map<String, Value>,
    folder: &Folder,
    source: &Snapshot,
    worktree: &str,
    rebuild: bool,
) -> Result<bool, Error> {
    if record
        .get("manifest_digest")
        .is_some_and(|v| v != &source.digest)
        || record
            .get("wiki_dir")
            .is_some_and(|v| v != &source.wiki_dir)
        || record
            .get("files")
            .is_some_and(|v| v != source.entries.len())
    {
        return Err(Error::UnverifiedInputs);
    }
    let done = match record.get("done") {
        None | Some(Value::Null) => &[][..],
        Some(Value::Array(done)) if done.iter().all(Value::is_string) => done.as_slice(),
        _ => return Err(Error::InvalidPending),
    };
    let manifest = match read_generation_manifest(folder.handle()) {
        Err(StateError::Missing) if done.is_empty() => {
            confirm_missing_generation_manifest(folder.handle())?;
            let contents = folder.list(1)?;
            return Ok(contents.entries.is_empty() && !contents.truncated);
        }
        Err(StateError::Missing) if rebuild => {
            folder.check()?;
            confirm_missing_generation_manifest(folder.handle())?;
            return Ok(false);
        }
        other => other?,
    };
    // A stopped build has no current record of its own. Check the mirror
    // against the new snapshot, allowing the earlier commit and exclusions.
    let expected = json!({
        "schema": 1, "rule": RULE, "worktree": worktree, "commit": source.commit,
        "wiki_dir": source.wiki_dir, "exclude": source.exclude, "manifest_digest": source.digest,
        "files": source.entries.len(), "bytes": source.total_bytes,
    });
    let selected = SelectedRecords {
        active: expected.as_object(),
        pending: None,
    };
    check_manifest(&selected, &manifest, source, worktree)?;
    Ok(true)
}

fn check_manifest(
    records: &SelectedRecords<'_>,
    bytes: &[u8],
    source: &Snapshot,
    worktree: &str,
) -> Result<Value, Error> {
    let manifest =
        decode_state_record(bytes, MANIFEST_LIMIT).map_err(|_| Error::UnverifiedManifest)?;
    if manifest["digest"] != source.digest
        || records
            .active
            .and_then(|a| a.get("bytes"))
            .and_then(Value::as_u64)
            != Some(source.total_bytes)
    {
        return Err(Error::UnverifiedInputs);
    }
    validate_manifest(
        records,
        &manifest,
        worktree,
        &source.wiki_dir,
        RELEASED_LIMITS,
    )
    .map_err(|_| Error::UnverifiedManifest)?;
    Ok(manifest)
}

#[cfg(test)]
mod tests;
