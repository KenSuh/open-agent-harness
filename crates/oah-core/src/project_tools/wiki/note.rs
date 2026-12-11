// 위키 노트 이웃: 선택한 위키 폴더 안의 마크다운 노트 하나를 제한된 일반 텍스트로 읽고, 나가는 링크와 들어오는 링크를 복사 계획과 같은 링크 규칙으로 해석한다.
//! One note of the Project Wiki and its bounded neighbourhood.
//!
//! [`note`] reads one Markdown file of the wiki folder as plain text, at most [`NOTE_CHARS_MAX`] characters, and
//! answers what it links to and what links to it. Links are read the way a copy plan reads them (`[[name]]` by name
//! anywhere in the wiki, a Markdown path relative to the note, outside frontmatter, fenced code and inline code).
//! A `[[name]]` that more than one file answers to is ambiguous and is never counted as a confirmed link: it is
//! listed with its candidates, and a note it may mean shows it as an uncertain backlink.
//!
//! The walk has the search's bounds and exclusions: hidden names, links, files over the size limit and folders
//! deeper than the limit are not read, and `archive` folders and log archives are named but not read for backlinks.
//! Nothing is written and no process is started.

use super::copy::{Link, links_of};
use super::{
    Content, EntryKind, Folder, HEADING_CHARS_MAX, ProjectRoot, SEARCH_BYTES_MAX, SEARCH_DEPTH_MAX,
    SEARCH_FILE_BYTES_MAX, SEARCH_FILES_MAX, WikiError, atx_heading, bounded, fail, fenced, join,
    locate, path_key, portable_name, project_folder, rel_dir,
};
use crate::fsx::Fingerprint;
use crate::fsx::skill_publish::{Entry, Listing, Lookup};
use crate::review::identity::{portable_component_key, portable_paths};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

mod graph;
pub(crate) use graph::{graph, graph_note};

/// The most characters of the note's text an answer carries.
pub const NOTE_CHARS_MAX: usize = 60_000;
/// The most distinct links and linking notes one answer lists; the totals count all of them.
pub const NOTE_LINKS_MAX: usize = 500;
pub const NOTE_BACKLINKS_MAX: usize = 500;
/// The most candidates listed for one ambiguous link.
pub const NOTE_CANDIDATES_MAX: usize = 8;
const NOTE_PATH_CHARS_MAX: usize = 400;
const TARGET_CHARS_MAX: usize = 300;
/// The most names one walk indexes.
const NAMES_MAX: usize = 50_000;
const LISTING_MAX: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WikiNoteRequest {
    /// The wiki folder, relative to the project.
    pub dir: String,
    /// The note, relative to the wiki folder and written with `/`, ending in `.md`.
    pub note: String,
}

/// Where one link of the note leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum LinkState {
    /// A Markdown note of the wiki: it can be opened next.
    Note,
    /// Another file of the wiki, such as an attachment.
    File,
    /// A folder of the wiki.
    Folder,
    /// More than one file answers to the name.
    Ambiguous,
    /// No file of the wiki answers to it.
    Missing,
    /// A relative path that climbs out of the wiki folder; it is not followed.
    Outside,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WikiNoteLink {
    /// The link as written, bounded.
    pub target: String,
    /// `[[name]]` rather than a Markdown path.
    pub wiki: bool,
    /// The first line it is on, counted from 1.
    pub line: usize,
    /// How many times the note links there.
    pub count: usize,
    pub state: LinkState,
    /// The file or folder it leads to, relative to the wiki, for `note`, `file` and `folder`.
    pub path: Option<String>,
    /// What [`note`] accepts to open where it leads, or `None` when the note reader refuses it (see [`openable`]).
    pub open: Option<String>,
    /// For `ambiguous`: the first files and folders that answer to it, by path.
    pub candidates: Vec<WikiNoteCandidate>,
    pub candidates_total: usize,
}

