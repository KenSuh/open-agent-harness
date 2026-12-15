use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::ops::Range;

use chrono::{Datelike, Weekday};
use num_bigint::BigUint;

use super::markdown::{FenceTracker, strip_eol};
use super::{WikiError, fsx};
use crate::intent::{python_repr, python_space};

pub use chrono::NaiveDate as LogDate;

const MARKER: &str = "<!-- OAH:LOG_INSERT_BELOW -->";
const INDEX_BEGIN: &str = "<!-- OAH:ARCHIVE_INDEX:BEGIN -->";
const INDEX_END: &str = "<!-- OAH:ARCHIVE_INDEX:END -->";
pub(super) const ARCHIVE_PREFIX: &str = "log_archive_";

/// Parse the calendar and ISO-week spellings accepted by `oah wiki log --date`.
pub fn parse_date(text: &str) -> Option<LogDate> {
    fn number(bytes: &[u8]) -> Option<u32> {
        if !bytes.iter().all(u8::is_ascii_digit) {
            return None;
        }
        Some(
            bytes
                .iter()
                .fold(0, |n, digit| n * 10 + u32::from(digit - b'0')),
        )
    }
    let bytes = text.as_bytes();
    let year = number(bytes.get(..4)?)? as i32;
    let weekday = |day: &u8| Weekday::try_from(day.checked_sub(b'1')?).ok();
    let date = match bytes.get(4..)? {
        [b'-', b'W', w1, w2] | [b'W', w1, w2] => {
            LogDate::from_isoywd_opt(year, number(&[*w1, *w2])?, Weekday::Mon)
        }
        [b'-', b'W', w1, w2, b'-', day] | [b'W', w1, w2, day] => {
            LogDate::from_isoywd_opt(year, number(&[*w1, *w2])?, weekday(day)?)
        }
        [b'-', m1, m2, b'-', d1, d2] | [m1, m2, d1, d2] => {
            LogDate::from_ymd_opt(year, number(&[*m1, *m2])?, number(&[*d1, *d2])?)
        }
        _ => None,
    }?;
    ((1..=9999).contains(&year) && (1..=9999).contains(&date.year())).then_some(date)
}

#[derive(Debug)]
pub struct LogEntry<'a> {
    pub date: LogDate,
    pub title: Cow<'a, str>,
    pub line: usize,
    pub data: Cow<'a, [u8]>,
}

pub(crate) struct ParsedLog<'a> {
    header: &'a str,
    prefix: &'a str,
    marker: usize,
    index: Option<Range<usize>>,
    pub(crate) entries: Vec<LogEntry<'a>>,
}

fn invalid(name: &str, problem: impl std::fmt::Display) -> WikiError {
    WikiError::refused(
        "OAH_WIKI_LOG_INVALID",
        format!(
            "{name}: {problem}. Nothing was written. Fix the file by hand so every entry starts with an unindented '## YYYY-MM-DD <title>' line below the single {MARKER} line, then retry."
        ),
    )
}

pub(super) fn utf8_reason(data: &[u8], error: std::str::Utf8Error) -> String {
    let start = error.valid_up_to();
    let count = error.error_len().unwrap_or(data.len() - start);
    let reason = if error.error_len().is_none() {
        "unexpected end of data"
    } else if matches!(data[start], 0xc2..=0xf4) {
        "invalid continuation byte"
    } else {
        "invalid start byte"
    };
    let position = if count == 1 {
        format!("byte 0x{:02x} in position {start}", data[start])
    } else {
        format!("bytes in position {start}-{}", start + count - 1)
    };
    format!("'utf-8' codec can't decode {position}: {reason}")
}

