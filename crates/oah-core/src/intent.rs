//! The current exact diagnostic profile for `src/oah/intent.py` is CPython 3.14
//! with Unicode 16.0 and its default 4,300-digit decimal conversion limit.
//!
//! Every CPython version before 3.14 is out of profile and ineligible for an
//! exact native route. Other interpreter profiles, Unicode versions, and
//! runtime integer limits stay on Python until separately verified.
//! Diagnostic quoting prints 10,294 scalars literally that CPython 3.11.15
//! escapes, and 5,812 that CPython 3.12.13 escapes.
//!
//! The caller supplies UTF-8 text, which excludes lone surrogates. BOM removal
//! belongs to the source reader.
//!
//! Rerun the direct comparison from the repository root with `python3.14` on PATH.
//! ```text
//! cargo test --offline --locked -p oah-core --test intent_replay -- --ignored --nocapture
//! ```

use num_bigint::BigUint;
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::HashSet,
    fmt::{self, Write},
};
use unicode_general_category::{GeneralCategory, get_general_category};

mod binding;
#[doc(hidden)]
pub mod read;
mod returned;
mod source;

pub(crate) use binding::{Binding, explain_binding, explain_binding_with, source_path};
pub(crate) use returned::{RETURN_INVALID, check_return};
pub(crate) use source::committed_text;
pub(crate) use source::io_description;
pub(crate) use source::{inspect_source, inspection_error, read_source};

pub const BEGIN: &str = "<!-- OAH_INTENT:BEGIN -->";
pub const END: &str = "<!-- OAH_INTENT:END -->";

const FIELDS: [&str; 3] = ["Intent-ID", "Revision", "Status"];
const HEADINGS: [&str; 6] = [
    "Problem",
    "Desired outcome",
    "Success conditions",
    "Constraints",
    "Non-goals",
    "Open questions",
];
const FIELD_INVALID: &str = "OAH_INTENT_FIELD_INVALID";
const MARKERS_INVALID: &str = "OAH_INTENT_MARKERS_INVALID";
const SECTION_INVALID: &str = "OAH_INTENT_SECTION_INVALID";
const AC_INVALID: &str = "OAH_INTENT_AC_INVALID";
const MAX_REVISION_DIGITS: usize = 4_300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Draft,
    Accepted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Intent {
    pub id: String,
    pub revision: BigUint,
    pub status: Status,
    pub section: String,
    pub digest: String,
    pub conditions: Vec<(String, String)>,
}

impl Intent {
    /// Acceptance condition IDs in source order.
    pub fn acs(&self) -> impl Iterator<Item = &str> {
        self.conditions.iter().map(|(id, _)| id.as_str())
    }

    pub fn line(&self) -> String {
        format!("INTENT {}@r{} {}", self.id, self.revision, self.digest)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub code: &'static str,
    pub message: String,
    pub level: &'static str,
}

impl Problem {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            level: "error",
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntentInvalid {
    pub problems: Vec<Problem>,
}

impl fmt::Display for IntentInvalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (n, problem) in self.problems.iter().enumerate() {
            if n != 0 {
                f.write_str("; ")?;
            }
            write!(f, "{problem}")?;
        }
        Ok(())
    }
}

impl std::error::Error for IntentInvalid {}

pub fn normalize_newlines(text: &str) -> Cow<'_, str> {
    if text.contains('\r') {
        Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(text)
    }
}

/// SHA-256 of the UTF-8 text with LF line endings and exactly one trailing LF.
pub fn digest_of(section: &str) -> String {
    let text = normalize_newlines(section);
    let mut hash = Sha256::new();
    hash.update(text.trim_end_matches('\n').as_bytes());
    hash.update(b"\n");
    let mut digest = String::from("sha256:");
    for byte in hash.finalize().iter() {
        write!(digest, "{byte:02x}").expect("writing to a String");
    }
    digest
}