/// One file or folder an ambiguous link may mean.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WikiNoteCandidate {
    /// Relative to the wiki, as spelled on disk, for display; a folder ends in `/`.
    pub path: String,
    /// What [`note`] accepts to open it, or `None` when the note reader refuses it (see [`openable`]).
    pub open: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum BacklinkState {
    /// The other note links here and nowhere else under that name.
    Confirmed,
    /// The other note links to a name this note shares with other files.
    Ambiguous,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WikiBacklink {
    /// The linking note, relative to the wiki.
    pub path: String,
    /// What [`note`] accepts to open it, or `None` when the note reader refuses it (see [`openable`]).
    pub open: Option<String>,
    pub title: Option<String>,
    pub line: usize,
    pub count: usize,
    pub state: BacklinkState,
}

/// One note and its links, read once. Every path is relative to the wiki folder, as spelled on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WikiNote {
    pub dir: String,
    pub path: String,
    /// The frontmatter `title`, else the first top heading.
    pub title: Option<String>,
    /// `sha256:` over the note's bytes, so a later answer tells whether the note changed.
    pub revision: String,
    pub bytes: u64,
    pub text: String,
    pub text_truncated: bool,
    /// Distinct destinations in reading order: line by line, `[[name]]` links before Markdown paths on a line.
    pub links: Vec<WikiNoteLink>,
    pub links_total: usize,
    /// Linking notes by path: the first [`NOTE_BACKLINKS_MAX`] found by the walk.
    pub backlinks: Vec<WikiBacklink>,
    pub backlinks_total: usize,
    /// Markdown files read for backlinks, and every name indexed.
    pub files_scanned: usize,
    pub names_indexed: usize,
    /// A bound stopped the walk: links may resolve as missing and backlinks may be absent.
    pub scan_truncated: bool,
    pub skipped_total: usize,
}

/// The parts of a note path, checked: relative, portable, inside the wiki and a Markdown file.
fn rel_note(text: &str) -> Result<Vec<String>, WikiError> {
    let invalid = |reason: &str| WikiError::NoteInvalid {
        note: text.chars().filter(|c| !c.is_control()).take(120).collect(),
        reason: reason.to_string(),
    };
    if text.is_empty()
        || text.chars().count() > NOTE_PATH_CHARS_MAX
        || text.chars().any(char::is_control)
    {
        return Err(invalid("give a note path of up to 400 characters"));
    }
    if text.starts_with('/') || text.contains(['\\', ':']) {
        return Err(invalid(
            "it must be relative to the wiki folder and written with /",
        ));
    }
    let parts: Vec<String> = text
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .map(str::to_string)
        .collect();
    if parts.iter().any(|part| part == "..") {
        return Err(invalid("it leaves the wiki folder"));
    }
    if parts.is_empty() || parts.len() > SEARCH_DEPTH_MAX + 1 {
        return Err(invalid("it is empty or too many folders deep"));
    }
    if portable_paths(std::slice::from_ref(&parts.join("/"))).is_err() {
        return Err(invalid(
            "a name in it is not usable on every supported system",
        ));
    }
    let last = parts
        .last()
        .map(|name| portable_component_key(name))
        .unwrap_or_default();
    if !last.ends_with(".md") || parts.iter().any(|part| part.starts_with('.')) {
        return Err(invalid(
            "only Markdown notes (.md) outside hidden folders are opened",
        ));
    }
    Ok(parts)
}

/// One walked folder of the wiki as [`note`] reaches it: the one rule behind every Open the Project Wiki offers, for a
/// search hit as for a link, an ambiguous candidate or a backlink.
///
/// [`open_note`] takes a path that [`rel_note`] accepts and looks each component up with [`Folder::lookup`], which
/// refuses a name another entry of the same folder shares by portable key. So a path opens exactly when the rules take
/// it and every component is the only entry of its folder with that key ([`Lookup::reaches`]), whatever kind the
/// other entries are (a folder, a file, a link, a hidden name). A walk carries this from a folder to its children
/// instead of looking every path up again: `reached` says each component above the folder was the only one with its
/// key, and the folder's own complete listing decides its entries. A truncated listing proves nothing, so nothing in
/// or below it is offered; the walk already reports it as partial. Only the action is decided here: what the file
/// holds, I/O errors and changes since the walk are reported by [`note`] when the path is opened.
pub(super) struct Reach<'a> {
    lookup: Option<Lookup<'a>>,
}

