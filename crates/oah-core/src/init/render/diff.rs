mod matching;

use std::ops::Range;

use matching::opcodes;

use super::preview::{metadata, preview_text};
use crate::fsx::Fingerprint;

const PREFIX: &str = "             | ";
const CONTEXT: usize = 3;

#[cfg(any(target_os = "macos", windows))]
pub(crate) fn changed_lines(old: &[&str], new: &[&str]) -> (usize, usize) {
    opcodes(old, new)
        .iter()
        .filter(|op| !op.equal)
        .fold((0, 0), |(added, removed), op| {
            (added + op.new.len(), removed + op.old.len())
        })
}

pub(super) enum Preview {
    Empty,
    Withheld(String),
    Unified(Vec<String>),
}

impl Preview {
    pub(super) fn append_to(self, lines: &mut Vec<String>) -> bool {
        match self {
            Self::Empty => false,
            Self::Withheld(note) => {
                lines.push(note);
                false
            }
            Self::Unified(diff) => {
                lines.extend(diff);
                true
            }
        }
    }
}

pub(super) fn diff(path: &str, before: Option<&[u8]>, after: Option<&[u8]>) -> Preview {
    let (Some(before), Some(after)) = (before, after) else {
        return Preview::Empty;
    };
    if before == after {
        return Preview::Empty;
    }
    let (Some(old), Some(new)) = (preview_text(before), preview_text(after)) else {
        return Preview::Withheld(format!(
            "             replaces {} bytes (sha256 {})",
            before.len(),
            Fingerprint::of(before).to_hex()
        ));
    };
    let path = metadata(path);
    let old = split_lines(old);
    let new = split_lines(new);
    let ops = opcodes(&old, &new);
    let mut lines = vec![
        format!("{PREFIX}--- a/{path}"),
        format!("{PREFIX}+++ b/{path}"),
    ];
    let mut group = Vec::new();
    for (i, mut op) in ops.iter().cloned().enumerate() {
        if op.equal {
            if i == 0 {
                op = op.last(CONTEXT);
            } else if i == ops.len() - 1 {
                op = op.first(CONTEXT);
            } else if op.old.len() > 2 * CONTEXT {
                group.push(op.first(CONTEXT));
                render_group(&mut lines, &group, (&old, &new));
                group.clear();
                op = op.last(CONTEXT);
            }
        }
        group.push(op);
    }
    render_group(&mut lines, &group, (&old, &new));
    Preview::Unified(lines)
}

fn split_lines(text: &str) -> Vec<&str> {
    // Preview screening permits CR and LF as the only Python splitlines delimiters.
    let mut lines = Vec::new();
    let mut start = 0;
    let mut bytes = text.bytes().enumerate().peekable();
    while let Some((index, byte)) = bytes.next() {
        let end = match byte {
            b'\r' if bytes.peek().is_some_and(|(_, next)| *next == b'\n') => {
                bytes.next();
                index + 2
            }
            b'\r' | b'\n' => index + 1,
            _ => continue,
        };
        lines.push(&text[start..end]);
        start = end;
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

#[derive(Clone)]
struct Opcode {
    old: Range<usize>,
    new: Range<usize>,
    equal: bool,
}

impl Opcode {
    fn first(&self, len: usize) -> Self {
        let len = self.old.len().min(len);
        Self {
            old: self.old.start..self.old.start + len,
            new: self.new.start..self.new.start + len,
            equal: true,
        }
    }

    fn last(&self, len: usize) -> Self {
        let len = self.old.len().min(len);
        Self {
            old: self.old.end - len..self.old.end,
            new: self.new.end - len..self.new.end,
            equal: true,
        }
    }
}

fn render_group(output: &mut Vec<String>, group: &[Opcode], (old, new): (&[&str], &[&str])) {
    let (Some(first), Some(last)) = (group.first(), group.last()) else {
        return;
    };
    output.push(format!(
        "{PREFIX}@@ -{} +{} @@",
        unified_range(first.old.start..last.old.end),
        unified_range(first.new.start..last.new.end),
    ));
    for op in group {
        let sign = if op.equal { ' ' } else { '-' };
        for line in &old[op.old.clone()] {
            render_line(output, sign, line);
        }
        if !op.equal {
            for line in &new[op.new.clone()] {
                render_line(output, '+', line);
            }
        }
    }
}

fn render_line(output: &mut Vec<String>, sign: char, line: &str) {
    output.push(format!(
        "{PREFIX}{sign}{}",
        line.trim_end_matches(['\r', '\n'])
    ));
    if !line.ends_with(['\r', '\n']) {
        output.push(format!("{PREFIX}\\ No newline at end of file"));
    }
}

fn unified_range(range: Range<usize>) -> String {
    match range.len() {
        0 => format!("{},0", range.start),
        1 => (range.start + 1).to_string(),
        length => format!("{},{length}", range.start + 1),
    }
}
