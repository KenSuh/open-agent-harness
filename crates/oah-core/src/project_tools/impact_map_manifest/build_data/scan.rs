use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

use super::super::desktop::query::{gates::classify_command, rows::needles};
use super::super::{CONTENT_LIMIT, Error, Gate, MAX_PATH_BYTES};
use crate::project_tools::runner::QueryBinding;

type Rows<'a, Row> = BTreeMap<&'a str, Vec<Row>>;
pub(in crate::project_tools::impact_map_manifest) type Lexical<'a> =
    Rows<'a, (&'a str, usize, &'a str)>;
type Db<'a> = Rows<'a, (&'a str, usize)>;

static TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{L}\p{N}_.\-/\\+@~]+").expect("Impact token pattern"));
static IDENTIFIER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\p{L}\p{Nl}\p{No}_][\p{L}\p{N}_]*").expect("Impact identifier pattern")
});

pub(in crate::project_tools::impact_map_manifest) struct LexicalScan<'a, 'n> {
    needles: &'n BTreeSet<&'a str>,
    literal: Option<Regex>,
    flag_bytes: usize,
}

impl<'a, 'n> LexicalScan<'a, 'n> {
    pub(in crate::project_tools::impact_map_manifest) fn new(
        needles: &'n BTreeSet<&'a str>,
    ) -> Self {
        Self {
            needles,
            literal: None,
            flag_bytes: 4 * CONTENT_LIMIT,
        }
    }

    pub(in crate::project_tools::impact_map_manifest) fn line(
        &mut self,
        gate: &Gate<'_>,
        (path, kind): (&'a str, &str),
        (line, text): (usize, &str),
        lexical: &mut Lexical<'a>,
        room: &mut usize,
    ) -> Result<(), Error> {
        let matches = find_needles(text, self.needles);
        if literal_match(text, &matches, self.needles, &mut self.literal)? {
            let strong = matches!(kind, "workflow" | "manifest" | "config");
            for needle in matches {
                gate.remaining()?;
                spend(&mut self.flag_bytes, text.len())?;
                let flag = flag(text, needle, strong);
                spend(room, path.len() + needle.len() + 96)?;
                lexical.entry(needle).or_default().push((path, line, flag));
            }
        }
        Ok(())
    }
}

pub(super) fn scan<'a>(
    gate: &Gate<'_>,
    files: &BTreeMap<&'a str, &str>,
    contents: &BTreeMap<&'a str, String>,
    graph: &'a Value,
    prior: Option<&'a Value>,
    reusable: &BTreeSet<&str>,
    minimum: usize,
) -> Result<(Lexical<'a>, Db<'a>), Error> {
    let needles = needle_set(files.keys().copied(), minimum, gate)?;
    let names = db_names(graph, minimum);
    let mut lexical = None;
    let mut db = None;
    let mut room = CONTENT_LIMIT;
    if let Some(old) = prior {
        if let Some(old_files) = old["files"].as_object()
            && needle_set(old_files.keys().map(String::as_str), minimum, gate)? == needles
        {
            lexical = carry(&old["hits"], reusable, &needles, gate, &mut room)?;
        }
        if db_names(&old["db"], minimum) == names {
            db = carry(&old["db_hits"], reusable, &names, gate, &mut room)?;
        }
    }
    let carry_lexical = lexical.is_some();
    let carry_db = db.is_some();
    let mut lexical = lexical.unwrap_or_default();
    let mut db = db.unwrap_or_default();
    let mut scanner = LexicalScan::new(&needles);
    for (&path, text) in contents {
        gate.remaining()?;
        let unchanged = reusable.contains(path);
        let lexical_needed = !(needles.is_empty() || carry_lexical && unchanged);
        let db_needed = !(names.is_empty() || carry_db && unchanged);
        if !lexical_needed && !db_needed {
            continue;
        }
        let kind = files[path];
        for (index, text) in text.split_terminator('\n').enumerate() {
            gate.remaining()?;
            let text = text.trim_end_matches('\r');
            let line = index + 1;
            if lexical_needed {
                scanner.line(gate, (path, kind), (line, text), &mut lexical, &mut room)?;
            }
            if db_needed {
                let found: BTreeSet<_> = IDENTIFIER
                    .find_iter(text)
                    .filter_map(|word| names.get(word.as_str().to_lowercase().as_str()).copied())
                    .collect();
                for name in found {
                    spend(&mut room, path.len() + name.len() + 96)?;
                    db.entry(name).or_default().push((path, line));
                }
            }
        }
    }
    finish(&mut lexical, gate)?;
    finish(&mut db, gate)?;
    Ok((lexical, db))
}

