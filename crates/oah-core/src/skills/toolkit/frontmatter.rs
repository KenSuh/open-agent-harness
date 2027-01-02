use super::super::inventory::strip;
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;

static KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([A-Za-z0-9_][A-Za-z0-9_.-]*)\s*:(?:\s+|$)(.*)$").unwrap());
static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9]+(?:-[a-z0-9]+)*$").unwrap());
static COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[ \t]+#").unwrap());
static COLON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r":(?:\s|$)").unwrap());
static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[-+]?(?:\.[0-9]+|[0-9]+(?:\.[0-9]*)?)(?:[eE][-+]?[0-9]+)?$").unwrap()
});

pub(super) struct Metadata {
    pub name: String,
    pub version: Option<String>,
    pub source: Option<String>,
    pub license: Option<String>,
}

pub(super) fn text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

pub(super) fn metadata(source: &str, path: &str) -> Result<Metadata, String> {
    let normalized = source
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut lines = normalized.split('\n');
    if lines.next().map(strip) != Some("---") {
        return Err(format!(
            "{path}: does not start with a '---' frontmatter block"
        ));
    }
    let mut front = Vec::new();
    loop {
        match lines.next() {
            Some(line) if strip(line) == "---" => break,
            Some(line) => front.push(line),
            None => {
                return Err(format!(
                    "{path}: the frontmatter block has no closing '---'"
                ));
            }
        }
    }
    if front
        .iter()
        .any(|line| line.as_bytes().get(indent(line)) == Some(&b'\t') && !strip(line).is_empty())
    {
        return Err(format!("{path}: frontmatter indentation must use spaces"));
    }
    let fields = mapping(&front, &mut 0, 0, path, 0)?;
    let mut problems = Vec::new();
    for key in ["name", "description"] {
        if fields
            .get(key)
            .and_then(Value::as_str)
            .is_none_or(|value| strip(value).is_empty())
        {
            problems.push(format!("{path}: frontmatter '{key}' must be a non-empty string; fix SKILL.md before retrying"));
        }
    }
    let name = fields
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if fields.get("name").is_some_and(Value::is_string) && (name.len() > 64 || !NAME.is_match(name))
    {
        problems.push(format!(
            "{path}: name must be 1–64 lowercase letters, digits or single hyphens; fix SKILL.md"
        ));
    }
    if !problems.is_empty() {
        return Err(problems.join("; "));
    }
    Ok(Metadata {
        name: name.into(),
        version: text(fields.get("version"))
            .or_else(|| text(fields.get("metadata")?.get("version"))),
        source: None,
        license: text(fields.get("license")),
    })
}

fn indent(line: &str) -> usize {
    line.bytes().take_while(|byte| *byte == b' ').count()
}

fn mapping(
    lines: &[&str],
    index: &mut usize,
    width: usize,
    path: &str,
    depth: u8,
) -> Result<Map<String, Value>, String> {
    if depth == 64 {
        return Err(format!("{path}: frontmatter exceeds 64 levels of nesting"));
    }
    let mut fields = Map::new();
    while let Some(&line) = lines.get(*index) {
        let clean = strip(line);
        if clean.is_empty() || clean.starts_with('#') {
            *index += 1;
            continue;
        }
        if indent(line) < width {
            break;
        }
        let at = format!("{path} line {}", *index + 1);
        if indent(line) > width {
            return Err(format!("{at}: unexpected indentation"));
        }
        let parts = KEY
            .captures(clean)
            .ok_or_else(|| format!("{at}: expected 'key: value'"))?;
        let key = &parts[1];
        if fields.contains_key(key) {
            return Err(format!("{at}: duplicate key '{key}'"));
        }
        let rest = strip(&parts[2]);
        let allow_colon = key == "description";
        *index += 1;
        let value = match rest {
            "|" | "|-" | "|+" | ">" | ">-" | ">+" => {
                Value::String(block(lines, index, width, rest))
            }
            "" => {
                let next = lines[*index..].iter().position(|line| {
                    let clean = strip(line);
                    !clean.is_empty() && !clean.starts_with('#')
                });
                match next
                    .map(|offset| *index + offset)
                    .filter(|&i| indent(lines[i]) > width)
                {
                    Some(child) => {
                        *index = child;
                        let child_width = indent(lines[child]);
                        let child_clean = strip(lines[child]);
                        if child_clean == "-" || child_clean.starts_with("- ") {
                            sequence(lines, index, child_width, path)?
                        } else if !allow_colon && KEY.is_match(child_clean) {
                            Value::Object(mapping(lines, index, child_width, path, depth + 1)?)
                        } else {
                            let folded = plain_multiline(lines, index, width, None);
                            scalar(&folded, &at, allow_colon)?
                        }
                    }
                    None => Value::String(String::new()),
                }
            }
            comment if comment.starts_with('#') => {
                let next = lines[*index..].iter().position(|line| {
                    let clean = strip(line);
                    !clean.is_empty() && !clean.starts_with('#')
                });
                match next
                    .map(|offset| *index + offset)
                    .filter(|&i| indent(lines[i]) > width)
                {
                    Some(child) => {
                        *index = child;
                        let child_width = indent(lines[child]);
                        let child_clean = strip(lines[child]);
                        if child_clean == "-" || child_clean.starts_with("- ") {
                            sequence(lines, index, child_width, path)?
                        } else if !allow_colon && KEY.is_match(child_clean) {
                            Value::Object(mapping(lines, index, child_width, path, depth + 1)?)
                        } else {
                            let folded = plain_multiline(lines, index, width, None);
                            scalar(&folded, &at, allow_colon)?
                        }
                    }
                    None => Value::Null,
                }
            }
            _ => {
                let has_continuation = !rest.starts_with(['"', '\''])
                    && has_indented_continuation(lines, *index, width);
                if has_continuation {
                    let folded = plain_multiline(lines, index, width, Some(rest));
                    scalar(&folded, &at, allow_colon)?
                } else {
                    scalar(rest, &at, allow_colon)?
                }
            }
        };
        fields.insert(key.into(), value);
    }
    Ok(fields)
}