/// Parse one marked Intent section, collecting problems in the Python parser's order.
pub fn parse(text: &str) -> Result<Intent, IntentInvalid> {
    let normalized = normalize_newlines(text);
    let lines: Vec<_> = normalized.split('\n').collect();
    let (begin, end) = marker_span(&lines)?;
    let mut body = &lines[begin + 1..end];
    let mut problems = Vec::new();

    if body
        .first()
        .is_none_or(|line| line.trim_end_matches(python_space) != "## Intent")
    {
        problems.push(Problem::new(
            SECTION_INVALID,
            "the line after BEGIN must be '## Intent'",
        ));
    }
    if body.first().is_some_and(|line| line.starts_with("## ")) {
        body = &body[1..];
    }

    let headings: Vec<_> = body
        .iter()
        .enumerate()
        .filter_map(|(n, line)| {
            line.strip_prefix("### ")
                .map(|name| (n, name.trim_matches(python_space)))
        })
        .collect();
    let first = headings.first().map_or(body.len(), |&(n, _)| n);
    let fields = parse_fields(&body[..first], &mut problems);

    if !headings.iter().map(|&(_, name)| name).eq(HEADINGS) {
        let headings = headings
            .iter()
            .map(|&(_, name)| python_repr(name))
            .collect::<Vec<_>>()
            .join(", ");
        problems.push(Problem::new(
            SECTION_INVALID,
            format!(
                "the headings are [{headings}]; use exactly these ### headings in this order: {}",
                HEADINGS.join(", ")
            ),
        ));
    }
    if let Some(line) = body[first..]
        .iter()
        .find(|line| line.starts_with("# ") || line.starts_with("## "))
    {
        problems.push(Problem::new(
            SECTION_INVALID,
            format!(
                "heading {} inside the intent section; use ### headings only",
                python_repr(line.trim_matches(python_space))
            ),
        ));
    }

    let conditions = if let Some(i) = headings
        .iter()
        .position(|&(_, name)| name == "Success conditions")
    {
        let start = headings[i].0 + 1;
        let stop = headings.get(i + 1).map_or(body.len(), |&(n, _)| n);
        parse_conditions(&body[start..stop], &mut problems)
    } else {
        problems.push(Problem::new(
            AC_INVALID,
            "there is no ### Success conditions heading",
        ));
        Vec::new()
    };
    if !problems.is_empty() {
        return Err(IntentInvalid { problems });
    }

    let (id, revision, status) = fields.expect("missing fields produce problems");
    if revision.len() > MAX_REVISION_DIGITS {
        return Err(IntentInvalid {
            problems: vec![Problem::new(
                FIELD_INVALID,
                "Revision is too large to read; use a smaller positive whole number",
            )],
        });
    }
    let revision =
        BigUint::parse_bytes(revision.as_bytes(), 10).expect("validated decimal revision");
    let mut section = lines[begin..=end].join("\n");
    section.push('\n');
    Ok(Intent {
        id: id.to_owned(),
        revision,
        status,
        digest: digest_of(&section),
        section,
        conditions,
    })
}

fn marker_span(lines: &[&str]) -> Result<(usize, usize), IntentInvalid> {
    let mut begins = Vec::new();
    let mut ends = Vec::new();
    let mut malformed = Vec::new();
    for (n, &line) in lines.iter().enumerate() {
        match line {
            BEGIN => begins.push(n),
            END => ends.push(n),
            _ if line.trim_start_matches(python_space).starts_with("<!--")
                && (line.contains("OAH_INTENT:BEGIN") || line.contains("OAH_INTENT:END")) =>
            {
                malformed.push((n + 1).to_string());
            }
            _ => {}
        }
    }

    if begins.is_empty() && ends.is_empty() && malformed.is_empty() {
        return Err(IntentInvalid {
            problems: vec![Problem::new(
                "OAH_INTENT_MISSING",
                format!(
                    "no {BEGIN} … {END} section found; add the intent section (oah packet new scaffolds one)"
                ),
            )],
        });
    }

    let mut problems = Vec::new();
    if !malformed.is_empty() {
        problems.push(Problem::new(
            MARKERS_INVALID,
            format!(
                "malformed intent marker on line {}; each marker must be exactly {BEGIN} or {END} on its own line, at the start of the line",
                malformed.join(", ")
            ),
        ));
    }
    if let ([begin], [end]) = (begins.as_slice(), ends.as_slice()) {
        if end < begin {
            problems.push(Problem::new(
                MARKERS_INVALID,
                "the END marker comes before the BEGIN marker",
            ));
        }
        if problems.is_empty() {
            return Ok((*begin, *end));
        }
    } else {
        problems.push(Problem::new(
            MARKERS_INVALID,
            format!(
                "found {} BEGIN and {} END markers; a packet holds exactly one intent section",
                begins.len(),
                ends.len()
            ),
        ));
    }
    Err(IntentInvalid { problems })
}

