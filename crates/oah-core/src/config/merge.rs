// 데스크톱과 원본 CLI의 기본값 병합과 알 수 없는 키 처리를 공유한다.
use super::error::{ConfigError, Notice, codes, notice_codes};
use super::file::{Reader, not_a_table, type_error};
use super::value::{Table, Value, same_type};
use num_traits::ToPrimitive;

pub(super) enum DefaultKind<'a, T> {
    Table(&'a Table<T>),
    Typed(&'a Value),
    Any,
}

pub(super) trait MergeValue: Clone + From<Value> + From<Table<Self>> {
    fn kind(&self) -> DefaultKind<'_, Self>;
}

impl MergeValue for Value {
    fn kind(&self) -> DefaultKind<'_, Self> {
        match self {
            Value::Table(table) => DefaultKind::Table(table),
            _ => DefaultKind::Typed(self),
        }
    }
}

/// Decides, from a key path relative to the merged table, whether the key is kept in the file unused.
pub(crate) type KeptUnused<'a> = &'a dyn Fn(&[String]) -> bool;

/// Desktop collects unknown keys as notices. A source read fails at the first unknown key.
pub(crate) struct Merger<'a> {
    where_: &'a str,
    reader: Reader,
    pub(crate) notices: Vec<Notice>,
    /// Keys, relative to the merged table, that 1.0 keeps in the file and does not use.
    kept_unused: Option<KeptUnused<'a>>,
    pub(crate) unused: Vec<String>,
}

impl<'a> Merger<'a> {
    pub(crate) fn new(where_: &'a str) -> Self {
        Merger {
            where_,
            reader: Reader::Desktop,
            notices: Vec::new(),
            kept_unused: None,
            unused: Vec::new(),
        }
    }

    pub(super) fn source(where_: &'a str) -> Self {
        Self {
            reader: Reader::Source,
            ..Self::new(where_)
        }
    }

    pub(super) fn section<T: MergeValue>(
        &mut self,
        values: &Table,
        name: &str,
        defaults: &Table<T>,
    ) -> Result<Table<T>, ConfigError> {
        match values.get(name) {
            None => Ok(defaults.clone()),
            Some(Value::Table(given)) => {
                Ok(self.merge_at(defaults, given, name, &mut Vec::new())?.0)
            }
            Some(other) => Err(not_a_table(self.where_, name, other)),
        }
    }

    /// A merger that leaves the keys `kept_unused` accepts out of the result without a notice, recording them in
    /// `unused` instead.
    pub(crate) fn keeping_unused(where_: &'a str, kept_unused: KeptUnused<'a>) -> Self {
        Merger {
            kept_unused: Some(kept_unused),
            ..Merger::new(where_)
        }
    }

    /// Merges `given` over `defaults`; returns the merged table and the part of `given` that was used.
    pub(crate) fn merge(
        &mut self,
        defaults: &Table,
        given: &Table,
        dotted: &str,
    ) -> Result<(Table, Table), ConfigError> {
        let mut relative = Vec::new();
        self.merge_at(defaults, given, dotted, &mut relative)
    }

    fn merge_at<T: MergeValue>(
        &mut self,
        defaults: &Table<T>,
        given: &Table,
        dotted: &str,
        relative: &mut Vec<String>,
    ) -> Result<(Table<T>, Table), ConfigError> {
        let mut merged = defaults.clone();
        let mut used = Table::new();
        for (key, value) in given.iter() {
            let name = format!("{dotted}.{key}");
            relative.push(key.to_string());
            match defaults.get(key).map(MergeValue::kind) {
                _ if self.kept_unused.is_some_and(|keep| keep(relative)) => {
                    self.unused.push(relative.join("."));
                }
                None if !defaults.is_empty() => {
                    let mut known: Vec<&str> = defaults.keys().collect();
                    known.sort_unstable();
                    let message = format!(
                        "{}: unknown key {name}; remove it or use one of: {}",
                        self.where_,
                        known.join(", ")
                    );
                    if self.reader == Reader::Source {
                        return Err(ConfigError::new(codes::UNKNOWN_KEY, message));
                    }
                    self.notices
                        .push(Notice::new(notice_codes::UNKNOWN_KEY, message, vec![name]));
                }
                None | Some(DefaultKind::Any) => {
                    merged.insert(key, value.clone().into());
                    used.insert(key, value.clone());
                }
                Some(DefaultKind::Table(default)) => {
                    let Value::Table(given) = value else {
                        let table = Value::Table(Table::new());
                        return Err(type_error(self.where_, &name, &table, value));
                    };
                    let (inner, inner_used) = self.merge_at(default, given, &name, relative)?;
                    merged.insert(key, inner.into());
                    // A given table whose keys were all left out is not a used key itself.
                    if !inner_used.is_empty() || given.is_empty() {
                        used.insert(key, Value::Table(inner_used));
                    }
                }
                Some(DefaultKind::Typed(default)) if same_type(default, value) => {
                    let value = match (default, value) {
                        (Value::Float(_), Value::Integer(number)) => Value::Float(*number as f64),
                        (Value::Float(_), Value::WideInteger(number)) => {
                            let finite = number.get().to_f64().filter(|f| f.is_finite());
                            Value::Float(finite.ok_or_else(|| {
                                ConfigError::numeric(
                                    "OverflowError",
                                    "int too large to convert to float",
                                )
                            })?)
                        }
                        _ => value.clone(),
                    };
                    merged.insert(key, value.clone().into());
                    used.insert(key, value);
                }
                Some(DefaultKind::Typed(default)) => {
                    return Err(type_error(self.where_, &name, default, value));
                }
            }
            relative.pop();
        }
        Ok((merged, used))
    }
}
