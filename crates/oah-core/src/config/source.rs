// 원본 CLI의 설정 읽기·기본값 병합과 확인된 TOML 오류 표현만 담당한다.
use super::file::Reader;
use super::merge::{DefaultKind, MergeValue, Merger};
use super::{ConfigError, ConfigFile, SourceTable, Value, file};
use std::path::Path;

pub(super) const RELATIVE: &str = ".oah/config.toml";

/// A non-table TOML value. Only conversion from `Value` can construct this wrapper.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceLeaf(Value);

impl SourceLeaf {
    /// Borrow the scalar or array without exposing a mutable slot for a table.
    #[must_use]
    pub fn value(&self) -> &Value {
        &self.0
    }
}

/// Read-only defaults and results for source commands. None and tuples cannot be written as TOML.
/// Tables always use the recursive `Table` variant, even in converted defaults.
///
/// ```compile_fail
/// use oah_core::config::{SourceValue, Table, Value};
/// let ambiguous = SourceValue::Value(Value::Table(Table::new()));
/// ```
#[derive(Debug, Clone, PartialEq)]
pub enum SourceValue {
    None,
    Tuple(Vec<Value>),
    Table(SourceTable),
    Value(SourceLeaf),
}

impl From<Value> for SourceValue {
    fn from(value: Value) -> Self {
        match value {
            Value::Table(table) => Self::Table(table.into()),
            other => Self::Value(SourceLeaf(other)),
        }
    }
}

impl From<SourceTable> for SourceValue {
    fn from(table: SourceTable) -> Self {
        Self::Table(table)
    }
}

impl MergeValue for SourceValue {
    fn kind(&self) -> DefaultKind<'_, Self> {
        static ARRAY: Value = Value::Array(Vec::new());
        match self {
            Self::None => DefaultKind::Any,
            Self::Tuple(_) => DefaultKind::Typed(&ARRAY),
            Self::Table(table) => DefaultKind::Table(table),
            Self::Value(leaf) => DefaultKind::Typed(leaf.value()),
        }
    }
}

/// The source CLI reads only the requested section, without Desktop's stage and agent interpretation.
#[derive(Debug, Clone)]
pub struct SourceConfig {
    pub(super) file: ConfigFile,
    pub(super) has_path: bool,
}

impl SourceConfig {
    /// Parse bytes from a file or a named revision. A label takes precedence in diagnostics.
    ///
    /// # Errors
    /// Returns `OAH_CONFIG_INVALID` for invalid UTF-8 or invalid TOML.
    pub fn parse(
        data: Vec<u8>,
        path: Option<&Path>,
        label: Option<&str>,
    ) -> Result<Self, ConfigError> {
        let location = path.unwrap_or_else(|| Path::new(RELATIVE));
        let where_ = label.map_or_else(|| location.display().to_string(), str::to_owned);
        let file = ConfigFile::decode(location, Some(data), where_, Reader::Source)?;
        Ok(Self {
            file,
            has_path: path.is_some(),
        })
    }

    /// Absent for missing files and for bytes supplied without a path.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.has_path.then(|| self.file.path())
    }

    /// Location used in section errors.
    #[must_use]
    pub fn where_(&self) -> &str {
        self.file.where_()
    }

    /// Borrow the file for raw values and shared project-tools reads.
    #[must_use]
    pub fn file(&self) -> &ConfigFile {
        &self.file
    }

    /// Top-level tables in file order. Arrays of tables are arrays, not sections.
    pub fn sections(&self) -> impl Iterator<Item = &str> {
        self.file
            .values()
            .iter()
            .filter_map(|(key, value)| value.as_table().map(|_| key))
    }

    /// Merge a fresh section, refusing unknown keys unless their default table is empty.
    ///
    /// # Errors
    /// The first incompatible type or unknown key in file order stops the merge.
    pub fn section(&self, name: &str, defaults: &SourceTable) -> Result<SourceTable, ConfigError> {
        Merger::source(self.where_()).section(self.file.values(), name, defaults)
    }
}

pub(super) fn syntax(where_: &str, text: &str, offset: usize, reason: &str) -> ConfigError {
    let location = if offset >= text.len() {
        "end of document".to_owned()
    } else {
        file::location(text, offset)
    };
    ConfigError::invalid(format!(
        "{where_} is not valid TOML ({reason} (at {location})); fix the syntax or remove the file to use the defaults"
    ))
}

// toml_edit groups unrelated failures under one heading. Translate only confirmed token boundaries.
pub(super) fn invalid_toml(
    text: &str,
    where_: &str,
    error: &toml_edit::TomlError,
    limit: Option<usize>,
) -> ConfigError {
    let fallback = || file::invalid_toml(text, where_, error);
    let Some(span) = error.span() else {
        return fallback();
    };
    let mut offset = text.floor_char_boundary(span.start.min(text.len()));
    if limit.is_some_and(|start| start <= offset) {
        return ConfigError::numeric(
            "ValueError",
            "Exceeds the limit (4300 digits) for integer string conversion",
        );
    }
    let (before, rest) = text.split_at(offset);
    let line = before
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .trim_matches([' ', '\t']);
    let end = rest.is_empty() || rest.starts_with(['\r', '\n']);
    let reason = match error.message().lines().next() {
        Some("invalid table header")
            if end
                && line.strip_prefix('[').is_some_and(|key| {
                    !key.is_empty()
                        && key
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                }) =>
        {
            "Expected ']' at the end of a table declaration"
        }
        Some("invalid inline table") => {
            let next = rest
                .strip_prefix(',')
                .unwrap_or(rest)
                .trim_start_matches([' ', '\t']);
            if !(rest.starts_with(',') || line.ends_with(['{', ',']))
                || !next.starts_with(['}', '\r', '\n'])
            {
                return fallback();
            }
            if !line.ends_with('{') {
                offset = text.len() - next.len();
            }
            "Invalid initial character for a key part"
        }
        Some("invalid escape sequence")
            if before.rsplit_once('\\').is_some_and(|(_, token)| {
                token.len() == 1 && token.as_bytes()[0].is_ascii_alphabetic()
            }) =>
        {
            "Unescaped '\\' in a string"
        }
        Some("invalid string")
            if rest
                .chars()
                .next()
                .is_some_and(|start| !is_toml_value_start(start))
                && line.trim_end().ends_with('=') =>
        {
            "Invalid value"
        }
        Some("invalid string") | None if end && line.ends_with('=') => "Invalid value",
        _ => return fallback(),
    };
    syntax(where_, text, offset, reason)
}

fn is_toml_value_start(start: char) -> bool {
    matches!(
        start,
        '"' | '\'' | '[' | '{' | '+' | '-' | '0'..='9' | 't' | 'f' | 'i' | 'n'
    )
}