fn parse_fields<'a>(
    header: &[&'a str],
    problems: &mut Vec<Problem>,
) -> Option<(&'a str, &'a str, Status)> {
    let mut fields = [None; 3];
    for &line in header {
        let stripped = line.trim_matches(python_space);
        if stripped.is_empty() {
            continue;
        }
        let field = line
            .split_once(':')
            .and_then(|(name, raw)| FIELDS.iter().position(|&key| key == name).map(|i| (i, raw)));
        match field {
            Some((i, _)) if fields[i].is_some() => problems.push(Problem::new(
                FIELD_INVALID,
                format!("{} appears more than once", FIELDS[i]),
            )),
            Some((i, raw)) => fields[i] = Some(field_value(raw)),
            None => problems.push(Problem::new(
                FIELD_INVALID,
                format!(
                    "unexpected line {} before the first ### heading; only {} belong there",
                    python_repr(stripped),
                    FIELDS.join(", ")
                ),
            )),
        }
    }
    for (&name, field) in FIELDS.iter().zip(fields) {
        if field.is_none() {
            problems.push(Problem::new(
                FIELD_INVALID,
                format!("the {name} line is missing"),
            ));
        }
    }
    let [id, revision, status] = fields;
    if let Some(id) = id.filter(|id| !valid_id(id)) {
        problems.push(Problem::new(
            FIELD_INVALID,
            format!(
                "Intent-ID {}: use letters, digits, '.', '_' or '-' (max 64)",
                python_repr(id)
            ),
        ));
    }
    if let Some(revision) = revision.filter(|revision| !positive_decimal(revision)) {
        problems.push(Problem::new(
            FIELD_INVALID,
            format!(
                "Revision {}: use a whole number from 1, without leading zeros",
                python_repr(revision)
            ),
        ));
    }
    let status = match status {
        Some("draft") => Some(Status::Draft),
        Some("accepted") => Some(Status::Accepted),
        Some(other) => {
            problems.push(Problem::new(
                FIELD_INVALID,
                format!(
                    "Status {}: use draft, or accepted once you approve the intent",
                    python_repr(other)
                ),
            ));
            None
        }
        None => None,
    };
    Some((id?, revision?, status?))
}

fn field_value(raw: &str) -> &str {
    let value = raw
        .match_indices('#')
        .find_map(|(i, _)| raw[..i].ends_with(python_space).then_some(&raw[..i]))
        .unwrap_or(raw);
    value.trim_matches(python_space)
}

pub(crate) fn valid_id(id: &str) -> bool {
    id.len() <= 64
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn positive_decimal(value: &str) -> bool {
    value.starts_with(|c| matches!(c, '1'..='9')) && value.bytes().all(|b| b.is_ascii_digit())
}

fn parse_conditions(lines: &[&str], problems: &mut Vec<Problem>) -> Vec<(String, String)> {
    let mut conditions = Vec::new();
    let mut seen = HashSet::new();
    for &line in lines {
        let mut chars = line.chars();
        if !matches!(chars.next(), Some('-' | '*' | '+')) || !chars.next().is_none_or(python_space)
        {
            continue;
        }
        let Some((id, text)) = line
            .strip_prefix("- ")
            .and_then(|rest| rest.split_once(':'))
            .filter(|(id, _)| id.strip_prefix("AC").is_some_and(positive_decimal))
        else {
            problems.push(Problem::new(
                AC_INVALID,
                format!(
                    "{}: each success condition is a bullet '- AC<n>: <outcome>'",
                    python_repr(line.trim_matches(python_space))
                ),
            ));
            continue;
        };
        let text = text.trim_matches(python_space);
        if text.is_empty() {
            problems.push(Problem::new(
                AC_INVALID,
                format!("{id} has no text; describe the outcome"),
            ));
        } else if !seen.insert(id) {
            problems.push(Problem::new(
                "OAH_INTENT_AC_DUPLICATE",
                format!("{id} is used more than once; give each success condition its own id"),
            ));
        } else {
            conditions.push((id.to_owned(), text.to_owned()));
        }
    }
    if conditions.is_empty() && problems.is_empty() {
        problems.push(Problem::new(
            AC_INVALID,
            "### Success conditions lists no '- AC<n>: <outcome>' bullet; add at least one",
        ));
    }
    conditions
}

pub(crate) fn python_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\x1c'..='\x1f')
}

