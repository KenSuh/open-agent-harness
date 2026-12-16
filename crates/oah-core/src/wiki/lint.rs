use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fmt::Write;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, UNIX_EPOCH};

use caseless::default_case_fold_str as casefold;
use regex::Regex;
use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};

use super::markdown::{FenceTracker, Link, strip_eol, wikilinks};
use super::notes::{Field, frontmatter_end, parse_frontmatter};
use super::{Wiki, WikiError, git, posix};
use crate::dto::rfc3339_utc;
use crate::intent::{python_repr, python_space};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    BrokenLink,
    Unindexed,
    MissingSources,
    MissingFrontmatter,
    Orphan,
    DuplicateTitle,
    Stale,
    Banner,
    OverlongLine,
    UncertainLink,
}

const COUNTERS: [&str; 9] = [
    "broken_links",
    "unindexed",
    "missing_sources",
    "missing_frontmatter",
    "orphans",
    "duplicate_titles",
    "stale",
    "banners",
    "overlong_lines",
];

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::BrokenLink => "broken_link",
            Self::Unindexed => "unindexed",
            Self::MissingSources => "missing_sources",
            Self::MissingFrontmatter => "missing_frontmatter",
            Self::Orphan => "orphan",
            Self::DuplicateTitle => "duplicate_title",
            Self::Stale => "stale",
            Self::Banner => "banner",
            Self::OverlongLine => "overlong_line",
            Self::UncertainLink => "uncertain_link",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::BrokenLink => {
                "create the note, fix the link, or add the target's folder to [wiki] link_roots"
            }
            Self::UncertainLink => {
                "inspect whether this is code or prose; if prose, create the note, fix the link, or add the target's folder to [wiki] link_roots"
            }
            Self::Unindexed => {
                "add a line for it to index.md (oah wiki new does this for new notes)"
            }
            Self::MissingSources => {
                "list a file path with a commit, a URL or a packet under sources:"
            }
            Self::MissingFrontmatter => {
                "start the note with --- title/date/sources/tags --- frontmatter"
            }
            Self::Orphan => "link to it from a related note or from index.md",
            Self::DuplicateTitle => "give each note a distinct title",
            Self::Stale => {
                "review the note and commit an update, or record that it is still accurate"
            }
            Self::Banner => {
                "replace the heading or rule with a plain category label such as 'Notes:'"
            }
            Self::OverlongLine => "shorten the line",
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub kind: Kind,
    pub path: String,
    pub line: usize,
    pub detail: String,
}

impl Problem {
    fn new(kind: Kind, path: &str, line: usize, detail: impl Into<String>) -> Self {
        Self {
            path: path.to_owned(),
            line,
            kind,
            detail: detail.into(),
        }
    }

    fn sort_key(&self) -> (&str, usize, Kind, &str) {
        (&self.path, self.line, self.kind, &self.detail)
    }
}

#[derive(Default, Debug)]
pub struct Report {
    pub notes: usize,
    pub problems: Vec<Problem>,
    pub warnings: Vec<Problem>,
}

#[derive(Default)]
pub(super) struct Counts([usize; COUNTERS.len()]);

impl Counts {
    pub fn iter(&self) -> impl Iterator<Item = (&'static str, usize)> + '_ {
        COUNTERS.into_iter().zip(self.0)
    }

    pub fn add_index(&mut self, index: &Self) {
        for kind in [Kind::Banner, Kind::OverlongLine] {
            self.0[kind as usize] = index.0[kind as usize];
        }
    }
}

impl Serialize for Counts {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.iter())
    }
}

impl Serialize for Report {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut report = serializer.serialize_struct("Report", 4)?;
        report.serialize_field("notes", &self.notes)?;
        report.serialize_field("counts", &self.counts())?;
        report.serialize_field("problems", &self.problems)?;
        report.serialize_field("warnings", &self.warnings)?;
        report.end()
    }
}

impl Report {
    pub(super) fn counts(&self) -> Counts {
        let mut counts = Counts::default();
        for problem in &self.problems {
            if let Some(count) = counts.0.get_mut(problem.kind as usize) {
                *count += 1;
            }
        }
        counts
    }

