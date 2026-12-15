use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use unicode_normalization::UnicodeNormalization;

use super::LeaseWriteError;
use crate::intent::{python_repr, python_space};
use crate::scope;

pub(in crate::lease_document) fn scope(
    root: &Path,
    raw: &[String],
) -> Result<Vec<String>, LeaseWriteError> {
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let canonical_root = resolve(root).map_err(storage_error)?;
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    for item in raw {
        if item == "repo" {
            return Ok(vec![item.clone()]);
        }
        let text = item.replace('\\', "/");
        let path = Path::new(&text);
        check_scope(item, &text, path)?;
        let absolute = root.join(path);
        let canonical = resolve(&absolute).map_err(storage_error)?;
        let relative = relative_to(&canonical, &canonical_root)
            .ok_or_else(|| scope_error(item, " is outside the repository"))?;
        let relative = posix(relative)?;
        if relative.is_empty() {
            return Ok(vec!["repo".into()]);
        }
        check_components(item, &relative)?;
        if relative.contains(':') {
            return Err(scope_error(item, ": ':' is not allowed in a scope path"));
        }
        if relative == "repo" {
            return Err(scope_error(
                item,
                ": top-level path named 'repo' collides with the whole-repository keyword; scope paths below it, such as 'repo/src', or use 'repo' for the whole repository",
            ));
        }
        let alias = scope_alias(path, root, &canonical_root, &canonical, item);
        for path in [Some(relative), alias].into_iter().flatten() {
            let nfc: String = path.nfc().collect();
            if seen.insert(scope::key(&nfc)) {
                entries.push(nfc);
            }
        }
    }
    Ok(entries)
}

pub(in crate::lease_document) fn gates(
    root: &Path,
    cwd: &Path,
    raw: &[String],
) -> Result<Vec<String>, LeaseWriteError> {
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let root = resolve(root).map_err(storage_error)?;
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for item in raw {
        let resolved = resolve(&cwd.join(item)).map_err(storage_error)?;
        let relative = relative_to(&resolved, &root).ok_or_else(|| {
            LeaseWriteError::new(
                "OAH_GATES_PATH_INVALID",
                format!("{item}: a gate ledger must be inside the repository"),
            )
        })?;
        let entry = posix(relative)?;
        if !entry.is_empty() && seen.insert(entry.clone()) {
            entries.push(entry);
        }
    }
    Ok(entries)
}

fn check_scope(item: &str, text: &str, path: &Path) -> Result<(), LeaseWriteError> {
    if text.chars().all(python_space) {
        return Err(LeaseWriteError::new(
            "OAH_SCOPE_INVALID",
            "an empty path is not a scope",
        ));
    }
    if matches!(text.as_bytes(), [drive, b':', tail @ ..] if drive.is_ascii_alphabetic() && !tail.starts_with(b"/"))
    {
        return Err(scope_error(
            item,
            ": drive-relative paths are not allowed in a scope",
        ));
    }
    if !path.is_absolute() && text.contains(':') {
        return Err(scope_error(item, ": ':' is not allowed in a scope path"));
    }
    check_components(item, text)
}

fn check_components(item: &str, text: &str) -> Result<(), LeaseWriteError> {
    if text
        .split('/')
        .any(|part| part != "." && part != ".." && part.ends_with(['.', ' ']))
    {
        return Err(scope_error(
            item,
            ": path components must not end in a dot or space",
        ));
    }
    Ok(())
}

fn scope_alias(
    path: &Path,
    root: &Path,
    canonical_root: &Path,
    canonical: &Path,
    item: &str,
) -> Option<String> {
    let lexical = lexical_path(path);
    let alias = |relative: &Path| {
        if relative.has_root()
            || relative
                .components()
                .any(|part| matches!(part, Component::ParentDir | Component::Prefix(_)))
        {
            return None;
        }
        let text = posix(relative).ok()?;
        if text.is_empty()
            || text == "repo"
            || text.contains(':')
            || check_components(item, &text).is_err()
        {
            return None;
        }
        (resolve(&root.join(relative)).ok()?.as_path() == canonical).then_some(text)
    };
    if path.is_absolute() {
        [root, canonical_root]
            .into_iter()
            .find_map(|base| alias(relative_to(&lexical, base)?))
    } else {
        alias(&lexical)
    }
}

fn scope_error(item: &str, reason: &str) -> LeaseWriteError {
    LeaseWriteError::new(
        "OAH_SCOPE_INVALID",
        format!("{}{reason}", python_repr(item)),
    )
}

fn storage_error(error: io::Error) -> LeaseWriteError {
    LeaseWriteError::new("OAH_STATE_IO", error.to_string())
}

pub(in crate::lease_document) fn posix(path: &Path) -> Result<String, LeaseWriteError> {
    let entries = path
        .iter()
        .map(|part| {
            part.to_str().ok_or_else(|| {
                LeaseWriteError::new(
                    "OAH_STATE_UNSUPPORTED",
                    "a resolved lease path is not Unicode text",
                )
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(entries.join("/"))
}

#[cfg(not(windows))]
pub(in crate::lease_document) fn relative_to<'a>(path: &'a Path, root: &Path) -> Option<&'a Path> {
    path.strip_prefix(root).ok()
}

#[cfg(windows)]
pub(in crate::lease_document) fn relative_to<'a>(path: &'a Path, root: &Path) -> Option<&'a Path> {
    let mut parts = path.components();
    for part in root.components() {
        let candidate = parts.next()?;
        if part != candidate
            && part.as_os_str().to_str()?.to_lowercase()
                != candidate.as_os_str().to_str()?.to_lowercase()
        {
            return None;
        }
    }
    Some(parts.as_path())
}

pub(in crate::lease_document) fn lexical_path(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir
                if matches!(result.components().next_back(), Some(Component::Normal(_))) =>
            {
                result.pop();
            }
            Component::ParentDir if result.has_root() => {}
            Component::CurDir => {}
            _ => result.push(part),
        }
    }
    result
}

pub(in crate::lease_document) fn resolve(path: &Path) -> io::Result<PathBuf> {
    #[cfg(windows)]
    let path = &std::path::absolute(path)?;
    walk(PathBuf::new(), path, 0)
}

fn walk(mut resolved: PathBuf, path: &Path, depth: usize) -> io::Result<PathBuf> {
    if depth > 40 {
        return Err(io::Error::other(format!(
            "{} contains a symlink loop",
            path.display()
        )));
    }
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(name) => {
                resolved.push(name);
                let metadata = match fs::symlink_metadata(&resolved) {
                    Ok(metadata) => metadata,
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                        ) =>
                    {
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                #[cfg(windows)]
                if let Ok(path) = resolved.canonicalize() {
                    resolved = crate::paths::simplify_verbatim(path);
                    continue;
                }
                if metadata.is_symlink() {
                    let target = fs::read_link(&resolved)?;
                    resolved.pop();
                    #[cfg(windows)]
                    {
                        let target = std::path::absolute(resolved.join(target))?;
                        resolved = walk(PathBuf::new(), &target, depth + 1)?;
                    }
                    #[cfg(not(windows))]
                    {
                        resolved = walk(resolved, &target, depth + 1)?;
                    }
                }
            }
            _ => resolved.push(part),
        }
    }
    Ok(resolved)
}