pub(crate) fn parse_log<'a>(data: &'a [u8], name: &str) -> Result<ParsedLog<'a>, WikiError> {
    let text = std::str::from_utf8(data).map_err(|error| {
        invalid(
            name,
            format!("is not valid UTF-8 ({})", utf8_reason(data, error)),
        )
    })?;
    let mut fences = FenceTracker::default();
    let mut opened_at = 0;
    let (mut markers, mut begins, mut ends) = (Vec::new(), Vec::new(), Vec::new());
    let mut offset = 0;
    let mut lines = Vec::new();
    for (i, line) in text.split_inclusive('\n').enumerate() {
        let was_open = fences.is_open();
        let fenced = fences.feed(line);
        if !was_open && fenced {
            opened_at = i + 1;
        }
        let start = offset;
        offset += line.len();
        let body = strip_eol(line);
        lines.push((start, body, fenced));
        if !fenced {
            match body.trim_end_matches(python_space) {
                MARKER => markers.push((i, start, offset)),
                INDEX_BEGIN => begins.push(offset),
                INDEX_END => ends.push(start),
                _ => {}
            }
        }
    }
    if fences.is_open() {
        return Err(invalid(
            name,
            format!(
                "unclosed code fence: the fence opened at line {opened_at} is never closed, so entry boundaries are ambiguous"
            ),
        ));
    }
    let (marker_line, marker_start, header_end) = match markers.as_slice() {
        [marker] => *marker,
        [] => {
            return Err(invalid(
                name,
                format!("no marker: there is no {MARKER} line outside code"),
            ));
        }
        _ => {
            return Err(invalid(
                name,
                format!(
                    "has {} {MARKER} marker lines outside code; it needs exactly one",
                    markers.len()
                ),
            ));
        }
    };
    let index = match (begins.as_slice(), ends.as_slice()) {
        ([begin], [end]) if begin <= end && *end < marker_start => Some(*begin..*end),
        ([], []) => None,
        _ => {
            return Err(invalid(
                name,
                format!(
                    "needs exactly one {INDEX_BEGIN} line followed by one {INDEX_END} line, both above the marker"
                ),
            ));
        }
    };
    let mut starts = Vec::new();
    for (i, &(start, body, fenced)) in lines.iter().enumerate().skip(marker_line + 1) {
        let h2 = body
            .strip_prefix("##")
            .filter(|line| line.is_empty() || line.starts_with([' ', '\t']));
        let first = starts.is_empty();
        if let Some(h2) = h2.filter(|_| !fenced)
            && (first
                || h2
                    .trim_start_matches([' ', '\t'])
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_digit))
        {
            let Some((date, title)) = entry_heading(h2) else {
                let line = i + 1;
                let heading = python_repr(body.trim_matches(python_space));
                let problem = if first {
                    format!(
                        "undated first entry heading: line {line} has no 'YYYY-MM-DD' date: {heading}"
                    )
                } else {
                    format!(
                        "line {line} looks like an entry heading but is not '## YYYY-MM-DD <title>' with a real date: {heading}"
                    )
                };
                return Err(invalid(name, problem));
            };
            starts.push((start, i + 1, date, title));
        } else if first && (fenced || !body.trim_matches(python_space).is_empty()) {
            return Err(invalid(
                name,
                format!(
                    "line {} has text between the marker and the first entry",
                    i + 1
                ),
            ));
        }
    }
    let prefix_end = starts.first().map_or(data.len(), |entry| entry.0);
    let entries = starts
        .iter()
        .enumerate()
        .map(|(i, &(start, line, date, title))| {
            let end = starts.get(i + 1).map_or(data.len(), |entry| entry.0);
            LogEntry {
                date,
                title: title.into(),
                line,
                data: data[start..end].into(),
            }
        })
        .collect();
    Ok(ParsedLog {
        header: &text[..header_end],
        prefix: &text[header_end..prefix_end],
        marker: marker_start,
        index,
        entries,
    })
}

fn entry_heading(h2: &str) -> Option<(LogDate, &str)> {
    let heading = h2.strip_prefix(' ')?;
    let date = heading.get(..10)?;
    if !matches!(date.as_bytes(), [_, _, _, _, b'-', _, _, b'-', _, _]) {
        return None;
    }
    let title = heading[10..].strip_prefix(' ')?.trim_start_matches(' ');
    if title.chars().next().is_none_or(python_space) {
        return None;
    }
    Some((parse_date(date)?, title.trim_end_matches(python_space)))
}

fn eol(data: &[u8]) -> &'static str {
    if data
        .split_inclusive(|byte| *byte == b'\n')
        .next()
        .is_some_and(|line| line.ends_with(b"\r\n"))
    {
        "\r\n"
    } else {
        "\n"
    }
}

