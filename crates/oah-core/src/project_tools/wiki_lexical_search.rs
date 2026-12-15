//! Read-only lexical search of the selected Git worktree, with the released wiki index's note scope.
//!
//! The caller supplies `[wiki] dir` and `[project_tools.wiki_index] exclude`, resolved by the project's
//! settings reader. These rules also select the committed snapshot, but the working-tree walk orders files
//! before child folders and admits uncommitted content. It applies neither the snapshot's mirror path limit
//! nor Desktop's stricter note navigation rules. A search path is evidence, so opening a hit still needs the
//! note reader's own checks.
//! A hard-linked note counts toward the file limit. The checked reader refuses its contents.

use std::cmp::Reverse;

use caseless::default_case_fold_str;
use serde::Serialize;

use crate::app::Ctx;
use crate::fsx::skill_publish::{Content, EntryKind, Folder};
#[cfg(windows)]
use crate::fsx::windows_path::{
    CPYTHON_SCANDIR_SUFFIX, exceeds_legacy_path_limit, windows_long_paths_enabled,
};
use crate::paths::ProjectKind;
use crate::tasks::CancelToken;

use super::wiki_semantic_passage::{
    heading_at, is_python_space, note_lines, outline, snippet, title,
};
use super::wiki_source_rules::note_skip;
use super::wiki_source_selection::{Exclusions, wiki_dir};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Selection,
    EmptyQuery,
    InvalidLimit,
    Worktree,
    Changed,
    Cancelled,
    /// A matching note has a title with a lone surrogate, which the native answer cannot represent.
    Title,
}

#[derive(Debug)]
pub struct Selection {
    pub(super) dir: String,
    pub(super) exclude: Exclusions,
}

