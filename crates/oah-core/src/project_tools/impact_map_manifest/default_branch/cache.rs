use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{Value, json};

use crate::dto::rfc3339_utc;
use crate::fsx::skill_publish::{Content, EntryKind, FileRevision, Folder};

use super::super::super::canonical_json::canonical;
use super::super::super::impact_map_store::{MAP_LIMIT, RefreshError};
use super::super::super::impact_map_validate::canonical_digest;
use super::super::super::wiki_state_decode::decode_state_record;
use super::super::{Error, RevisionMap, lower_hex};
use super::{DefaultBranch, MapChange, State, valid_ref};

const SETTLED: &str = "oah-settled";
const NATIVE_PREFIX: &str = "rust-";
const LEGACY_PREFIX: &str = "mirror-";
const LIST_LIMIT: usize = 1024;

pub(super) struct Generation {
    pub name: String,
    pub folder: Folder,
    pub path: PathBuf,
}

impl Generation {
    pub fn allocate(home: &Folder, path: &Path) -> Result<Self, Error> {
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).map_err(|_| Error::Io)?;
        let hex = nonce
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let name = format!("{NATIVE_PREFIX}{hex}");
        let folder = home.create_staging_folder(&name).map_err(|_| Error::Io)?;
        Ok(Self {
            path: path.join(&name),
            name,
            folder,
        })
    }

    pub fn settle(&self) -> Result<(), Error> {
        self.folder
            .publish_private_new(SETTLED, b"")
            .map_err(|_| Error::Io)
    }
}

pub(super) fn collect(home: &Folder, path: &Path, keep: Option<&str>) -> Result<(), Error> {
    let listing = home.list(LIST_LIMIT).map_err(|_| Error::Io)?;
    if listing.truncated {
        return Err(Error::Limit);
    }
    for entry in listing.entries {
        let name = &entry.name;
        if Some(name.as_str()) == keep || !generation(name, NATIVE_PREFIX) {
            continue;
        }
        if entry.kind != EntryKind::Folder {
            return Err(Error::UnsafePath);
        }
        let folder = home.folder(name).map_err(|_| Error::Io)?;
        // A process killed during Git cannot prove its generation is safe to retire.
        if folder.entry_kind(SETTLED).map_err(|_| Error::Io)? == Some(EntryKind::File) {
            folder.check().map_err(|_| Error::Io)?;
            drop(folder);
            fs::remove_dir_all(path.join(name)).map_err(|_| Error::Io)?;
        }
    }
    Ok(())
}

pub(super) fn saved(bytes: &[u8], digest: &str) -> Option<DefaultBranch> {
    let record = decode_state_record(bytes, MAP_LIMIT).ok()?;
    let manifest = record.get("manifest")?;
    let data = record.get("data")?;
    let commit = manifest["head"].as_str()?;
    let reference = manifest["ref"].as_str()?.strip_prefix("refs/remotes/")?;
    let remote = manifest["remote"]
        .as_str()
        .or_else(|| reference.split_once('/').map(|(name, _)| name))?;
    let branch = reference.strip_prefix(remote)?.strip_prefix('/')?;
    if record["schema"].as_f64() != Some(2.0)
        || manifest["worktree"].as_str()? != digest
        || !matches!(commit.len(), 40 | 64)
        || !lower_hex(commit, commit.len())
        || record["commit"].as_str()? != commit
        || !record["tool"].is_string()
        || !data.is_object()
        || canonical_digest(manifest)? != record["manifest_digest"].as_str()?
        || canonical_digest(data)? != record["result"].as_str()?
        || !valid_ref(remote)
        || !valid_ref(branch)
    {
        return None;
    }
    let name = manifest["generation"]
        .as_str()
        .filter(|name| generation(name, NATIVE_PREFIX));
    Some(DefaultBranch {
        state: State::Stale,
        reason: String::new(),
        remote: Some(remote.into()),
        branch: Some(branch.into()),
        commit: Some(commit.into()),
        generation: name.map(str::to_owned),
        source: None,
        map: Some(record),
        map_change: Some(MapChange {
            action: "stale",
            changed: 0,
            reason: String::new(),
        }),
    })
}