pub(super) fn validate_title(title: &str) -> Result<&str, WikiError> {
    let title = title.trim_matches(python_space);
    if title.is_empty()
        || title.chars().count() > 200
        || title.bytes().any(|b| b.is_ascii_control())
    {
        return Err(WikiError::refused(
            "OAH_WIKI_TITLE_INVALID",
            "give a one-line title (up to 200 characters) with letters or digits, for example: oah wiki new \"Retry policy\"",
        ));
    }
    Ok(title)
}

pub(crate) fn add_entry(
    data: &[u8],
    title: &str,
    body: &str,
    date: LogDate,
) -> Result<(Vec<u8>, LogEntry<'static>), WikiError> {
    let before = parse_log(data, "log.md")?;
    let eol = eol(data);
    let body = body.replace("\r\n", "\n").replace('\r', "\n");
    let body = body.trim_matches('\n');
    let mut entry = format!("## {date} {title}{eol}{eol}");
    if !body.trim_matches(python_space).is_empty() {
        entry.push_str(&body.replace('\n', eol));
        entry.push_str(eol);
        entry.push_str(eol);
    }
    let mut updated = before.header.as_bytes().to_vec();
    updated.extend_from_slice(before.prefix.as_bytes());
    if !updated.ends_with(b"\n") {
        updated.extend_from_slice(eol.as_bytes());
    }
    updated.extend_from_slice(entry.as_bytes());
    updated.extend(
        before
            .entries
            .iter()
            .flat_map(|item| item.data.iter().copied()),
    );
    let after = parse_log(&updated, "log.md").map_err(|error| WikiError::refused("OAH_WIKI_LOG_INVALID", format!(
        "the new entry would break the log format ({error}); remove heading-like '## <date>' lines, the marker and unclosed code fences from the body"
    )))?;
    if !after
        .entries
        .iter()
        .map(|item| item.data.as_ref())
        .eq(std::iter::once(entry.as_bytes())
            .chain(before.entries.iter().map(|item| item.data.as_ref())))
    {
        return Err(WikiError::refused(
            "OAH_WIKI_LOG_INVALID",
            "the new entry's body contains a line that starts another entry; remove '## YYYY-MM-DD' headings from the body",
        ));
    }
    let line = after.entries[0].line;
    Ok((
        updated,
        LogEntry {
            date,
            title: title.to_owned().into(),
            line,
            data: entry.into_bytes().into(),
        },
    ))
}

pub(super) fn archive_digits(name: &str) -> Option<&str> {
    let digits = name.strip_prefix(ARCHIVE_PREFIX)?.strip_suffix(".md")?;
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(digits)
}

pub(super) fn archive_name(number: &BigUint) -> String {
    format!("{ARCHIVE_PREFIX}{number:02}.md")
}

pub(crate) type Archives = BTreeMap<BigUint, (String, Vec<u8>)>;

pub(crate) struct Plan {
    pub archive_name: String,
    pub archive: Vec<u8>,
    pub log: Vec<u8>,
    pub entries_sha256: String,
    pub summary: String,
}

pub(super) enum Rollover {
    Plan(Plan),
    NoOp(String),
}

