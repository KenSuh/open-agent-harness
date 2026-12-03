use super::{
    Content, EntryKind, Folder, ProjectRoot, WikiError, atx_heading, fail, fenced, join, locate,
    portable_component_key, portable_paths, project_folder, rel_dir, valid_date,
};
use crate::dto::{WikiImportReply, WikiImportRow};
use crate::fsx::Fingerprint;
use crate::fsx::skill_publish::PublishError;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;

mod agent;
pub(crate) mod automatic;
mod writer;

const SCAN_DEPTH: usize = 5;
const SCAN_ENTRIES: usize = 6_000;
const QUICK_SELECTION: usize = 12;
const BATCH_LIMIT: usize = 24;
const FILE_LIMIT: u64 = 256 * 1024;
const NOTE_LIMIT: u64 = 256 * 1024;
const INDEX_LIMIT: u64 = 2 * 1024 * 1024;
const DRAFT_LIMIT: usize = 64 * 1024;
const EXCERPT_LIMIT: usize = 1_800;
const TOPIC_LIMIT: usize = 120;
const SUMMARY_LIMIT: usize = 480;
const NOTE_PREFIX: &str = "source-documents-";
const IMPORT_SECTION: &str = "Source documents:";
const AGENT_SKILL: &str = include_str!("import-agent.md");

type Result<T> = std::result::Result<T, WikiError>;

pub(crate) struct Destination {
    project: Folder,
    wiki: Folder,
    dir: String,
    index_name: String,
}

impl Destination {
    pub(crate) fn new(root: &ProjectRoot, dir: &str) -> Result<Self> {
        let project = project_folder(root)?;
        let target = locate(&project, &rel_dir(dir)?)?;
        if target.missing != 0 {
            return Err(WikiError::Missing { dir: target.dir() });
        }
        let dir = target.dir();
        let index_path = join(&dir, "index.md");
        let index = target
            .deepest
            .lookup("index.md")
            .map_err(|error| fail(&index_path, error))?;
        let index = match index {
            Some(entry) if entry.kind == EntryKind::File => entry,
            Some(_) => return Err(WikiError::Unsafe { path: index_path }),
            None => return Err(WikiError::Stale),
        };
        Ok(Self {
            project,
            wiki: target.deepest,
            dir,
            index_name: index.name,
        })
    }

    fn index_path(&self) -> String {
        join(&self.dir, &self.index_name)
    }

    fn in_current_wiki(&self, path: &str) -> bool {
        let path = portable_component_key(path);
        let dir = portable_component_key(&self.dir);
        path == dir || within(&dir, &path)
    }

    fn source_scope(&self, selected: Option<&str>) -> Result<(String, Folder)> {
        let Some(selected) =
            selected.filter(|value| !value.trim().is_empty() && value.trim() != ".")
        else {
            return Ok((String::new(), self.project.clone()));
        };
        let parts = rel_dir(selected)?;
        if parts.iter().any(|part| !scan_folder(part)) {
            return Err(WikiError::ImportInvalid(
                "choose a document folder inside the project, outside hidden, dependency and generated folders",
            ));
        }
        let root = locate(&self.project, &parts)?;
        if root.missing != 0 {
            return Err(WikiError::Missing { dir: root.dir() });
        }
        Ok((root.dir(), root.deepest))
    }

