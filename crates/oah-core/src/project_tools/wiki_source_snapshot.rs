use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::app::Ctx;
use crate::paths::{ProjectKind, canonical_folder, folder_id};
use crate::tasks::CancelToken;

pub(crate) use super::wiki_source_rules::Limits;
use super::wiki_source_rules::{SourceDigest, git_format, lower_hex, note_skip};
use super::wiki_source_selection::{Exclusions, wiki_dir};

mod blobs;
mod git;
#[cfg(test)]
mod tests;

use git::{Git, TREE_LIMIT};
pub(super) use git::{git_env, run_git};

pub(super) const DEADLINE: Duration = Duration::from_secs(120);
const WIKI_DIR_LIMIT: usize = 4096;
const MAX_INPUT_PATTERNS: usize = 4096;
const RECORD_LIMIT: usize = 16 << 10;

pub(crate) const RELEASED_LIMITS: Limits = Limits {
    max_files: 2000,
    max_path_bytes: 512,
    max_file_bytes: 1_048_576,
    max_total_bytes: 67_108_864,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Worktree,
    Selection,
    NoSnapshot,
    NoNotes,
    TooLarge,
    Cancelled,
    TimedOut,
    GitUnavailable,
    GitFailed,
    GitOutput,
    GitOutputLimit,
}

#[derive(Debug)]
pub(crate) struct Selection {
    wiki_dir: String,
    exclude: Exclusions,
}