impl Selection {
    pub fn new(directory: &str, exclude: &[String]) -> Result<Self, Error> {
        Ok(Self {
            dir: wiki_dir(directory).ok_or(Error::Selection)?,
            exclude: Exclusions::new(exclude).map_err(|()| Error::Selection)?,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Answer {
    schema: u8,
    ok: bool,
    action: &'static str,
    mode: &'static str,
    pub query: String,
    pub results: Vec<Hit>,
    pub truncated: bool,
    pub notes: usize,
}

#[derive(Debug, Serialize)]
pub struct Hit {
    pub path: String,
    pub title: String,
    pub heading: String,
    pub line: usize,
    pub located: bool,
    #[serde(rename = "match")]
    pub match_kind: &'static str,
    pub current: bool,
    pub snippet: String,
    pub score: f64,
}

#[derive(Clone, Copy)]
struct Limits {
    files: usize,
    file_bytes: u64,
    total_bytes: u64,
    results: usize,
    snippet_chars: isize,
    query_chars: usize,
}

const RELEASED_LIMITS: Limits = Limits {
    files: 2000,
    file_bytes: 1_048_576,
    total_bytes: 67_108_864,
    results: RESULT_LIMIT,
    snippet_chars: 240,
    query_chars: 512,
};

pub(super) const RESULT_LIMIT: usize = 20;

pub(super) fn query_text(query: &str) -> Result<String, Error> {
    clean_query(query, RELEASED_LIMITS.query_chars)
}

struct WorkingWiki {
    folder: Folder,
    #[cfg(windows)]
    path: std::path::PathBuf,
    #[cfg(windows)]
    long_paths_enabled: bool,
}

#[cfg(windows)]
impl WorkingWiki {
    fn exceeds_path_limit(&self, relative: &str, suffix_units: usize) -> bool {
        let path = if relative.is_empty() {
            std::borrow::Cow::Borrowed(self.path.as_path())
        } else {
            std::borrow::Cow::Owned(self.path.join(relative))
        };
        exceeds_legacy_path_limit(&path, self.long_paths_enabled, suffix_units).unwrap_or(true)
    }
}

/// Search under the session's current project pin. Project discovery has already taken place at open.
pub fn search(
    ctx: &Ctx<'_>,
    project_id: &str,
    selection: &Selection,
    query: &str,
    limit: Option<i64>,
) -> Result<Answer, Error> {
    search_with_limits(ctx, project_id, selection, query, limit, RELEASED_LIMITS)
}

fn search_with_limits(
    ctx: &Ctx<'_>,
    project_id: &str,
    selection: &Selection,
    query: &str,
    limit: Option<i64>,
    limits: Limits,
) -> Result<Answer, Error> {
    ctx.cancel.check().map_err(|_| Error::Cancelled)?;
    let held = ctx.session.project_pin().ok_or(Error::Worktree)?;
    let opened = ctx.session.project().ok_or(Error::Worktree)?;
    if !matches!(opened.project.kind, ProjectKind::Git { .. }) {
        return Err(Error::Worktree);
    }
    if held.project_id != project_id || held.root != opened.project.root {
        return Err(Error::Changed);
    }
    let pin = held.pin.map_err(|_| Error::Worktree)?;
    let root = pin.folder().map_err(|_| Error::Changed)?;
    let check = || {
        ctx.cancel.check().map_err(|_| Error::Cancelled)?;
        if !ctx.session.holds_selection(held.selection, project_id) || root.check().is_err() {
            return Err(Error::Changed);
        }
        Ok(())
    };
    check()?;
    let query = clean_query(query, limits.query_chars)?;
    let count = match limit {
        Some(n) if n < 1 => return Err(Error::InvalidLimit),
        Some(n) => usize::try_from(n).unwrap_or(usize::MAX).min(limits.results),
        None => limits.results,
    };
    let result = match descend(&root, &selection.dir) {
        Some(folder) => {
            let wiki = WorkingWiki {
                folder,
                #[cfg(windows)]
                path: held.root.join(&selection.dir),
                #[cfg(windows)]
                long_paths_enabled: windows_long_paths_enabled(),
            };
            let result = hits(&wiki, selection, query, count, limits, ctx.cancel, &check);
            wiki.folder.check().map_err(|_| Error::Changed)?;
            result
        }
        None => Ok(answer(query, Vec::new(), false, 0)),
    };
    check()?;
    result
}

fn clean_query(query: &str, max: usize) -> Result<String, Error> {
    let joined = query
        .split(is_python_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let text = joined.trim_start_matches('-').trim_matches(is_python_space);
    if text.is_empty() {
        return Err(Error::EmptyQuery);
    }
    Ok(text.chars().take(max).collect())
}

fn descend(root: &Folder, path: &str) -> Option<Folder> {
    path.split('/')
        .filter(|part| !part.is_empty())
        .try_fold(root.clone(), |folder, name| {
            folder.working_folder(name).ok()
        })
}

pub(super) fn same_working_line(root: &Folder, path: &str, index: usize, line: &str) -> bool {
    let Some((parent, name)) = path.rsplit_once('/') else {
        return false;
    };
    let Some(folder) = descend(root, parent) else {
        return false;
    };
    let Ok(Content::Bytes(bytes)) = folder.read_working_file(name, RELEASED_LIMITS.file_bytes)
    else {
        return false;
    };
    note_lines(&String::from_utf8_lossy(&bytes)).get(index) == Some(&line)
}

fn working_notes(
    wiki: &WorkingWiki,
    selection: &Selection,
    limits: Limits,
    cancel: &CancelToken,
    check: &impl Fn() -> Result<(), Error>,
) -> Result<(Vec<String>, bool), Error> {
    let mut notes = Vec::new();
    let mut pending = vec![String::new()];
    while let Some(relative) = pending.pop() {
        check()?;
        #[cfg(windows)]
        if wiki.exceeds_path_limit(&relative, CPYTHON_SCANDIR_SUFFIX.len()) {
            continue;
        }
        let Some(folder) = descend(&wiki.folder, &relative) else {
            continue;
        };
        let Ok(listing) = folder.list(usize::MAX) else {
            continue;
        };
        let mut children = Vec::new();
        for entry in listing.entries {
            cancel.check().map_err(|_| Error::Cancelled)?;
            let path = if relative.is_empty() {
                entry.name.clone()
            } else {
                format!("{relative}/{}", entry.name)
            };
            let mut parts: Vec<_> = path.split('/').collect();
            if entry.kind == EntryKind::Folder {
                parts.push("note.md");
                let skipped = note_skip(&parts).is_some();
                parts.pop();
                if !skipped && !selection.exclude.matches(&parts) {
                    children.push(path);
                }
            } else if entry.kind == EntryKind::File
                && note_skip(&parts).is_none()
                && !selection.exclude.matches(&parts)
                && folder
                    .working_file_size(&entry.name)
                    .is_some_and(|size| size > 0 && size <= limits.file_bytes)
            {
                if notes.len() == limits.files {
                    return Ok((notes, true));
                }
                notes.push(path);
            }
        }
        pending.extend(children.into_iter().rev());
    }
    Ok((notes, false))
}

fn hits(
    wiki: &WorkingWiki,
    selection: &Selection,
    query: String,
    count: usize,
    limits: Limits,
    cancel: &CancelToken,
    check: &impl Fn() -> Result<(), Error>,
) -> Result<Answer, Error> {
    let phrase = default_case_fold_str(&query);
    let mut terms = Vec::new();
    for word in query.split_whitespace().map(default_case_fold_str) {
        if !terms.contains(&word) {
            terms.push(word);
            if terms.len() == 8 {
                break;
            }
        }
    }
    let (notes, mut truncated) = working_notes(wiki, selection, limits, cancel, check)?;
    let mut results = Vec::new();
    let mut remaining = limits.total_bytes;
    for relative in &notes {
        check()?;
        // A listing can supply a file's size even when CPython cannot open the full path.
        #[cfg(windows)]
        if wiki.exceeds_path_limit(relative, 0) {
            continue;
        }
        let (parent, name) = relative.rsplit_once('/').unwrap_or(("", relative));
        let Some(folder) = descend(&wiki.folder, parent) else {
            continue;
        };
        let data = folder.read_working_file(name, remaining.min(limits.file_bytes));
        check()?;
        let data = match data {
            Ok(Content::Bytes(bytes)) => bytes,
            Ok(Content::TooLarge) if remaining < limits.file_bytes => {
                truncated = true;
                break;
            }
            Ok(Content::TooLarge) | Err(_) => continue,
        };
        remaining -= data.len() as u64;
        let path = format!("{}/{relative}", selection.dir);
        rank_note(
            &path,
            &data,
            &terms,
            &phrase,
            limits.snippet_chars,
            &mut results,
        )?;
    }
    results.sort_unstable_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then((&a.path, a.line).cmp(&(&b.path, b.line)))
    });
    truncated |= results.len() > count;
    results.truncate(count);
    Ok(answer(query, results, truncated, notes.len()))
}

fn answer(query: String, results: Vec<Hit>, truncated: bool, notes: usize) -> Answer {
    Answer {
        schema: 1,
        ok: true,
        action: "text_search",
        mode: "text",
        query,
        results,
        truncated,
        notes,
    }
}

fn term_mask(folded: &str, terms: &[String]) -> u8 {
    terms.iter().enumerate().fold(0, |mask, (i, term)| {
        mask | (u8::from(folded.contains(term.as_str())) << i)
    })
}

fn rank_note(
    path: &str,
    data: &[u8],
    terms: &[String],
    phrase: &str,
    snippet_chars: isize,
    results: &mut Vec<Hit>,
) -> Result<(), Error> {
    let text = String::from_utf8_lossy(data);
    let lines = note_lines(&text);
    let mut covered = term_mask(&default_case_fold_str(path), terms);
    let mut ranked = Vec::with_capacity(4);
    for (index, line) in lines.iter().enumerate() {
        let folded = default_case_fold_str(line);
        let mask = term_mask(&folded, terms);
        covered |= mask;
        if mask != 0 {
            let key = (Reverse(mask.count_ones()), !folded.contains(phrase), index);
            let slot = ranked.partition_point(|prior| *prior < key);
            if slot < 3 {
                ranked.insert(slot, key);
                ranked.truncate(3);
            }
        }
    }
    if covered == 0 {
        return Ok(());
    }
    let (start, headings) = outline(&lines);
    let title = title(path, &lines, &headings).map_err(|_| Error::Title)?;
    if ranked.is_empty() {
        ranked.push((Reverse(0), true, start));
    }
    let total = terms.len() as f64;
    for (Reverse(shared), no_phrase, index) in ranked {
        let mut score =
            0.6 * f64::from(covered.count_ones()) / total + 0.4 * f64::from(shared) / total;
        if terms.len() > 1 && !no_phrase {
            score += 0.05;
        }
        // Round the binary value directly to four decimal places, as Python's round does.
        let score = format!("{:.4}", score.min(1.0))
            .parse()
            .expect("finite score");
        results.push(Hit {
            path: path.to_owned(),
            title: title.clone(),
            heading: heading_at(&headings, index).to_owned(),
            line: index + 1,
            located: true,
            match_kind: "text",
            current: true,
            snippet: snippet(&lines, index, snippet_chars),
            score,
        });
    }
    Ok(())
}
