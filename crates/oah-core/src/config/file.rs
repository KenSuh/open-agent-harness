// 설정 파일 원문 층: 바이트·BOM·디코딩된 텍스트·파싱된 값을 나눠 들고, v0.4.0 규칙으로 섹션을 기본값과 병합한다.
use super::error::{ConfigError, Notice};
use super::integer::Numbers;
pub(crate) use super::merge::Merger;
use super::value::{Table, Value};
use std::borrow::Cow;
use std::path::{Path, PathBuf};

pub(super) const BOM: &[u8] = b"\xEF\xBB\xBF";

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Reader {
    Desktop,
    Source,
}

/// One configuration file as read: its exact bytes, its text and its parsed values, kept apart.
///
/// Reading never creates or changes anything; a missing file reads as an empty one.
#[derive(Debug, Clone)]
pub struct ConfigFile {
    path: PathBuf,
    where_: String,
    bytes: Option<Vec<u8>>,
    bom: bool,
    text: String,
    values: Table,
}

impl ConfigFile {
    /// Interprets `bytes` as the content of `path` (`None` for a missing file) without touching the disk.
    pub fn from_bytes(path: &Path, bytes: Option<Vec<u8>>) -> Result<ConfigFile, ConfigError> {
        Self::decode(path, bytes, path.display().to_string(), Reader::Desktop)
    }

    pub(super) fn decode(
        path: &Path,
        bytes: Option<Vec<u8>>,
        where_: String,
        reader: Reader,
    ) -> Result<ConfigFile, ConfigError> {
        let raw = bytes.as_deref().unwrap_or_default();
        let body = raw.strip_prefix(BOM).unwrap_or(raw);
        let bom = body.len() != raw.len();
        let diagnostic = if reader == Reader::Source && where_.is_empty() {
            path.to_string_lossy()
        } else {
            Cow::Borrowed(where_.as_str())
        };
        let text = std::str::from_utf8(body)
            .map_err(|error| {
                let base = if reader == Reader::Desktop {
                    raw.len() - body.len()
                } else {
                    0
                };
                let offset = base + error.valid_up_to();
                ConfigError::invalid(format!(
                    "{diagnostic} is not UTF-8 (byte {offset}); save it as UTF-8"
                ))
            })?
            .to_owned();
        let values = parse_for(&text, &diagnostic, reader)?;
        Ok(ConfigFile {
            path: path.to_path_buf(),
            where_,
            bytes,
            bom,
            text,
            values,
        })
    }

    /// The path the file was read from.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// How messages name the file.
    pub fn where_(&self) -> &str {
        &self.where_
    }

    /// Whether the file existed.
    pub fn exists(&self) -> bool {
        self.bytes.is_some()
    }

    /// The exact bytes read, or `None` for a missing file.
    pub fn source_bytes(&self) -> Option<&[u8]> {
        self.bytes.as_deref()
    }

    /// Whether the file starts with a UTF-8 byte order mark.
    pub fn has_bom(&self) -> bool {
        self.bom
    }

    /// The decoded text without the byte order mark.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Every parsed value, in file order.
    pub fn values(&self) -> &Table {
        &self.values
    }

    /// The file's `[name]` table merged over `defaults` by v0.4.0's rules, with 1.0's one change: an unknown key
    /// is a notice and is left out of the result instead of failing the read.
    ///
    /// A missing table is the defaults. A value of the wrong type, or a non-table where a table belongs, is
    /// `OAH_CONFIG_INVALID` with v0.4.0's wording.
    pub fn section(&self, name: &str, defaults: &Table) -> Result<Merged, ConfigError> {
        let mut merger = Merger::new(&self.where_);
        let table = merger.section(&self.values, name, defaults)?;
        Ok(Merged {
            table,
            notices: merger.notices,
        })
    }
}

/// A merged section and the notices found while merging it.
#[derive(Debug, Clone, PartialEq)]
pub struct Merged {
    pub table: Table,
    pub notices: Vec<Notice>,
}

pub(super) fn parse_for(text: &str, where_: &str, reader: Reader) -> Result<Table, ConfigError> {
    if reader == Reader::Source && text.starts_with('\u{feff}') {
        return Err(super::source::syntax(where_, text, 0, "Invalid statement"));
    }
    let mut numbers = Numbers::default();
    let input = numbers.adapt(text, reader);
    let document = toml_edit::ImDocument::parse(input.as_ref()).map_err(|error| match reader {
        Reader::Desktop => invalid_toml(text, where_, &error),
        Reader::Source => super::datetime::preceding(&input, where_, &error)
            .unwrap_or_else(|| super::source::invalid_toml(text, where_, &error, numbers.limit)),
    })?;
    let table = document.as_table();
    if reader == Reader::Source
        && let Some(error) = super::datetime::invalid(table, text, where_)
    {
        return Err(error);
    }
    let values = numbers.table(table);
    if !numbers.wide.is_empty() {
        return Err(ConfigError::invalid(format!(
            "{where_}: unmatched integer span"
        )));
    }
    Ok(values)
}

pub(super) fn location(text: &str, offset: usize) -> String {
    let before = &text[..text.floor_char_boundary(offset.min(text.len()))];
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .map_or(1, |s| s.chars().count() + 1);
    format!("line {line}, column {column}")
}

pub(crate) fn invalid_toml(text: &str, where_: &str, error: &toml_edit::TomlError) -> ConfigError {
    let location = error
        .span()
        .map(|span| format!("{}: ", location(text, span.start)))
        .unwrap_or_default();
    ConfigError::invalid(format!(
        "{where_} is not valid TOML ({location}{}); fix the syntax or remove the file to use the defaults",
        error.message().trim()
    ))
}

pub(crate) fn not_a_table(where_: &str, name: &str, value: &Value) -> ConfigError {
    ConfigError::invalid(format!(
        "{where_}: {name} must be a table, not {}; write it as a [{name}] section",
        value.type_word()
    ))
}

pub(crate) fn type_error(where_: &str, name: &str, default: &Value, value: &Value) -> ConfigError {
    let expected = default.type_word();
    ConfigError::invalid(format!(
        "{where_}: {name} must be {expected}, not {}; change it to {expected} or remove it to use the default",
        value.type_word()
    ))
}