impl<'a> Reach<'a> {
    /// The folder whose complete listing is `listing`; `reached` for the wiki folder itself.
    pub(super) fn of(listing: &'a Listing, reached: bool) -> Self {
        Self {
            lookup: if reached { listing.lookup().ok() } else { None },
        }
    }

    /// Whether looking up `entry`'s name in this folder, reached from the wiki folder, answers `entry` itself. A child
    /// folder is walked with this as its `reached`.
    pub(super) fn reaches(&self, entry: &Entry) -> bool {
        self.lookup
            .as_ref()
            .is_some_and(|lookup| lookup.reaches(entry))
    }
}

/// The argument [`note`] accepts for a file at `path` (relative to the wiki, as spelled on disk) that a walk found
/// with [`Reach::reaches`] as `reached`: that same spelling when it is reached and the note path rules take it, else
/// `None`, and the file stays evidence only. Never another spelling. Callers apply it only to what they emit.
pub(super) fn action(path: &str, reached: bool) -> Option<String> {
    (reached && rel_note(path).is_ok()).then(|| path.to_string())
}

/// Every name of the wiki by its portable key, with its spelling, its kind and whether [`Reach::reaches`] reached it,
/// and the keys of each last component.
#[derive(Default)]
struct Index {
    entries: BTreeMap<String, (String, EntryKind, bool)>,
    by_name: BTreeMap<String, Vec<String>>,
}

impl Index {
    /// Adds one name. Two names with one key keep the later spelling as evidence, unreached: [`Reach`] already
    /// refused both, and the index never opens another spelling.
    fn add(&mut self, path: &str, kind: EntryKind, reached: bool) {
        let key = path_key(path);
        let last = key.rsplit('/').next().unwrap_or(&key).to_string();
        self.by_name.entry(last).or_default().push(key.clone());
        let shared = self
            .entries
            .insert(key.clone(), (path.to_string(), kind, reached))
            .is_some();
        if shared && let Some(entry) = self.entries.get_mut(&key) {
            entry.2 = false;
        }
    }

    fn get(&self, key: &str) -> Option<&(String, EntryKind, bool)> {
        self.entries
            .get(key)
            .or_else(|| self.entries.get(&format!("{key}.md")))
    }
}

/// What a link resolves to: its state, the path for one target, and every candidate for an ambiguous one.
struct Resolution {
    state: LinkState,
    path: Option<String>,
    candidates: Vec<String>,
}

fn found(entry: &(String, EntryKind, bool)) -> Resolution {
    let (path, kind, _) = entry;
    let state = match kind {
        EntryKind::Folder => LinkState::Folder,
        _ if portable_component_key(path).ends_with(".md") => LinkState::Note,
        _ => LinkState::File,
    };
    Resolution {
        state,
        path: Some(path.clone()),
        candidates: Vec::new(),
    }
}

/// The argument [`note`] accepts for an indexed entry ([`action`] over its spelling on disk), else `None`. Folders,
/// attachments, paths the rules refuse (too long, too deep, not a note) and names another entry shares by portable
/// key, in their folder or in a folder above, have no action; a trailing `/` written for display is never part of
/// the lookup.
fn openable(index: &Index, path: &str) -> Option<String> {
    match index.entries.get(&path_key(path)) {
        Some((spelled, EntryKind::File, reached)) => action(spelled, *reached),
        _ => None,
    }
}

fn nowhere(state: LinkState) -> Resolution {
    Resolution {
        state,
        path: None,
        candidates: Vec::new(),
    }
}

/// Resolves one link of `file` (relative to the wiki) against the index, like a copy plan resolves it, but naming
/// what it found.
fn resolve(index: &Index, file: &str, link: &Link) -> Resolution {
    resolve_link(index, file, link, true)
}

