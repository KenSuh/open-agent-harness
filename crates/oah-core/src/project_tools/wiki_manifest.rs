//! Check a selected, possibly historical wiki snapshot before resolving gbrain rows.
//!
//! In v1, `manifest.json` records the commit and exclusions used to write the
//! mirror. `current.json` records them from the snapshot used at publication.
//! Resuming with the same selected notes and model can reuse an earlier mirror,
//! so each provenance record is validated on its own. Both must describe the
//! expected worktree and wiki directory in the same source Git object format.
//!
//! The snapshot digest covers only the rule, wiki directory and ordered OID/path
//! pairs. Sizes and totals are checked separately, as are IDs derived from the
//! stored salt. These checks establish consistency of the supplied records.
//! Authenticity, ancestry, freshness and filesystem identity require separate
//! evidence. Either provenance shape yields the same checked mirror lookup.
//!
//! The caller supplies bounded, decoded JSON, the exact expected worktree spelling
//! and wiki directory, and the raw selection from `select_records`. The caller
//! binds the records and mirror handle to one trusted generation under the index
//! lock, applies the effective wiki selection to hits, and verifies the actual
//! mirror blob bytes against the source OIDs within the read limits.

use std::collections::HashSet;

use caseless::default_case_fold_str;
use oah_core::{
    config::{Portable, portable_problem},
    fsx::Fingerprint,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{wiki_active_generation::SelectedRecords, wiki_gbrain_results::CheckedManifest};

#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub(super) max_files: usize,
    pub(super) max_path_bytes: usize,
    pub(super) max_file_bytes: u64,
    pub(super) max_total_bytes: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ManifestError {
    NoActiveRecord,
    SchemaOrRule,
    Source,
    Mirror,
    Entry,
    Path,
    PathOrder,
    DuplicateId,
    MirrorId,
    Limit,
    Totals,
    Digest,
}

pub(super) fn validate_manifest<'a>(
    selected: &SelectedRecords<'_>,
    manifest: &'a Value,
    worktree: &str,
    wiki_dir: &str,
    limits: Limits,
) -> Result<CheckedManifest<'a>, ManifestError> {
    let active = selected.active.ok_or(ManifestError::NoActiveRecord)?;
    let rule = manifest["rule"]
        .as_u64()
        .filter(|&rule| rule == 1)
        .ok_or(ManifestError::SchemaOrRule)?;
    if manifest["schema"].as_u64() != Some(1)
        || active.get("schema").and_then(Value::as_u64) != Some(1)
        || active.get("rule").and_then(Value::as_u64) != Some(rule)
    {
        return Err(ManifestError::SchemaOrRule);
    }

    let mirror_source = &manifest["source"];
    let current_commit = active
        .get("commit")
        .and_then(Value::as_str)
        .ok_or(ManifestError::Source)?;
    let source_format = git_format(current_commit).ok_or(ManifestError::Source)?;
    let mirror_source_format = mirror_source["commit"].as_str().and_then(git_format);
    if worktree.is_empty()
        || worktree.contains('\0')
        || !valid_wiki_dir(wiki_dir)
        || active.get("worktree").and_then(Value::as_str) != Some(worktree)
        || active.get("wiki_dir").and_then(Value::as_str) != Some(wiki_dir)
        || !active.get("exclude").is_some_and(valid_exclusions)
        || mirror_source["worktree"].as_str() != Some(worktree)
        || mirror_source["wiki_dir"].as_str() != Some(wiki_dir)
        || !valid_exclusions(&mirror_source["exclude"])
        || mirror_source_format != Some(source_format)
        || mirror_source["object_format"].as_str() != Some(source_format)
    {
        return Err(ManifestError::Source);
    }
    // The mirror is initialized independently and can use a different Git format.
    if manifest["mirror_commit"]
        .as_str()
        .and_then(git_format)
        .is_none()
    {
        return Err(ManifestError::Mirror);
    }
    let salt = manifest["salt"]
        .as_str()
        .filter(|s| lower_hex(s, 16))
        .ok_or(ManifestError::Mirror)?;
    let entries = manifest["entries"]
        .as_array()
        .filter(|entries| !entries.is_empty())
        .ok_or(ManifestError::Entry)?;
    if entries.len() > limits.max_files {
        return Err(ManifestError::Limit);
    }
    let count = u64::try_from(entries.len()).map_err(|_| ManifestError::Limit)?;
    if active.get("files").and_then(Value::as_u64) != Some(count) {
        return Err(ManifestError::Totals);
    }

    let mut hash = Sha256::new();
    hash.update(format!("oah-wiki-index {rule}\n{wiki_dir}\n"));
    let mut previous = None;
    let mut ids = HashSet::new();
    let mut total = 0_u64;
    for entry in entries {
        let path = entry["path"].as_str().ok_or(ManifestError::Path)?;
        if path.len() > limits.max_path_bytes {
            return Err(ManifestError::Limit);
        }
        if !valid_note(path, wiki_dir) {
            return Err(ManifestError::Path);
        }
        if previous.is_some_and(|prior| prior >= path) {
            return Err(ManifestError::PathOrder);
        }
        previous = Some(path);

        let oid = entry["oid"]
            .as_str()
            .filter(|oid| lower_hex(oid, current_commit.len()))
            .ok_or(ManifestError::Entry)?;
        let size = entry["size"]
            .as_u64()
            .filter(|&size| size > 0)
            .ok_or(ManifestError::Entry)?;
        total = total.checked_add(size).ok_or(ManifestError::Limit)?;
        if size > limits.max_file_bytes || total > limits.max_total_bytes {
            return Err(ManifestError::Limit);
        }

        let id = entry["id"]
            .as_str()
            .filter(|id| id.len() == 25)
            .ok_or(ManifestError::MirrorId)?;
        if !ids.insert(id) {
            return Err(ManifestError::DuplicateId);
        }
        let name = Fingerprint::of(format!("{salt}\0{path}").as_bytes()).to_hex();
        if id.strip_prefix('w') != Some(&name[..24]) {
            return Err(ManifestError::MirrorId);
        }
        hash.update(oid);
        hash.update(b" ");
        hash.update(path);
        hash.update(b"\n");
    }
    if active.get("bytes").and_then(Value::as_u64) != Some(total) {
        return Err(ManifestError::Totals);
    }
    let digest = active
        .get("manifest_digest")
        .and_then(Value::as_str)
        .ok_or(ManifestError::Digest)?;
    let claim = Fingerprint::from_hex(digest).ok_or(ManifestError::Digest)?;
    if claim.as_bytes()[..] != hash.finalize()[..] {
        return Err(ManifestError::Digest);
    }
    CheckedManifest::check(manifest, digest).map_err(|_| ManifestError::Digest)
}

