//! Text is compared by Unicode scalar value. Python strings containing surrogate
//! code points and dynamic coercions of non-integer limits are outside this typed domain.

use num_bigint::BigInt;
#[cfg(test)]
use num_traits::ToPrimitive;
use oah_core::project_tools::runner::{QueryBinding, QueryLayer};
use std::cmp::Reverse;
#[cfg(test)]
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
mod tests;

static ZERO: BigInt = BigInt::ZERO;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Row {
    pub binding: QueryBinding,
    pub layer: QueryLayer,
    pub kind: String,
    pub source: String,
    pub line: Option<BigInt>,
    pub target: String,
    pub detail: String,
    pub score: BigInt,
}

#[cfg(test)]
impl Row {
    fn is_strong(&self) -> bool {
        matches!(self.binding, QueryBinding::Pin | QueryBinding::Exec)
    }

    fn provenance_key(&self) -> (QueryBinding, QueryLayer, &str, Option<&BigInt>, &str) {
        (
            self.binding,
            self.layer,
            &self.source,
            self.line.as_ref(),
            &self.target,
        )
    }
}

pub(crate) fn rank<'a>(rows: impl IntoIterator<Item = &'a Row>) -> Vec<&'a Row> {
    let mut rows: Vec<_> = rows.into_iter().collect();
    rows.sort_by_key(|&row| {
        (
            row.binding,
            row.layer,
            Reverse(&row.score),
            row.source.as_str(),
            row.line.as_ref().unwrap_or(&ZERO),
            row.target.as_str(),
            row.detail.as_str(),
        )
    });
    rows
}

#[cfg(test)]
pub(super) fn cap<'a>(
    rows: &'a [Row],
    limit: &BigInt,
    strong_only: bool,
) -> (Vec<&'a Row>, usize, usize) {
    let strong = rows.iter().filter(|row| row.is_strong());
    if strong_only {
        let shown: Vec<_> = strong.collect();
        let total = shown.len();
        return (shown, total, 0);
    }
    let limit = limit.max(&ZERO).to_usize().unwrap_or(rows.len());
    let weak = rows.iter().filter(|row| !row.is_strong()).take(limit);
    let shown = rank(strong.chain(weak));
    let total = rows.len();
    let overflow = total - shown.len();
    (shown, total, overflow)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(test)]
pub(super) enum FoundIn {
    Both,
    Worktree,
    DefaultBranch,
}

#[cfg(test)]
pub(super) struct MergedRows<'a> {
    pub ranked: Vec<&'a Row>,
    /// Provenance in the insertion order of Python's mapping.
    pub found: Vec<(&'a Row, FoundIn)>,
}

#[cfg(test)]
pub(super) fn merge_maps<'a>(worktree: &'a [Row], default_branch: &'a [Row]) -> MergedRows<'a> {
    let branch_keys: BTreeSet<_> = default_branch.iter().map(Row::provenance_key).collect();
    let mut seen_worktree_rows = BTreeSet::new();
    let mut seen_keys = BTreeSet::new();
    let mut found = Vec::new();

    for row in worktree {
        if seen_worktree_rows.insert(row) {
            let key = row.provenance_key();
            let provenance = if branch_keys.contains(&key) {
                FoundIn::Both
            } else {
                FoundIn::Worktree
            };
            seen_keys.insert(key);
            found.push((row, provenance));
        }
    }
    for row in default_branch {
        if seen_keys.insert(row.provenance_key()) {
            found.push((row, FoundIn::DefaultBranch));
        }
    }

    MergedRows {
        ranked: rank(found.iter().map(|&(row, _)| row)),
        found,
    }
}

#[derive(Debug, PartialEq, Eq)]
#[cfg(test)]
pub(super) struct RerunEntry<'a> {
    pub source: &'a str,
    pub line: Option<&'a BigInt>,
    pub binding: QueryBinding,
    pub targets: Vec<&'a str>,
}

#[cfg(test)]
pub(super) fn rerun_plan(rows: &[Row]) -> Vec<RerunEntry<'_>> {
    let mut indices = BTreeMap::new();
    let mut plan = Vec::new();
    for row in rank(rows.iter().filter(|row| row.is_strong())) {
        let source = row.source.as_str();
        let line = row.line.as_ref();
        let index = *indices.entry((source, line)).or_insert_with(|| {
            let index = plan.len();
            plan.push(RerunEntry {
                source,
                line,
                binding: row.binding,
                targets: Vec::new(),
            });
            index
        });
        plan[index].targets.push(&row.target);
    }
    for entry in &mut plan {
        entry.targets.sort_unstable();
        entry.targets.dedup();
    }
    plan
}