fn resolve_link(index: &Index, file: &str, link: &Link, allow_global_match: bool) -> Resolution {
    let folder = file.rsplit_once('/').map_or("", |(folder, _)| folder);
    if link.wiki {
        let target = link.target.trim_matches('/');
        let key = path_key(target);
        // A path from the note's folder, then from the wiki folder, wins over a name found elsewhere.
        if let Some(entry) = index
            .get(&path_key(&join(folder, target)))
            .or_else(|| index.get(&key))
        {
            return found(entry);
        }
        if !allow_global_match {
            return nowhere(LinkState::Missing);
        }
        let last = key.rsplit('/').next().unwrap_or(&key).to_string();
        let mut candidates: Vec<String> = [last.clone(), format!("{last}.md")]
            .iter()
            .filter_map(|name| index.by_name.get(name))
            .flatten()
            .filter(|candidate| {
                [key.clone(), format!("{key}.md")].iter().any(|wanted| {
                    *candidate == wanted || candidate.ends_with(&format!("/{wanted}"))
                })
            })
            .filter_map(|candidate| index.entries.get(candidate).map(|(path, ..)| path.clone()))
            .collect();
        candidates.sort();
        candidates.dedup();
        return match candidates.len() {
            0 => nowhere(LinkState::Missing),
            1 => found(&index.entries[&path_key(&candidates[0])]),
            _ => Resolution {
                state: LinkState::Ambiguous,
                path: None,
                candidates,
            },
        };
    }
    let (base, path) = match link.target.strip_prefix('/') {
        Some(path) => ("", path),
        None => (folder, link.target.as_str()),
    };
    let mut parts: Vec<&str> = base.split('/').filter(|part| !part.is_empty()).collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return nowhere(LinkState::Outside);
                }
            }
            part => parts.push(part),
        }
    }
    if parts.is_empty() {
        return Resolution {
            state: LinkState::Folder,
            path: Some(String::new()),
            candidates: Vec::new(),
        };
    }
    match index.get(&path_key(&parts.join("/"))) {
        Some(entry) => found(entry),
        None => nowhere(LinkState::Missing),
    }
}

/// The frontmatter `title:` of a note, else its first `#` heading.
fn title_of(text: &str) -> Option<String> {
    let mut frontmatter = false;
    let mut fence = None;
    for (index, raw) in text.split('\n').enumerate() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let line = if index == 0 {
            line.trim_start_matches('\u{feff}')
        } else {
            line
        };
        if index == 0 && line.trim_end() == "---" {
            frontmatter = true;
            continue;
        }
        if frontmatter {
            if matches!(line.trim_end(), "---" | "...") {
                frontmatter = false;
            } else if let Some(value) = line.strip_prefix("title:") {
                let value = value.trim().trim_matches(['"', '\'']).trim();
                if !value.is_empty() {
                    return Some(bounded(value, 0, HEADING_CHARS_MAX));
                }
            }
            continue;
        }
        if fenced(&mut fence, line) {
            continue;
        }
        if line.trim_start().starts_with("# ")
            && let Some(heading) = atx_heading(line)
        {
            return Some(heading);
        }
    }
    None
}

/// The note's text for a plain-text reader: control characters other than line breaks and tabs become spaces.
fn plain(text: &str) -> (String, bool) {
    let mut out = String::new();
    for (count, c) in text.chars().enumerate() {
        if count == NOTE_CHARS_MAX {
            return (out, true);
        }
        out.push(if c.is_control() && !matches!(c, '\n' | '\t') {
            ' '
        } else {
            c
        });
    }
    (out, false)
}

/// The Markdown files of one folder, read later for backlinks.
struct Notes {
    folder: Folder,
    files: Vec<(String, String)>,
}

#[derive(Default)]
struct Walk {
    index: Index,
    notes: Vec<Notes>,
    truncated: bool,
    skipped: usize,
}