    pub fn summary(&self) -> String {
        if self.problems.is_empty() && self.warnings.is_empty() {
            return format!("OAH_WIKI_LINT_CLEAN notes={}", self.notes);
        }
        let mut summary = format!("OAH_WIKI_LINT problems={}", self.problems.len());
        for (name, count) in self.counts().iter().filter(|(_, count)| *count != 0) {
            let _ = write!(summary, " {name}={count}");
        }
        if !self.warnings.is_empty() {
            let _ = write!(
                summary,
                " warnings={}; inspect uncertain link candidates",
                self.warnings.len()
            );
        }
        summary
    }
}

pub(super) fn files(folder: &Path) -> Vec<PathBuf> {
    walk_files(folder, false, |_, _| Ok(())).expect("best-effort wiki walk")
}

pub(crate) enum WalkEntry {
    Directory,
    Symlink,
    File,
}

pub(crate) fn walk_files(
    folder: &Path,
    strict: bool,
    mut observe: impl FnMut(&Path, WalkEntry) -> io::Result<()>,
) -> io::Result<Vec<PathBuf>> {
    observe(folder, WalkEntry::Directory)?;
    let mut pending = vec![folder.to_owned()];
    let mut result = Vec::new();
    while let Some(dir) = pending.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) if !strict => continue,
            Err(e) => return Err(e),
        };
        let (mut dirs, mut files) = (Vec::new(), Vec::new());
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) if !strict => continue,
                Err(e) => return Err(e),
            };
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() && !kind.is_symlink() => {
                    observe(&path, WalkEntry::Directory)?;
                    dirs.push(path);
                }
                Ok(kind) if kind.is_symlink() => {
                    observe(&path, WalkEntry::Symlink)?;
                    if !path.is_dir() {
                        observe(&path, WalkEntry::File)?;
                        files.push(path);
                    }
                }
                Err(e) if strict => return Err(e),
                _ => {
                    observe(&path, WalkEntry::File)?;
                    files.push(path);
                }
            }
        }
        files.sort();
        result.extend(files);
        dirs.sort();
        pending.extend(dirs.into_iter().rev());
    }
    Ok(result)
}

pub(super) type Names = HashMap<String, Vec<(String, String)>>;

pub(super) fn add_names(names: &mut Names, folder: &Path, prefix: &str, files: &[PathBuf]) {
    for path in files {
        let rel = posix(
            path.strip_prefix(folder)
                .expect("walk stays inside the supplied folder"),
        );
        add_name(names, &rel, prefix);
    }
}

pub(super) fn add_name(names: &mut Names, rel: &str, prefix: &str) {
    let key = casefold(without_md(rel).unwrap_or(rel));
    names
        .entry(basename(&key).to_owned())
        .or_default()
        .push((key, format!("{prefix}{rel}")));
}

pub(super) fn without_md(path: &str) -> Option<&str> {
    let end = path.len().checked_sub(3)?;
    path.get(end..)?
        .eq_ignore_ascii_case(".md")
        .then(|| &path[..end])
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap()
}

pub(super) fn resolve<'a>(names: &'a Names, target: &str) -> impl Iterator<Item = &'a str> {
    let wanted = target.replace('\\', "/");
    let wanted = wanted.trim_start_matches('/');
    let wanted = wanted.strip_prefix("./").unwrap_or(wanted);
    [Some(casefold(wanted)), without_md(wanted).map(casefold)]
        .into_iter()
        .flatten()
        .filter(|key| !key.is_empty())
        .flat_map(|key| {
            names
                .get(basename(&key))
                .into_iter()
                .flatten()
                .filter_map(move |(full, tag)| {
                    (full == &key
                        || full
                            .strip_suffix(&key)
                            .is_some_and(|prefix| prefix.ends_with('/')))
                    .then_some(tag.as_str())
                })
        })
}

fn log_archive(rel: &str) -> bool {
    super::log::archive_digits(rel).is_some()
}

fn index_archive(rel: &str) -> bool {
    rel.starts_with("index_archive_") && rel.ends_with(".md") && !rel.contains('/')
}

struct Page {
    rel: String,
    text: String,
    links: Vec<Link>,
}

pub(crate) fn reads_page(rel: &Path) -> bool {
    rel.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        && !matches!(rel.iter().next(), Some(name) if name == "raw" || name == "templates")
}

fn pages(wiki: &Wiki, files: &[PathBuf]) -> Result<Vec<Page>, WikiError> {
    let mut pages = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(&wiki.dir)
            .expect("walk stays inside wiki");
        if !reads_page(rel) {
            continue;
        }
        let rel = posix(rel);
        let text = wiki.read_page(path)?;
        let links = wikilinks(&text);
        pages.push(Page { rel, text, links });
    }
    Ok(pages)
}