    pub(crate) fn scan(&self, selected: Option<&str>) -> Result<WikiImportReply> {
        let (scope, scope_folder) = self.source_scope(selected)?;
        if self.in_current_wiki(&scope) {
            return Err(WikiError::ImportInvalid(
                "choose a folder outside the current wiki",
            ));
        }
        let mut todo = VecDeque::from([(scope.clone(), 0)]);
        let mut paths = Vec::new();
        let mut budget = SCAN_ENTRIES;
        let mut truncated = false;
        while let Some((relative, depth)) = todo.pop_front() {
            if budget == 0 {
                truncated = true;
                break;
            }
            let listed = match open_folder(&scope_folder, &scope, &relative)
                .and_then(|folder| folder.list(budget).map_err(|err| fail(&relative, err)))
            {
                Ok(listed) => listed,
                Err(error) if relative == scope => return Err(error),
                Err(_) => {
                    truncated = true;
                    continue;
                }
            };
            budget -= listed.entries.len();
            truncated |= listed.truncated;
            for entry in listed.entries {
                let path = join(&relative, &entry.name);
                match entry.kind {
                    EntryKind::File if source_file(&path, &self.dir) => {
                        paths.push(path);
                    }
                    EntryKind::Folder
                        if scan_folder(&entry.name)
                            && !self.in_current_wiki(&path)
                            && !test_data(&path) =>
                    {
                        if depth == SCAN_DEPTH {
                            truncated = true;
                        } else if portable_paths(std::slice::from_ref(&path)).is_ok() {
                            todo.push_back((path, depth + 1));
                        }
                    }
                    EntryKind::File | EntryKind::Folder | EntryKind::Other => {}
                }
            }
        }
        paths.sort();
        Ok(WikiImportReply::Scan {
            folder: (!scope.is_empty()).then_some(scope),
            needs_selection: truncated || paths.len() > QUICK_SELECTION,
            paths,
            batch_limit: BATCH_LIMIT,
            truncated,
        })
    }

    pub(crate) fn plan(
        &self,
        project_id: &str,
        selected: Option<&str>,
        paths: &[String],
        draft: Option<&str>,
        today: &str,
    ) -> Result<ImportPlan> {
        let sources = self.sources(selected, paths)?;
        let documents: Vec<_> = sources
            .iter()
            .map(|source| (&source.row.path, &source.digest))
            .collect();
        let wiki_stamp = self.wiki.stamp().map_err(|error| fail(&self.dir, error))?;
        let source_id = identity(&(
            "oah-wiki-source-v1",
            project_id,
            &self.dir,
            &wiki_stamp,
            &documents,
        ))?;
        let mut rows: Vec<_> = sources.iter().map(|source| source.row.clone()).collect();
        if let Some(draft) = draft {
            complete_draft(&source_id, &mut rows, draft)?;
        }
        rows.sort_by(|first, second| {
            (&first.topic, &first.path).cmp(&(&second.topic, &second.path))
        });
        let content_id = identity(&(&documents, &rows))?;
        let name = format!("{NOTE_PREFIX}{}.md", &content_id[..16]);
        let existing = self.existing_note(&name)?;
        let date = existing.as_deref().and_then(note_date).unwrap_or(today);
        let data = render_note(&self.dir, &content_id[..16], date, &rows, &sources)?;
        let plan_id = identity(&(
            "oah-wiki-import-v1",
            project_id,
            &self.dir,
            wiki_stamp,
            &content_id,
            Fingerprint::of(data.as_bytes()).to_hex(),
        ))?;
        let index = required_file(
            &self.wiki,
            &self.index_name,
            &self.index_path(),
            INDEX_LIMIT,
        )?;
        let link = index_link(&name);
        let indexed = updated_index(&index, &link)?.is_none();
        let exists = self.matches_note(&name, existing.as_deref(), data.as_bytes())?;
        Ok(ImportPlan {
            plan_id,
            source_id,
            sources,
            rows,
            name,
            data,
            exists,
            indexed,
        })
    }

    fn sources(&self, selected: Option<&str>, paths: &[String]) -> Result<Vec<Source>> {
        if paths.is_empty() || paths.len() > BATCH_LIMIT {
            return Err(WikiError::ImportInvalid(
                "select between 1 and 24 documents for this batch",
            ));
        }
        let (scope, folder) = self.source_scope(selected)?;
        let mut visited = BTreeSet::new();
        let mut sources = Vec::with_capacity(paths.len());
        for path in paths {
            if !source_file(path, &self.dir) || !within(&scope, path) || path.len() > 1_024 {
                return Err(WikiError::ImportInvalid(
                    "select a supported document from the chosen folder",
                ));
            }
            if !visited.insert(portable_component_key(path)) {
                return Err(WikiError::ImportInvalid("select each document once"));
            }
            let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
            let location = open_folder(&folder, &scope, parent)?;
            let bytes = required_file(&location, name, path, FILE_LIMIT)?;
            let digest = Fingerprint::of(&bytes).to_hex();
            let text = String::from_utf8(bytes)
                .ok()
                .filter(|text| !text.contains('\0'))
                .ok_or(WikiError::ImportInvalid(
                    "choose UTF-8 text documents and remove any unreadable documents from the batch",
                ))?;
            sources.push(Source {
                row: describe(path, parent, name, &text),
                digest,
                text,
            });
        }
        sources.sort_by(|first, second| first.row.path.cmp(&second.row.path));
        Ok(sources)
    }

