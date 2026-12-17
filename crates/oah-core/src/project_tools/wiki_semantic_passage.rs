//! Titles, outlines, passage location and snippets for verified and decoded note text.
//!
//! Note and passage inputs are UTF-8 scalar strings, with no Unicode
//! normalization. Indices are zero-based `usize` values. Passage lengths and
//! indices count lines, while anchor and snippet limits count Unicode scalars.
//! Release `Limits.snippet_chars` defaults to 240 and passes custom integers
//! through without clamping. The helpers accept `isize` limits and preserve
//! Python's slice behavior for zero and negative limits.

use caseless::default_case_fold_str;
use serde::{Deserializer, de::Visitor};
use unicode_general_category::{GeneralCategory, get_general_category};

const TITLE_LIMIT: usize = 200;

pub(super) fn note_lines(text: &str) -> Vec<&str> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

/// A heading's zero-based line, ATX level, and full captured text.
pub(super) type Heading<'a> = (usize, usize, &'a str);

/// Find the first body line and collect headings from the output of `note_lines`.
pub(super) fn outline<'a>(lines: &[&'a str]) -> (usize, Vec<Heading<'a>>) {
    let body = frontmatter_end(lines).map_or(0, |close| close + 1);
    let start = (body..lines.len())
        .find(|&index| !lines[index].trim_matches(is_python_space).is_empty())
        .unwrap_or_else(|| body.min(lines.len().saturating_sub(1)));
    let mut fence = None;
    let mut headings = Vec::new();
    for (index, line) in lines.iter().enumerate().skip(body) {
        if !fenced(&mut fence, line)
            && let Some((level, text)) = atx_heading(line)
        {
            headings.push((index, level, text));
        }
    }
    (start, headings)
}

fn frontmatter_end(lines: &[&str]) -> Option<usize> {
    if lines
        .first()?
        .trim_start_matches('\u{feff}')
        .trim_end_matches(is_python_space)
        != "---"
    {
        return None;
    }
    lines.iter().enumerate().skip(1).find_map(|(index, line)| {
        matches!(line.trim_end_matches(is_python_space), "---" | "...").then_some(index)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UnsupportedTitle {
    LoneSurrogate,
}

/// Select the display title as in CPython 3.14.4 for `note_lines`, their outline,
/// and an already validated POSIX Markdown path. The frontmatter follows
/// `wiki/notes.py`'s subset. A lone surrogate in the returned prefix requires
/// the caller to choose a fallback.
pub(super) fn title(
    path: &str,
    lines: &[&str],
    headings: &[Heading<'_>],
) -> Result<String, UnsupportedTitle> {
    if let Some(value) = declared_title(lines) {
        let title = scalar_title(value)?;
        if !title.is_empty() {
            return Ok(title);
        }
    }
    let title = headings
        .iter()
        .find_map(|&(_, level, text)| (level == 1).then_some(text))
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| {
            let leaf = path.rsplit('/').next().unwrap_or(path);
            match leaf.rsplit_once('.') {
                Some((stem, _)) if !stem.trim_start_matches('.').is_empty() => stem,
                _ => leaf,
            }
        });
    Ok(char_prefix(title, TITLE_LIMIT).to_owned())
}

fn declared_title<'a>(lines: &[&'a str]) -> Option<&'a str> {
    let close = frontmatter_end(lines)?;
    let mut declared = None;
    let mut key_is_title = false;
    let mut accepts_items = false;
    for &line in &lines[1..close] {
        let content = line.trim_start_matches(is_python_space);
        if content.is_empty() || content.starts_with('#') {
            continue;
        }
        let unindented = line.trim_start_matches([' ', '\t']);
        if accepts_items
            && unindented
                .strip_prefix('-')
                .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
        {
            if key_is_title {
                declared = None;
            }
            continue;
        }
        if unindented.len() != line.len() {
            continue;
        }

        let (key, raw) = line.split_once(':')?;
        let key = key.trim_end_matches([' ', '\t']);
        let mut name = key.chars();
        if !matches!(name.next(), Some('a'..='z' | 'A'..='Z' | '_'))
            || !name.all(frontmatter_key_char)
            || !(raw.is_empty() || raw.starts_with([' ', '\t']))
        {
            return None;
        }
        let value = raw.trim_matches(is_python_space);
        let flow_list = value.starts_with('[') && value.ends_with(']');
        // Empty decoded scalars can start a block list, including the quote-only fallback.
        accepts_items = flow_list || value == "''" || value.trim_matches('"').is_empty();
        key_is_title = key == "title";
        if key_is_title {
            declared = (!flow_list).then_some(value);
        }
    }
    declared
}