fn archive_index_links(text: &str) -> Vec<Link> {
    let mut fences = FenceTracker::default();
    let mut inside = false;
    let kept: Vec<_> = text
        .split('\n')
        .map(|line| {
            if !fences.feed(line) {
                match strip_eol(line).trim_end_matches(python_space) {
                    "<!-- OAH:ARCHIVE_INDEX:BEGIN -->" => inside = true,
                    "<!-- OAH:ARCHIVE_INDEX:END -->" => inside = false,
                    _ => {}
                }
            }
            if inside { line } else { "" }
        })
        .collect();
    wikilinks(&kept.join("\n"))
}

fn indexed<'a>(pages: &[Page], names: &'a Names) -> HashSet<&'a str> {
    let mut result = HashSet::new();
    for page in pages {
        let archive_links;
        let links = if page.rel == "index.md" || index_archive(&page.rel) {
            &page.links
        } else if page.rel == "log.md" {
            archive_links = archive_index_links(&page.text);
            &archive_links
        } else {
            continue;
        };
        result.extend(links.iter().flat_map(|link| resolve(names, &link.target)));
    }
    result
}

fn commit_times(wiki: &Wiki) -> Result<HashMap<String, u64>, WikiError> {
    if !git(
        &wiki.env,
        &wiki.root,
        &["rev-parse", "--verify", "--quiet", "HEAD"],
    )?
    .status
    .success()
    {
        return Ok(HashMap::new());
    }
    let result = git(
        &wiki.env,
        &wiki.root,
        &[
            "log",
            "-z",
            "--no-renames",
            "--name-only",
            "--format=%x01%ct",
            "--",
            &wiki.settings.dir,
        ],
    )?;
    if !result.status.success() {
        return Err(WikiError::environment(
            "OAH_GIT_FAILED",
            format!(
                "git log failed in {}: {}. Check the repository, then retry.",
                wiki.root.display(),
                String::from_utf8_lossy(&result.stderr).trim_matches(python_space)
            ),
        ));
    }
    let mut times = HashMap::new();
    let mut current = 0;
    let prefix = format!("{}/", wiki.settings.dir);
    for token in String::from_utf8_lossy(&result.stdout).split('\0') {
        let token = token.trim_start_matches('\n');
        if let Some(time) = token.strip_prefix('\x01') {
            current = time.trim_matches(python_space).parse().unwrap_or_default();
        } else if !token.is_empty() {
            times
                .entry(token.strip_prefix(&prefix).unwrap_or(token).to_owned())
                .or_insert(current);
        }
    }
    Ok(times)
}

pub(super) fn scan(wiki: &Wiki, now: f64) -> Result<Report, WikiError> {
    let files_in_wiki = files(&wiki.dir);
    let link_files = wiki
        .link_roots()
        .map(|root| {
            let paths = files(&root);
            (root, paths)
        })
        .collect::<Vec<_>>();
    scan_inventory(wiki, now, &files_in_wiki, &link_files)
}

