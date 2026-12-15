//! Read-only explicit-root selection from Python `oah.skillsel` at `a02ace8a61a8` (version 1.7.14).
//!
//! Scope paths follow CPython 3.11 `PurePosixPath` suffix rules after treating backslashes as slashes.
//! CPython 3.14 differs on trailing dots and names such as `..env`.
//! Inputs are UTF-8 strings, ordered string pairs and `SourceValue` tables, lists and tuples.
//! Python's arbitrary mappings, key stringification and lone surrogates are outside this profile.
//! Lowercasing uses Rust's Unicode tables, which can differ from CPython 3.11's Unicode 14 tables.

use std::collections::{BTreeMap, BTreeSet};

use crate::config::{SourceValue, Value};

mod select;
pub use select::{SelectedSkill, Selection, Unavailable, select};
pub(crate) use select::settings_for;

/// Returns sorted unique file kinds and the original folder entries in input order.
/// If suffixes collide after lowercasing, the last table entry wins.
pub fn file_kinds<'scope, 'kind>(
    scope_paths: &[&'scope str],
    table: &[(&str, &'kind str)],
) -> (Vec<&'kind str>, Vec<&'scope str>) {
    scope_kinds(scope_paths, &lowered_file_kinds(table))
}

fn lowered_file_kinds<'kind>(table: &[(&str, &'kind str)]) -> BTreeMap<String, &'kind str> {
    table
        .iter()
        .map(|&(suffix, kind)| (suffix.to_lowercase(), kind))
        .collect()
}

fn scope_kinds<'scope, 'kind>(
    scope_paths: &[&'scope str],
    lowered: &BTreeMap<String, &'kind str>,
) -> (Vec<&'kind str>, Vec<&'scope str>) {
    let mut kinds = BTreeSet::new();
    let mut folders = Vec::new();
    for &entry in scope_paths {
        match posix_suffix(entry) {
            None => folders.push(entry),
            Some(suffix) => {
                if let Some(&kind) = lowered.get(&suffix.to_lowercase()) {
                    kinds.insert(kind);
                }
            }
        }
    }
    (kinds.into_iter().collect(), folders)
}

fn posix_suffix(entry: &str) -> Option<&str> {
    let name = entry
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty() && *part != ".")?;
    basename_suffix(name)
}

fn basename_suffix(name: &str) -> Option<&str> {
    let dot = name.rfind('.')?;
    (dot > 0 && dot + 1 < name.len()).then_some(&name[dot..])
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub skills: Vec<String>,
    pub kinds: Vec<String>,
    pub stages: Vec<String>,
    pub risks: Vec<String>,
    pub file_kinds: Vec<String>,
    pub reason: String,
}

/// Parses one rule. Skill names retain their spelling and order, and predicate values are lowercased.
pub fn parse_rule(raw: &SourceValue) -> Option<Rule> {
    let SourceValue::Table(raw) = raw else {
        return None;
    };
    let skill = raw.get("skill")?;
    let skills = if let Some(name) = text(skill) {
        vec![name.to_owned()]
    } else {
        list(skill)?
            .iter()
            .map(|item| item.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()?
    };
    if skills.is_empty() || skills.iter().any(String::is_empty) {
        return None;
    }

    let labels = |key| -> Option<Vec<String>> {
        match raw.get(key) {
            None => Some(Vec::new()),
            Some(value) => list(value)?
                .iter()
                .map(|item| item.as_str().map(str::to_lowercase))
                .collect(),
        }
    };
    let kinds = labels("kinds")?;
    let stages = labels("stages")?;
    let risks = labels("risks")?;
    let file_kinds = labels("file_kinds")?;
    let reason = match raw.get("reason") {
        None => "",
        // Python's strip includes the four ASCII information separators.
        Some(value) => text(value)?
            .trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)),
    };
    if raw.keys().any(|key| {
        !matches!(
            key,
            "skill" | "kinds" | "stages" | "risks" | "file_kinds" | "reason"
        )
    }) {
        return None;
    }

    Some(Rule {
        skills,
        kinds,
        stages,
        risks,
        file_kinds,
        reason: if reason.is_empty() {
            "selected by a rule"
        } else {
            reason
        }
        .to_owned(),
    })
}

fn text(value: &SourceValue) -> Option<&str> {
    match value {
        SourceValue::Value(leaf) => leaf.value().as_str(),
        _ => None,
    }
}

fn list(value: &SourceValue) -> Option<&[Value]> {
    match value {
        SourceValue::Tuple(items) => Some(items),
        SourceValue::Value(leaf) => leaf.value().as_array(),
        _ => None,
    }
}

/// Returns the matched criteria in display order. Labels supplied by the caller are compared verbatim.
pub fn matches(rule: &Rule, kind: &str, stage: &str, risk: &str, kinds: &[&str]) -> Option<String> {
    let mut matched = Vec::new();
    for (values, actual, label) in [
        (&rule.kinds, kind, "kind"),
        (&rule.stages, stage, "stage"),
        (&rule.risks, risk, "risk"),
    ] {
        if values.is_empty() {
            continue;
        }
        if !values.iter().any(|value| value == actual) {
            return None;
        }
        matched.push(format!("{label} {actual}"));
    }
    if !rule.file_kinds.is_empty() {
        let mut hit: Vec<_> = rule
            .file_kinds
            .iter()
            .map(String::as_str)
            .filter(|value| kinds.contains(value))
            .collect();
        if hit.is_empty() {
            return None;
        }
        hit.sort_unstable();
        hit.dedup();
        matched.push(format!("file kinds {}", hit.join(", ")));
    }
    Some(if matched.is_empty() {
        "always".to_owned()
    } else {
        matched.join(", ")
    })
}
