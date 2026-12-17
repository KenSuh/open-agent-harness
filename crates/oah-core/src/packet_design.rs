use std::ops::Range;

use crate::intent::{BEGIN, END, Problem, normalize_newlines, python_repr, python_space};

const HEADING: &str = "## Design";
const MARKER: &str = "<!-- The product design this task implements; oah packet design <task> rewrites this section. -->";
const KEYS: [&str; 4] = ["design", "project uid", "revision", "digest"];

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PacketDesign {
    pub project: String,
    pub uid: String,
    pub design: String,
    pub revision: u32,
    pub digest: String,
}

impl PacketDesign {
    pub fn line(&self) -> String {
        format!(
            "DESIGN {}/{}@r{} {}",
            self.project, self.design, self.revision, self.digest
        )
    }
}

pub fn parse_section(text: &str) -> Result<Option<PacketDesign>, Problem> {
    let normalized = normalize_newlines(text);
    let lines: Vec<_> = normalized.split('\n').collect();
    let (first, count) = section_span(&lines);
    let Some(span) = first else {
        return Ok(None);
    };
    let body = &lines[span.start + 1..span.end];
    let first_line = span.start + 2;
    let mut issues = Vec::new();
    if count > 1 {
        issues.push(format!("{HEADING} appears {count} times; keep one"));
    }
    let mut fields = [None; KEYS.len()];
    for (offset, raw) in body.iter().enumerate() {
        let line = raw.trim_matches(python_space);
        if line.is_empty()
            || line
                .strip_prefix("<!--")
                .is_some_and(|body| body.ends_with("-->"))
        {
            continue;
        }
        if let Some((key, value)) = field(line) {
            if fields[key].is_some() {
                issues.push(format!("{} appears more than once", KEYS[key]));
            } else {
                fields[key] = Some(value);
            }
        } else {
            issues.push(format!(
                "line {} is not one of the bullets design:, project uid:, revision:, digest:",
                first_line + offset
            ));
        }
    }
    for (key, value) in KEYS.iter().zip(fields) {
        if value.is_none() {
            issues.push(format!("the {key} bullet is missing"));
        }
    }

    let [name, uid, revision, digest] = fields;
    let name_parts = name.and_then(design_ids);
    let uid_hex = uid.filter(|value| is_lower_hex(value, 32));
    let revision_number = revision.and_then(parse_revision);
    let digest_hex = digest.filter(|value| is_digest(value));
    if let Some(value) = name.filter(|_| name_parts.is_none()) {
        issues.push(format!(
            "design {} is not <project>/<design> with valid IDs",
            python_repr(value)
        ));
    }
    if uid.is_some() && uid_hex.is_none() {
        issues.push("project uid is not 32 hex characters".into());
    }
    if let Some(value) = revision.filter(|_| revision_number.is_none()) {
        issues.push(format!(
            "revision {} is not a whole number from 1",
            python_repr(value)
        ));
    }
    if digest.is_some() && digest_hex.is_none() {
        issues.push("digest is not sha256:<64 hex>".into());
    }

    if let (Some((project, design)), Some(uid), Some(revision), Some(digest)) =
        (name_parts, uid_hex, revision_number, digest_hex)
        && issues.is_empty()
    {
        return Ok(Some(PacketDesign {
            project: project.into(),
            uid: uid.into(),
            design: design.into(),
            revision,
            digest: digest.into(),
        }));
    }
    Err(Problem {
        code: "OAH_DESIGN_SECTION_INVALID",
        level: "error",
        message: format!(
            "the packet's {HEADING} section is invalid: {}. Rewrite it with oah packet design \
             <task>, or remove it to keep the task without a design",
            issues.join("; ")
        ),
    })
}

