//! The section and displayed Scope rules from Python's `packet.check_text`.
//!
//! The caller supplies UTF-8 text and handles BOM removal when reading a source.
//! Splitting uses LF after CRLF and CR normalization. The whitespace profile is
//! CPython 3.14's `str.isspace`, including U+001C through U+001F. Intent markers
//! are exact whole lines. Intent validation and the placement of its diagnostics
//! among the packet diagnostics belong to the caller.

use crate::intent::{BEGIN, END, Problem, normalize_newlines};
use std::{borrow::Cow, collections::HashSet};

const REQUIRED: [&str; 4] = ["Scope", "Plan", "Acceptance", "Return"];

#[derive(Debug, PartialEq, Eq)]
pub struct PacketStructure {
    /// Names of all recognized headings in source order, including repetitions.
    pub section_names: Vec<String>,
    /// Displayed entries from the first Scope body, in first occurrence order.
    pub scope: Vec<String>,
    /// Required-section diagnostics in required order, followed by a possible empty Scope warning.
    pub problems: Vec<Problem>,
}

/// Scan level-two headings outside the Intent markers and extract the displayed Scope.
pub fn scan(text: &str) -> PacketStructure {
    let normalized = normalize_newlines(text);
    let mut section_names = Vec::new();
    let mut first_scope = Vec::new();
    let mut inside_intent = false;
    let mut collecting_scope = false;
    let mut saw_scope = false;

    for line in normalized.split('\n') {
        match line {
            BEGIN => {
                inside_intent = true;
                collecting_scope = false;
            }
            END => inside_intent = false,
            _ if inside_intent => (),
            _ => {
                if let Some(name) = section_name(line) {
                    collecting_scope = name == "Scope" && !saw_scope;
                    saw_scope |= collecting_scope;
                    section_names.push(name);
                } else if collecting_scope {
                    first_scope.push(line);
                }
            }
        }
    }

    let mut problems = Vec::new();
    for name in REQUIRED {
        let count = section_names
            .iter()
            .filter(|&&section| section == name)
            .count();
        let (code, message) = match count {
            0 => (
                "OAH_PACKET_SECTION_MISSING",
                format!("the ## {name} section is missing; add it after the intent section"),
            ),
            1 => continue,
            _ => (
                "OAH_PACKET_SECTION_DUPLICATE",
                format!("## {name} appears {count} times; keep one"),
            ),
        };
        problems.push(Problem {
            code,
            message,
            level: "error",
        });
    }

    let scope = scope_entries(&first_scope.join("\n"));
    if saw_scope && scope.is_empty() {
        problems.push(Problem {
            code: "OAH_SCOPE_EMPTY",
            message: concat!(
                "## Scope lists no paths. Add one bullet per path this task may write, or ",
                "'- repo' for the whole repository; oah start --packet refuses an empty Scope"
            )
            .into(),
            level: "warning",
        });
    }
    PacketStructure {
        section_names: section_names.into_iter().map(str::to_owned).collect(),
        scope,
        problems,
    }
}

fn section_name(line: &str) -> Option<&str> {
    line.strip_prefix("## ")?
        .trim_start_matches(' ')
        .split(python_space)
        .next()
        .filter(|name| !name.is_empty())
}

fn scope_entries(body: &str) -> Vec<String> {
    let body = strip_comments(body);
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for line in body.split('\n') {
        let Some(rest) = line.strip_prefix(['-', '*', '+']) else {
            continue;
        };
        if rest.starts_with(python_space) {
            let entry = rest
                .trim_matches(python_space)
                .trim_matches('`')
                .trim_matches(python_space);
            if !entry.is_empty() && seen.insert(entry) {
                entries.push(entry.to_owned());
            }
        }
    }
    entries
}

fn strip_comments(body: &str) -> Cow<'_, str> {
    let mut rest = body;
    let mut stripped = String::new();
    while let Some((before, comment)) = rest.split_once("<!--") {
        let Some((_, after)) = comment.split_once("-->") else {
            break;
        };
        stripped.push_str(before);
        rest = after;
    }
    if rest.len() == body.len() {
        Cow::Borrowed(body)
    } else {
        stripped.push_str(rest);
        Cow::Owned(stripped)
    }
}

fn python_space(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '\x1c'..='\x1f')
}