fn needle_set<'a>(
    paths: impl Iterator<Item = &'a str>,
    minimum: usize,
    gate: &Gate<'_>,
) -> Result<BTreeSet<&'a str>, Error> {
    let mut set = BTreeSet::new();
    for path in paths {
        gate.remaining()?;
        set.extend(needles(path, minimum).into_iter().map(|(needle, _)| needle));
    }
    Ok(set)
}

fn db_names(graph: &Value, minimum: usize) -> BTreeSet<&str> {
    graph["entities"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(id, _)| id.starts_with("db_table:") || id.starts_with("db_routine:"))
        .filter_map(|(_, entity)| entity["name"].as_str())
        .filter(|name| name.chars().count() >= minimum)
        .collect()
}

fn find_needles<'a>(text: &str, needles: &BTreeSet<&'a str>) -> BTreeSet<&'a str> {
    let mut found = BTreeSet::new();
    for matched in TOKEN.find_iter(text) {
        let token = matched.as_str().trim_end_matches(['.', '-']);
        let normalized;
        let token = if token.contains('\\') {
            normalized = token.replace('\\', "/");
            &normalized
        } else {
            token
        };
        let suffixes = token.match_indices('/').map(|(i, _)| &token[i + 1..]);
        for candidate in std::iter::once(token)
            .chain(suffixes)
            .chain(token.split(['/', '.']))
        {
            if candidate.len() <= MAX_PATH_BYTES
                && let Some(&needle) = needles.get(candidate)
            {
                found.insert(needle);
            }
        }
    }
    found
}

fn literal_match(
    text: &str,
    matches: &BTreeSet<&str>,
    needles: &BTreeSet<&str>,
    fallback: &mut Option<Regex>,
) -> Result<bool, Error> {
    if matches.is_empty() || !text.contains('\\') {
        return Ok(!matches.is_empty());
    }
    if matches.len() == 1 && matches.first().is_some_and(|needle| text.contains(needle)) {
        return Ok(true);
    }
    if fallback.is_none() {
        let pattern = needles
            .iter()
            .map(|needle| regex::escape(needle))
            .collect::<Vec<_>>()
            .join("|");
        *fallback = Some(Regex::new(&pattern).map_err(|_| Error::Limit)?);
    }
    Ok(fallback
        .as_ref()
        .expect("compiled literal prefilter")
        .is_match(text))
}

fn flag(text: &str, needle: &str, strong: bool) -> &'static str {
    if strong {
        match classify_command(text, needle) {
            Some(QueryBinding::Pin) => return "pin",
            Some(QueryBinding::Exec) => return "exec",
            _ => {}
        }
    }
    if text.as_bytes().windows(2).enumerate().any(|(at, pair)| {
        pair == b"[["
            && text[at + 2..]
                .strip_prefix(needle)
                .is_some_and(|tail| tail.starts_with("]]") || tail.starts_with(['|', '#']))
    }) {
        "wikilink"
    } else {
        ""
    }
}

fn carry<'a, R: Deserialize<'a>>(
    section: &'a Value,
    reusable: &BTreeSet<&str>,
    keys: &BTreeSet<&str>,
    gate: &Gate<'_>,
    room: &mut usize,
) -> Result<Option<Rows<'a, R>>, Error> {
    let Some(section) = section.as_object() else {
        return Ok(None);
    };
    let mut rows: Rows<'_, R> = BTreeMap::new();
    let mut remaining = *room;
    for (key, values) in section {
        gate.remaining()?;
        if !keys.contains(key.as_str()) {
            continue;
        }
        let Some(values) = values.as_array() else {
            return Ok(None);
        };
        for value in values {
            gate.remaining()?;
            let Some(path) = value[0].as_str() else {
                return Ok(None);
            };
            if reusable.contains(path) {
                let Ok(row) = R::deserialize(value) else {
                    return Ok(None);
                };
                spend(&mut remaining, path.len() + key.len() + 96)?;
                rows.entry(key).or_default().push(row);
            }
        }
    }
    *room = remaining;
    Ok(Some(rows))
}

fn spend(room: &mut usize, bytes: usize) -> Result<(), Error> {
    *room = room.checked_sub(bytes).ok_or(Error::Limit)?;
    Ok(())
}

fn finish<R: Ord>(rows: &mut Rows<'_, R>, gate: &Gate<'_>) -> Result<(), Error> {
    for values in rows.values_mut() {
        gate.remaining()?;
        values.sort_unstable();
        values.dedup();
    }
    Ok(())
}
