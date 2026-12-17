use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

use super::markdown::strip_eol;
use crate::intent::{python_repr, python_space};

static KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([A-Za-z_][\p{L}\p{N}_.-]*)[ \t]*:(?:[ \t]+(.*))?$").unwrap());
static ITEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[ \t]*-(?:[ \t]+(.*))?$").unwrap());

pub(crate) enum Field {
    Scalar(String),
    List(Vec<String>),
}

impl Field {
    pub fn text(&self) -> Option<String> {
        match self {
            Self::Scalar(text) if !text.is_empty() => Some(text.clone()),
            Self::List(items) if !items.is_empty() => Some(format!(
                "[{}]",
                items
                    .iter()
                    .map(|item| python_repr(item))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
            _ => None,
        }
    }

    pub fn has_source(&self) -> bool {
        match self {
            Self::Scalar(text) => !text.trim_matches(python_space).is_empty(),
            Self::List(items) => items
                .iter()
                .any(|item| !item.trim_matches(python_space).is_empty()),
        }
    }
}

pub(super) fn frontmatter_end(lines: &[&str]) -> Option<usize> {
    if strip_eol(lines.first()?)
        .trim_start_matches('\u{feff}')
        .trim_end_matches(python_space)
        != "---"
    {
        return None;
    }
    lines.iter().enumerate().skip(1).find_map(|(index, line)| {
        matches!(
            strip_eol(line).trim_end_matches(python_space),
            "---" | "..."
        )
        .then_some(index)
    })
}

pub(crate) fn render_title_date(template: &str, title: &str, today: &str) -> String {
    let lines: Vec<_> = template.split('\n').collect();
    let text = match frontmatter_end(&lines) {
        Some(end) => {
            let quoted = serde_json::to_string(title).expect("a string is JSON-serializable");
            let mut head = lines[..=end].join("\n");
            for form in ["\"{{title}}\"", "'{{title}}'", "{{title}}"] {
                head = head.replace(form, &quoted);
            }
            let body = lines[end + 1..].join("\n").replace("{{title}}", title);
            format!("{head}\n{body}")
        }
        None => template.replace("{{title}}", title),
    };
    text.replace("{{date}}", today)
}

pub(super) fn set_list(text: &str, key: &str, values: &[&str]) -> String {
    let mut lines: Vec<_> = text.split('\n').collect();
    let Some(close) = frontmatter_end(&lines) else {
        return text.to_owned();
    };
    let eol = if lines[0].ends_with('\r') { "\r" } else { "" };
    let entries = values
        .iter()
        .map(|value| serde_json::to_string(value).expect("a string is JSON-serializable"))
        .collect::<Vec<_>>()
        .join(", ");
    let rendered = format!("{key}: [{entries}]{eol}");
    let start = (1..close).find(|&index| {
        KEY.captures(strip_eol(lines[index]))
            .is_some_and(|matched| &matched[1] == key)
    });
    let range = if let Some(start) = start {
        let end = (start + 1..close)
            .find(|&index| !lines[index].starts_with([' ', '\t', '-']))
            .unwrap_or(close);
        start..end
    } else {
        close..close
    };
    lines.splice(range, [&*rendered]);
    lines.join("\n")
}

fn scalar(value: &str) -> String {
    let value = value.trim_matches(python_space);
    if value.starts_with('"') {
        return serde_json::from_str(value).unwrap_or_else(|_| value.trim_matches('"').to_owned());
    }
    if value.starts_with('\'') && value.ends_with('\'') && value.len() >= 2 {
        return value[1..value.len() - 1].replace("''", "'");
    }
    let comment = value.find(" #").into_iter().chain(value.find("\t#")).min();
    value[..comment.unwrap_or(value.len())]
        .trim_matches(python_space)
        .to_owned()
}

fn flow_list(value: &str) -> Vec<String> {
    let inner = &value[1..value.len() - 1];
    let mut items = Vec::new();
    let mut start = 0;
    let mut quote = None;
    for (at, ch) in inner.char_indices().chain([(inner.len(), ',')]) {
        if at == inner.len() || quote.is_none() && ch == ',' {
            let item = &inner[start..at];
            if !item.trim_matches(python_space).is_empty() {
                items.push(scalar(item));
            }
            start = at + 1;
        } else if let Some(opening) = quote {
            if ch == opening {
                quote = None;
            }
        } else if matches!(ch, '"' | '\'') {
            quote = Some(ch);
        }
    }
    items
}

pub(crate) fn parse_frontmatter(text: &str) -> Option<HashMap<&str, Field>> {
    let lines: Vec<_> = text.split('\n').collect();
    let end = frontmatter_end(&lines)?;
    let mut fields = HashMap::new();
    let mut key = None;
    for line in &lines[1..end] {
        let line = strip_eol(line);
        let trimmed = line.trim_start_matches(python_space);
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(item) = ITEM.captures(line)
            && let Some(field) = key.and_then(|key| fields.get_mut(key))
        {
            let value = || scalar(item.get(1).map_or("", |m| m.as_str()));
            match field {
                Field::Scalar(text) if text.is_empty() => {
                    *field = Field::List(vec![value()]);
                    continue;
                }
                Field::List(items) => {
                    items.push(value());
                    continue;
                }
                Field::Scalar(_) => {}
            }
        }
        if line.starts_with([' ', '\t']) {
            continue;
        }
        let matched = KEY.captures(line)?;
        let name = matched.get(1)?.as_str();
        let value = matched
            .get(2)
            .map_or("", |m| m.as_str().trim_matches(python_space));
        let field = if value.starts_with('[') && value.ends_with(']') {
            Field::List(flow_list(value))
        } else {
            Field::Scalar(scalar(value))
        };
        fields.insert(name, field);
        key = Some(name);
    }
    Some(fields)
}
