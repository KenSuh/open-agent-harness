//! Passage location and snippets for already verified and decoded note text.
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