fn frontmatter_key_char(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-');
    }
    use GeneralCategory::*;
    // Python's \w uses letters and numbers plus '_'. Add the Unicode 16 ranges
    // missing from the locked Unicode 14 category data.
    matches!(
        get_general_category(c),
        UppercaseLetter
            | LowercaseLetter
            | TitlecaseLetter
            | ModifierLetter
            | OtherLetter
            | DecimalNumber
            | LetterNumber
            | OtherNumber
    ) || matches!(
        u32::from(c),
        0x1c89..=0x1c8a
            | 0xa7cb..=0xa7cd
            | 0xa7da..=0xa7dc
            | 0x105c0..=0x105f3
            | 0x10d40..=0x10d65
            | 0x10d6f..=0x10d85
            | 0x10ec2..=0x10ec4
            | 0x1123f..=0x11240
            | 0x11380..=0x11389
            | 0x1138b
            | 0x1138e
            | 0x11390..=0x113b5
            | 0x113b7
            | 0x113d1
            | 0x113d3
            | 0x116d0..=0x116e3
            | 0x11bc0..=0x11be0
            | 0x11bf0..=0x11bf9
            | 0x11f02
            | 0x11f04..=0x11f10
            | 0x11f12..=0x11f33
            | 0x11f50..=0x11f59
            | 0x1342f
            | 0x13441..=0x13446
            | 0x13460..=0x143fa
            | 0x16100..=0x1611d
            | 0x16130..=0x16139
            | 0x16d40..=0x16d6c
            | 0x16d70..=0x16d79
            | 0x18cff
            | 0x1b132
            | 0x1b155
            | 0x1ccf0..=0x1ccf9
            | 0x1d2c0..=0x1d2d3
            | 0x1df25..=0x1df2a
            | 0x1e030..=0x1e06d
            | 0x1e4d0..=0x1e4eb
            | 0x1e4f0..=0x1e4f9
            | 0x1e5d0..=0x1e5ed
            | 0x1e5f0..=0x1e5fa
            | 0x2b739
            | 0x2ebf0..=0x2ee5d
            | 0x31350..=0x323af
    )
}

fn scalar_title(value: &str) -> Result<String, UnsupportedTitle> {
    if value.starts_with('"') {
        return json_title(value).unwrap_or_else(|| Ok(trimmed_title(value.trim_matches('"'))));
    }
    if let Some(inner) = value
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
    {
        return Ok(trimmed_title(&inner.replace("''", "'")));
    }
    let end = value
        .as_bytes()
        .windows(2)
        .position(|pair| matches!(pair, b" #" | b"\t#"))
        .unwrap_or(value.len());
    Ok(trimmed_title(&value[..end]))
}

fn trimmed_title(text: &str) -> String {
    char_prefix(text.trim_matches(is_python_space), TITLE_LIMIT).to_owned()
}

