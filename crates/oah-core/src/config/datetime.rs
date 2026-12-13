// 원본 CLI만 거부하는 날짜와 시각을 파싱된 값과 원문 위치로 판정한다.
use super::{ConfigError, source::syntax};
use toml_edit::visit::{self, Visit};
use toml_edit::{Datetime, Formatted, ImDocument, Table, Value};

const STATEMENT: &str = "Expected newline or end of document after a statement";

struct Dates<'a> {
    text: &'a str,
    boundary: &'static str,
    short_end: Option<usize>,
    first: Option<(usize, &'static str)>,
}

impl<'doc> Visit<'doc> for Dates<'_> {
    fn visit_value(&mut self, value: &'doc Value) {
        let outer = self.boundary;
        self.boundary = match value {
            Value::Array(_) => "Unclosed array",
            Value::InlineTable(_) => "Unclosed inline table",
            _ => outer,
        };
        visit::visit_value(self, value);
        self.boundary = outer;
    }

    fn visit_datetime(&mut self, node: &'doc Formatted<Datetime>) {
        let Some(span) = node.span() else { return };
        let value = node.value();
        let start = span.start;
        let error = if value.date.is_some_and(|date| date.year == 0) {
            (start, "Invalid date or datetime")
        } else if let Some(time) = value
            .time
            .filter(|time| time.second == 60 || self.short_end == Some(span.end))
        {
            // tomllib matches the date or an integer prefix before checking the enclosing delimiter.
            let consumed = if value.date.is_some() {
                10 + usize::from(self.text.as_bytes().get(start + 10) == Some(&b' '))
            } else {
                1 + usize::from(time.hour >= 10)
            };
            (start + consumed, self.boundary)
        } else {
            return;
        };
        if self.first.is_none_or(|(position, _)| error.0 < position) {
            self.first = Some(error);
        }
    }
}

impl<'a> Dates<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            boundary: STATEMENT,
            short_end: None,
            first: None,
        }
    }

    fn check(mut self, table: &Table, location: &str) -> Option<ConfigError> {
        self.visit_table(table);
        self.first
            .map(|(at, reason)| syntax(location, self.text, at, reason))
    }

    // A syntax error discards the whole tree. Only accept a prefix the same parser
    // can finish by closing open arrays and inline tables at EOF.
    fn prefix(self, mut prefix: String, location: &str) -> Option<ConfigError> {
        loop {
            match ImDocument::parse(prefix.as_str()) {
                Ok(doc) => return self.check(doc.as_table(), location),
                Err(err) if err.span().is_some_and(|s| s.start == prefix.len()) => {
                    match err.message().lines().next() {
                        Some("invalid array") => prefix.push(']'),
                        Some("invalid inline table") => prefix.push('}'),
                        _ => return None,
                    }
                }
                Err(_) => return None,
            }
        }
    }
}

pub(super) fn invalid(table: &Table, text: &str, location: &str) -> Option<ConfigError> {
    Dates::new(text).check(table, location)
}

pub(super) fn preceding(
    text: &str,
    location: &str,
    error: &toml_edit::TomlError,
) -> Option<ConfigError> {
    let (before, rest) = text.split_at_checked(error.span()?.start)?;
    let tail = rest.strip_prefix('Z').unwrap_or(rest);
    if matches!(
        error.message().lines().next(),
        Some("invalid time" | "invalid date-time")
    ) && (tail.is_empty() || tail.starts_with(['\r', '\n']))
    {
        // Complete only the missing seconds. The span must end at this repair.
        let prefix = format!("{before}:00");
        let mut dates = Dates::new(text);
        dates.short_end = Some(prefix.len());
        if let Some(error) = dates.prefix(prefix, location) {
            return Some(error);
        }
    }
    let second = before.rfind(":60").map(|at| at + 3);
    let year = before.rfind("0000-").map(|at| at + 10);
    if year.is_none() && second.is_none() {
        return None;
    }
    [
        Some(before.len()),
        before.rfind('\n'),
        before.rfind(','),
        second,
        year,
    ]
    .into_iter()
    .flatten()
    .filter_map(|end| before.get(..end))
    .find_map(|part| Dates::new(text).prefix(part.trim_end().to_owned(), location))
}