fn strip_inline_comment(raw: &str) -> &str {
    strip(
        COMMENT
            .find(raw)
            .map_or(raw, |comment| &raw[..comment.start()]),
    )
}

fn has_indented_continuation(lines: &[&str], start: usize, parent_width: usize) -> bool {
    lines[start..]
        .iter()
        .find(|line| {
            let clean = strip(line);
            !clean.is_empty() && !clean.starts_with('#')
        })
        .is_some_and(|line| indent(line) > parent_width)
}

fn plain_multiline(
    lines: &[&str],
    index: &mut usize,
    parent_width: usize,
    first_line: Option<&str>,
) -> String {
    let mut parts: Vec<Option<&str>> = Vec::new();
    if let Some(first) = first_line {
        let trimmed = strip_inline_comment(first);
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            parts.push(Some(trimmed));
        }
    }
    let start = *index;
    let mut last_consumed = start;
    let mut cursor = start;
    while let Some(&line) = lines.get(cursor) {
        let clean = strip(line);
        if clean.is_empty() {
            cursor += 1;
            continue;
        }
        if indent(line) > parent_width {
            cursor += 1;
            last_consumed = cursor;
            continue;
        }
        break;
    }
    *index = last_consumed;
    for &line in &lines[start..last_consumed] {
        let clean = strip(line);
        if clean.is_empty() {
            parts.push(None);
        } else if clean.starts_with('#') {
            continue;
        } else {
            let stripped = strip_inline_comment(clean);
            if !stripped.is_empty() {
                parts.push(Some(stripped));
            }
        }
    }

    let mut out = String::new();
    let mut pending_blanks = 0usize;
    for part in parts {
        match part {
            None => {
                if !out.is_empty() {
                    pending_blanks += 1;
                }
            }
            Some(text) => {
                if !out.is_empty() {
                    if pending_blanks > 0 {
                        for _ in 0..pending_blanks {
                            out.push('\n');
                        }
                    } else {
                        out.push(' ');
                    }
                }
                pending_blanks = 0;
                out.push_str(text);
            }
        }
    }
    out
}

fn sequence(lines: &[&str], index: &mut usize, width: usize, path: &str) -> Result<Value, String> {
    let mut values = Vec::new();
    while let Some(&line) = lines.get(*index) {
        let clean = strip(line);
        if clean.is_empty() {
            *index += 1;
            continue;
        }
        if indent(line) < width {
            break;
        }
        let at = format!("{path} line {}", *index + 1);
        if indent(line) != width || !(clean == "-" || clean.starts_with("- ")) {
            return Err(format!("{at}: expected '- item'"));
        }
        values.push(scalar(&clean[1..], &at, false)?);
        *index += 1;
    }
    Ok(Value::Array(values))
}

fn block(lines: &[&str], index: &mut usize, parent: usize, style: &str) -> String {
    let start = *index;
    while lines
        .get(*index)
        .is_some_and(|line| strip(line).is_empty() || indent(line) > parent)
    {
        *index += 1;
    }
    let mut lines = &lines[start..*index];
    while lines.last().is_some_and(|line| strip(line).is_empty()) {
        lines = &lines[..lines.len() - 1];
    }
    let width = lines
        .iter()
        .filter(|line| !strip(line).is_empty())
        .map(|line| indent(line))
        .min()
        .unwrap_or(0);
    let mut value = String::new();
    let mut previous_blank = true;
    for (i, line) in lines.iter().enumerate() {
        let blank = strip(line).is_empty();
        if style.starts_with('|') {
            if i > 0 {
                value.push('\n');
            }
        } else if blank {
            value.push('\n');
        } else if !previous_blank {
            value.push(' ');
        }
        if !blank {
            value.push_str(&line[width..]);
        }
        previous_blank = blank;
    }
    if !style.ends_with('-') {
        value.push('\n');
    }
    value
}

