//! Text is compared by Unicode scalar value. Python strings containing surrogate
//! code points and dynamic coercions of non-integer limits are outside this typed domain.

use num_bigint::BigInt;
use num_traits::ToPrimitive;
use oah_core::project_tools::runner::{QueryBinding, QueryLayer};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
mod tests;

static ZERO: BigInt = BigInt::ZERO;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Row {
    pub binding: QueryBinding,
    pub layer: QueryLayer,
    pub kind: String,
    pub source: String,
    pub line: Option<BigInt>,
    pub target: String,
    pub detail: String,
    pub score: BigInt,
}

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

fn rank_key(row: &Row) -> impl Ord + '_ {
    (
        row.binding,
        row.layer,
        Reverse(&row.score),
        &row.source,
        row.line.as_ref().unwrap_or(&ZERO),
        &row.target,
        &row.detail,
    )
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub(crate) fn sort(rows: &mut [Row]) {
    rows.sort_by(|left, right| rank_key(left).cmp(&rank_key(right)));
}

pub fn rank<'a>(rows: impl IntoIterator<Item = &'a Row>) -> Vec<&'a Row> {
    let mut rows: Vec<_> = rows.into_iter().collect();
    rows.sort_by_key(|&row| rank_key(row));
    rows
}

pub fn cap<'a>(
    rows: impl IntoIterator<Item = &'a Row>,
    limit: &BigInt,
    strong_only: bool,
) -> (Vec<&'a Row>, usize, usize) {
    if strong_only {
        let shown: Vec<_> = rows.into_iter().filter(|row| row.is_strong()).collect();
        let total = shown.len();
        return (shown, total, 0);
    }
    let mut weak = limit.max(&ZERO).to_usize().unwrap_or(usize::MAX);
    let mut total = 0;
    let shown = rank(rows.into_iter().filter(|row| {
        total += 1;
        if row.is_strong() {
            return true;
        }
        if weak == 0 {
            return false;
        }
        weak -= 1;
        true
    }));
    let overflow = total - shown.len();
    (shown, total, overflow)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FoundIn {
    Both,
    Worktree,
    DefaultBranch,
}

pub struct MergedRows<'a> {
    pub ranked: Vec<&'a Row>,
    /// Provenance in the insertion order of Python's mapping.
    pub found: Vec<(&'a Row, FoundIn)>,
}

pub fn merge_maps<'a>(worktree: &'a [Row], default_branch: &'a [Row]) -> MergedRows<'a> {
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
pub struct RerunEntry<'a> {
    pub source: &'a str,
    pub line: Option<&'a BigInt>,
    pub binding: QueryBinding,
    pub targets: Vec<&'a str>,
}

pub fn rerun_plan<'a>(rows: impl IntoIterator<Item = &'a Row>) -> Vec<RerunEntry<'a>> {
    let mut indices = BTreeMap::new();
    let mut plan = Vec::new();
    for row in rank(rows.into_iter().filter(|row| row.is_strong())) {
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