fn json_title(value: &str) -> Option<Result<String, UnsupportedTitle>> {
    struct JsonTitle;

    impl Visitor<'_> for JsonTitle {
        type Value = Result<String, UnsupportedTitle>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a JSON string")
        }

        fn visit_bytes<E>(self, bytes: &[u8]) -> Result<Self::Value, E> {
            match std::str::from_utf8(bytes) {
                Ok(text) => Ok(Ok(trimmed_title(text))),
                Err(error) => {
                    let prefix = std::str::from_utf8(&bytes[..error.valid_up_to()])
                        .expect("valid UTF-8 prefix")
                        .trim_start_matches(is_python_space);
                    // The surrogate is nonblank, so space before it is part of the title.
                    if prefix.chars().nth(TITLE_LIMIT - 1).is_some() {
                        Ok(Ok(char_prefix(prefix, TITLE_LIMIT).to_owned()))
                    } else {
                        Ok(Err(UnsupportedTitle::LoneSurrogate))
                    }
                }
            }
        }
    }

    // The byte decoder preserves lone surrogates but also accepts raw controls.
    // The caller has already stripped outer whitespace, so any raw control is invalid.
    if value.bytes().any(|byte| byte < b' ') {
        return None;
    }
    let mut decoder = serde_json::Deserializer::from_str(value);
    let title = decoder.deserialize_bytes(JsonTitle).ok()?;
    decoder.end().ok()?;
    Some(title)
}

pub(super) fn heading_at<'a>(headings: &[Heading<'a>], index: usize) -> &'a str {
    let end = headings.partition_point(|&(line, _, _)| line <= index);
    headings[..end]
        .last()
        .map_or("", |&(_, _, text)| char_prefix(text, 200))
}

fn fenced(fence: &mut Option<(u8, usize)>, line: &str) -> bool {
    let line = line.strip_suffix('\r').unwrap_or(line);
    let rest = line.trim_start_matches(' ');
    // A leading tab reaches column four or beyond. Suffix tabs expand only to spaces.
    if line.len() - rest.len() <= 3
        && let Some(mark @ (b'`' | b'~')) = rest.bytes().next()
    {
        let run = rest.bytes().take_while(|&byte| byte == mark).count();
        let suffix = &rest[run..];
        match *fence {
            Some((open_mark, open_run))
                if mark == open_mark
                    && run >= open_run
                    && suffix.trim_matches([' ', '\t']).is_empty() =>
            {
                *fence = None;
                return true;
            }
            None if run >= 3 && (mark != b'`' || !suffix.contains('`')) => {
                *fence = Some((mark, run));
            }
            _ => {}
        }
    }
    fence.is_some()
}

fn atx_heading(line: &str) -> Option<(usize, &str)> {
    let rest = line.trim_start_matches(' ');
    let level = rest.bytes().take_while(|&byte| byte == b'#').count();
    let after = &rest[level..];
    if line.len() - rest.len() > 3 || !(1..=6).contains(&level) || !after.starts_with([' ', '\t']) {
        return None;
    }
    let text = after
        .trim_matches([' ', '\t'])
        .trim_end_matches('#')
        .trim_end_matches([' ', '\t']);
    (!text.is_empty()).then_some((level, text))
}

/// Return the first line and passage length. The length may extend past the note.
pub(super) fn find_passage(lines: &[&str], passage: &str) -> Option<(usize, usize)> {
    let own: Vec<_> = passage
        .trim_matches(is_python_space)
        .split('\n')
        .map(|line| line.trim_matches(is_python_space))
        .collect();
    let numbered = own.iter().copied().enumerate();
    let mut anchors: Vec<_> = numbered
        .clone()
        .filter(|(_, line)| line.chars().take(12).count() == 12)
        .take(6)
        .collect();
    if anchors.is_empty() {
        anchors.extend(
            numbered
                .filter(|(_, line)| line.chars().take(3).count() == 3)
                .take(1),
        );
    }

    for (number, &(position, anchor)) in anchors.iter().enumerate() {
        let probe = char_prefix(anchor, 80);
        let mut starts = lines
            .iter()
            .enumerate()
            .filter_map(|(index, line)| line.contains(probe).then_some(index));
        let Some(first_match) = starts.next() else {
            continue;
        };
        let mut start = first_match;
        if let Some(&(next_position, next_anchor)) = anchors.get(number + 1) {
            let gap = next_position - position;
            let following = char_prefix(next_anchor, 80);
            start = std::iter::once(first_match)
                .chain(starts)
                .find(|&index| {
                    lines
                        .get(index + gap)
                        .is_some_and(|line| line.contains(following))
                })
                .unwrap_or(first_match);
        }
        if let Some(first) = start.checked_sub(position)
            && lines[first..start]
                .iter()
                .zip(&own[..position])
                .all(|(line, own)| line.trim_matches(is_python_space) == *own)
        {
            return Some((first, own.len()));
        }
        return Some((start, own.len() - position));
    }
    None
}