fn scalar(raw: &str, at: &str, allow_unquoted_colon: bool) -> Result<Value, String> {
    let raw = strip(raw);
    if raw.starts_with('"') {
        if raw.len() < 2 || !raw.ends_with('"') {
            return Err(format!("{at}: unterminated double-quoted value"));
        }
        return serde_json::from_str::<String>(raw)
            .map(Value::String)
            .map_err(|_| format!("{at}: unreadable double-quoted value"));
    }
    if let Some(quoted) = raw.strip_prefix('\'') {
        return quoted
            .strip_suffix('\'')
            .map(|inner| Value::String(inner.replace("''", "'")))
            .ok_or_else(|| format!("{at}: unterminated single-quoted value"));
    }
    let raw = strip(
        COMMENT
            .find(raw)
            .map_or(raw, |comment| &raw[..comment.start()]),
    );
    if raw.starts_with('#') || matches!(raw, "null" | "Null" | "NULL" | "~") {
        return Ok(Value::Null);
    }
    if raw.starts_with(|ch| "[{&*!?%@`|>".contains(ch))
        || (!allow_unquoted_colon && COLON.is_match(raw))
    {
        return Err(format!(
            "{at}: unsupported YAML value; use a quoted string or supported block"
        ));
    }
    match raw {
        "true" | "True" | "TRUE" => return Ok(Value::Bool(true)),
        "false" | "False" | "FALSE" => return Ok(Value::Bool(false)),
        _ => (),
    }
    for (prefix, radix) in [("0o", 8), ("0x", 16)] {
        if let Some(number) = raw
            .strip_prefix(prefix)
            .and_then(|digits| u64::from_str_radix(digits, radix).ok())
        {
            return Ok(number.into());
        }
    }
    if NUMBER.is_match(raw) {
        if let Ok(number) = raw.parse::<i64>() {
            return Ok(number.into());
        }
        if let Ok(number) = raw.parse::<f64>() {
            return Ok(number.into());
        }
    }
    Ok(Value::String(raw.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_indented_plain_multiline_description_after_empty_key() {
        let doc = "\
---
name: vercel-composition-patterns
description:
  React composition patterns that scale. Use when refactoring components
  with boolean prop proliferation into compound components.
license: MIT
metadata:
  version: 1.0.0
---
# Body
";
        let meta = metadata(doc, "vercel-composition-patterns/SKILL.md").unwrap();
        assert_eq!(meta.name, "vercel-composition-patterns");
        assert_eq!(meta.license.as_deref(), Some("MIT"));
        assert_eq!(meta.version.as_deref(), Some("1.0.0"));
    }

    #[test]
    fn accepts_indented_plain_multiline_description_starting_on_same_line() {
        let doc = "\
---
name: vercel-react-native-skills
description: React Native and Expo best practices
  for building performant mobile apps.
---
";
        let meta = metadata(doc, "vercel-react-native-skills/SKILL.md").unwrap();
        assert_eq!(meta.name, "vercel-react-native-skills");
    }

    #[test]
    fn accepts_unquoted_colon_inside_description() {
        let doc = "\
---
name: cinematic-video-prompt
description: Generate cinematic video prompts. Use when: user asks for Sora, Veo, or Runway prompts.
---
";
        let meta = metadata(doc, "cinematic-video-prompt/SKILL.md").unwrap();
        assert_eq!(meta.name, "cinematic-video-prompt");
    }

    #[test]
    fn still_rejects_unsafe_yaml_constructs_and_nested_colon_in_other_fields() {
        let flow = "---\nname: bad-skill\ndescription: [a, b]\n---\n";
        assert!(metadata(flow, "bad/SKILL.md").is_err());

        let alias = "---\nname: bad-skill\ndescription: *anchor\n---\n";
        assert!(metadata(alias, "bad/SKILL.md").is_err());

        let colon_in_license = "---\nname: bad-skill\ndescription: ok\nlicense: foo: bar\n---\n";
        assert!(metadata(colon_in_license, "bad/SKILL.md").is_err());

        let multiline_colon_in_license =
            "---\nname: bad-skill\ndescription: ok\nlicense: foo: bar\n  baz\n---\n";
        assert!(metadata(multiline_colon_in_license, "bad/SKILL.md").is_err());
    }

    #[test]
    fn handles_comments_inside_nested_mappings_and_multiline_descriptions() {
        let doc = "\
---
name: commented-skill
description: # header comment
  First line of description # trailing comment
  # middle comment line
  second line of description.
metadata:
  # nested mapping comment
  version: 2.3.4
---
";
        let meta = metadata(doc, "commented-skill/SKILL.md").unwrap();
        assert_eq!(meta.name, "commented-skill");
        assert_eq!(meta.version.as_deref(), Some("2.3.4"));
    }
}
