use std::{collections::HashMap, fmt::Write, ops::Range};

const CONTEXT: usize = 3;

pub(crate) fn lines(text: &str, keep_ends: bool) -> Vec<&str> {
    let mut start = 0;
    let mut result = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((offset, ch)) = chars.next() {
        if matches!(
            ch,
            '\n' | '\r' | '\x0b' | '\x0c' | '\x1c'..='\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}'
        ) {
            let end = if ch == '\r' && chars.peek().is_some_and(|(_, ch)| *ch == '\n') {
                chars.next().unwrap().0 + 1
            } else {
                offset + ch.len_utf8()
            };
            result.push(&text[start..if keep_ends { end } else { offset }]);
            start = end;
        }
    }
    if start < text.len() {
        result.push(&text[start..]);
    }
    result
}

type Match = (usize, usize, usize);

fn longest(
    a: &[&str],
    b: &[&str],
    positions: &HashMap<&str, Vec<usize>>,
    left: Range<usize>,
    right: Range<usize>,
) -> Match {
    let (mut i, mut j, mut size) = (left.start, right.start, 0);
    let mut runs = vec![(0, 0); right.len()];
    for row in left.clone() {
        let Some(indexes) = positions.get(a[row]) else {
            continue;
        };
        let start = indexes.partition_point(|col| *col < right.start);
        let end = indexes.partition_point(|col| *col < right.end);
        // Right-to-left updates preserve the prior row's run at the preceding column.
        for &col in indexes[start..end].iter().rev() {
            let offset = col - right.start;
            let run = match offset.checked_sub(1).map(|prev| runs[prev]) {
                Some((stamp, run)) if stamp == row => run + 1,
                _ => 1,
            };
            runs[offset] = (row + 1, run);
            let pair = (row + 1 - run, col + 1 - run);
            if run > size || run == size && pair < (i, j) {
                (i, j, size) = (pair.0, pair.1, run);
            }
        }
    }
    while i > left.start && j > right.start && a[i - 1] == b[j - 1] {
        i -= 1;
        j -= 1;
        size += 1;
    }
    while i + size < left.end && j + size < right.end && a[i + size] == b[j + size] {
        size += 1;
    }
    (i, j, size)
}

pub(crate) fn matches(a: &[&str], b: &[&str]) -> Vec<Match> {
    let mut positions: HashMap<_, Vec<_>> = HashMap::new();
    for (i, line) in b.iter().enumerate() {
        positions.entry(*line).or_default().push(i);
    }
    // Match difflib's tie order and its treatment of frequent lines as extension only.
    if b.len() >= 200 {
        positions.retain(|_, indexes| indexes.len() <= 1 + b.len() / 100);
    }
    let mut todo = vec![(0..a.len(), 0..b.len())];
    let mut found = Vec::new();
    while let Some((left, right)) = todo.pop() {
        let (i, j, size) = longest(a, b, &positions, left.clone(), right.clone());
        if size == 0 {
            continue;
        }
        found.push((i, j, size));
        if left.start < i && right.start < j {
            todo.push((left.start..i, right.start..j));
        }
        if i + size < left.end && j + size < right.end {
            todo.push((i + size..left.end, j + size..right.end));
        }
    }
    found.sort_unstable();
    let mut merged: Vec<Match> = Vec::new();
    for (i, j, size) in found {
        if let Some((old, new, n)) = merged.last_mut()
            && i == *old + *n
            && j == *new + *n
        {
            *n += size;
        } else {
            merged.push((i, j, size));
        }
    }
    merged.push((a.len(), b.len(), 0));
    merged
}

pub(crate) fn range(start: usize, end: usize) -> String {
    match end - start {
        0 => format!("{start},0"),
        1 => (start + 1).to_string(),
        count => format!("{},{count}", start + 1),
    }
}

fn append(output: &mut String, prefix: char, lines: &[&str]) {
    for line in lines {
        output.push(prefix);
        output.push_str(line);
        if !line.ends_with('\n') {
            output.push('\n');
        }
    }
}

/// Render a unified diff with Python's line splitting, matching and three lines of context.
pub fn unified_diff(before: &str, after: &str, from: &str, to: &str) -> String {
    if before == after {
        return String::new();
    }
    let (a, b) = (lines(before, true), lines(after, true));
    let mut output = format!("--- {from}\n+++ {to}\n");
    let mut hunks = String::new();
    let (mut i, mut j, mut context) = (0, 0, 0);
    let (mut old_start, mut new_start) = (0, 0);
    for (old, new, size) in matches(&a, &b) {
        if i != old || j != new {
            if hunks.is_empty() {
                let prefix = context.min(CONTEXT);
                (old_start, new_start) = (i - prefix, j - prefix);
                append(&mut hunks, ' ', &a[old_start..i]);
            } else {
                append(&mut hunks, ' ', &a[i - context..i]);
            }
            append(&mut hunks, '-', &a[i..old]);
            append(&mut hunks, '+', &b[j..new]);
        }
        if !hunks.is_empty()
            && (size > 2 * CONTEXT || size == 0 || old + size == a.len() && new + size == b.len())
        {
            let suffix = size.min(CONTEXT);
            writeln!(
                output,
                "@@ -{} +{} @@",
                range(old_start, old + suffix),
                range(new_start, new + suffix)
            )
            .expect("write to String");
            append(&mut hunks, ' ', &a[old..old + suffix]);
            output.push_str(&hunks);
            hunks.clear();
        }
        (i, j, context) = (old + size, new + size, size);
    }
    output
}