pub(super) fn map_change(prior: Option<&Value>, record: &Value) -> MapChange {
    let built = |reason: &str| MapChange {
        action: "built",
        changed: record["inputs"]
            .as_object()
            .map_or(0, |inputs| inputs.len()),
        reason: reason.into(),
    };
    let Some(prior) = prior else {
        return built("missing");
    };
    if prior["tool"] != record["tool"] {
        return built("tool changed");
    }
    let (Some(before), Some(after)) = (prior["inputs"].as_object(), record["inputs"].as_object())
    else {
        return built("older map format");
    };
    let old = &prior["manifest"];
    let new = &record["manifest"];
    let reason = if old["ref"] != new["ref"] {
        "default branch changed".to_owned()
    } else if old["head"] != new["head"] {
        let old = old["head"].as_str().expect("validated prior commit");
        let new = new["head"].as_str().expect("recorded commit");
        format!(
            "default branch moved (map {}, fetched {})",
            &old[..12],
            &new[..12]
        )
    } else {
        return MapChange {
            action: "fresh",
            changed: 0,
            reason: String::new(),
        };
    };
    MapChange {
        action: "refreshed",
        changed: before
            .keys()
            .filter(|path| before.get(*path) != after.get(*path))
            .count()
            + after
                .keys()
                .filter(|path| !before.contains_key(*path))
                .count(),
        reason,
    }
}

pub(super) fn source(
    branch: &DefaultBranch,
    mirrors: &Folder,
    path: &Path,
    key: &str,
) -> Option<PathBuf> {
    let home_name = format!("{key}.generations");
    let home = mirrors.folder(&home_name).ok();
    if let Some(name) = &branch.generation {
        let folder = home?.folder(name).ok()?;
        return (folder.entry_kind(SETTLED).ok()? == Some(EntryKind::File))
            .then(|| path.join(home_name).join(name));
    }
    let sha = branch.commit.as_deref()?;
    let matches_commit = |parent: &Folder, name: &str| {
        let has_commit = || {
            let folder = parent.folder(name).ok()?;
            let Content::Bytes(bytes) = folder.read("oah-source.json", 4096).ok()? else {
                return None;
            };
            let value: Value = serde_json::from_slice(&bytes).ok()?;
            (value["commit"].as_str()? == sha).then_some(())
        };
        has_commit().is_some()
    };
    if let Some(home) = home
        && let Ok(listing) = home.list(LIST_LIMIT)
        && !listing.truncated
        && let Some(entry) = listing.entries.iter().find(|entry| {
            generation(&entry.name, LEGACY_PREFIX) && matches_commit(&home, &entry.name)
        })
    {
        return Some(path.join(home_name).join(&entry.name));
    }
    let legacy = format!("{key}.git");
    matches_commit(mirrors, &legacy).then(|| path.join(legacy))
}

fn generation(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|suffix| lower_hex(suffix, 32))
}

pub(super) fn record(
    digest: &str,
    remote: &str,
    reference: &str,
    generation: &str,
    inputs: BTreeMap<String, String>,
    map: RevisionMap,
) -> Value {
    let manifest = json!({
        "worktree": digest, "remote": remote, "ref": reference, "head": map.info.commit,
        "tool": map.info.tool, "generation": generation,
    });
    json!({
        "schema": 2, "commit": map.info.commit, "tool": map.info.tool, "result": map.info.result,
        "manifest_digest": canonical_digest(&manifest).expect("string manifest"), "manifest": manifest,
        "inputs": inputs, "data": map.data, "updated_at": rfc3339_utc(SystemTime::now()),
    })
}

pub(super) fn publish(
    maps: &Folder,
    name: &str,
    before: Option<&FileRevision>,
    record: &Value,
    check: impl FnOnce() -> Result<(), RefreshError<Error>>,
) -> Result<(), RefreshError<Error>> {
    let mut bytes = canonical(record).into_bytes();
    bytes.push(b'\n');
    if decode_state_record(&bytes, MAP_LIMIT).is_err() {
        return Err(RefreshError::InvalidData);
    }
    maps.write_observed(name, before, bytes, |_| check())?;
    Ok(())
}