pub(super) fn plan(
    log: &[u8],
    archives: &Archives,
    trigger: &BigUint,
    target: &BigUint,
    today: LogDate,
) -> Result<Rollover, WikiError> {
    let parsed = parse_log(log, "log.md")?;
    let mut older = BTreeMap::new();
    let mut archive_order: Vec<_> = archives.iter().collect();
    archive_order.sort_unstable_by_key(|(_, (name, _))| name);
    for (number, (_, bytes)) in archive_order {
        older.insert(number, parse_log(bytes, &archive_name(number))?);
    }
    let size = log.len();
    if BigUint::from(size) <= *trigger {
        return Ok(Rollover::NoOp(format!(
            "log.md is {size} bytes, not over the {trigger}-byte trigger"
        )));
    }
    let entry_bytes = |item: &LogEntry<'_>| item.data.len();
    let total: usize = parsed.entries.iter().map(entry_bytes).sum();
    if BigUint::from(total) <= *target {
        return Ok(Rollover::NoOp(format!(
            "log.md entries total {total} bytes, within the {target}-byte target; the excess is headers and the archive index"
        )));
    }
    let oversized: Vec<_> = parsed
        .entries
        .iter()
        .filter(|entry| BigUint::from(entry.data.len()) > *target)
        .map(|entry| {
            format!(
                "log.md:{} '## {} {}' ({} bytes)",
                entry.line,
                entry.date,
                entry.title,
                entry.data.len()
            )
        })
        .collect();
    let oversized = if oversized.is_empty() {
        String::new()
    } else {
        format!(" oversized={}", oversized.join("; "))
    };
    if parsed.entries.len() == 1 {
        return Ok(Rollover::NoOp(format!(
            "the only entry is larger than the target, and the newest entry always stays{oversized}"
        )));
    }
    let mut keep = 1;
    let mut retained = parsed.entries[0].data.len();
    for entry in &parsed.entries[1..parsed.entries.len() - 1] {
        let next = retained + entry.data.len();
        if BigUint::from(next) > *target {
            break;
        }
        keep += 1;
        retained = next;
    }
    let number = archives
        .last_key_value()
        .map_or_else(|| BigUint::from(1u8), |(n, _)| n + 1u8);
    let name = archive_name(&number);
    let eol = eol(log);
    let mut archive = format!("# Log archive {number:02}{eol}{eol}Whole entries moved from [[log]] by `oah wiki rollover` on {today}. Never edit this file; the commit check refuses changes to it.{eol}{eol}{MARKER}{eol}").into_bytes();
    for entry in &parsed.entries[keep..] {
        archive.extend_from_slice(&entry.data);
    }
    let moved = parse_log(&archive, &name)?;
    let moved_count = moved.entries.len();
    let mut table = String::new();
    if parsed.index.is_none() {
        let _ = write!(table, "{INDEX_BEGIN}{eol}");
    }
    let _ = write!(
        table,
        "| Archive | Entries | Newest | Oldest |{eol}|---|---|---|---|{eol}"
    );
    for (number, archive) in
        std::iter::once((&number, &moved)).chain(older.iter().rev().map(|(&n, log)| (n, log)))
    {
        let earliest = archive
            .entries
            .last()
            .map_or_else(|| "-".into(), |item| item.date.to_string());
        let latest = archive
            .entries
            .first()
            .map_or_else(|| "-".into(), |item| item.date.to_string());
        let _ = write!(
            table,
            "| [[{ARCHIVE_PREFIX}{number:02}]] | {} | {latest} | {earliest} |{eol}",
            archive.entries.len()
        );
    }
    if parsed.index.is_none() {
        let _ = write!(table, "{INDEX_END}{eol}{eol}");
    }
    let index = parsed.index.unwrap_or(parsed.marker..parsed.marker);
    let mut replacement = parsed.header.as_bytes()[..index.start].to_vec();
    replacement.extend_from_slice(table.as_bytes());
    replacement.extend_from_slice(&parsed.header.as_bytes()[index.end..]);
    replacement.extend_from_slice(parsed.prefix.as_bytes());
    for entry in &parsed.entries[..keep] {
        replacement.extend_from_slice(&entry.data);
    }
    let kept = parse_log(&replacement, "log.md")?;
    if !kept
        .entries
        .iter()
        .map(|e| &e.data)
        .eq(parsed.entries[..keep].iter().map(|e| &e.data))
        || !moved
            .entries
            .iter()
            .map(|e| &e.data)
            .eq(parsed.entries[keep..].iter().map(|e| &e.data))
    {
        return Err(WikiError::refused(
            "OAH_WIKI_LOG_INVALID",
            "rollover could not keep every entry byte-identical; nothing was written. Report this with a copy of log.md.",
        ));
    }
    let entries_sha256 = fsx::Fingerprint::of(&log[log.len() - total..]).to_hex();
    let summary = format!(
        "archive={name} moved={moved_count} kept={keep} retained_bytes={retained} entries_sha256={entries_sha256}{oversized}"
    );
    Ok(Rollover::Plan(Plan {
        archive_name: name,
        archive,
        log: replacement,
        entries_sha256,
        summary,
    }))
}
