use super::automatic::{Reviewed, report};
use super::{
    Destination, EntryKind, Fingerprint, INDEX_LIMIT, NOTE_PREFIX, PublishError, SCAN_ENTRIES,
    WikiError, fail, identity, index_link, join, link_path, markdown_text, note_date,
    portable_component_key, required_file, updated_index_many,
};
use crate::Error;
use crate::app::Ctx;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

const MANAGED_MARKER: &str = "\n<!-- oah-wiki-import:sha256=";
const MANAGED_PREFIX: &str = "source-documents-doc-";

struct Note<'a> {
    document: &'a Reviewed,
    name: String,
    source_id: String,
    tags: BTreeSet<String>,
}

struct Planned {
    name: String,
    bytes: Vec<u8>,
    before: Option<Vec<u8>>,
}

/// What one locked publish did. `notes` lists every planned note path; each is in exactly one of `saved`
/// (published new, or replaced after its reviewed bytes matched) or `reused` (already byte-identical, not written).
/// `changed` is also true when only the index was written.
pub(super) struct Published {
    pub(super) notes: Vec<String>,
    pub(super) saved: Vec<String>,
    pub(super) reused: Vec<String>,
    pub(super) changed: bool,
}

#[derive(Default)]
struct TopicNotes {
    authored: BTreeSet<String>,
    managed: BTreeSet<String>,
}

pub(super) fn check_targets(
    ctx: &Ctx<'_>,
    destination: &Destination,
    paths: &[String],
) -> Result<(), Error> {
    let mut blocked = Vec::new();
    for path in paths {
        ctx.cancel.check()?;
        let (source_id, name) = note_identity(path)?;
        match checked_note(destination, &name, &source_id) {
            Ok(_) => {}
            Err(WikiError::Blocked { paths }) => blocked.extend(paths),
            Err(error) => return Err(error.into()),
        }
    }
    if blocked.is_empty() {
        Ok(())
    } else {
        Err(WikiError::Blocked { paths: blocked }.into())
    }
}

fn note_identity(path: &str) -> Result<(String, String), WikiError> {
    let source_id = identity(&("oah-wiki-source-page-v1", path))?;
    let name = format!("{MANAGED_PREFIX}{}.md", &source_id[..24]);
    Ok((source_id, name))
}

fn checked_note(
    destination: &Destination,
    name: &str,
    source_id: &str,
) -> Result<Option<Vec<u8>>, WikiError> {
    let before = destination.existing_note(name)?;
    if before.as_deref().is_some_and(|bytes| {
        managed_body(bytes).is_none_or(|body| {
            !body
                .lines()
                .take(9)
                .any(|line| line.strip_prefix("oah_source_id: ") == Some(source_id))
        })
    }) {
        return Err(WikiError::Blocked {
            paths: vec![join(&destination.dir, name)],
        });
    }
    Ok(before)
}

