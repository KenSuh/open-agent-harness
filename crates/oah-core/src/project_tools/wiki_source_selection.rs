use std::collections::HashSet;
use std::fmt::Write;

use regex::Regex;

use super::wiki_source_rules::{MAX_EXCLUDES, valid_glob, valid_wiki_dir};

pub(super) fn wiki_dir(raw: &str) -> Option<String> {
    if raw.trim().is_empty() || raw.starts_with(['/', '\\']) {
        return None;
    }
    let normalized = raw.replace('\\', "/");
    let dir = normalized.trim_end_matches('/');
    valid_wiki_dir(dir).then(|| dir.to_owned())
}

#[derive(Debug)]
pub(super) struct Exclusions {
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "Committed snapshot evidence records these globs")
    )]
    pub(super) globs: Vec<String>,
    patterns: Vec<Vec<Component>>,
}

#[derive(Debug)]
pub(super) enum Component {
    AnyDepth,
    Literal(String),
    Name(Regex),
}

impl Exclusions {
    pub(super) fn new(globs: &[String]) -> Result<Self, ()> {
        let mut seen = HashSet::new();
        let mut normal = Vec::new();
        let mut patterns = Vec::new();
        for raw in globs.iter().filter(|raw| !raw.is_empty()) {
            if !valid_glob(raw) {
                return Err(());
            }
            let glob = raw.strip_suffix('/').unwrap_or(raw);
            if seen.insert(glob) {
                if normal.len() == MAX_EXCLUDES {
                    return Err(());
                }
                normal.push(glob.to_owned());
                patterns.push(glob.split('/').map(compile).collect::<Result<_, _>>()?);
            }
        }
        Ok(Self {
            globs: normal,
            patterns,
        })
    }

    pub(super) fn matches(&self, parts: &[&str]) -> bool {
        self.patterns.iter().any(|pattern| matches(pattern, parts))
    }
}

fn matches(pattern: &[Component], parts: &[&str]) -> bool {
    let mut reached = vec![false; pattern.len() + 1];
    let mut next = reached.clone();
    reached[0] = true;
    spread(pattern, &mut reached);
    for part in parts {
        next.fill(false);
        for (index, component) in pattern.iter().enumerate().filter(|(i, _)| reached[*i]) {
            match component {
                Component::AnyDepth => next[index] = true,
                Component::Literal(name) if name == part => next[index + 1] = true,
                Component::Name(name) if name.is_match(part) => next[index + 1] = true,
                Component::Literal(_) | Component::Name(_) => {}
            }
        }
        spread(pattern, &mut next);
        if next[pattern.len()] {
            return true;
        }
        if !next.contains(&true) {
            return false;
        }
        std::mem::swap(&mut reached, &mut next);
    }
    false
}

fn spread(pattern: &[Component], reached: &mut [bool]) {
    for (index, component) in pattern.iter().enumerate() {
        if reached[index] && matches!(component, Component::AnyDepth) {
            reached[index + 1] = true;
        }
    }
}

pub(super) fn compile(pattern: &str) -> Result<Component, ()> {
    if pattern == "**" {
        return Ok(Component::AnyDepth);
    }
    if !pattern.contains(['*', '?', '[']) {
        return Ok(Component::Literal(pattern.to_owned()));
    }
    let mut regex = String::from(r"(?s)\A");
    let mut chars = pattern.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '*' => {
                regex.push_str(".*");
                while chars.next_if_eq(&'*').is_some() {}
            }
            '?' => regex.push('.'),
            '[' => {
                let mut look = chars.clone();
                let negated = look.next_if_eq(&'!').is_some();
                let mut members: Vec<_> = look.next_if_eq(&']').into_iter().collect();
                members.extend(look.by_ref().take_while(|&c| c != ']'));
                let consumed = members.len() + usize::from(negated);
                if consumed < chars.clone().count() {
                    render_class(&mut regex, &members, negated);
                    chars = look;
                } else {
                    regex.push_str(r"\[");
                }
            }
            literal => write!(&mut regex, r"\x{{{:x}}}", literal as u32).unwrap(),
        }
    }
    regex.push_str(r"\z");
    Regex::new(&regex).map(Component::Name).map_err(|_| ())
}

// fnmatchcase uses a hyphen as a range only between two endpoints and drops reversed ranges.
fn render_class(regex: &mut String, members: &[char], negated: bool) {
    let mut chunks = Vec::new();
    let mut start = 0;
    let mut search = 1;
    while let Some(offset) = members
        .get(search..)
        .and_then(|rest| rest.iter().position(|&c| c == '-'))
    {
        let end = search + offset;
        if end + 1 == members.len() {
            break;
        }
        chunks.push(members[start..end].to_vec());
        start = end + 1;
        search = end + 3;
    }
    chunks.push(members[start..].to_vec());
    for index in (1..chunks.len()).rev() {
        if chunks[index - 1].last() > chunks[index].first() {
            let reversed = chunks.remove(index);
            chunks[index - 1].pop();
            chunks[index - 1].extend(&reversed[1..]);
        }
    }
    if chunks.iter().all(Vec::is_empty) {
        regex.push_str(if negated { "." } else { r"\x00" });
        return;
    }
    regex.push('[');
    if negated {
        regex.push('^');
    }
    for (index, range) in chunks.iter().enumerate() {
        if index != 0 {
            regex.push('-');
        }
        for &member in range {
            write!(regex, r"\x{{{:x}}}", member as u32).unwrap();
        }
    }
    regex.push(']');
}
