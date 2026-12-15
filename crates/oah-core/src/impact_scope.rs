use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};

mod renames;
pub use renames::{Rename, RenameError, RenameEvidence, likely_renames};

pub const DEPTH: u8 = 1;
pub const DYNAMIC_NOTE: &str = "dynamic calls, reflection and string-built paths (such as importlib, getattr or a path joined at run time) are not traced";
pub const EMPTY: &str = "nothing found in the analysed scope; this is not proof of no impact";
pub const CONFIGURED: &str = "[impact] fallback_checks";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Layer {
    pub status: String,
    pub reason: String,
}

impl Layer {
    pub fn new(status: &str, reason: &str) -> Self {
        Self {
            status: status.into(),
            reason: reason.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Layers {
    pub gates: Layer,
    pub lexical: Layer,
    pub db: Layer,
    pub graph: Layer,
    pub cochange: Layer,
}

impl Layers {
    fn iter(&self) -> impl Iterator<Item = (&'static str, &Layer)> {
        [
            ("gates", &self.gates),
            ("lexical", &self.lexical),
            ("db", &self.db),
            ("graph", &self.graph),
            ("cochange", &self.cochange),
        ]
        .into_iter()
    }
}

fn is_entity(target: &str) -> bool {
    target.split_once(':').is_some_and(|(kind, name)| {
        matches!(kind, "db_table" | "db_routine" | "db_grant") && !name.is_empty()
    })
}

pub fn layers(
    targets: &[&str],
    gate_status: &str,
    db_available: bool,
    graph: Layer,
    branch_state: &str,
    branch_reason: &str,
) -> Layers {
    if targets.is_empty() {
        let skipped = Layer::new("skipped", "nothing was selected, so no layer ran");
        return Layers {
            gates: skipped.clone(),
            lexical: skipped.clone(),
            db: skipped.clone(),
            graph: skipped.clone(),
            cochange: skipped,
        };
    }

    let files = targets.iter().any(|target| !is_entity(target));
    let entities_only = || {
        Layer::new(
            "skipped",
            "only DB entities were queried; this layer reads file paths",
        )
    };
    let mapped = |reason| {
        if branch_state == "stale" {
            Layer::new(
                "stale",
                &format!(
                    "the default-branch map is from the last fetched commit ({branch_reason}); checks added there since are missing"
                ),
            )
        } else {
            Layer::new("analysed", reason)
        }
    };
    let file_map = |reason| {
        if files {
            mapped(reason)
        } else {
            entities_only()
        }
    };
    let gate = if !files {
        entities_only()
    } else if let Some(reason) = gate_status
        .strip_prefix("unavailable (")
        .and_then(|status| status.strip_suffix(')'))
    {
        Layer::new("unavailable", reason)
    } else {
        Layer::new(
            "analysed",
            gate_status.split(';').next().unwrap_or_default(),
        )
    };
    Layers {
        gates: gate,
        lexical: file_map(
            "git grep for each target's path, file name and stem (wiki notes included)",
        ),
        db: if db_available {
            mapped("SQL migrations parsed for tables, routines and grants")
        } else {
            Layer::new("unavailable", "no SQL migrations found")
        },
        graph: if files { graph } else { entities_only() },
        cochange: file_map("recent commits that touched each target"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AmbiguousName {
    pub target: String,
    pub name: String,
    pub via: String,
    pub files: usize,
    pub limit: usize,
}

/// Unanalysed evidence, with any structured fields supplied by its analysis layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Gap {
    pub kind: String,
    pub detail: String,
    #[serde(flatten)]
    pub fields: BTreeMap<String, Value>,
}

impl Gap {
    fn new(kind: &str, detail: impl Into<String>, fields: impl Serialize) -> Self {
        Self {
            kind: kind.into(),
            detail: detail.into(),
            fields: serde_json::from_value(json!(fields)).expect("gap fields are an object"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub depth: u8,
    pub complete: bool,
    pub layers: Layers,
    pub unanalysed: Vec<Gap>,
    pub summary: String,
}

pub fn report(
    layers: Layers,
    ambiguous: &[AmbiguousName],
    renames: &[Rename],
    rows_found: usize,
    gaps: &[Gap],
) -> Report {
    let mut unanalysed: Vec<_> = ambiguous
        .iter()
        .map(|item| {
            let AmbiguousName { target, name, via, files, limit } = item;
            Gap::new(
                "ambiguous-name",
                format!("{name} ({via} of {target}) is shared by {files} files, more than max_ambiguity={limit}, so it was not searched; search for it by hand or raise [impact] max_ambiguity"),
                item,
            )
        })
        .collect();
    for (name, layer) in layers.iter() {
        if !matches!(layer.status.as_str(), "analysed" | "skipped") {
            unanalysed.push(Gap::new(
                "layer",
                format!("{name}: {}", layer.reason),
                json!({"layer": name, "status": layer.status}),
            ));
        }
    }
    unanalysed.extend_from_slice(gaps);
    unanalysed.extend(renames.iter().map(Rename::gap));
    unanalysed.push(Gap::new("dynamic", DYNAMIC_NOTE, json!({})));

    let complete = layers.iter().all(|(_, layer)| layer.status == "analysed")
        && ambiguous.is_empty()
        && renames.is_empty()
        && gaps.is_empty();
    let suffix = if rows_found == 1 { "" } else { "s" };
    let summary = if rows_found == 0 {
        EMPTY.into()
    } else {
        let note = if complete {
            "every layer ran fresh, but dynamic calls and string-built paths are still not traced"
        } else {
            "the analysis is incomplete, so also run the fallback checks"
        };
        format!("{rows_found} result{suffix} found in the analysed scope; {note}")
    };
    Report {
        depth: DEPTH,
        complete,
        layers,
        unanalysed,
        summary,
    }
}

pub fn lines(scope: &Report) -> Vec<String> {
    let mut output = vec![format!(
        "scope: depth={} complete={}",
        scope.depth, scope.complete
    )];
    output.extend(
        scope
            .layers
            .iter()
            .map(|(name, layer)| format!("  {:<14}{name:<10}{}", layer.status, layer.reason)),
    );
    output.push("not analysed:".into());
    let sql_regions = scope
        .unanalysed
        .iter()
        .filter(|item| item.kind == "sql-unparsed")
        .count();
    output.extend(
        scope
            .unanalysed
            .iter()
            .filter(|item| sql_regions <= 1 || item.kind != "sql-unparsed")
            .map(|item| format!("  - {}", item.detail)),
    );
    if sql_regions > 1 {
        output.push(format!(
            "  - SQL regions needing manual review: {sql_regions} (see --json for file and line)"
        ));
    }
    output
}

#[derive(Debug, Clone, Copy)]
pub struct GateRef<'a> {
    pub ledger: &'a str,
    pub id: &'a str,
    pub check: &'a str,
    pub expect: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FallbackCheck<'a> {
    pub source: String,
    pub line: Option<usize>,
    pub binding: &'static str,
    pub check: &'a str,
    pub why: String,
    pub targets: Vec<&'a str>,
}

pub fn fallback_needles(target: &str) -> BTreeSet<String> {
    let mut parts: Vec<_> = target
        .split('/')
        .filter(|part| !matches!(*part, "" | "."))
        .collect();
    if !parts.is_empty() && target.starts_with('/') {
        parts.insert(
            0,
            if target.starts_with("//") && !target.starts_with("///") {
                "//"
            } else {
                "/"
            },
        );
    }
    let Some(file) = parts.pop() else {
        return BTreeSet::new();
    };
    let stem = file
        .rsplit_once('.')
        .filter(|(before, after)| !before.is_empty() && !after.is_empty())
        .map_or(file, |(stem, _)| stem);
    if parts.is_empty() {
        return BTreeSet::from([stem.to_owned()]);
    }
    let mut needles = BTreeSet::from([parts.join("/"), parts.join(".")]);
    parts.push(stem);
    needles.extend((0..parts.len() - 1).map(|offset| parts[offset..].join(".")));
    needles
}

/// Plans weak checks without interpreting ledger text. `strong_sources` contains the labels
/// already selected by the pin/exec plan.
pub fn fallback<'a>(
    gates: &[GateRef<'a>],
    targets: &[&'a str],
    strong_sources: &[&str],
    checks: &[&'a str],
) -> Vec<FallbackCheck<'a>> {
    let selected: BTreeSet<_> = targets.iter().copied().collect();
    let bound: HashSet<_> = strong_sources.iter().copied().collect();
    let gate_text: Vec<_> = gates
        .iter()
        .map(|gate| format!("{}\n{}", gate.check, gate.expect).replace('\\', "/"))
        .collect();
    let mut matches: BTreeMap<&str, (BTreeSet<&str>, BTreeSet<String>)> = BTreeMap::new();
    for target in selected.iter().copied().filter(|target| !is_entity(target)) {
        for needle in fallback_needles(target) {
            for (gate, text) in gates.iter().zip(&gate_text) {
                if literal_name(text, &needle) {
                    let (targets, names) = matches.entry(gate.ledger).or_default();
                    targets.insert(target);
                    names.insert(needle.clone());
                }
            }
        }
    }
    let mut output: Vec<_> = gates
        .iter()
        .filter_map(|gate| {
            let (targets, names) = matches.get(gate.ledger)?;
            let source = format!("{}#{}", gate.ledger, gate.id);
            (!bound.contains(source.as_str())).then(|| FallbackCheck {
                source,
                line: None,
                binding: "fallback",
                check: gate.check,
                why: format!(
                    "its ledger names {}, a folder or module of the target",
                    names
                        .iter()
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                targets: targets.iter().copied().collect(),
            })
        })
        .collect();
    output.sort_by(|a, b| a.source.cmp(&b.source));
    if !selected.is_empty() {
        output.extend(checks.iter().map(|check| FallbackCheck {
            source: CONFIGURED.into(),
            line: None,
            binding: "fallback",
            check,
            why: format!("configured in {CONFIGURED}"),
            targets: selected.iter().copied().collect(),
        }));
    }
    output
}

fn literal_name(text: &str, needle: &str) -> bool {
    fn boundary(ch: char) -> bool {
        ch.is_whitespace()
            || matches!(
                ch,
                '\x1c'..='\x1f' | '/' | '.' | '"' | '\'' | '(' | ')' | ',' | ';' | '=' | ':'
            )
    }
    let mut offset = 0;
    while let Some(found) = text[offset..].find(needle) {
        let start = offset + found;
        let end = start + needle.len();
        if text[..start].chars().next_back().is_none_or(boundary)
            && text[end..].chars().next().is_none_or(boundary)
        {
            return true;
        }
        offset = start
            + text[start..]
                .chars()
                .next()
                .expect("nonempty needle")
                .len_utf8();
    }
    false
}
