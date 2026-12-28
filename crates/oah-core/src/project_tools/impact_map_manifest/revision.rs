use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use super::super::impact_map_validate::canonical_digest;
use super::super::wiki_mirror_content::git_blob_oid;
use super::build_data::{Data, history};
use super::{
    Budget, CONTENT_LIMIT, Ctx, DEADLINE, Error, Gate, Generator, MAX_PATH_BYTES, MAX_RECORDS,
    check_path, git, is_binary_asset_path, lower_hex, read_settings, records, selected,
    settings::Settings,
};

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct RevisionMap {
    pub info: RevisionMapInfo,
    pub data: Value,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct RevisionMapInfo {
    pub commit: String,
    pub manifest: String,
    pub tool: String,
    pub result: String,
    pub action: &'static str,
    pub changed: usize,
    pub reason: &'static str,
    pub excluded_paths: BTreeSet<String>,
    pub sql_unparsed: Vec<Value>,
    pub warnings: Vec<String>,
}

/// Resolve a Git revision to the full commit ID in the selected repository.
pub fn resolve_rev(ctx: &Ctx<'_>, project_id: &str, rev: &str) -> Result<String, Error> {
    let worktree = selected(ctx, project_id)?;
    check_revision(rev)?;
    let gate = Gate {
        worktree: &worktree,
        cancel: ctx.cancel,
        deadline: Instant::now() + DEADLINE,
    };
    let git = git::Git::open(&gate, ctx.session.env())?;
    git::Committed::open(&git, rev)?.resolve(rev)
}

/// Use the selected worktree's Impact settings and the resolved commit's tree
/// and history. The resulting map has no store path or publication step.
pub fn snapshot(
    ctx: &Ctx<'_>,
    project_id: &str,
    rev: &str,
    generator: Generator,
) -> Result<RevisionMap, Error> {
    let worktree = selected(ctx, project_id)?;
    check_revision(rev)?;
    let gate = Gate {
        worktree: &worktree,
        cancel: ctx.cancel,
        deadline: Instant::now() + DEADLINE,
    };
    let mut budget = Budget {
        gate: &gate,
        remaining_bytes: CONTENT_LIMIT,
        remaining_entries: MAX_RECORDS,
    };
    let (settings, _) = read_settings(&gate, generator, &mut budget)?;
    let git = git::Git::open(&gate, ctx.session.env())?;
    let reader = git::Committed::open(&git, rev)?;
    build_snapshot(&gate, &reader, rev, &settings, budget, None)
}

pub(super) fn build_snapshot(
    gate: &Gate<'_>,
    reader: &git::Committed<'_>,
    rev: &str,
    settings: &Settings,
    mut budget: Budget<'_>,
    inputs: Option<&mut BTreeMap<String, String>>,
) -> Result<RevisionMap, Error> {
    let head = reader.resolve(rev)?;
    let raw_history = reader.history(&head, settings)?;
    let history = history(&raw_history, &head, gate)?;
    let tree = reader.tree(&head, settings.timeout)?;
    let (mut files, mut excluded_paths) = tree_files(&tree, head.len(), gate)?;
    if let Some(excludes) = settings.exclude_matcher()? {
        files.retain(|path, _| !excludes.is_match(path));
        excluded_paths.retain(|path| !excludes.is_match(path));
    }
    let mut data = Data::new(settings)?;
    let mut text_files = BTreeMap::new();
    for (&path, &oid) in &files {
        let sql_file = !path.contains('\n') && data.db_paths.is_match(path);
        if !sql_file && is_binary_asset_path(path) {
            budget.visit(1)?;
            data.add_binary(path);
        } else {
            text_files.insert(path, oid);
        }
    }
    visit_blobs(
        reader,
        &head,
        &text_files,
        settings.timeout,
        &mut budget,
        |path, bytes| {
            data.add(
                path,
                bytes,
                !path.contains('\n') && data.db_paths.is_match(path),
            )
        },
    )?;
    let data =
        Value::Object(data.finish(gate, &excluded_paths, history, None, &BTreeSet::new())?);
    let sql_unparsed = data["db"]["unparsed"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let warnings = warnings(&excluded_paths, &sql_unparsed);
    if let Some(inputs) = inputs {
        for (&path, &oid) in &files {
            gate.remaining()?;
            inputs.insert(path.to_owned(), format!("blob:{oid}"));
        }
    }
    let info = RevisionMapInfo {
        manifest: digest(&json!({ "head": head, "tool": settings.tool }))?,
        result: digest(&data)?,
        commit: head,
        tool: settings.tool.clone(),
        action: "ephemeral",
        changed: files.len(),
        reason: "",
        excluded_paths,
        sql_unparsed,
        warnings,
    };
    gate.check()?;
    Ok(RevisionMap { info, data })
}

fn check_revision(rev: &str) -> Result<(), Error> {
    if rev.len() > MAX_PATH_BYTES {
        return Err(Error::Limit);
    }
    if rev.is_empty() || rev.contains('\0') {
        return Err(Error::BadRef(rev.to_owned()));
    }
    Ok(())
}

type TreeFiles<'a> = (BTreeMap<&'a str, &'a str>, BTreeSet<String>);

pub(super) fn tree_files<'a>(
    raw: &'a [u8],
    width: usize,
    gate: &Gate<'_>,
) -> Result<TreeFiles<'a>, Error> {
    let mut files = BTreeMap::new();
    let mut excluded = BTreeSet::new();
    let mut previous = None;
    for row in records(raw)? {
        gate.remaining()?;
        let (meta, path) = row.split_once('\t').ok_or(Error::GitOutput)?;
        check_path(path)?;
        let (mode, rest) = meta.split_once(' ').ok_or(Error::GitOutput)?;
        let (kind, oid) = rest.split_once(' ').ok_or(Error::GitOutput)?;
        if previous.is_some_and(|last| last >= path) || !lower_hex(oid, width) {
            return Err(Error::GitOutput);
        }
        previous = Some(path);
        match (mode, kind) {
            ("100644" | "100755", "blob") => {
                files.insert(path, oid);
            }
            ("120000", "blob") => {
                excluded.insert(path.to_owned());
            }
            ("160000", "commit") => {}
            _ => return Err(Error::GitOutput),
        }
    }
    Ok((files, excluded))
}

