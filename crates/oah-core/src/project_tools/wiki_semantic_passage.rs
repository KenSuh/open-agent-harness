//! Outline, passage location and snippets for already verified and decoded note text.
//!
//! Note and passage inputs are UTF-8 scalar strings, with no Unicode
//! normalization. Indices are zero-based `usize` values. Passage lengths and
//! indices count lines, while anchor and snippet limits count Unicode scalars.
//! Release `Limits.snippet_chars` defaults to 240 and passes custom integers
//! through without clamping. The helpers accept `isize` limits and preserve
//! Python's slice behavior for zero and negative limits.

use caseless::default_case_fold_str;

pub(super) fn note_lines(text: &str) -> Vec<&str> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

/// A heading's zero-based line, ATX level, and full captured text.
pub(super) type Heading<'a> = (usize, usize, &'a str);

/// Find the first body line and collect headings from the output of `note_lines`.
pub(super) fn outline<'a>(lines: &[&'a str]) -> (usize, Vec<Heading<'a>>) {
    let mut body = 0;
    if lines.first().is_some_and(|line| {
        line.trim_start_matches('\u{feff}')
            .trim_end_matches(is_python_space)
            == "---"
    }) && let Some((close, _)) = lines
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, line)| matches!(line.trim_end_matches(is_python_space), "---" | "..."))
    {
        body = close + 1;
    }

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

fn is_python_space(c: char) -> bool {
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