pub(super) fn publish(
    ctx: &Ctx<'_>,
    destination: &Destination,
    rows: &[Reviewed],
    today: &str,
    before_write: impl FnOnce() -> Result<(), Error>,
    selected: impl Fn() -> Result<(), Error>,
) -> Result<Published, Error> {
    destination
        .wiki
        .with_writer_lock(".oah-wiki-import.lock", || {
            selected()?;
            let notes: Vec<_> = rows.iter().map(Note::new).collect::<Result<_, _>>()?;
            let identities: BTreeSet<_> = notes.iter().map(|note| note.name.as_str()).collect();
            if identities.len() != notes.len() {
                return Err(WikiError::ImportInvalid(
                    "two selected documents have the same wiki identity",
                )
                .into());
            }
            let mut topic_index = existing_topics(destination, &identities)?;
            for note in &notes {
                for tag in &note.tags {
                    topic_index
                        .entry(tag.clone())
                        .or_default()
                        .managed
                        .insert(note.name.clone());
                }
            }
            let mut planned = Vec::with_capacity(notes.len());
            let mut links = Vec::with_capacity(notes.len());
            let mut result = Vec::with_capacity(notes.len());
            for note in notes {
                ctx.cancel.check()?;
                let path = join(&destination.dir, &note.name);
                let before = checked_note(destination, &note.name, &note.source_id)?;
                let date = before.as_deref().and_then(note_date).unwrap_or(today);
                let crlf = before
                    .as_deref()
                    .is_some_and(|bytes| bytes.ends_with(b"\r\n"));
                let bytes = note.render(&destination.dir, date, &topic_index, crlf)?;
                if before.as_deref() != Some(bytes.as_slice()) && before.is_some() {
                    destination
                        .wiki
                        .check_writable(&note.name)
                        .map_err(|error| fail(&path, error))?;
                }
                links.push(index_link(&note.name));
                result.push(path);
                planned.push(Planned {
                    name: note.name,
                    bytes,
                    before,
                });
            }
            let index_path = destination.index_path();
            let previous_index = required_file(
                &destination.wiki,
                &destination.index_name,
                &index_path,
                INDEX_LIMIT,
            )?;
            let index = updated_index_many(&previous_index, links.iter().map(String::as_str))?;
            if index.is_some() {
                destination
                    .wiki
                    .check_writable(&destination.index_name)
                    .map_err(|error| fail(&index_path, error))?;
            }
            before_write()?;
            let total = u32::try_from(planned.len()).unwrap_or(u32::MAX);
            let mut changed = false;
            let mut saved = Vec::new();
            let mut reused = Vec::new();
            for (position, edit) in planned.into_iter().enumerate() {
                selected()?;
                let path = join(&destination.dir, &edit.name);
                let apply = match edit.before {
                    Some(before) if before == edit.bytes => None,
                    Some(before) => Some(destination.wiki.replace_if_bytes(
                        &edit.name,
                        &before,
                        &edit.bytes,
                    )),
                    None => Some(destination.wiki.publish_new(&edit.name, &edit.bytes)),
                };
                match apply {
                    Some(written) => {
                        changed = true;
                        written.map_err(|error| changed_while_writing(&path, error))?;
                        saved.push(path);
                    }
                    None => reused.push(path),
                }
                let done = u32::try_from(position + 1).unwrap_or(total);
                if done < total {
                    report(ctx, "wiki-write", done, total);
                }
            }
            if let Some(index) = index {
                selected()?;
                destination
                    .wiki
                    .replace_if_bytes(&destination.index_name, &previous_index, index.as_bytes())
                    .map_err(|error| changed_while_writing(&index_path, error))?;
                changed = true;
            }
            report(ctx, "wiki-write", total, total);
            Ok(Published {
                notes: result,
                saved,
                reused,
                changed,
            })
        })
        .map_err(|error| fail(&destination.index_path(), error))?
}

fn changed_while_writing(path: &str, error: PublishError) -> WikiError {
    match error {
        PublishError::Changed | PublishError::Occupied => WikiError::Stale,
        other => fail(path, other),
    }
}

impl<'a> Note<'a> {
    fn new(document: &'a Reviewed) -> Result<Self, WikiError> {
        let (source_id, name) = note_identity(&document.row.path)?;
        let tags = std::iter::once(&document.row.topic)
            .chain(&document.tags)
            .map(|value| tag(value))
            .filter(|value| !value.is_empty())
            .collect();
        Ok(Self {
            document,
            name,
            source_id,
            tags,
        })
    }