impl Walk {
    /// Indexes one folder and walks its children; `reached` as for [`Reach::of`].
    fn folder(
        &mut self,
        folder: &Folder,
        prefix: &str,
        depth: usize,
        archived: bool,
        reached: bool,
    ) {
        let listing = match folder.list(LISTING_MAX) {
            Ok(listing) => listing,
            Err(_) => {
                self.truncated = true;
                self.skipped += 1;
                return;
            }
        };
        self.truncated |= listing.truncated;
        // Built from the whole listing, before hidden names, links and names that are not portable are left out.
        let reach = Reach::of(&listing, reached);
        let mut notes = Notes {
            folder: folder.clone(),
            files: Vec::new(),
        };
        for entry in &listing.entries {
            if entry.name.starts_with('.') {
                continue;
            }
            if self.index.entries.len() >= NAMES_MAX {
                self.truncated = true;
                break;
            }
            let path = join(prefix, &entry.name);
            if entry.kind == EntryKind::Other || !portable_name(&entry.name) {
                self.skipped += 1;
                continue;
            }
            self.index.add(&path, entry.kind, reach.reaches(entry));
            let key = portable_component_key(&entry.name);
            match entry.kind {
                EntryKind::Folder if depth == SEARCH_DEPTH_MAX => {
                    self.truncated = true;
                    self.skipped += 1;
                }
                EntryKind::Folder => match folder.folder(&entry.name) {
                    Ok(child) => self.folder(
                        &child,
                        &path,
                        depth + 1,
                        archived || matches!(key.as_str(), "archive" | "archives"),
                        reach.reaches(entry),
                    ),
                    Err(_) => {
                        self.truncated = true;
                        self.skipped += 1;
                    }
                },
                EntryKind::File
                    if !archived && key.ends_with(".md") && !key.starts_with("log_archive_") =>
                {
                    notes.files.push((entry.name.clone(), path));
                }
                _ => {}
            }
        }
        if !notes.files.is_empty() {
            self.notes.push(notes);
        }
    }
}

struct Opened {
    folder: Folder,
    name: String,
    path: String,
}

/// Opens the note folder by folder from the wiki folder; nothing is followed through a link.
fn open_note(wiki: &Folder, dir: &str, parts: &[String]) -> Result<Opened, WikiError> {
    let mut at = wiki.clone();
    let mut spelled: Vec<String> = Vec::new();
    let note_path = parts.join("/");
    for (index, part) in parts.iter().enumerate() {
        let asked = join(dir, &join(&spelled.join("/"), part));
        let Some(entry) = at.lookup(part).map_err(|err| fail(&asked, err))? else {
            return Err(WikiError::NoteMissing { note: note_path });
        };
        let path = join(&spelled.join("/"), &entry.name);
        let last = index + 1 == parts.len();
        match entry.kind {
            EntryKind::Folder if !last => {
                at = at
                    .folder(&entry.name)
                    .map_err(|err| fail(&join(dir, &path), err))?;
                spelled.push(entry.name);
            }
            EntryKind::File if last => {
                return Ok(Opened {
                    folder: at,
                    name: entry.name,
                    path,
                });
            }
            EntryKind::Other => {
                return Err(WikiError::Unsafe {
                    path: join(dir, &path),
                });
            }
            _ => return Err(WikiError::NoteMissing { note: note_path }),
        }
    }
    Err(WikiError::NoteMissing { note: note_path })
}

fn read_text(dir: &str, opened: &Opened) -> Result<String, WikiError> {
    let bytes = match opened.folder.read(&opened.name, SEARCH_FILE_BYTES_MAX) {
        Ok(Content::Bytes(bytes)) => bytes,
        Ok(Content::TooLarge) => {
            return Err(WikiError::NoteUnreadable {
                note: opened.path.clone(),
                reason: "it is larger than 1 MiB",
            });
        }
        Err(err) => return Err(fail(&join(dir, &opened.path), err)),
    };
    String::from_utf8(bytes).map_err(|_| WikiError::NoteUnreadable {
        note: opened.path.clone(),
        reason: "it is not UTF-8 text",
    })
}

