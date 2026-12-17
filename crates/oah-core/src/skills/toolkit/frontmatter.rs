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
        let rest = &parts[2];
        *index += 1;
        let value = match rest {
            "|" | "|-" | "|+" | ">" | ">-" | ">+" => {
                Value::String(block(lines, index, width, rest))
            }
            "" => {
                let next = lines[*index..]
                    .iter()
                    .position(|line| !strip(line).is_empty());
                match next
                    .map(|offset| *index + offset)
                    .filter(|&i| indent(lines[i]) > width)
                {
                    Some(child) => {
                        *index = child;
                        let child_width = indent(lines[child]);
                        if lines[child].trim_start().starts_with("- ") {
                            sequence(lines, index, child_width, path)?
                        } else {
                            Value::Object(mapping(lines, index, child_width, path, depth + 1)?)
                        }
                    }
                    None => Value::String(String::new()),
                }
            }
            _ => scalar(rest, &at)?,
        };
        fields.insert(key.into(), value);
    }
    Ok(fields)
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
        values.push(scalar(&clean[1..], &at)?);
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

fn scalar(raw: &str, at: &str) -> Result<Value, String> {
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
    if raw.starts_with(|ch| "[{&*!?%@`|>".contains(ch)) || COLON.is_match(raw) {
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
