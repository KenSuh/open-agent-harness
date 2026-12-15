//! Lease comparison over stored scope entries and literal Unicode Git paths.
//!
//! Pass already normalized, repository-relative scope entries. Only the exact stored entry `repo`
//! is special. Comparison applies NFC, then full default case folding, and treats `/` as a separator.
//! The pinned tables pair Unicode 14.0 NFC with Unicode 16.0 folding, so newer NFC compositions
//! can differ from the Python 3.14 oracle. Decode Git paths losslessly before calling: `&str`
//! cannot represent non-UTF-8 filenames or Python surrogate code points.

use caseless::Caseless;
use unicode_normalization::UnicodeNormalization;

const REPO: &str = "repo";

pub(crate) fn key(path: &str) -> String {
    path.nfc().default_case_fold().collect()
}

fn covers(outer: &str, inner: &str) -> bool {
    inner
        .strip_prefix(outer)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Whether either stored scope covers any entry of the other scope.
pub fn overlaps(a: &[&str], b: &[&str]) -> bool {
    if a.contains(&REPO) || b.contains(&REPO) {
        return true;
    }
    let b_keys: Vec<_> = b.iter().map(|entry| key(entry)).collect();
    a.iter().any(|entry| {
        let a_key = key(entry);
        b_keys
            .iter()
            .any(|b_key| covers(&a_key, b_key) || covers(b_key, &a_key))
    })
}

/// Return uncovered Git paths in input order, with their original spelling and duplicates intact.
pub fn outside<'path>(
    scope: &[&str],
    changed: impl IntoIterator<Item = &'path str>,
) -> Vec<&'path str> {
    if scope.contains(&REPO) {
        return Vec::new();
    }
    let scope_keys: Vec<_> = scope.iter().map(|entry| key(entry)).collect();
    changed
        .into_iter()
        .filter(|path| {
            let path_key = key(path);
            !scope_keys.iter().any(|entry| covers(entry, &path_key))
        })
        .collect()
}