pub(crate) fn replace_section(mut text: String, design: &PacketDesign) -> String {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut section = format!(
        "{HEADING}{eol}{MARKER}{eol}- design: {}/{}{eol}- project uid: {}{eol}- revision: {}{eol}- digest: {}",
        design.project, design.design, design.uid, design.revision, design.digest
    );

    let lines = lines_with_endings(&text);
    let plain: Vec<_> = lines
        .iter()
        .map(|line| line.trim_end_matches(['\r', '\n']))
        .collect();
    if let (Some(span), _) = section_span(&plain) {
        let mut last = span.end;
        while last > span.start + 1 && plain[last - 1].trim_matches(python_space).is_empty() {
            last -= 1;
        }
        let ending = &lines[last - 1][plain[last - 1].len()..];
        section.push_str(if ending.is_empty() { eol } else { ending });
        let start: usize = lines[..span.start].iter().map(|line| line.len()).sum();
        let length: usize = lines[span.start..last].iter().map(|line| line.len()).sum();
        text.replace_range(start..start + length, &section);
    } else {
        if !text.is_empty() && !text.ends_with(['\r', '\n']) {
            text.push_str(eol);
        }
        let has_separator = text
            .strip_suffix(eol)
            .is_some_and(|prefix| prefix.ends_with(eol));
        if !text.trim_matches(python_space).is_empty() && !has_separator {
            text.push_str(eol);
        }
        section.push_str(eol);
        text.push_str(&section);
    }
    text
}

fn lines_with_endings(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (index, ending) in text.match_indices([
        '\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}',
    ]) {
        if ending == "\r" && text.as_bytes().get(index + 1) == Some(&b'\n') {
            continue;
        }
        let end = index + ending.len();
        lines.push(&text[start..end]);
        start = end;
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

fn section_span(lines: &[&str]) -> (Option<Range<usize>>, usize) {
    let mut inside_intent = false;
    let mut first = None;
    let mut count = 0;
    for (index, &line) in lines.iter().enumerate() {
        match line {
            BEGIN => inside_intent = true,
            END => inside_intent = false,
            _ if !inside_intent && line.trim_end_matches(python_space) == HEADING => {
                let start = index + 1;
                let end = lines[start..]
                    .iter()
                    .position(|line| section_boundary(line))
                    .map_or(lines.len(), |offset| start + offset);
                if has_structured_binding(&lines[start..end]) {
                    first.get_or_insert(index..end);
                    count += 1;
                }
            }
            _ => {}
        }
    }
    (first, count)
}

fn section_boundary(line: &str) -> bool {
    line.starts_with("## ") || line.starts_with("# ") || matches!(line, BEGIN | END)
}

fn has_structured_binding(body: &[&str]) -> bool {
    let mut fields = [None; KEYS.len()];
    for raw in body {
        let line = raw.trim_matches(python_space);
        if line == MARKER {
            return true;
        }
        if let Some((key, value)) = field(line) {
            fields[key] = Some(value);
        }
    }
    let [Some(name), Some(uid), Some(revision), Some(digest)] = fields else {
        return false;
    };
    design_ids(name).is_some()
        && is_lower_hex(uid, 32)
        && parse_revision(revision).is_some()
        && is_digest(digest)
}

fn field(line: &str) -> Option<(usize, &str)> {
    let (key, value) = line.strip_prefix("- ")?.split_once(':')?;
    let index = KEYS.iter().position(|&name| name == key)?;
    Some((index, value.trim_matches(python_space)))
}

fn design_ids(name: &str) -> Option<(&str, &str)> {
    let (project, design) = name.split_once('/')?;
    (is_design_id(project) && is_design_id(design)).then_some((project, design))
}

fn is_design_id(value: &str) -> bool {
    value.len() <= 40
        && value.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
        && !matches!(value, "con" | "prn" | "aux" | "nul")
        && !matches!(
            value.as_bytes(),
            [b'c', b'o', b'm', b'1'..=b'9'] | [b'l', b'p', b't', b'1'..=b'9']
        )
}

fn parse_revision(value: &str) -> Option<u32> {
    let bytes = value.as_bytes();
    if bytes.len() > 9
        || !matches!(bytes.first(), Some(b'1'..=b'9'))
        || !bytes.iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    value.parse().ok()
}

fn is_digest(value: &str) -> bool {
    value
        .strip_prefix("sha256:")
        .is_some_and(|hex| is_lower_hex(hex, 64))
}

fn is_lower_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