pub(super) fn visit_blobs<'a>(
    reader: &git::Committed<'_>,
    head: &str,
    files: &BTreeMap<&'a str, &str>,
    timeout: Duration,
    budget: &mut Budget<'_>,
    mut visit: impl FnMut(&'a str, &[u8]) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut request = String::with_capacity(files.len() * (head.len() + 1));
    for oid in files.values() {
        budget.gate.remaining()?;
        request.push_str(oid);
        request.push('\n');
    }
    let blobs = reader.blobs(request.as_bytes(), timeout)?;
    let mut batch = blobs.as_slice();
    let format = if head.len() == 40 { "sha1" } else { "sha256" };
    for (&path, &oid) in files {
        budget.visit(1)?;
        let bytes = take_blob(&mut batch, oid)?;
        budget.remaining_bytes = budget
            .remaining_bytes
            .checked_sub(bytes.len())
            .ok_or(Error::Limit)?;
        if git_blob_oid(bytes, format).as_deref() != Some(oid) {
            return Err(Error::GitOutput);
        }
        visit(path, bytes)?;
    }
    if !batch.is_empty() {
        return Err(Error::GitOutput);
    }
    Ok(())
}

fn take_blob<'a>(batch: &mut &'a [u8], oid: &str) -> Result<&'a [u8], Error> {
    let end = batch
        .iter()
        .position(|&byte| byte == b'\n')
        .ok_or(Error::GitOutput)?;
    let (header, body) = (&batch[..end], &batch[end + 1..]);
    let header = std::str::from_utf8(header).map_err(|_| Error::GitOutput)?;
    let size = header
        .strip_prefix(oid)
        .and_then(|rest| rest.strip_prefix(" blob "))
        .and_then(|size| size.parse::<usize>().ok())
        .ok_or(Error::GitOutput)?;
    let (blob, rest) = body.split_at_checked(size).ok_or(Error::GitOutput)?;
    *batch = rest.strip_prefix(b"\n").ok_or(Error::GitOutput)?;
    Ok(blob)
}

fn digest(value: &Value) -> Result<String, Error> {
    canonical_digest(value).ok_or(Error::GitOutput)
}

fn warnings(excluded: &BTreeSet<String>, sql: &[Value]) -> Vec<String> {
    let mut warnings = Vec::new();
    if !excluded.is_empty() {
        let paths = excluded
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        warnings.push(format!("OAH_IMPACT_INCOMPLETE: incomplete coverage; excluded symlink inputs: {paths}; replace these symlinks with regular repository files and run oah impact refresh"));
    }
    warnings.extend(sql.iter().map(|region| {
        let file = region["file"].as_str().expect("SQL extractor emits a path");
        let reason = region["reason"].as_str().expect("SQL extractor emits a reason");
        let line = &region["line"];
        format!("OAH_IMPACT_SQL_UNPARSED: {file}:{line}: {reason}; review this SQL region manually for dependencies before selecting checks")
    }));
    warnings
}
