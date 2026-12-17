mod batch;
mod git;
mod refs;

use super::wire::valid_branch;
use super::{
    DesignError, DesignErrorKind, FRESHNESS_UNKNOWN_CODE, HistoryBudget, MAX_DIRECTORY_ENTRIES,
    MAX_RECORD_BYTES, RecordSource,
};
use crate::Coded;
use crate::paths::Env;
use git::Git;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

pub(super) use refs::{BranchTip, head_ref, local_branches};

pub(super) const REGISTRY: &str = ".oah/designs";
const METADATA_LIMIT: usize = 4096;
const LISTING_LIMIT: usize = 16 * 1024 * 1024;

#[derive(Debug)]
pub enum AuthorityError {
    RefUnavailable { reference: String, problem: String },
    Design(DesignError),
}

impl From<DesignError> for AuthorityError {
    fn from(error: DesignError) -> Self {
        Self::Design(error)
    }
}

impl fmt::Display for AuthorityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RefUnavailable { reference, problem } if problem.starts_with(".oah/designs/") => {
                write!(f, "{reference}:{problem}")
            }
            Self::RefUnavailable { problem, .. } => f.write_str(problem),
            Self::Design(_) => write!(f, "{}: {}", self.code(), self.message()),
        }
    }
}

impl Coded for AuthorityError {
    fn code(&self) -> &'static str {
        match self {
            Self::RefUnavailable { .. } => FRESHNESS_UNKNOWN_CODE,
            Self::Design(error) => error.code(),
        }
    }

    fn message(&self) -> String {
        match self {
            Self::RefUnavailable { .. } => self.to_string(),
            Self::Design(error)
                if error.kind == DesignErrorKind::Limit
                    && error.path.starts_with("refs/heads/") =>
            {
                format!("{} {}", error.path, error.problem)
            }
            Self::Design(error) => error.message(),
        }
    }
}

impl AuthorityError {
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::RefUnavailable { .. } => 69,
            Self::Design(error) => error.exit_code(),
        }
    }
}

impl std::error::Error for AuthorityError {}

/// The recursive leaf entries of a verified commit under `.oah/designs`.
/// The branch is looked up during `open`. Reads use the listed object IDs.
pub struct GitRefReader {
    git: Git,
    commit: String,
    entries: BTreeMap<Vec<u8>, Entry>,
}

impl fmt::Debug for GitRefReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitRefReader")
            .field("reference", &self.git.reference)
            .field("commit", &self.commit)
            .finish_non_exhaustive()
    }
}

impl GitRefReader {
    pub fn open(env: &Env, repository: &Path, reference: &str) -> Result<Self, AuthorityError> {
        Self::open_ref(env, repository, reference, REGISTRY)
    }

    pub(super) fn open_project(
        env: &Env,
        repository: &Path,
        reference: &str,
        project: &str,
    ) -> Result<Self, AuthorityError> {
        Self::open_ref(env, repository, reference, &format!("{REGISTRY}/{project}"))
    }

    fn open_ref(
        env: &Env,
        repository: &Path,
        reference: &str,
        prefix: &str,
    ) -> Result<Self, AuthorityError> {
        if !valid_branch(reference) {
            return Err(unavailable(
                reference,
                format!("{reference} is not an exact full branch ref"),
            ));
        }
        let git = Git::new(env, repository, reference)?;
        let missing_commit = || git.unavailable(format!("{reference} does not name a commit here"));
        let resolved = git
            .run(
                &["show-ref", "--verify", "--hash", reference],
                METADATA_LIMIT,
                None,
            )
            .map_err(|_| missing_commit())?;
        let commit = object_id(resolved.trim_ascii()).ok_or_else(missing_commit)?;
        Self::open_commit(git, commit, prefix)
    }

    fn open_commit(git: Git, commit: &str, prefix: &str) -> Result<Self, AuthorityError> {
        let kind = git.run(&["cat-file", "-t", commit], METADATA_LIMIT, None)?;
        if kind.trim_ascii() != b"commit" {
            return Err(git.unavailable(format!("{} does not name a commit here", git.reference)));
        }
        let listing = git.run(
            &["ls-tree", "-r", "-z", "--full-tree", commit, "--", prefix],
            LISTING_LIMIT,
            None,
        )?;
        let entries =
            parse_listing(&listing).ok_or_else(|| git.unavailable("invalid tree listing"))?;
        Ok(Self {
            git,
            commit: commit.into(),
            entries,
        })
    }

    pub fn commit(&self) -> &str {
        &self.commit
    }

    fn regular_entry(&self, path: &str) -> Result<Option<&Entry>, DesignError> {
        match self.entries.get(path.as_bytes()) {
            Some(entry) if !entry.regular => Err(self.path_error(path, "is not a regular file")),
            entry => Ok(entry),
        }
    }