pub(super) fn scan_inventory(
    wiki: &Wiki,
    now: f64,
    files: &[PathBuf],
    links: &[(PathBuf, Vec<PathBuf>)],
) -> Result<Report, WikiError> {
    let pages = pages(wiki, files)?;
    let mut names = HashMap::new();
    add_names(&mut names, &wiki.dir, "", files);
    for (root, files) in links {
        add_names(&mut names, root, &format!("{}:", root.display()), files);
    }
    let mut report = Report::default();
    let mut inbound = HashSet::new();
    for page in &pages {
        if log_archive(&page.rel) {
            continue;
        }
        for link in &page.links {
            let mut resolved = resolve(&names, &link.target).peekable();
            if resolved.peek().is_none() {
                if link.certain {
                    report.problems.push(Problem::new(
                        Kind::BrokenLink,
                        &page.rel,
                        link.line,
                        format!("{} does not resolve", link.raw),
                    ));
                } else {
                    report.warnings.push(Problem::new(
                        Kind::UncertainLink,
                        &page.rel,
                        link.line,
                        format!(
                            "{} does not resolve (code-or-prose status is uncertain)",
                            link.raw
                        ),
                    ));
                }
            }
            inbound.extend(resolved.filter(|target| *target != page.rel));
        }
    }
    let indexed = indexed(&pages, &names);
    let times = commit_times(wiki)?;
    let mut titles: HashMap<String, Vec<&str>> = HashMap::new();
    for page in &pages {
        let rel = &page.rel;
        if matches!(rel.as_str(), "index.md" | "log.md") || index_archive(rel) || log_archive(rel) {
            continue;
        }
        report.notes += 1;
        let mut problem =
            |kind, detail: String| report.problems.push(Problem::new(kind, rel, 1, detail));
        let fields = parse_frontmatter(&page.text);
        if let Some(fields) = &fields {
            let absent: Vec<_> = ["title", "date"]
                .into_iter()
                .filter(|key| {
                    fields
                        .get(key)
                        .and_then(Field::text)
                        .is_none_or(|text| text.trim_matches(python_space).is_empty())
                })
                .collect();
            if !absent.is_empty() {
                problem(
                    Kind::MissingFrontmatter,
                    format!("frontmatter lacks {}", absent.join(", ")),
                );
            }
            if !fields.get("sources").is_some_and(Field::has_source) {
                problem(Kind::MissingSources, "no entry under sources:".into());
            }
        } else {
            problem(
                Kind::MissingFrontmatter,
                "no closed, readable --- frontmatter block".into(),
            );
        }
        if !indexed.contains(rel.as_str()) {
            problem(Kind::Unindexed, "index.md does not link to it".into());
        }
        if !inbound.contains(rel.as_str()) {
            problem(Kind::Orphan, "no other page links to it".into());
        }
        let title = fields
            .as_ref()
            .and_then(|fields| fields.get("title"))
            .and_then(Field::text);
        let stem = Path::new(rel)
            .file_stem()
            .and_then(OsStr::to_str)
            .unwrap_or(rel);
        titles
            .entry(casefold(
                title.as_deref().unwrap_or(stem).trim_matches(python_space),
            ))
            .or_default()
            .push(rel);
        if let Some(&seconds) = times.get(rel)
            && seconds != 0
            && now - seconds as f64 > wiki.settings.stale_days as f64 * 86_400.0
            && let Some(committed) = UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
        {
            let timestamp = rfc3339_utc(committed);
            let day = timestamp.split('T').next().unwrap();
            problem(
                Kind::Stale,
                format!(
                    "last commit {day}, over {} days ago",
                    wiki.settings.stale_days
                ),
            );
        }
    }
    for paths in titles.values().filter(|paths| paths.len() > 1) {
        for rel in paths {
            let others: Vec<_> = paths.iter().copied().filter(|other| other != rel).collect();
            report.problems.push(Problem::new(
                Kind::DuplicateTitle,
                rel,
                1,
                format!("same title as {}", others.join(", ")),
            ));
        }
    }
    report
        .problems
        .sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
    report
        .warnings
        .sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
    Ok(report)
}

static BANNER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:#{1,6} +.*|(?:[-=*_] *){3,})$").unwrap());

pub(super) fn scan_index(wiki: &Wiki, mut normal: Report) -> Result<Report, WikiError> {
    normal
        .problems
        .retain(|problem| problem.kind == Kind::Unindexed);
    normal.warnings.clear();
    let path = wiki.dir.join("index.md");
    if path.is_file() {
        let text = wiki.read_page(&path)?;
        let lines: Vec<_> = text.split_terminator('\n').collect();
        let frontmatter = frontmatter_end(&lines);
        let mut fences = FenceTracker::default();
        let limit = wiki.settings.index_line_limit;
        for (index, line) in lines.into_iter().enumerate() {
            let body = strip_eol(line);
            let length = body.chars().count();
            if (length as u64) > limit {
                normal.problems.push(Problem::new(
                    Kind::OverlongLine,
                    "index.md",
                    index + 1,
                    format!("{length} characters, over the {limit} limit"),
                ));
            }
            if frontmatter.is_some_and(|end| index <= end) || fences.feed(line) {
                continue;
            }
            let trimmed = body.trim_matches(python_space);
            if BANNER.is_match(trimmed) {
                let sample: String = trimmed.chars().take(60).collect();
                normal.problems.push(Problem::new(
                    Kind::Banner,
                    "index.md",
                    index + 1,
                    format!("banner line {}", python_repr(&sample)),
                ));
            }
        }
    }
    normal
        .problems
        .sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
    Ok(normal)
}
