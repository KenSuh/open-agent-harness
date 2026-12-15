use super::authority::{REGISTRY, head_ref, local_branches};
use super::store::{check_id, check_part, pointer_path, project_record_path, verify_context_parts};
use super::{
    AuthorityError, DesignError, DesignErrorKind, DesignRecord, FRESHNESS_UNKNOWN_CODE,
    GitRefReader, HistoryBudget, ProjectRecord, RecordSource, RevisionInfo, WorktreeError,
    WorktreeReader, load_design, load_project,
};
use crate::{Coded, paths::Env};
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::time::{Duration, Instant};

const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub enum DesignReadError {
    Worktree(WorktreeError),
    Authority(AuthorityError),
    Resolution {
        code: &'static str,
        message: String,
        exit_code: u8,
    },
}

impl Coded for DesignReadError {
    fn code(&self) -> &'static str {
        match self {
            Self::Worktree(error) => error.code(),
            Self::Authority(error) => error.code(),
            Self::Resolution { code, .. } => code,
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Worktree(error) => error.message(),
            Self::Authority(error) => error.message(),
            Self::Resolution { message, .. } => message.clone(),
        }
    }
}

impl DesignReadError {
    pub(crate) fn refusal(code: &'static str, message: String) -> Self {
        Self::Resolution {
            code,
            message,
            exit_code: 1,
        }
    }

    pub(crate) fn unknown(message: String) -> Self {
        unknown(message)
    }

    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Worktree(error) => error.exit_code(),
            Self::Authority(error) => error.exit_code(),
            Self::Resolution { exit_code, .. } => *exit_code,
        }
    }
}

impl fmt::Display for DesignReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for DesignReadError {}

impl From<WorktreeError> for DesignReadError {
    fn from(error: WorktreeError) -> Self {
        Self::Worktree(error)
    }
}

impl From<AuthorityError> for DesignReadError {
    fn from(error: AuthorityError) -> Self {
        Self::Authority(error)
    }
}

impl From<DesignError> for DesignReadError {
    fn from(error: DesignError) -> Self {
        Self::Resolution {
            code: error.code(),
            message: error.message(),
            exit_code: error.exit_code(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesignReadDiagnostic {
    pub code: &'static str,
    pub message: String,
    pub level: &'static str,
}

impl DesignReadDiagnostic {
    fn warning(code: &'static str, message: String) -> Self {
        Self {
            code,
            message,
            level: "warning",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum DesignSource<'a> {
    Worktree(&'a WorktreeReader),
    Authority(&'a GitRefReader),
}

impl DesignSource<'_> {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Worktree(_) => "worktree",
            Self::Authority(_) => "authority",
        }
    }

    pub(crate) fn read_texts(
        self,
        info: &RevisionInfo,
        budget: &mut HistoryBudget,
    ) -> Result<BTreeMap<String, String>, DesignReadError> {
        match self {
            Self::Worktree(reader) => Ok(super::store::read_texts(reader, info, budget)?),
            Self::Authority(reader) => Ok(super::store::read_texts(reader, info, budget)?),
        }
    }
}

pub(crate) fn validate_part(part: &str) -> Result<(), DesignReadError> {
    Ok(check_part(part)?)
}

pub(crate) fn validate_ids(project: &str, design: &str) -> Result<(), DesignReadError> {
    check_id(project, "project")?;
    Ok(check_id(design, "design")?)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesignFreshness {
    Current,
    Behind,
    Unknown,
}

impl DesignFreshness {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Behind => "behind",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug)]
pub struct ResolvedProject<'a> {
    worktree: &'a WorktreeReader,
    project: ProjectRecord,
    authority: Option<GitRefReader>,
    local: Option<ProjectRecord>,
    freshness: DesignFreshness,
    diagnostics: Vec<DesignReadDiagnostic>,
}

impl ResolvedProject<'_> {
    pub fn project(&self) -> &ProjectRecord {
        &self.project
    }

    pub fn local_project(&self) -> Option<&ProjectRecord> {
        match self.authority {
            Some(_) => self.local.as_ref(),
            None => Some(&self.project),
        }
    }

    pub fn source(&self) -> DesignSource<'_> {
        match &self.authority {
            Some(reader) => DesignSource::Authority(reader),
            None => DesignSource::Worktree(self.worktree),
        }
    }

    pub fn freshness(&self) -> DesignFreshness {
        self.freshness
    }

    pub fn diagnostics(&self) -> &[DesignReadDiagnostic] {
        &self.diagnostics
    }

    pub fn resolve_design(&self, design: &str) -> Result<ResolvedDesign<'_>, DesignReadError> {
        check_id(design, "design")?;
        let project = &self.project.id;
        let local_pointer = self.worktree.read(&pointer_path(project, design))?;
        let mut diagnostics = self.diagnostics.clone();
        let Some(authority) = &self.authority else {
            let record = load_design(self.worktree, &self.project, design)?;
            return Ok(self.worktree_design(record, self.freshness, diagnostics));
        };

        let local_project = self.local.as_ref();
        let local = match local_project
            .map(|p| load_design(self.worktree, p, design))
            .transpose()
        {
            Ok(record) => record,
            Err(error @ WorktreeError::Busy(_)) => return Err(error.into()),
            Err(WorktreeError::Design(_) | WorktreeError::PathInvalid(_)) => None,
        };
        let record = match load_design(authority, &self.project, design) {
            Ok(record) => record,
            Err(error) => {
                let Some(local) = local else {
                    return Err(error.into());
                };
                diagnostics.push(DesignReadDiagnostic::warning(
                    FRESHNESS_UNKNOWN_CODE,
                    format!("cannot read the authority design ({error}); showing this worktree's copy, which may be old"),
                ));
                return Ok(self.worktree_design(local, DesignFreshness::Unknown, diagnostics));
            }
        };

        let freshness = if local
            .as_ref()
            .is_some_and(|local| local.pointer == record.pointer)
        {
            DesignFreshness::Current
        } else {
            let have = local.as_ref().map_or_else(
                || "no copy".to_owned(),
                |local| format!("revision {}", local.current().revision),
            );
            diagnostics.push(DesignReadDiagnostic::warning(
                "OAH_DESIGN_BEHIND",
                format!(
                    "this worktree has {have} of {project}/{design}; {} has revision {}",
                    short_ref(&self.project.authority),
                    record.current().revision,
                ),
            ));
            DesignFreshness::Behind
        };
        let unverified_local_pointer = if local.is_none() { local_pointer } else { None };
        Ok(ResolvedDesign {
            record,
            source: DesignSource::Authority(authority),
            freshness,
            diagnostics,
            worktree: self.worktree,
            local_project,
            local,
            unverified_local_pointer,
        })
    }

    fn worktree_design<'a>(
        &'a self,
        record: DesignRecord<'a>,
        freshness: DesignFreshness,
        diagnostics: Vec<DesignReadDiagnostic>,
    ) -> ResolvedDesign<'a> {
        ResolvedDesign {
            local_project: Some(record.project),
            record,
            source: DesignSource::Worktree(self.worktree),
            freshness,
            diagnostics,
            worktree: self.worktree,
            local: None,
            unverified_local_pointer: None,
        }
    }
}

