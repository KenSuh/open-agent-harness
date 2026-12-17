use std::collections::HashSet;
use std::fs;
use std::io;
use std::sync::LazyLock;

use caseless::default_case_fold_str as casefold;
use regex::Regex;
use unicode_normalization::UnicodeNormalization;

use super::log::{utf8_reason, validate_title};
use super::maintain::add_to_index;
use super::notes::{self, Field};
use super::rollover::{FileSnapshot, publish_new};
use super::{Wiki, WikiError, fsx_error, lint, os_error, posix};
use crate::fsx;
use crate::intent::{python_repr, python_space};

const NOTE: &str = include_str!("../../../../src/oah/templates/wiki/note.md");
const DECISION: &str = include_str!("../../../../src/oah/templates/wiki/decision.md");
static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}_.-]+").unwrap());
static HYPHENS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-{2,}").unwrap());

#[derive(Clone, Copy)]
pub enum NoteKind {
    Note,
    Decision,
}

impl Wiki {
    pub fn new_note(
        &self,
        title: &str,
        kind: NoteKind,
        sources: &[&str],
        tags: &[&str],
    ) -> Result<String, WikiError> {
        let today = self.today();
        let session = self.session()?;
        session.verify_folder(&self.dir)?;
        let index = self.dir.join("index.md");
        let missing_index = || {
            WikiError::environment(
                "OAH_WIKI_MISSING",
                format!(
                    "{} does not exist. Run `oah init` to scaffold the wiki files, then retry.",
                    index.display()
                ),
            )
        };
        if fs::symlink_metadata(&index).is_ok_and(|meta| meta.is_dir()) {
            return Err(missing_index());
        }
        let before = FileSnapshot::read(&index)?.ok_or_else(missing_index)?;
        let title = validate_title(title)?;
        let slug = slugify(title)?;
        let key = casefold(&slug);
        if let Some(existing) = lint::files(&self.dir).into_iter().rev().find(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
                && path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| casefold(stem) == key)
        }) {
            return Err(WikiError::refused(
                "OAH_WIKI_NOTE_EXISTS",
                format!(
                    "{} already uses the name {}; pick a different title, or edit that note",
                    existing.display(),
                    python_repr(&slug)
                ),
            ));
        }
        let (folder, label, template, packaged) = match kind {
            NoteKind::Note => (self.dir.clone(), "Notes:", "note.md", NOTE),
            NoteKind::Decision => (
                self.dir.join("decisions"),
                "Decisions:",
                "decision.md",
                DECISION,
            ),
        };
        let path = folder.join(format!("{slug}.md"));
        let exists = || {
            WikiError::refused(
                "OAH_WIKI_NOTE_EXISTS",
                format!("{} already exists; pick a different title", path.display()),
            )
        };
        let custom = self.dir.join("templates").join(template);
        let template = if custom.is_file() {
            let bytes = fs::read(&custom)
                .map_err(|error| WikiError::storage(&custom, os_error(&error, &custom)))?;
            String::from_utf8(bytes).map_err(|error| {
                WikiError::refused(
                    "OAH_WIKI_TEMPLATE_INVALID",
                    format!(
                        "{} is not valid UTF-8 ({}); fix its encoding and retry",
                        custom.display(),
                        utf8_reason(error.as_bytes(), error.utf8_error())
                    ),
                )
            })?
        } else {
            packaged.replace("\r\n", "\n")
        };
        let note = render_note(&template, title, &today.to_string(), sources, tags);
        let alias = title.replace(['[', ']', '|'], "");
        let alias = alias.trim_matches(python_space);
        let item = if alias.is_empty() || alias == slug {
            format!("- [[{slug}]]")
        } else {
            format!("- [[{slug}|{alias}]]")
        };
        let updated = add_to_index(&before.data, label, &item)?;

        let new_folder = match fs::symlink_metadata(&folder) {
            Ok(_) => {
                session.verify_folder(&folder)?;
                false
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => true,
            Err(error) => return Err(WikiError::storage(&folder, os_error(&error, &folder))),
        };
        if fs::symlink_metadata(&path).is_ok() {
            return Err(exists());
        }
        if !before.matches_path(&index)? {
            return Err(WikiError::refused(
                "OAH_WIKI_CONCURRENT_EDIT",
                "index.md changed before note publication. Retry when no one is editing the index.",
            ));
        }
        fsx::check_preservable_access(&before.file)
            .map_err(|error| WikiError::storage(&index, os_error(&error, &index)))?;
        if new_folder {
            session.verify_folder(&self.dir)?;
            fs::create_dir(&folder)
                .map_err(|error| WikiError::storage(&folder, os_error(&error, &folder)))?;
        }
        session.verify_folder(&folder)?;
        if !publish_new(&path, note.as_bytes())? {
            return Err(exists());
        }
        session.verify_folder(&self.dir)?;
        fsx::write_atomic_preserving_access(
            &index,
            updated.as_bytes(),
            (&before.data, before.file),
        )
        .map_err(|error| fsx_error(&index, &error))?;
        Ok(posix(
            path.strip_prefix(&self.root)
                .expect("note is inside the wiki"),
        ))
    }
}

fn slugify(title: &str) -> Result<String, WikiError> {
    let lower = title.nfc().collect::<String>().to_lowercase();
    let words = WORD
        .find_iter(&lower)
        .map(|word| word.as_str())
        .collect::<Vec<_>>();
    let joined = words.join("-");
    let shortened: String = HYPHENS.replace_all(&joined, "-").chars().take(80).collect();
    let mut slug = shortened.trim_matches(['-', '.', '_']).to_owned();
    if slug.is_empty() {
        return Err(WikiError::refused(
            "OAH_WIKI_TITLE_INVALID",
            format!(
                "the title {} has no letters or digits to name a file with; use a title such as \"Retry policy\"",
                python_repr(title)
            ),
        ));
    }
    let stem = slug.split('.').next().unwrap();
    if matches!(stem, "con" | "prn" | "aux" | "nul")
        || matches!(
            stem.as_bytes(),
            [b'c', b'o', b'm', b'1'..=b'9'] | [b'l', b'p', b't', b'1'..=b'9']
        )
    {
        slug.push_str("-note");
    }
    Ok(slug)
}

fn render_note(
    template: &str,
    title: &str,
    today: &str,
    sources: &[&str],
    tags: &[&str],
) -> String {
    let mut text = notes::render_title_date(template, title, today);
    if !sources.is_empty() {
        text = notes::set_list(&text, "sources", sources);
    }
    if !tags.is_empty() {
        let existing =
            match notes::parse_frontmatter(&text).and_then(|mut fields| fields.remove("tags")) {
                Some(Field::List(values)) => values,
                _ => Vec::new(),
            };
        let mut seen = HashSet::new();
        let values = existing
            .iter()
            .map(String::as_str)
            .chain(tags.iter().copied())
            .filter(|tag| seen.insert(*tag))
            .collect::<Vec<_>>();
        text = notes::set_list(&text, "tags", &values);
    }
    text
}