#[doc(hidden)]
pub fn python_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut repr = String::with_capacity(text.len() + 2);
    repr.push(quote);
    push_python_repr(&mut repr, text, quote);
    repr.push(quote);
    repr
}

pub(crate) fn push_python_repr(repr: &mut String, text: &str, quote: char) {
    for c in text.chars() {
        match c {
            '\n' => repr.push_str("\\n"),
            '\r' => repr.push_str("\\r"),
            '\t' => repr.push_str("\\t"),
            c if c == quote || c == '\\' => {
                repr.push('\\');
                repr.push(c);
            }
            c if python_printable(c) => repr.push(c),
            c => {
                let code = u32::from(c);
                match code {
                    0..=0xff => write!(repr, "\\x{code:02x}"),
                    0x100..=0xffff => write!(repr, "\\u{code:04x}"),
                    _ => write!(repr, "\\U{code:08x}"),
                }
                .expect("writing to a String");
            }
        }
    }
}

pub(crate) fn python_printable(c: char) -> bool {
    use GeneralCategory::*;
    c == ' '
        || !matches!(
            get_general_category(c),
            Control
                | Format
                | Unassigned
                | PrivateUse
                | LineSeparator
                | ParagraphSeparator
                | SpaceSeparator
        )
        || printable_in_unicode_16_since_14(c)
}

fn printable_in_unicode_16_since_14(c: char) -> bool {
    matches!(
        u32::from(c),
        0x0897
            | 0x0cf3
            | 0x0ece
            | 0x1b4e..=0x1b4f
            | 0x1b7f
            | 0x1c89..=0x1c8a
            | 0x2427..=0x2429
            | 0x2ffc..=0x2fff
            | 0x31e4..=0x31e5
            | 0x31ef
            | 0xa7cb..=0xa7cd
            | 0xa7da..=0xa7dc
            | 0x105c0..=0x105f3
            | 0x10d40..=0x10d65
            | 0x10d69..=0x10d85
            | 0x10d8e..=0x10d8f
            | 0x10ec2..=0x10ec4
            | 0x10efc..=0x10eff
            | 0x1123f..=0x11241
            | 0x11380..=0x11389
            | 0x1138b
            | 0x1138e
            | 0x11390..=0x113b5
            | 0x113b7..=0x113c0
            | 0x113c2
            | 0x113c5
            | 0x113c7..=0x113ca
            | 0x113cc..=0x113d5
            | 0x113d7..=0x113d8
            | 0x113e1..=0x113e2
            | 0x116d0..=0x116e3
            | 0x11b00..=0x11b09
            | 0x11bc0..=0x11be1
            | 0x11bf0..=0x11bf9
            | 0x11f00..=0x11f10
            | 0x11f12..=0x11f3a
            | 0x11f3e..=0x11f5a
            | 0x1342f
            | 0x13440..=0x13455
            | 0x13460..=0x143fa
            | 0x16100..=0x16139
            | 0x16d40..=0x16d79
            | 0x18cff
            | 0x1b132
            | 0x1b155
            | 0x1cc00..=0x1ccf9
            | 0x1cd00..=0x1ceb3
            | 0x1d2c0..=0x1d2d3
            | 0x1df25..=0x1df2a
            | 0x1e030..=0x1e06d
            | 0x1e08f
            | 0x1e4d0..=0x1e4f9
            | 0x1e5d0..=0x1e5fa
            | 0x1e5ff
            | 0x1f6dc
            | 0x1f774..=0x1f776
            | 0x1f77b..=0x1f77f
            | 0x1f7d9
            | 0x1f8b2..=0x1f8bb
            | 0x1f8c0..=0x1f8c1
            | 0x1fa75..=0x1fa77
            | 0x1fa87..=0x1fa89
            | 0x1fa8f
            | 0x1faad..=0x1faaf
            | 0x1fabb..=0x1fabf
            | 0x1fac6
            | 0x1face..=0x1facf
            | 0x1fada..=0x1fadc
            | 0x1fadf
            | 0x1fae8..=0x1fae9
            | 0x1faf7..=0x1faf8
            | 0x1fbcb..=0x1fbef
            | 0x2b739
            | 0x2ebf0..=0x2ee5d
            | 0x31350..=0x323af
    )
}

#[cfg(test)]
mod tests;
