//! Lease comparison over stored scope entries and literal Unicode Git paths.
//!
//! Pass already normalized, repository-relative scope entries. Only the exact stored entry `repo`
//! is special. Comparison applies NFC, then full default case folding, and treats `/` as a separator.
//! The pinned tables pair Unicode 14.0 NFC with Unicode 16.0 folding, so newer NFC compositions
//! can differ from the Python 3.14 oracle. Decode Git paths losslessly before calling: `&str`
//! cannot represent non-UTF-8 filenames or Python surrogate code points.

use caseless::Caseless;
use std::collections::HashSet;
use std::io;
use std::path::{Component, Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

use crate::fsx::links::{Entry, inspect};
use crate::intent::python_repr;

const REPO: &str = "repo";

pub(crate) fn normalize(entries: &[&str], root: &Path) -> Result<Vec<String>, String> {
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let root = crate::paths::canonical_folder(root).map_err(|error| error.to_string())?;
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for &raw in entries {
        let text = raw.replace('\\', "/");
        let invalid = |why: &str| format!("OAH_SCOPE_INVALID: {}{why}", python_repr(raw));
        if text.trim().is_empty() {
            return Err("OAH_SCOPE_INVALID: an empty path is not a scope".into());
        }
        if raw == REPO {
            return Ok(vec![REPO.into()]);
        }
        let path = Path::new(&text);
        let drive =
            text.as_bytes().get(1) == Some(&b':') && text.as_bytes()[0].is_ascii_alphabetic();
        if drive && text.as_bytes().get(2) != Some(&b'/') {
            return Err(invalid(": drive-relative paths are not allowed in a scope"));
        }
        if !path.is_absolute() && text[if drive { 2 } else { 0 }..].contains(':') {
            return Err(invalid(": ':' is not allowed in a scope path"));
        }
        check_components(&text).map_err(invalid)?;
        let absolute = root.join(path);
        let mut resolved = PathBuf::new();
        fold_path(&absolute, &mut resolved, Some(&mut 40)).map_err(invalid)?;
        let relative = relative_scope(&resolved, &root)
            .ok_or_else(|| invalid(" is outside the repository"))?;
        let canonical = scope_text(relative, invalid)?;
        if canonical.is_empty() {
            return Ok(vec![REPO.into()]);
        }
        if canonical == REPO {
            return Err(invalid(
                ": top-level path named 'repo' collides with the whole-repository keyword; scope paths below it, such as 'repo/src', or use 'repo' for the whole repository",
            ));
        }
        let mut lexical = PathBuf::new();
        fold_path(&absolute, &mut lexical, None).map_err(invalid)?;
        let alias = relative_scope(&lexical, &root).and_then(|relative| {
            let alias = scope_text(relative, invalid).ok()?;
            let mut target = PathBuf::new();
            fold_path(&lexical, &mut target, Some(&mut 40)).ok()?;
            (target == resolved && alias != REPO).then_some(alias)
        });
        for entry in std::iter::once(canonical).chain(alias) {
            if seen.insert(key(&entry)) {
                result.push(entry);
            }
        }
    }
    Ok(result)
}

fn relative_scope<'a>(path: &'a Path, root: &Path) -> Option<&'a Path> {
    let mut parts = path.components();
    for expected in root.components() {
        let actual = parts.next()?;
        if actual == expected {
            continue;
        }
        #[cfg(windows)]
        if actual.as_os_str().to_str()?.to_lowercase()
            == expected.as_os_str().to_str()?.to_lowercase()
        {
            continue;
        }
        return None;
    }
    Some(parts.as_path())
}

fn check_components(text: &str) -> Result<(), &'static str> {
    if text
        .split('/')
        .any(|part| !matches!(part, "." | "..") && part.ends_with(['.', ' ']))
    {
        return Err(": path components must not end in a dot or space");
    }
    Ok(())
}

fn scope_text(path: &Path, invalid: impl Fn(&str) -> String) -> Result<String, String> {
    let text = path.to_str().ok_or_else(|| invalid(" is not UTF-8"))?;
    let text = if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.to_owned()
    };
    check_components(&text).map_err(&invalid)?;
    if text.contains(':') {
        return Err(invalid(": ':' is not allowed in a scope path"));
    }
    Ok(text.nfc().collect())
}

fn fold_path(
    path: &Path,
    resolved: &mut PathBuf,
    mut links_left: Option<&mut u8>,
) -> Result<(), &'static str> {
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            _ => {
                resolved.push(component.as_os_str());
                if let Component::Normal(_) = component
                    && let Some(remaining) = links_left.as_deref_mut()
                {
                    match inspect(resolved) {
                        Ok(Entry::Symlink { target } | Entry::Junction { target }) => {
                            *remaining =
                                remaining.checked_sub(1).ok_or(" contains a symlink loop")?;
                            resolved.pop();
                            #[cfg(windows)]
                            let target = crate::paths::simplify_verbatim(target);
                            fold_path(&target, resolved, Some(remaining))?;
                        }
                        Ok(_) => {}
                        Err(error)
                            if error.io_error().is_some_and(|source| {
                                source.kind() == io::ErrorKind::NotADirectory
                            }) => {}
                        Err(_) => return Err(" cannot be resolved"),
                    }
                }
            }
        }
    }
    Ok(())
}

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
