use std::path::{Component, Path, PathBuf};

use super::source::{io_description, missing_entry, read_source, source_metadata};
use super::{MAX_REVISION_DIGITS, Status, parse};

pub(crate) struct Binding<'a> {
    pub source: &'a str,
    pub id: &'a str,
    pub revision_decimal: &'a str,
    pub digest: &'a str,
    pub acs: &'a [String],
}

impl Binding<'_> {
    pub(crate) fn line(&self) -> String {
        format!(
            "INTENT {}@r{} {}",
            self.id, self.revision_decimal, self.digest
        )
    }
}

pub(crate) fn explain_binding(
    binding: Option<Binding<'_>>,
    worktree: &Path,
) -> Option<(&'static str, String)> {
    explain_binding_with(binding, worktree, read_source)
}

pub(crate) fn explain_binding_with(
    binding: Option<Binding<'_>>,
    worktree: &Path,
    read: impl FnOnce(&Path) -> Result<String, super::Problem>,
) -> Option<(&'static str, String)> {
    let Some(binding) = binding else {
        return Some(("unbound", "no intent is bound to this lease".into()));
    };
    if binding.revision_decimal.len() > MAX_REVISION_DIGITS {
        return None;
    }
    let source = binding.source;
    let path = source_path(Path::new(source), worktree)?;
    match source_metadata(&path) {
        Ok(_) => {}
        Err(error) if missing_entry(&error) => {
            return Some((
                "missing",
                format!(
                    "the bound source {source} does not exist; restore it or bind the correct source"
                ),
            ));
        }
        Err(error) => {
            let error = io_description(&error, Some(&path));
            return Some((
                "stale",
                format!(
                    "OAH_INTENT_SOURCE_UNREADABLE: cannot inspect {source}: {error}; check the path and permissions, then run the command again"
                ),
            ));
        }
    }
    let text = match read(&path) {
        Ok(text) => text,
        Err(error) => return Some(("stale", error.to_string())),
    };
    let parsed = match parse(&text) {
        Ok(parsed) => parsed,
        Err(error) => return Some(("stale", error.to_string())),
    };
    let mut differences = Vec::new();
    if parsed.status != Status::Accepted {
        differences.push("status is not accepted".into());
    }
    if parsed.id != binding.id {
        differences.push(format!("Intent-ID is {}, bound {}", parsed.id, binding.id));
    }
    let revision = parsed.revision.to_string();
    if revision != binding.revision_decimal {
        differences.push(format!(
            "revision is {revision}, bound {}",
            binding.revision_decimal
        ));
    }
    if parsed.digest != binding.digest {
        differences.push("digest differs from the bound digest".into());
    }
    if parsed.acs().ne(binding.acs.iter().map(String::as_str)) {
        differences.push("success condition ids differ".into());
    }
    Some(if differences.is_empty() {
        (
            "current",
            format!(
                "{source} matches INTENT {}@r{} {}",
                binding.id, binding.revision_decimal, binding.digest
            ),
        )
    } else {
        ("stale", format!("{source}: {}", differences.join("; ")))
    })
}

pub(crate) fn source_path(source: &Path, worktree: &Path) -> Option<PathBuf> {
    if !supported(source) || (!source.is_absolute() && !supported(worktree)) {
        return None;
    }
    let path = worktree.join(source);
    let components = path.components().filter(|part| *part != Component::CurDir);
    // pathlib preserves a root spelled with exactly two slashes on Unix.
    #[cfg(unix)]
    if let [b'/', b'/', rest @ ..] = path.as_os_str().as_encoded_bytes()
        && !rest.starts_with(b"/")
    {
        let mut normalized = PathBuf::from("//");
        normalized.extend(components.skip(1));
        return Some(normalized);
    }
    let normalized: PathBuf = components.collect();
    Some(if normalized.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        normalized
    })
}

fn supported(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !path.components().all(|component| match component {
            Component::Prefix(prefix) => {
                path.is_absolute() && matches!(prefix.kind(), Prefix::Disk(_) | Prefix::UNC(..))
            }
            Component::Normal(name) => !name.as_encoded_bytes().contains(&b':'),
            _ => true,
        }) {
            return false;
        }
    }
    !path.as_os_str().as_encoded_bytes().contains(&0)
}