fn lower_hex(value: &str, width: usize) -> bool {
    value.len() == width
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn git_format(oid: &str) -> Option<&'static str> {
    match oid.len() {
        40 if lower_hex(oid, 40) => Some("sha1"),
        64 if lower_hex(oid, 64) => Some("sha256"),
        _ => None,
    }
}

fn valid_exclusions(value: &Value) -> bool {
    let mut seen = HashSet::new();
    value.as_array().is_some_and(|patterns| {
        patterns.len() <= 100
            && patterns.iter().all(|pattern| {
                pattern.as_str().is_some_and(|glob| {
                    glob.len() <= 512
                        && !glob.ends_with('/')
                        && portable_problem(glob, Portable::Glob).is_none()
                        && seen.insert(glob)
                })
            })
    })
}

// Keep the original POSIX strings for ordering and hashing. The writer folds
// case only for its skip rules. Host path parsing or alias checks would lose data.
fn valid_name(part: &str) -> bool {
    !part.is_empty()
        && !part.starts_with('.')
        && !part.bytes().any(|b| b.is_ascii_control() || b == b'\\')
}

fn valid_folder(part: &str) -> bool {
    valid_name(part)
        && !matches!(
            default_case_fold_str(part).as_str(),
            "raw" | "templates" | "archive" | "archives"
        )
}

fn valid_wiki_dir(dir: &str) -> bool {
    !dir.trim().is_empty()
        && !dir.starts_with(['-', ':'])
        && !matches!(dir.as_bytes(), [b'A'..=b'Z' | b'a'..=b'z', b':', ..])
        && dir.split('/').all(valid_folder)
}

fn valid_note(path: &str, wiki_dir: &str) -> bool {
    let Some(relative) = path
        .strip_prefix(wiki_dir)
        .and_then(|s| s.strip_prefix('/'))
    else {
        return false;
    };
    let mut parts = relative.rsplit('/');
    let name = parts.next().unwrap_or_default();
    if !valid_name(name) || !parts.all(valid_folder) {
        return false;
    }
    let folded = default_case_fold_str(name);
    folded.ends_with(".md")
        && !folded.starts_with("log_archive_")
        && !folded.starts_with("index_archive_")
        && (relative.contains('/') || !matches!(folded.as_str(), "index.md" | "log.md"))
}