/// Reads one note of the wiki folder `request.dir` and its bounded neighbourhood. Reads only.
pub fn note(root: &ProjectRoot, request: &WikiNoteRequest) -> Result<WikiNote, WikiError> {
    let parts = rel_note(&request.note)?;
    let located = locate(&project_folder(root)?, &rel_dir(&request.dir)?)?;
    if located.missing > 0 {
        return Err(WikiError::Missing { dir: located.dir() });
    }
    let dir = located.dir();
    let opened = open_note(&located.deepest, &dir, &parts)?;
    let text = read_text(&dir, &opened)?;
    let mut walk = Walk::default();
    walk.folder(&located.deepest, "", 0, false, true);
    let me = path_key(&opened.path);
    let index = &walk.index;

    // Outgoing: one entry per destination, in the order of first appearance.
    let mut links: Vec<WikiNoteLink> = Vec::new();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut links_total = 0;
    for link in links_of(&text) {
        let resolution = resolve(index, &opened.path, &link);
        let key = match &resolution.path {
            Some(path) => format!("p:{}", path_key(path)),
            None => format!("t:{}:{}", link.wiki, path_key(&link.target)),
        };
        if let Some(&at) = seen.get(&key) {
            if let Some(entry) = links.get_mut(at) {
                entry.count += 1;
            }
            continue;
        }
        links_total += 1;
        if links.len() == NOTE_LINKS_MAX {
            seen.insert(key, usize::MAX);
            continue;
        }
        seen.insert(key, links.len());
        let candidates_total = resolution.candidates.len();
        let open = resolution
            .path
            .as_deref()
            .and_then(|path| openable(index, path));
        links.push(WikiNoteLink {
            target: bounded(&link.target, 0, TARGET_CHARS_MAX),
            wiki: link.wiki,
            line: link.line,
            count: 1,
            state: resolution.state,
            path: resolution.path,
            open,
            // A folder may be named like a note (retry.md/): its display ends in /, and the action comes from the index.
            candidates: resolution
                .candidates
                .into_iter()
                .take(NOTE_CANDIDATES_MAX)
                .map(|path| WikiNoteCandidate {
                    open: openable(index, &path),
                    path: match index.entries.get(&path_key(&path)) {
                        Some((_, EntryKind::Folder, _)) => format!("{path}/"),
                        _ => path,
                    },
                })
                .collect(),
            candidates_total,
        });
    }

    // Incoming: only links whose last name could be this note are resolved.
    let file_key = me.rsplit('/').next().unwrap_or(&me).to_string();
    let stem_key = file_key
        .strip_suffix(".md")
        .unwrap_or(&file_key)
        .to_string();
    let could_be_me = |link: &Link| {
        let key = path_key(link.target.trim_matches('/'));
        let last = key.rsplit('/').next().unwrap_or(&key);
        last == file_key || last == stem_key
    };
    let mut backlinks: Vec<WikiBacklink> = Vec::new();
    let mut backlinks_total = 0;
    let (mut files_scanned, mut read_bytes) = (0usize, 0u64);
    let mut truncated = walk.truncated;
    let mut skipped = walk.skipped;
    'folders: for notes in &walk.notes {
        for (name, path) in &notes.files {
            if path_key(path) == me {
                continue;
            }
            if files_scanned == SEARCH_FILES_MAX || read_bytes >= SEARCH_BYTES_MAX {
                truncated = true;
                break 'folders;
            }
            let other = match notes.folder.read(name, SEARCH_FILE_BYTES_MAX) {
                Ok(Content::Bytes(bytes)) => bytes,
                _ => {
                    skipped += 1;
                    continue;
                }
            };
            files_scanned += 1;
            read_bytes += other.len() as u64;
            let Ok(other) = String::from_utf8(other) else {
                skipped += 1;
                continue;
            };
            let mut hit: Option<WikiBacklink> = None;
            for link in links_of(&other).iter().filter(|link| could_be_me(link)) {
                let resolution = resolve(index, path, link);
                let state = match resolution.state {
                    LinkState::Note
                        if resolution.path.as_deref().map(path_key) == Some(me.clone()) =>
                    {
                        BacklinkState::Confirmed
                    }
                    LinkState::Ambiguous
                        if resolution
                            .candidates
                            .iter()
                            .any(|candidate| path_key(candidate) == me) =>
                    {
                        BacklinkState::Ambiguous
                    }
                    _ => continue,
                };
                match &mut hit {
                    Some(found) => {
                        found.count += 1;
                        // The cited line is the one that confirmed it, not an earlier uncertain one.
                        if state == BacklinkState::Confirmed && found.state != state {
                            found.state = state;
                            found.line = link.line;
                        }
                    }
                    None => {
                        hit = Some(WikiBacklink {
                            path: path.clone(),
                            open: openable(index, path),
                            title: None,
                            line: link.line,
                            count: 1,
                            state,
                        });
                    }
                }
            }
            if let Some(mut found) = hit {
                backlinks_total += 1;
                if backlinks.len() < NOTE_BACKLINKS_MAX {
                    found.title = title_of(&other);
                    backlinks.push(found);
                }
            }
        }
    }
    backlinks.sort_by(|a, b| a.path.cmp(&b.path));
    let (shown, text_truncated) = plain(&text);
    let names_indexed = walk.index.entries.len();
    Ok(WikiNote {
        dir,
        path: opened.path,
        title: title_of(&text),
        revision: format!("sha256:{}", Fingerprint::of(text.as_bytes()).to_hex()),
        bytes: text.len() as u64,
        text: shown,
        text_truncated,
        links,
        links_total,
        backlinks,
        backlinks_total,
        files_scanned,
        names_indexed,
        scan_truncated: truncated,
        skipped_total: skipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(paths: &[(&str, EntryKind)]) -> Index {
        let mut index = Index::default();
        for (path, kind) in paths {
            index.add(path, *kind, true);
        }
        index
    }

    fn link(target: &str, wiki: bool) -> Link {
        Link {
            line: 1,
            target: target.to_string(),
            wiki,
        }
    }

    #[test]
    fn note_paths_stay_inside_the_wiki_and_are_markdown() {
        assert_eq!(
            rel_note("결정/2026-출시.md").unwrap(),
            ["결정", "2026-출시.md"]
        );
        assert_eq!(rel_note("./a//b.MD").unwrap(), ["a", "b.MD"]);
        for bad in [
            "",
            "/a.md",
            "../a.md",
            "a/../../b.md",
            "a\\b.md",
            "C:/a.md",
            "a.txt",
            ".obsidian/x.md",
            "a\u{0}.md",
            "con.md",
        ] {
            assert!(
                matches!(rel_note(bad), Err(WikiError::NoteInvalid { .. })),
                "{bad:?}"
            );
        }
        assert!(rel_note(&format!("{}.md", "가".repeat(NOTE_PATH_CHARS_MAX))).is_err());
    }

    #[test]
    fn links_name_what_they_reach_and_ambiguity_is_kept_apart() {
        let index = index(&[
            ("index.md", EntryKind::File),
            ("decisions", EntryKind::Folder),
            ("decisions/retry.md", EntryKind::File),
            ("notes", EntryKind::Folder),
            ("notes/retry.md", EntryKind::File),
            ("notes/출시 계획.md", EntryKind::File),
            ("attachments", EntryKind::Folder),
            ("attachments/d.png", EntryKind::File),
        ]);
        let from = "notes/today.md";
        let at = |target: &str, wiki: bool| resolve(&index, from, &link(target, wiki));
        // From the note's own folder first: [[retry]] in notes/ is notes/retry.md, not ambiguous.
        let near = at("retry", true);
        assert_eq!(
            (near.state, near.path.as_deref()),
            (LinkState::Note, Some("notes/retry.md"))
        );
        let far = resolve(&index, "index.md", &link("retry", true));
        assert_eq!(far.state, LinkState::Ambiguous);
        assert_eq!(far.candidates, ["decisions/retry.md", "notes/retry.md"]);
        assert_eq!(
            at("출시 계획", true).path.as_deref(),
            Some("notes/출시 계획.md")
        );
        assert_eq!(at("D.PNG", true).state, LinkState::File);
        assert_eq!(at("gone", true).state, LinkState::Missing);
        assert_eq!(at("../index.md", false).state, LinkState::Note);
        assert_eq!(at("../../README.md", false).state, LinkState::Outside);
        assert_eq!(at("/attachments", false).state, LinkState::Folder);
        assert_eq!(at("missing.md", false).state, LinkState::Missing);
        assert_eq!(
            at("decisions/retry", true).path.as_deref(),
            Some("decisions/retry.md")
        );
    }

    #[test]
    fn titles_and_plain_text_are_bounded() {
        assert_eq!(
            title_of("---\ntitle: \"출시 계획\"\n---\n# Other\n").as_deref(),
            Some("출시 계획")
        );
        assert_eq!(
            title_of("intro\n```\n# code\n```\n# Real\n").as_deref(),
            Some("Real")
        );
        assert_eq!(title_of("## only two\n"), None);
        let (text, cut) = plain(&"가".repeat(NOTE_CHARS_MAX + 5));
        assert!(cut && text.chars().count() == NOTE_CHARS_MAX);
        assert_eq!(plain("a\u{7}b\tc\n").0, "a b\tc\n");
    }
}