    fn existing_note(&self, name: &str) -> Result<Option<Vec<u8>>> {
        let path = join(&self.dir, name);
        match self.wiki.lookup(name).map_err(|err| fail(&path, err))? {
            None => Ok(None),
            Some(entry) if entry.kind == EntryKind::File && entry.name == name => {
                required_file(&self.wiki, name, &path, NOTE_LIMIT).map(Some)
            }
            Some(_) => Err(WikiError::Blocked { paths: vec![path] }),
        }
    }

    fn matches_note(&self, name: &str, existing: Option<&[u8]>, expected: &[u8]) -> Result<bool> {
        match existing {
            None => Ok(false),
            Some(bytes) if bytes == expected => Ok(true),
            Some(_) => Err(WikiError::Blocked {
                paths: vec![join(&self.dir, name)],
            }),
        }
    }

    pub(crate) fn apply(
        &self,
        plan: &ImportPlan,
        before_write: impl Fn() -> std::result::Result<(), crate::Error>,
    ) -> std::result::Result<WikiImportReply, crate::Error> {
        before_write()?;
        self.wiki
            .with_writer_lock(".oah-wiki-import.lock", || {
                self.write_plan(plan, before_write)
            })
            .map_err(|error| fail(&self.index_path(), error))?
    }

    fn write_plan(
        &self,
        plan: &ImportPlan,
        before_write: impl Fn() -> std::result::Result<(), crate::Error>,
    ) -> std::result::Result<WikiImportReply, crate::Error> {
        let note_path = join(&self.dir, &plan.name);
        let index_path = self.index_path();
        let index = required_file(&self.wiki, &self.index_name, &index_path, INDEX_LIMIT)?;
        let updated = updated_index(&index, &index_link(&plan.name))?;
        if updated.is_some() {
            self.wiki
                .check_writable(&self.index_name)
                .map_err(|error| fail(&index_path, error))?;
        }
        let exists = self.matches_note(
            &plan.name,
            self.existing_note(&plan.name)?.as_deref(),
            plan.data.as_bytes(),
        )?;
        before_write()?;
        if !exists {
            match self.wiki.publish_new(&plan.name, plan.data.as_bytes()) {
                Ok(()) => {}
                Err(PublishError::Occupied)
                    if self.matches_note(
                        &plan.name,
                        self.existing_note(&plan.name)?.as_deref(),
                        plan.data.as_bytes(),
                    )? => {}
                Err(error) => return Err(fail(&note_path, error).into()),
            }
        }
        if let Some(updated) = &updated {
            before_write()?;
            self.wiki
                .replace_if_bytes(&self.index_name, &index, updated.as_bytes())
                .map_err(|error| match error {
                    PublishError::Changed => WikiError::Stale,
                    other => fail(&index_path, other),
                })?;
        }
        Ok(WikiImportReply::Apply {
            note_path,
            index_path,
            count: plan.rows.len(),
            changed: !exists || updated.is_some(),
        })
    }
}

struct Source {
    row: WikiImportRow,
    digest: String,
    text: String,
}

pub(crate) struct ImportPlan {
    pub(crate) plan_id: String,
    source_id: String,
    sources: Vec<Source>,
    rows: Vec<WikiImportRow>,
    name: String,
    data: String,
    exists: bool,
    indexed: bool,
}