#[derive(Debug)]
pub struct ResolvedDesign<'a> {
    pub record: DesignRecord<'a>,
    pub source: DesignSource<'a>,
    pub freshness: DesignFreshness,
    pub diagnostics: Vec<DesignReadDiagnostic>,
    worktree: &'a WorktreeReader,
    local_project: Option<&'a ProjectRecord>,
    local: Option<DesignRecord<'a>>,
    unverified_local_pointer: Option<Vec<u8>>,
}

impl<'a> ResolvedDesign<'a> {
    pub fn verify_context_parts(&self) -> Result<(), DesignReadError> {
        match self.source {
            DesignSource::Authority(reader) => verify_context_parts(reader, &self.record)?,
            DesignSource::Worktree(reader) => verify_context_parts(reader, &self.record)?,
        }
        Ok(())
    }

    pub fn local_project(&self) -> Option<&'a ProjectRecord> {
        self.local_project
    }

    pub fn local_record(&self) -> Option<&DesignRecord<'a>> {
        match self.source {
            DesignSource::Worktree(_) => Some(&self.record),
            DesignSource::Authority(_) => self.local.as_ref(),
        }
    }

    /// Call after acquiring page and history content. Re-resolve on a change to either local record.
    pub fn local_unchanged(&self) -> Result<bool, WorktreeError> {
        let project = &self.record.project.id;
        let before_project = self
            .local_project
            .map(|project| project.record_bytes.as_slice());
        if self
            .worktree
            .read(&project_record_path(project))?
            .as_deref()
            != before_project
        {
            return Ok(false);
        }
        let before_pointer = self
            .local_record()
            .map_or(self.unverified_local_pointer.as_deref(), |record| {
                Some(record.pointer_bytes.as_slice())
            });
        let path = pointer_path(project, &self.record.pointer.design);
        Ok(self.worktree.read(&path)?.as_deref() == before_pointer)
    }
}

