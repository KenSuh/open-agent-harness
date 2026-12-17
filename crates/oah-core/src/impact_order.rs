use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use num_traits::ToPrimitive;
use regex::Regex;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
use serde::Serialize;

use crate::impact_rows::Row;
use crate::intent::python_space;
use crate::project_tools::runner::{QueryBinding, QueryLayer};

const BINDINGS: [QueryBinding; 2] = [QueryBinding::Link, QueryBinding::Mention];
const PATH_LIMIT: usize = 200;
const LINE_LIMIT: u32 = 10_000_000;
pub const CANDIDATE_LIMIT: usize = 50;

fn safe_path(path: &str) -> bool {
    if path.is_empty()
        || path.chars().count() > PATH_LIMIT
        || path.starts_with(['/', '~'])
        || path
            .bytes()
            .any(|b| matches!(b, 0..=31 | 127 | b'\\' | b':'))
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return false;
    }

    // Path-applicable v1.7.14 CONTENT_RULES. Windows drive paths and colon assignments
    // are already excluded by the lexical checks above.
    static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?:^|[^A-Za-z0-9_])/(?:Users|home)/[\p{L}\p{N}_.-]",
            r"|(?:^|[^A-Za-z0-9])(?:sk-[A-Za-z0-9_-]{20,}|gh[pousr]_[A-Za-z0-9]{36,}|",
            r"github_pat_[A-Za-z0-9_]{22,}|xox[abprs]-[A-Za-z0-9-]{10,}|",
            r"AKIA[0-9A-Z]{16}(?:$|[^A-Za-z0-9]))",
            r"|-----BEGIN [A-Z ]*PRIVATE KEY-----",
            r"|security\s+find-(?:generic|internet)-password",
        ))
        .expect("valid Impact path screening pattern")
    });
    static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:[A-Z][A-Z0-9_]*)?(?:KEY|TOKEN|SECRET|PASSWORD)\s*=")
            .expect("valid environment assignment pattern")
    });
    static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"^(?:<|\$\{\{|\$\{[A-Za-z_][A-Za-z0-9_]*\}|\$[A-Za-z_][A-Za-z0-9_]*(?:['"\s]|$))"#,
        )
        .expect("valid environment placeholder pattern")
    });

    !PRIVATE.is_match(path)
        && !ASSIGNMENT.find_iter(path).any(|assignment| {
            if assignment.start().checked_sub(1).is_some_and(|before| {
                let byte = path.as_bytes()[before];
                byte.is_ascii_alphanumeric() || byte == b'_'
            }) {
                return false;
            }
            let value = path[assignment.end()..].trim_start_matches(python_space);
            let quote = value.chars().next().filter(|c| matches!(c, '\'' | '"'));
            let content = quote.map_or(value, |_| &value[1..]);
            if PLACEHOLDER.is_match(content) {
                return false;
            }
            let word = match quote {
                Some(quote) => content.split_once(quote).map(|(word, _)| word),
                None => content.split(python_space).next(),
            };
            word.is_some_and(|word| word.chars().count() >= 12)
        })
}

fn row_label(row: &Row, is_known_file: &impl Fn(&str) -> bool) -> Option<String> {
    if !BINDINGS.contains(&row.binding)
        || !matches!(
            row.layer,
            QueryLayer::Lexical | QueryLayer::Wiki | QueryLayer::Graph | QueryLayer::Cochange
        )
        || !safe_path(&row.source)
        || !is_known_file(&row.source)
    {
        return None;
    }

    match &row.line {
        None => Some(row.source.clone()),
        Some(line) => match line.to_u32()? {
            line @ 1..=LINE_LIMIT => Some(format!("{}:{line}", row.source)),
            _ => None,
        },
    }
}

fn candidates(
    rows: &[&Row],
    is_known_file: impl Fn(&str) -> bool,
    limit: usize,
) -> Vec<(usize, String)> {
    let mut seen = BTreeSet::new();
    rows.iter()
        .enumerate()
        .filter_map(|(index, row)| {
            let label = row_label(row, &is_known_file)?;
            seen.insert(label.clone()).then_some((index, label))
        })
        .take(limit.min(CANDIDATE_LIMIT))
        .collect()
}

/// Return the first unique eligible `path` or `path:line` labels in row order.
///
/// Membership is tested against the supplied map's exact file names. Pass an effective
/// candidate limit: zero selects nothing, and the hard maximum is [`CANDIDATE_LIMIT`].
pub fn candidate_labels(
    rows: &[&Row],
    is_known_file: impl Fn(&str) -> bool,
    limit: usize,
) -> Vec<String> {
    candidates(rows, is_known_file, limit)
        .into_iter()
        .map(|(_, label)| label)
        .collect()
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
#[derive(Serialize)]
pub(crate) struct ScoringCandidate {
    pub(crate) name: String,
    description: String,
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub(crate) fn scoring_candidates(
    rows: &[&Row],
    is_known_file: impl Fn(&str) -> bool,
    limit: usize,
) -> Vec<ScoringCandidate> {
    candidates(rows, is_known_file, limit)
        .into_iter()
        .map(|(index, name)| {
            let row = rows[index];
            let binding = match row.binding {
                QueryBinding::Link => "link",
                QueryBinding::Mention => "mention",
                _ => unreachable!("candidate binding"),
            };
            let layer = match row.layer {
                QueryLayer::Lexical => "lexical",
                QueryLayer::Wiki => "wiki",
                QueryLayer::Graph => "graph",
                QueryLayer::Cochange => "cochange",
                _ => unreachable!("candidate layer"),
            };
            let kind = match row.kind.as_str() {
                "workflow" | "migration" | "test" | "manifest" | "config" | "doc" | "code" => {
                    &row.kind
                }
                _ => "other",
            };
            ScoringCandidate {
                name,
                description: format!("{binding} {layer} {kind}"),
            }
        })
        .collect()
}

/// Apply scores to the same rows, file membership and limit used to select the labels.
///
/// Only scored candidate slots within each binding are permuted. Missing and unknown
/// labels have no effect, and a non-finite score for a selected label leaves the input order.
pub fn apply_scores<'a>(
    rows: &[&'a Row],
    is_known_file: impl Fn(&str) -> bool,
    limit: usize,
    scores: &BTreeMap<String, f64>,
) -> Vec<&'a Row> {
    let scored: Vec<_> = candidates(rows, is_known_file, limit)
        .into_iter()
        .filter_map(|(index, label)| scores.get(&label).map(|&score| (index, score)))
        .collect();
    let mut ordered = rows.to_vec();
    if scored.iter().any(|(_, score)| !score.is_finite()) {
        return ordered;
    }

    for binding in BINDINGS {
        let mut ranked: Vec<_> = scored
            .iter()
            .copied()
            .filter(|&(index, _)| rows[index].binding == binding)
            .collect();
        let slots: Vec<_> = ranked.iter().map(|&(index, _)| index).collect();
        // Numeric comparison treats signed zeros as equal, and sort_by preserves ties.
        ranked.sort_by(|(_, left), (_, right)| right.partial_cmp(left).expect("finite scores"));
        for (slot, (index, _)) in slots.into_iter().zip(ranked) {
            ordered[slot] = rows[index];
        }
    }
    ordered
}