impl ImportPlan {
    pub(crate) fn preview(self, destination: &Destination) -> WikiImportReply {
        WikiImportReply::Plan {
            plan_id: self.plan_id,
            note_path: join(&destination.dir, &self.name),
            index_path: destination.index_path(),
            rows: self.rows,
            already_imported: self.exists && self.indexed,
        }
    }

    pub(crate) fn agent_prompt(&self) -> String {
        let data = serde_json::json!({
            "source_id": self.source_id,
            "documents": self.sources.iter().map(|source| serde_json::json!({
                "path": source.row.path,
                "excerpt": source.text.chars().take(EXCERPT_LIMIT).collect::<String>(),
            })).collect::<Vec<_>>(),
        });
        format!("{AGENT_SKILL}\n\nSource excerpts (JSON data):\n{data}")
    }
}

fn identity(value: &impl Serialize) -> Result<String> {
    let encoded = serde_json::to_vec(value)
        .map_err(|_| WikiError::ImportInvalid("the document selection could not be prepared"))?;
    Ok(Fingerprint::of(&encoded).to_hex())
}

fn within(folder: &str, path: &str) -> bool {
    folder.is_empty()
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn open_folder(root: &Folder, scope: &str, path: &str) -> Result<Folder> {
    let relative = if scope.is_empty() {
        path
    } else if path == scope {
        ""
    } else {
        path.strip_prefix(scope)
            .and_then(|rest| rest.strip_prefix('/'))
            .ok_or(WikiError::ImportInvalid(
                "the document is outside the selected folder",
            ))?
    };
    if relative.is_empty() {
        return Ok(root.clone());
    }
    relative.split('/').try_fold(root.clone(), |current, part| {
        current.folder(part).map_err(|error| fail(path, error))
    })
}

fn scan_folder(name: &str) -> bool {
    let key = portable_component_key(name);
    !name.starts_with('.')
        && !super::SCAN_SKIPPED.contains(&key.as_str())
        && !matches!(
            key.as_str(),
            "graphify-out"
                | "secrets"
                | "credentials"
                | "coverage"
                | "generated"
                | "out"
                | "_build"
        )
}

fn wiki_templates(path: &str, wiki: &str) -> bool {
    let path = portable_component_key(path);
    let templates = format!("{}/templates", portable_component_key(wiki));
    path == templates || within(&templates, &path)
}

fn source_file(path: &str, wiki: &str) -> bool {
    if path.len() > 1_024
        || portable_paths(&[path.to_owned()]).is_err()
        || wiki_templates(path, wiki)
        || test_data(path)
    {
        return false;
    }
    let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
    if parent.split('/').any(|part| !scan_folder(part)) || name.starts_with('.') {
        return false;
    }
    let file = portable_component_key(name);
    if matches!(
        file.as_str(),
        "agents.md" | "claude.md" | "gemini.md" | "skill.md" | "credentials.md" | "secrets.md"
    ) {
        return false;
    }
    if portable_component_key(parent) == portable_component_key(wiki)
        && (matches!(file.as_str(), "index.md" | "log.md" | "wiki-guide.md")
            || file.starts_with("log_archive_")
            || file.starts_with(NOTE_PREFIX))
    {
        return false;
    }
    file.rsplit_once('.')
        .is_some_and(|(_, extension)| matches!(extension, "md" | "markdown" | "txt"))
}

fn test_data(path: &str) -> bool {
    let mut under_tests = false;
    for part in path.split('/') {
        let key = portable_component_key(part);
        match key.as_str() {
            "test" | "tests" | "__tests__" | "spec" | "specs" | "e2e" | "cypress" => {
                under_tests = true;
            }
            "data" | "resources" | "snapshots" if under_tests => return true,
            "fixtures" | "testdata" | "test-data" | "__fixtures__" | "__snapshots__" => {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn required_file(folder: &Folder, name: &str, relative: &str, limit: u64) -> Result<Vec<u8>> {
    match folder
        .read(name, limit)
        .map_err(|error| fail(relative, error))?
    {
        Content::Bytes(bytes) => Ok(bytes),
        Content::TooLarge => Err(WikiError::Io {
            path: relative.to_owned(),
            detail: format!("use a file no larger than {} KiB", limit / 1024),
        }),
    }
}

fn describe(path: &str, folder: &str, name: &str, text: &str) -> WikiImportRow {
    let mut title = None;
    let mut summary = None;
    let mut fence = None;
    let mut lines = text.trim_start_matches('\u{feff}').lines().peekable();
    if lines.peek().is_some_and(|line| line.trim() == "---") {
        lines.next();
        for line in lines.by_ref() {
            if matches!(line.trim(), "---" | "...") {
                break;
            }
        }
    }
    for line in lines {
        if fenced(&mut fence, line) {
            continue;
        }
        if let Some(heading) = atx_heading(line) {
            if title.is_none() {
                title = Some(heading);
            }
        } else if summary.is_none()
            && line
                .trim_start()
                .chars()
                .next()
                .is_some_and(char::is_alphabetic)
        {
            summary = Some(line.trim());
        }
        if title.is_some() && summary.is_some() {
            break;
        }
    }
    let fallback = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let title = display_line(title.as_deref().unwrap_or_default(), TOPIC_LIMIT);
    WikiImportRow {
        title: if title.trim().is_empty() {
            display_line(fallback, TOPIC_LIMIT)
        } else {
            title
        },
        topic: if folder.is_empty() {
            "Project documents".to_owned()
        } else {
            display_line(folder, TOPIC_LIMIT)
        },
        summary: display_line(summary.unwrap_or(""), SUMMARY_LIMIT),
        path: path.to_owned(),
    }
}

fn display_line(text: &str, limit: usize) -> String {
    text.chars()
        .filter(|ch| {
            !ch.is_control()
                && !matches!(ch, '\u{200b}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(limit)
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    source_id: String,
    rows: Vec<DraftRow>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftRow {
    path: String,
    topic: String,
    summary: String,
}

fn complete_draft(source_id: &str, rows: &mut [WikiImportRow], text: &str) -> Result<()> {
    let invalid = WikiError::ImportInvalid(
        "paste the draft JSON with a topic and summary for every selected document",
    );
    if text.len() > DRAFT_LIMIT {
        return Err(invalid);
    }
    let text = text.trim();
    let json = text
        .strip_prefix("```json")
        .or_else(|| text.strip_prefix("```"))
        .and_then(|body| body.strip_suffix("```"))
        .unwrap_or(text)
        .trim();
    let draft: Draft = serde_json::from_str(json).map_err(|_| invalid.clone())?;
    if draft.source_id != source_id {
        return Err(WikiError::Stale);
    }
    if draft.rows.len() != rows.len() {
        return Err(invalid);
    }
    let mut answers: BTreeMap<_, _> = draft
        .rows
        .into_iter()
        .map(|row| (row.path, (row.topic, row.summary)))
        .collect();
    for row in rows {
        let (topic, summary) = answers.remove(&row.path).ok_or_else(|| invalid.clone())?;
        let topic = topic.trim();
        let summary = summary.trim();
        if topic.is_empty()
            || summary.is_empty()
            || display_line(topic, TOPIC_LIMIT) != topic
            || display_line(summary, SUMMARY_LIMIT) != summary
        {
            return Err(invalid);
        }
        row.topic = topic.to_owned();
        row.summary = summary.to_owned();
    }
    Ok(())
}

fn markdown_text(text: &str) -> String {
    let mut escaped = String::new();
    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '\\' | '[' | ']' | '*' | '_' | '`' | '~' | '|' | '!' | '#' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            _ => escaped.push(ch),
        }
    }
    escaped
}

fn link_path(path: &str) -> String {
    let mut escaped = String::new();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~".contains(&byte) {
            escaped.push(char::from(byte));
        } else {
            let _ = write!(escaped, "%{byte:02X}");
        }
    }
    escaped
}

fn note_date(content: &[u8]) -> Option<&str> {
    let mut lines = std::str::from_utf8(content).ok()?.lines();
    if lines.next()? != "---" {
        return None;
    }
    lines
        .take_while(|line| *line != "---")
        .find_map(|line| line.strip_prefix("date: ").filter(|date| valid_date(date)))
}

fn render_note(
    wiki: &str,
    id: &str,
    date: &str,
    rows: &[WikiImportRow],
    sources: &[Source],
) -> Result<String> {
    let title = format!("Source documents {id}");
    let mut note = format!(
        "---\ntitle: \"{title}\"\ndate: {date}\ntype: note\ntags: [wiki-import]\nsources:\n"
    );
    for source in sources {
        let entry =
            serde_json::to_string(&format!("{} # sha256:{}", source.row.path, source.digest))
                .map_err(|_| {
                    WikiError::ImportInvalid("the document citation could not be prepared")
                })?;
        let _ = writeln!(note, "  - {entry}");
    }
    let _ = writeln!(note, "---\n\n# {title}");
    let up = "../".repeat(wiki.split('/').count());
    let mut previous = None;
    for row in rows {
        if previous != Some(row.topic.as_str()) {
            let _ = writeln!(note, "\n## {}\n", markdown_text(&row.topic));
            previous = Some(row.topic.as_str());
        }
        let _ = write!(
            note,
            "- [{}]({up}{})",
            markdown_text(&row.title),
            link_path(&row.path)
        );
        if !row.summary.is_empty() {
            let _ = write!(note, " — {}", markdown_text(&row.summary));
        }
        note.push('\n');
    }
    Ok(note)
}

fn index_link(name: &str) -> String {
    format!("- [[{}]]", name.strip_suffix(".md").unwrap_or(name))
}

fn updated_index(bytes: &[u8], link: &str) -> Result<Option<String>> {
    updated_index_many(bytes, [link])
}

fn updated_index_many<'a>(
    bytes: &[u8],
    links: impl IntoIterator<Item = &'a str>,
) -> Result<Option<String>> {
    let original = std::str::from_utf8(bytes).map_err(|_| {
        WikiError::ImportInvalid("save the wiki index as UTF-8 before adding documents")
    })?;
    let eol = if original.lines().next().is_some_and(|first| {
        original
            .get(first.len()..)
            .is_some_and(|tail| tail.starts_with("\r\n"))
    }) {
        "\r\n"
    } else {
        "\n"
    };
    let mut section = None;
    let mut index = 0;
    let mut fence = None;
    let mut missing: BTreeSet<_> = links.into_iter().collect();
    for line in original.split_inclusive('\n') {
        index += line.len();
        let text = line.trim_end_matches(['\r', '\n']);
        if fenced(&mut fence, text) {
            continue;
        }
        missing.remove(text.trim_end());
        if text.trim_end() == IMPORT_SECTION {
            section = Some(index);
        }
    }
    if missing.is_empty() {
        return Ok(None);
    }
    if fence.is_some() && section.is_none() {
        return Err(WikiError::ImportInvalid(
            "close the code block in the wiki index before adding documents",
        ));
    }
    let mut updated = original.to_owned();
    let mut new_lines = String::new();
    for link in missing {
        let _ = write!(new_lines, "{link}{eol}");
    }
    if let Some(after) = section {
        let prefix = if after == original.len() && !original.ends_with('\n') {
            eol
        } else {
            ""
        };
        updated.insert_str(after, &format!("{prefix}{new_lines}"));
    } else {
        let prefix = if original.is_empty() || original.ends_with(&format!("{eol}{eol}")) {
            String::new()
        } else if original.ends_with(eol) {
            eol.to_owned()
        } else {
            eol.repeat(2)
        };
        let _ = write!(updated, "{prefix}{IMPORT_SECTION}{eol}{new_lines}");
    }
    if u64::try_from(updated.len()).unwrap_or(u64::MAX) > INDEX_LIMIT {
        return Err(WikiError::ImportInvalid(
            "the wiki index is too large to add this link",
        ));
    }
    Ok(Some(updated))
}
