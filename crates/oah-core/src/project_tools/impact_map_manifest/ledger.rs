use std::collections::BTreeMap;

use crate::fsx::skill_publish::{EntryKind, EntryType, Folder};

use super::super::wiki_source_selection::{Component, compile};
use super::{
    Budget, CONTENT_LIMIT, EXCLUDED, Error, MAX_PATH_BYTES, MAX_PATH_DEPTH, file_key, input_error,
};

const MAX_PATTERNS: usize = 256;

pub(super) fn read(
    root: &Folder,
    patterns: &[String],
    budget: &mut Budget<'_>,
) -> Result<BTreeMap<String, String>, Error> {
    let mut found = BTreeMap::new();
    for selectors in selectors(patterns)? {
        walk(root, "", &selectors, budget, &mut found, 0)?;
    }
    Ok(found)
}

pub(super) fn selectors(patterns: &[String]) -> Result<Vec<Vec<Component>>, Error> {
    if patterns.len() > MAX_PATTERNS {
        return Err(Error::Limit);
    }
    patterns
        .iter()
        .map(|pattern| {
            let pattern = pattern.strip_prefix("./").unwrap_or(pattern);
            let parts = pattern.split('/').collect::<Vec<_>>();
            if pattern.len() > MAX_PATH_BYTES || parts.len() > MAX_PATH_DEPTH {
                return Err(Error::Limit);
            }
            if parts.iter().any(|part| {
                part.is_empty() || *part == "." || *part == ".." || part.contains(['\\', ':', '\0'])
            }) || parts.last() == Some(&"**")
            {
                return Err(Error::Config);
            }
            parts
                .iter()
                .map(|part| {
                    if part.contains(['*', '?', '[']) {
                        compile(&fold(part)).map_err(|()| Error::Config)
                    } else {
                        Ok(Component::Literal((*part).to_owned()))
                    }
                })
                .collect()
        })
        .collect()
}

pub(super) fn matches(selectors: &[Component], path: &str) -> bool {
    let parts: Vec<_> = path.split('/').map(fold).collect();
    let mut ends = vec![false; parts.len() + 1];
    ends[0] = true;
    for selector in selectors {
        if matches!(selector, Component::AnyDepth) {
            for end in 1..ends.len() {
                ends[end] |= ends[end - 1];
            }
            continue;
        }
        for (index, part) in parts.iter().enumerate().rev() {
            ends[index + 1] = ends[index]
                && match selector {
                    Component::Literal(literal) => *part == fold(literal),
                    Component::Name(regex) => regex.is_match(part),
                    Component::AnyDepth => unreachable!(),
                };
        }
        ends[0] = false;
    }
    ends[parts.len()]
}

fn fold(text: &str) -> String {
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text.to_owned()
    }
}

fn walk(
    dir: &Folder,
    prefix: &str,
    selectors: &[Component],
    budget: &mut Budget<'_>,
    found: &mut BTreeMap<String, String>,
    depth: usize,
) -> Result<(), Error> {
    budget.visit(1)?;
    if depth >= MAX_PATH_DEPTH || prefix.len() > MAX_PATH_BYTES {
        return Err(Error::Limit);
    }
    dir.check().map_err(input_error)?;
    let (selector, tail) = selectors.split_first().ok_or(Error::Config)?;
    if let Component::Literal(name) = selector
        && !tail.is_empty()
    {
        return match dir.working_entry_type(name).map_err(input_error)? {
            Some(EntryType::Folder) => walk(
                &child(dir, name)?,
                &format!("{prefix}{name}/"),
                tail,
                budget,
                found,
                depth + 1,
            ),
            Some(EntryType::Link) if dir.link_targets_directory(name).map_err(input_error)? => {
                Err(Error::UnsafePath)
            }
            _ => Ok(()),
        };
    }
    if matches!(selector, Component::AnyDepth) {
        walk(dir, prefix, tail, budget, found, depth)?;
    }
    let listing = dir.list(budget.remaining_entries).map_err(input_error)?;
    if listing.truncated {
        return Err(Error::Limit);
    }
    budget.visit(listing.entries.len())?;
    for entry in listing.entries {
        let name = &entry.name;
        let target = fold(name);
        let selected = match selector {
            Component::AnyDepth => entry.kind == EntryKind::Folder,
            Component::Literal(literal) => fold(literal) == target,
            Component::Name(regex) => regex.is_match(&target),
        };
        if !selected {
            continue;
        }
        let path = format!("{prefix}{name}");
        if path.len() > MAX_PATH_BYTES {
            return Err(Error::Limit);
        }
        let kind = dir
            .working_entry_type(name)
            .map_err(input_error)?
            .ok_or(Error::ChangedDuringCapture)?;
        if tail.is_empty() {
            if found.contains_key(&path) {
                continue;
            }
            let key = match kind {
                EntryType::File => file_key(&budget.read(dir, name, CONTENT_LIMIT)?),
                EntryType::Link => EXCLUDED.into(),
                _ => continue,
            };
            found.insert(path, key);
        } else if kind == EntryType::Folder {
            let remaining = if matches!(selector, Component::AnyDepth) {
                selectors
            } else {
                tail
            };
            walk(
                &child(dir, name)?,
                &format!("{path}/"),
                remaining,
                budget,
                found,
                depth + 1,
            )?;
        } else if kind == EntryType::Link
            && !matches!(selector, Component::AnyDepth)
            && dir.link_targets_directory(name).map_err(input_error)?
        {
            return Err(Error::UnsafePath);
        }
    }
    dir.check().map_err(input_error)?;
    Ok(())
}

fn child(dir: &Folder, name: &str) -> Result<Folder, Error> {
    if name == ".git" {
        dir.git_folder()
    } else {
        dir.working_folder(name)
    }
    .map_err(input_error)
}