impl Selection {
    pub(crate) fn new(directory: &str, exclude: &[String]) -> Result<Self, Error> {
        if directory.len() > WIKI_DIR_LIMIT || exclude.len() > MAX_INPUT_PATTERNS {
            return Err(Error::Selection);
        }
        Ok(Self {
            wiki_dir: wiki_dir(directory).ok_or(Error::Selection)?,
            exclude: Exclusions::new(exclude).map_err(|()| Error::Selection)?,
        })
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Entry {
    pub(crate) path: String,
    pub(crate) oid: String,
    pub(crate) size: u64,
}

#[derive(Debug)]
pub(crate) struct Snapshot {
    pub(crate) worktree: PathBuf,
    #[cfg(windows)]
    input_root: PathBuf,
    #[cfg(test)]
    pub(crate) head: String,
    pub(crate) commit: String,
    pub(crate) tree: String,
    pub(crate) wiki_dir: String,
    pub(crate) object_format: &'static str,
    pub(crate) entries: Vec<Entry>,
    pub(crate) digest: String,
    pub(crate) total_bytes: u64,
    pub(crate) skipped: BTreeMap<&'static str, usize>,
    pub(crate) exclude: Vec<String>,
    store: git::Store,
}

impl Snapshot {
    pub(super) fn matches_index(&self, id: &str) -> bool {
        #[cfg(windows)]
        if super::wiki_state_acquisition::released_id(&self.input_root, &self.worktree) == id {
            return true;
        }
        folder_id(&self.worktree) == id
    }
}

pub(crate) fn read(
    ctx: &Ctx<'_>,
    project_id: &str,
    selection: &Selection,
    commit: Option<&str>,
    limits: Limits,
) -> Result<Snapshot, Error> {
    read_before(
        ctx,
        project_id,
        selection,
        commit,
        limits,
        Instant::now() + DEADLINE,
    )
}

pub(super) fn read_before(
    ctx: &Ctx<'_>,
    project_id: &str,
    selection: &Selection,
    commit: Option<&str>,
    limits: Limits,
    deadline: Instant,
) -> Result<Snapshot, Error> {
    let deadline = deadline.min(Instant::now() + DEADLINE);
    remaining(ctx.cancel, deadline)?;
    let held = ctx.session.project_pin().ok_or(Error::Worktree)?;
    let opened = ctx.session.project().ok_or(Error::Worktree)?;
    let ProjectKind::Git { common_dir } = opened.project.kind else {
        return Err(Error::Worktree);
    };
    if held.project_id != project_id || opened.project.root != held.root {
        return Err(Error::Worktree);
    }
    let pin = held.pin.map_err(|_| Error::Worktree)?;
    let folder = pin.folder().map_err(|_| Error::Worktree)?;
    let verify_selection = || {
        remaining(ctx.cancel, deadline)?;
        if !ctx.session.holds_selection(held.selection, project_id) || folder.check().is_err() {
            return Err(Error::Worktree);
        }
        Ok(())
    };
    verify_selection()?;
    let root = canonical_folder(&held.root).map_err(|_| Error::Worktree)?;
    if folder_id(&root) != project_id {
        return Err(Error::Worktree);
    }
    let git = Git::open(ctx.env, &root, &common_dir, ctx.cancel, deadline)?;
    let result = snapshot(
        &git,
        root.clone(),
        selection,
        commit,
        limits,
        ctx.cancel,
        deadline,
    );
    #[cfg(windows)]
    let result = result.map(|mut snapshot| {
        snapshot.input_root = held.root.clone();
        snapshot
    });
    verify_selection()?;
    if result.is_ok() || matches!(result, Err(Error::NoSnapshot | Error::NoNotes)) {
        git.verify()?;
        verify_selection()?;
    }
    result
}

fn snapshot(
    git: &Git<'_>,
    worktree: PathBuf,
    selection: &Selection,
    requested: Option<&str>,
    limits: Limits,
    cancel: &CancelToken,
    deadline: Instant,
) -> Result<Snapshot, Error> {
    let head = git.head()?;
    let commit = git.commit(&head, requested)?;
    let tree = git.tree(&commit)?;
    let prefix = format!("{}/", selection.wiki_dir);
    let bytes = git.list(&tree, &prefix, TREE_LIMIT)?;
    let object_format = git_format(&commit).ok_or(Error::GitOutput)?;
    let mut snapshot = Snapshot {
        worktree,
        #[cfg(windows)]
        input_root: PathBuf::new(),
        #[cfg(test)]
        head,
        tree,
        wiki_dir: selection.wiki_dir.clone(),
        object_format,
        entries: Vec::new(),
        digest: String::new(),
        total_bytes: 0,
        skipped: BTreeMap::new(),
        exclude: selection.exclude.globs.clone(),
        commit,
        store: git.store()?,
    };
    let records = if bytes.is_empty() {
        return Err(Error::NoNotes);
    } else {
        bytes.strip_suffix(b"\0").ok_or(Error::GitOutput)?
    };
    for record in records.split(|&byte| byte == 0) {
        remaining(cancel, deadline)?;
        if record.len() > RECORD_LIMIT {
            return Err(Error::GitOutputLimit);
        }
        match entry(
            record,
            &prefix,
            &selection.exclude,
            snapshot.commit.len(),
            limits,
        )? {
            Ok(entry) => {
                snapshot.total_bytes = snapshot
                    .total_bytes
                    .checked_add(entry.size)
                    .ok_or(Error::TooLarge)?;
                if snapshot.entries.len() >= limits.max_files
                    || snapshot.total_bytes > limits.max_total_bytes
                {
                    return Err(Error::TooLarge);
                }
                snapshot.entries.push(entry);
            }
            Err(reason) => *snapshot.skipped.entry(reason).or_default() += 1,
        }
    }
    if snapshot.entries.is_empty() {
        return Err(Error::NoNotes);
    }
    snapshot
        .entries
        .sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let mut previous = None;
    let mut hash = SourceDigest::new(&selection.wiki_dir);
    for entry in &snapshot.entries {
        if previous == Some(entry.path.as_str()) {
            return Err(Error::GitOutput);
        }
        previous = Some(entry.path.as_str());
        hash.push(&entry.oid, &entry.path);
    }
    snapshot.digest = hash
        .finish()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(snapshot)
}

fn entry(
    record: &[u8],
    prefix: &str,
    exclude: &Exclusions,
    oid_width: usize,
    limits: Limits,
) -> Result<Result<Entry, &'static str>, Error> {
    let tab = record
        .iter()
        .position(|&byte| byte == b'\t')
        .ok_or(Error::GitOutput)?;
    let header = std::str::from_utf8(&record[..tab]).map_err(|_| Error::GitOutput)?;
    if !header.is_ascii() {
        return Err(Error::GitOutput);
    }
    let mut fields = header.split_ascii_whitespace();
    let (Some(mode), Some(kind), Some(oid), Some(size), None) = (
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
    ) else {
        return Err(Error::GitOutput);
    };
    if !lower_hex(oid, oid_width) {
        return Err(Error::GitOutput);
    }
    let name = &record[tab + 1..];
    if !name.starts_with(prefix.as_bytes()) {
        return if mode == "160000"
            && kind == "commit"
            && size == "-"
            && prefix.strip_suffix('/').map(str::as_bytes) == Some(name)
        {
            Ok(Err("other"))
        } else {
            Err(Error::GitOutput)
        };
    }
    let Ok(path) = std::str::from_utf8(name) else {
        return Ok(Err("unsafe_name"));
    };
    let relative = path.strip_prefix(prefix).ok_or(Error::GitOutput)?;
    match mode {
        "120000" => return Ok(Err("symlink")),
        "160000" => return Ok(Err("submodule")),
        "100644" | "100755" if kind == "blob" => {}
        _ => return Ok(Err("other")),
    }
    let size = size
        .parse::<u64>()
        .ok()
        .filter(|_| size.bytes().all(|byte| byte.is_ascii_digit()))
        .ok_or(Error::GitOutput)?;
    let parts: Vec<_> = relative.split('/').collect();
    if let Some(reason) = note_skip(&parts) {
        return Ok(Err(reason));
    }
    if exclude.matches(&parts) {
        return Ok(Err("excluded"));
    }
    if path.len() > limits.max_path_bytes {
        return Ok(Err("path_too_long"));
    }
    if size == 0 {
        return Ok(Err("empty"));
    }
    if size > limits.max_file_bytes {
        return Ok(Err("too_large"));
    }
    Ok(Ok(Entry {
        path: path.to_owned(),
        oid: oid.to_owned(),
        size,
    }))
}

pub(super) fn remaining(cancel: &CancelToken, deadline: Instant) -> Result<Duration, Error> {
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(Error::TimedOut);
    }
    Ok(left)
}