pub(super) fn query_terms(query: &str) -> Vec<String> {
    let folded = default_case_fold_str(query);
    let mut terms = Vec::new();
    for term in words(&folded) {
        if term.chars().nth(1).is_some() && !terms.iter().any(|seen| seen == term) {
            terms.push(term.to_owned());
            if terms.len() == 16 {
                break;
            }
        }
    }
    terms
}

pub(super) fn best_line(lines: &[&str], first: usize, length: usize, terms: &[String]) -> usize {
    let mut best = first;
    let mut most = 0;
    for (index, line) in lines.iter().enumerate().skip(first).take(length) {
        let folded = default_case_fold_str(line);
        let shared = terms
            .iter()
            .filter(|term| folded.contains(term.as_str()))
            .count();
        if shared > most {
            best = index;
            most = shared;
        }
    }
    best
}

pub(super) fn snippet(lines: &[&str], index: usize, limit: isize) -> String {
    let within_limit = |count| usize::try_from(limit).is_ok_and(|limit| count <= limit);
    let mut text = String::new();
    let mut size_with_trailing_space = 0;
    for line in lines.iter().skip(index).take(12) {
        for word in words(line) {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(word);
            size_with_trailing_space += word.chars().count() + 1;
        }
        if !within_limit(size_with_trailing_space) {
            break;
        }
    }
    if !within_limit(size_with_trailing_space.saturating_sub(1)) {
        let keep = slice_prefix(&text, limit.saturating_sub(1))
            .trim_end_matches(is_python_space)
            .len();
        text.truncate(keep);
        text.push('…');
    }
    text
}

pub(super) fn unmatched_snippet(passage: &str, limit: isize) -> String {
    let mut text = words(passage).collect::<Vec<_>>().join(" ");
    text.truncate(slice_prefix(&text, limit).len());
    text
}

pub(super) fn is_python_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(is_python_space).filter(|word| !word.is_empty())
}

fn char_prefix(text: &str, count: usize) -> &str {
    match text.char_indices().nth(count) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}

fn slice_prefix(text: &str, end: isize) -> &str {
    let count = usize::try_from(end)
        .unwrap_or_else(|_| text.chars().count().saturating_sub(end.unsigned_abs()));
    char_prefix(text, count)
}

#[cfg(test)]
mod tests {
    use super::{best_line, find_passage, query_terms, unmatched_snippet};

    #[test]
    fn semantic_passage_prefers_matching_anchors_and_ranks_lines() {
        let lines = [
            "The first anchor",
            "An unrelated line",
            "The first anchor",
            "The second anchor includes Straße",
        ];
        let passage = "The first anchor\nThe second anchor includes Straße";
        let (first, length) = find_passage(&lines, passage).unwrap();
        assert_eq!((first, length), (2, 2));

        let terms = query_terms("STRASSE strasse a first");
        assert_eq!(terms, ["strasse", "first"]);
        assert_eq!(best_line(&lines, first, length, &terms[..1]), 3);

        let unmatched = "  없는\t문장\n더 ";
        assert_eq!(find_passage(&lines, unmatched), None);
        assert_eq!(unmatched_snippet(unmatched, 5), "없는 문장");
    }
}