    fn path_error(&self, path: &str, problem: impl Into<String>) -> DesignError {
        DesignError::limit(&format!("{}:{path}", self.git.reference), problem)
    }

    fn blob(&self, path: &str, oid: &str) -> Result<Vec<u8>, AuthorityError> {
        let request = format!("{oid}\n");
        let info = self.git.run(
            &["cat-file", "--batch-check"],
            METADATA_LIMIT,
            Some(request.as_bytes()),
        )?;
        let size = self.blob_size(path, oid, &info)?;
        let data = self
            .git
            .run(&["cat-file", "blob", oid], size.max(METADATA_LIMIT), None)?;
        if data.len() != size {
            return Err(self.unexpected_size(path));
        }
        Ok(data)
    }

    fn blob_size(&self, path: &str, oid: &str, header: &[u8]) -> Result<usize, AuthorityError> {
        let not_blob = || self.git.unavailable(format!("{path} is not a file"));
        let size = parse_blob_size(oid, header).ok_or_else(not_blob)?;
        if size > MAX_RECORD_BYTES as u64 {
            return Err(self
                .path_error(
                    path,
                    format!("is {size} bytes, over the {MAX_RECORD_BYTES}-byte limit"),
                )
                .into());
        }
        usize::try_from(size).map_err(|_| not_blob())
    }

    fn unexpected_size(&self, path: &str) -> AuthorityError {
        self.git
            .unavailable(format!("{path} has an unexpected blob size"))
    }
}

impl RecordSource for GitRefReader {
    type Error = AuthorityError;

    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, Self::Error> {
        let entry = self.regular_entry(path)?;
        entry
            .and_then(|entry| entry.readable_oid(path))
            .map(|oid| self.blob(path, oid))
            .transpose()
    }

    fn list_dir(&self, path: &str) -> Result<Vec<String>, Self::Error> {
        let prefix = format!("{}/", path.trim_end_matches('/')).into_bytes();
        let mut names = BTreeSet::new();
        for (name, _) in self.entries.range(prefix.clone()..) {
            let Some(tail) = name.strip_prefix(prefix.as_slice()) else {
                break;
            };
            let component = tail.split(|byte| *byte == b'/').next().unwrap_or_default();
            // Preserve valid ancestors of names that the UTF-8 RecordSource cannot represent.
            if let Ok(name) = std::str::from_utf8(component) {
                names.insert(name);
                if names.len() > MAX_DIRECTORY_ENTRIES {
                    return Err(self
                        .path_error(path, "too many design directory entries")
                        .into());
                }
            }
        }
        Ok(names.into_iter().map(str::to_owned).collect())
    }

    fn preflight_batch(&self, paths: &[String]) -> Result<(), Self::Error> {
        for path in paths {
            self.regular_entry(path)?;
        }
        Ok(())
    }

    fn read_history(
        &self,
        paths: &[String],
        budget: &mut HistoryBudget,
    ) -> Result<Vec<Option<Vec<u8>>>, Self::Error> {
        self.history(paths, budget)
    }
}

struct Entry {
    oid: String,
    regular: bool,
}

impl Entry {
    fn readable_oid(&self, path: &str) -> Option<&str> {
        // The released line-delimited blob reader checks the mode but skips LF names.
        (!path.contains('\n')).then_some(&self.oid)
    }
}

fn parse_blob_size(oid: &str, header: &[u8]) -> Option<u64> {
    let mut fields = std::str::from_utf8(header).ok()?.split_ascii_whitespace();
    match (fields.next(), fields.next(), fields.next(), fields.next()) {
        (Some(actual), Some("blob"), Some(size), None) if actual == oid => size.parse().ok(),
        _ => None,
    }
}

fn parse_listing(listing: &[u8]) -> Option<BTreeMap<Vec<u8>, Entry>> {
    let mut entries = BTreeMap::new();
    if listing.is_empty() {
        return Some(entries);
    }
    for line in listing.strip_suffix(b"\0")?.split(|byte| *byte == 0) {
        let mut columns = line.splitn(2, |byte| *byte == b'\t');
        let mut fields = columns.next()?.split(|byte| *byte == b' ');
        let path = columns.next()?;
        let (Some(mode), Some(kind), Some(oid), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return None;
        };
        let entry = Entry {
            oid: object_id(oid)?.to_owned(),
            regular: matches!((mode, kind), (b"100644" | b"100755", b"blob")),
        };
        entries.insert(path.to_vec(), entry);
    }
    Some(entries)
}

fn object_id(bytes: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(bytes).ok()?;
    (matches!(text.len(), 40 | 64) && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .then_some(text)
}

fn unavailable(reference: &str, problem: impl Into<String>) -> AuthorityError {
    AuthorityError::RefUnavailable {
        reference: reference.into(),
        problem: problem.into(),
    }
}
