//! Source selection, verification and pure construction of version-1 Design records.
//! Only records are verified here. Part files and page freshness are separate.

mod authority;
mod budget;
mod journal;
mod model;
pub(crate) mod pages;
mod resolution;
mod store;
mod wire;
mod worktree;

pub use authority::{AuthorityError, GitRefReader};
#[doc(hidden)]
pub use budget::HistoryBudget;
pub use journal::{
    DesignJournal, JournalError, JournalFile, JournalKind, JournalLog, JournalPage, JournalPointer,
    JournalPointerRole, PointerState, RebuiltJournal,
};
pub(crate) use journal::{event_key, project_event_key};
pub use model::{
    AcceptanceInfo, Accepted, BuiltAcceptance, BuiltRevision, Current, DesignChange, Parent,
    Pointer, Previous, ProjectRecord, RevisionInfo, SaveRevision,
};
pub use resolution::{
    DesignFreshness, DesignReadDiagnostic, DesignReadError, DesignSource, ResolvedDesign,
    ResolvedProject, resolve_project,
};
pub(crate) use resolution::{
    ProjectCatalog, design_names, local_project_names, resolve_with_catalog, validate_ids,
    validate_part,
};
pub use store::{DesignRecord, RecordSource, load_design, load_project};
pub(crate) use store::{
    check_id, check_part, checked_part, entry_number, pointer_path, project_record_path, read_texts,
};
pub(crate) use wire::{MAX_DIGITS, decimal, valid_branch, valid_digest, valid_event, valid_uid};
pub use worktree::{WorktreeError, WorktreeReader};

use crate::Coded;
use std::fmt;

const FRESHNESS_UNKNOWN_CODE: &str = "OAH_DESIGN_FRESHNESS_UNKNOWN";

/// Largest input allowed by the released authority reader. A worktree
/// adapter must enforce its smaller 4 MiB limit before returning bytes.
pub const MAX_RECORD_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_HISTORY_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_HISTORY_READS: usize = 65_536;
pub const MAX_DIRECTORY_ENTRIES: usize = 65_536;

fn check_size(path: &str, bytes: usize) -> Result<(), DesignError> {
    if bytes > MAX_RECORD_BYTES {
        return Err(DesignError::limit(
            path,
            format!("{bytes} bytes, over the {MAX_RECORD_BYTES}-byte limit"),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignErrorKind {
    Corrupt,
    NotFound,
    InvalidId,
    InputInvalid,
    ContextStale,
    RevisionConflict,
    Limit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignError {
    pub kind: DesignErrorKind,
    pub path: String,
    pub problem: String,
}

impl DesignError {
    fn new(kind: DesignErrorKind, path: &str, problem: impl Into<String>) -> Self {
        Self {
            kind,
            path: path.into(),
            problem: problem.into(),
        }
    }

    fn corrupt(path: &str, problem: impl Into<String>) -> Self {
        Self::new(DesignErrorKind::Corrupt, path, problem)
    }

    fn limit(path: &str, problem: impl Into<String>) -> Self {
        Self::new(DesignErrorKind::Limit, path, problem)
    }

    pub fn exit_code(&self) -> u8 {
        match self.kind {
            DesignErrorKind::Corrupt | DesignErrorKind::Limit => 69,
            _ => 1,
        }
    }
}

impl Coded for DesignError {
    fn code(&self) -> &'static str {
        match self.kind {
            DesignErrorKind::Corrupt => "OAH_DESIGN_CORRUPT",
            DesignErrorKind::NotFound => "OAH_DESIGN_NOT_FOUND",
            DesignErrorKind::InvalidId => "OAH_DESIGN_ID_INVALID",
            DesignErrorKind::InputInvalid => "OAH_DESIGN_INPUT_INVALID",
            DesignErrorKind::ContextStale => "OAH_DESIGN_CONTEXT_STALE",
            DesignErrorKind::RevisionConflict => "OAH_DESIGN_REVISION_CONFLICT",
            DesignErrorKind::Limit => "OAH_DESIGN_PATH_INVALID",
        }
    }

    fn message(&self) -> String {
        match self.kind {
            DesignErrorKind::Corrupt => format!(
                "{}: {}. oah never repairs design records; restore the file from git (for example \
                 `git checkout -- <path>`) or from the authority branch, then retry",
                self.path, self.problem
            ),
            DesignErrorKind::Limit => format!("{}: {}", self.path, self.problem),
            _ => self.problem.clone(),
        }
    }
}

impl fmt::Display for DesignError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for DesignError {}