pub fn resolve_project<'a>(
    env: &Env,
    worktree: &'a WorktreeReader,
    project: &str,
) -> Result<ResolvedProject<'a>, DesignReadError> {
    let local = match load_project(worktree, project) {
        Ok(local) => Some(local),
        Err(WorktreeError::Design(error)) if error.kind == DesignErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let root = worktree.root();
    let head = head_ref(env, root);
    let Some(local) = local else {
        let (record, reader) = discover_project(env, root, project)?;
        if head.as_deref() == Some(record.authority.as_str()) {
            return Err(not_found(format!(
                "project {project} is missing from its authority worktree"
            )));
        }
        let diagnostics = vec![not_authority(project, head.as_deref(), &record.authority)];
        return Ok(ResolvedProject {
            worktree,
            project: record,
            authority: Some(reader),
            local: None,
            freshness: DesignFreshness::Unknown,
            diagnostics,
        });
    };
    if head.as_deref() == Some(local.authority.as_str()) {
        return Ok(ResolvedProject {
            worktree,
            project: local,
            authority: None,
            local: None,
            freshness: DesignFreshness::Current,
            diagnostics: Vec::new(),
        });
    }

    let authority = &local.authority;
    let mut diagnostics = vec![not_authority(project, head.as_deref(), authority)];
    let committed = GitRefReader::open_project(env, root, authority, project).and_then(|reader| {
        let record = load_project(&reader, project)?;
        if record.uid != local.uid || record.authority != *authority {
            return Err(AuthorityError::RefUnavailable {
                reference: authority.clone(),
                problem: format!(
                    "project {project} on {} has another uid or names another authority",
                    short_ref(authority)
                ),
            });
        }
        Ok((record, reader))
    });
    let (project, authority_reader, local) = match committed {
        Ok((project, reader)) => (project, Some(reader), Some(local)),
        Err(error) => {
            diagnostics.push(DesignReadDiagnostic::warning(
                FRESHNESS_UNKNOWN_CODE,
                format!(
                    "cannot read the authority copy on {} ({error}); showing this worktree's copy, which may be old",
                    short_ref(authority),
                ),
            ));
            (local, None, None)
        }
    };
    Ok(ResolvedProject {
        worktree,
        project,
        authority: authority_reader,
        local,
        freshness: DesignFreshness::Unknown,
        diagnostics,
    })
}

fn discover_project(
    env: &Env,
    root: &Path,
    project: &str,
) -> Result<(ProjectRecord, GitRefReader), DesignReadError> {
    let deadline = Instant::now() + CATALOG_TIMEOUT;
    let unavailable = |error: AuthorityError| {
        unknown(format!(
            "cannot enumerate committed design authority: {error}"
        ))
    };
    let check_time = || {
        if Instant::now() >= deadline {
            return Err(unknown(
                "cannot enumerate committed design authority: the read deadline expired".into(),
            ));
        }
        Ok(())
    };
    let branches = local_branches(env, root).map_err(unavailable)?;
    let mut refs = Vec::new();
    let mut first_candidate = None;
    let mut first_error = None;
    for branch in branches {
        check_time()?;
        let reader = branch.open_registry(env, root).map_err(unavailable)?;
        let mut candidate = None;
        for name in reader.list_dir(REGISTRY).map_err(unavailable)? {
            check_time()?;
            if check_id(&name, "project").is_err() {
                continue;
            }
            let path = project_record_path(&name);
            let registration = match reader.read(&path) {
                Ok(Some(bytes)) if name == project => {
                    ProjectRecord::decode(&bytes, &path, &name).map_err(AuthorityError::from)
                }
                Ok(_) => continue,
                Err(error @ AuthorityError::Design(_)) if name == project => Err(error),
                Err(AuthorityError::Design(_)) => continue,
                Err(error) => return Err(unavailable(error)),
            };
            match registration {
                Ok(record) if record.authority == branch.reference => candidate = Some(record),
                Ok(_) => {}
                Err(error) => {
                    first_error.get_or_insert_with(|| DesignReadError::Resolution {
                        code: error.code(),
                        message: format!("{}:{path}: {error}", branch.reference),
                        exit_code: error.exit_code(),
                    });
                }
            }
        }
        if let Some(record) = candidate {
            refs.push(branch.reference);
            if first_candidate.is_none() {
                first_candidate = Some((record, reader));
            }
        }
    }
    check_time()?;
    if refs.len() > 1 {
        return Err(unknown(format!(
            "ambiguous authority evidence for project {project}: {}; select the project's existing registration before reading it",
            refs.join(", "),
        )));
    }
    first_candidate.ok_or_else(|| match first_error {
        Some(error) => error,
        None => not_found(format!(
            "no local registration or committed authority evidence for project {project}"
        )),
    })
}

fn not_found(message: String) -> DesignReadError {
    DesignError::new(DesignErrorKind::NotFound, "", message).into()
}

fn unknown(message: String) -> DesignReadError {
    DesignReadError::Resolution {
        code: FRESHNESS_UNKNOWN_CODE,
        message,
        exit_code: 69,
    }
}

fn short_ref(reference: &str) -> &str {
    reference.strip_prefix("refs/heads/").unwrap_or(reference)
}

fn not_authority(project: &str, head: Option<&str>, authority: &str) -> DesignReadDiagnostic {
    let where_ = head.map_or_else(
        || "at a detached HEAD".to_owned(),
        |head| format!("on {}", short_ref(head)),
    );
    DesignReadDiagnostic {
        code: "OAH_DESIGN_NOT_AUTHORITY",
        message: format!(
            "this worktree is {where_}; designs of {project} change on {}, so oah reads that branch's committed copy",
            short_ref(authority),
        ),
        level: "info",
    }
}