    fn render(
        &self,
        wiki: &str,
        date: &str,
        neighbors: &BTreeMap<String, TopicNotes>,
        crlf: bool,
    ) -> Result<Vec<u8>, WikiError> {
        let row = &self.document.row;
        let tags: BTreeSet<_> = std::iter::once("wiki-import")
            .chain(self.tags.iter().map(String::as_str))
            .collect();
        let metadata_error = WikiError::ImportInvalid("could not prepare wiki note metadata");
        let title = serde_json::to_string(&row.title).map_err(|_| metadata_error.clone())?;
        let tags = serde_json::to_string(&tags).map_err(|_| metadata_error.clone())?;
        let source =
            serde_json::to_string(&format!("{} # sha256:{}", row.path, self.document.digest))
                .map_err(|_| metadata_error)?;
        let up = "../".repeat(wiki.split('/').count());
        let mut note = format!(
            "---\ntitle: {title}\ndate: {date}\ntype: note\ntags: {tags}\noah_source_id: {}\nsources:\n  - {source}\n---\n\n# {}\n\n{}\n\n- [{}]({up}{})\n",
            self.source_id,
            markdown_text(&row.title),
            markdown_text(&row.summary),
            markdown_text(&row.title),
            link_path(&row.path),
        );
        let topic = tag(&row.topic);
        let mut seen = BTreeSet::new();
        let related: Vec<_> = std::iter::once(&topic)
            .chain(self.tags.iter().filter(|key| *key != &topic))
            .filter(|key| !matches!(key.as_str(), "" | "project-documents" | "wiki-import"))
            .filter_map(|key| neighbors.get(key))
            .flat_map(|notes| notes.authored.iter().chain(&notes.managed))
            .filter(|candidate| *candidate != &self.name && seen.insert(*candidate))
            .take(6)
            .collect();
        if !related.is_empty() {
            note.push_str("\n## Related notes\n\n");
            for name in related {
                let _ = writeln!(note, "{}", index_link(name));
            }
        }
        let digest = Fingerprint::of(note.as_bytes()).to_hex();
        let _ = writeln!(note, "{MANAGED_MARKER}{digest} -->");
        if crlf {
            return Ok(note.replace('\n', "\r\n").into_bytes());
        }
        Ok(note.into_bytes())
    }
}

fn managed_body(bytes: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(bytes).ok()?;
    let (body, marker) = text.rsplit_once(MANAGED_MARKER)?;
    let checksum = marker
        .strip_suffix(" -->\n")
        .or_else(|| marker.strip_suffix(" -->\r\n"))?;
    let body = body.strip_suffix('\r').unwrap_or(body);
    let hash = if body.contains("\r\n") {
        Fingerprint::of(body.replace("\r\n", "\n").as_bytes())
    } else {
        Fingerprint::of(body.as_bytes())
    };
    (hash.to_hex() == checksum).then_some(body)
}

fn existing_topics(
    destination: &Destination,
    planned: &BTreeSet<&str>,
) -> Result<BTreeMap<String, TopicNotes>, WikiError> {
    let listed = destination
        .wiki
        .list(SCAN_ENTRIES)
        .map_err(|error| fail(&destination.dir, error))?;
    let mut topics = BTreeMap::<String, TopicNotes>::new();
    for item in listed.entries {
        let name = portable_component_key(&item.name);
        let Some(stem) = name.strip_suffix(".md") else {
            continue;
        };
        if item.kind != EntryKind::File || planned.contains(item.name.as_str()) {
            continue;
        }
        if name.starts_with(MANAGED_PREFIX) {
            let tags = destination
                .existing_note(&item.name)
                .ok()
                .flatten()
                .and_then(|bytes| {
                    let line = managed_body(&bytes)?
                        .lines()
                        .take(7)
                        .find_map(|line| line.strip_prefix("tags: "))?;
                    serde_json::from_str::<Vec<String>>(line).ok()
                })
                .unwrap_or_default();
            for key in tags.into_iter().filter(|key| key != "wiki-import") {
                topics
                    .entry(key)
                    .or_default()
                    .managed
                    .insert(item.name.clone());
            }
        } else if !name.starts_with(NOTE_PREFIX)
            && !matches!(stem, "index" | "log" | "wiki-guide")
            && !stem.starts_with("log_archive_")
            && stem
                .chars()
                .all(|ch| ch.is_alphanumeric() || "-_ ".contains(ch))
        {
            let key = tag(stem);
            if !key.is_empty() {
                topics.entry(key).or_default().authored.insert(item.name);
            }
        }
    }
    Ok(topics)
}

fn tag(value: &str) -> String {
    let lower = value.to_lowercase();
    lower
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}
