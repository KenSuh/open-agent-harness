use super::authority::{BranchTip, REGISTRY, head_ref, local_branches};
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

    pub(crate) fn is_unavailable(&self) -> bool {
        matches!(
            self,
            Self::Worktree(WorktreeError::Busy(_))
                | Self::Authority(AuthorityError::RefUnavailable { .. })
        )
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

    pub(crate) fn design_names(&self) -> Result<Vec<String>, DesignReadError> {
        match self.source() {
            DesignSource::Worktree(reader) => design_names(reader, &self.project.id),
            DesignSource::Authority(reader) => design_names(reader, &self.project.id),
        }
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
    resolve_with_catalog(env, worktree, project, None)
}

pub(crate) fn resolve_with_catalog<'a>(
    env: &Env,
    worktree: &'a WorktreeReader,
    project: &str,
    catalog: Option<&ProjectCatalog>,
) -> Result<ResolvedProject<'a>, DesignReadError> {
    let local = match load_project(worktree, project) {
        Ok(local) => Some(local),
        Err(WorktreeError::Design(error)) if error.kind == DesignErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let root = worktree.root();
    let head = head_ref(env, root);
    let Some(local) = local else {
        let (record, reader) = match catalog {
            Some(catalog) => catalog.find(env, root, project),
            None => ProjectCatalog::scan(env, root, Some(project))?.find(env, root, project),
        }?;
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

pub(crate) fn local_project_names(reader: &WorktreeReader) -> Result<Vec<String>, DesignReadError> {
    let mut names = Vec::new();
    for name in reader.list_dir(REGISTRY)? {
        if check_id(&name, "project").is_err() {
            continue;
        }
        match reader.read(&project_record_path(&name)) {
            Ok(None) => continue,
            Ok(Some(_)) => (),
            Err(error @ WorktreeError::Busy(_)) => return Err(error.into()),
            Err(_) => {
                reader.list_dir(&format!("{REGISTRY}/{name}"))?;
            }
        }
        names.push(name);
    }
    Ok(names)
}

pub(crate) fn design_names<S: RecordSource>(
    reader: &S,
    project: &str,
) -> Result<Vec<String>, DesignReadError>
where
    DesignReadError: From<S::Error>,
{
    let mut names = Vec::new();
    for name in reader.list_dir(&format!("{REGISTRY}/{project}"))? {
        if check_id(&name, "design").is_err() {
            continue;
        }
        match reader.read(&pointer_path(project, &name)) {
            Ok(None) => continue,
            Err(error) => {
                let error = DesignReadError::from(error);
                if error.is_unavailable() {
                    return Err(error);
                }
            }
            Ok(Some(_)) => (),
        }
        names.push(name);
    }
    Ok(names)
}

#[derive(Default)]
pub(crate) struct ProjectCatalog {
    projects: BTreeMap<String, Vec<BranchTip>>,
    errors: BTreeMap<String, Vec<(String, DesignReadError)>>,
    error_order: Vec<String>,
}

impl ProjectCatalog {
    pub(crate) fn read(env: &Env, root: &Path) -> Result<Self, DesignReadError> {
        Self::scan(env, root, None)
    }

    fn scan(env: &Env, root: &Path, project: Option<&str>) -> Result<Self, DesignReadError> {
        let mut catalog = Self::default();
        let deadline = Instant::now() + CATALOG_TIMEOUT;
        for branch in local_branches(env, root).map_err(catalog_unavailable)? {
            check_catalog_time(deadline)?;
            let reader = branch
                .open_registry(env, root)
                .map_err(catalog_unavailable)?;
            for name in reader.list_dir(REGISTRY).map_err(catalog_unavailable)? {
                check_catalog_time(deadline)?;
                if check_id(&name, "project").is_err() {
                    continue;
                }
                let path = project_record_path(&name);
                let selected = project.is_none_or(|project| project == name);
                let record = match reader.read(&path) {
                    Ok(Some(bytes)) if selected => {
                        ProjectRecord::decode(&bytes, &path, &name).map_err(AuthorityError::from)
                    }
                    Err(error @ AuthorityError::Design(_)) if selected => Err(error),
                    Ok(_) | Err(AuthorityError::Design(_)) => continue,
                    Err(error) => return Err(catalog_unavailable(error)),
                };
                match record {
                    Ok(record) if record.authority == branch.reference => {
                        catalog
                            .projects
                            .entry(name)
                            .or_default()
                            .push(branch.clone());
                    }
                    Ok(_) => (),
                    Err(error @ AuthorityError::Design(_)) => {
                        let path = format!("{}:{path}", branch.reference);
                        let error = DesignReadError::Resolution {
                            code: error.code(),
                            message: format!("{path}: {error}"),
                            exit_code: error.exit_code(),
                        };
                        let errors = catalog.errors.entry(name.clone()).or_default();
                        if errors.is_empty() {
                            catalog.error_order.push(name);
                        }
                        errors.push((path, error));
                    }
                    Err(error) => return Err(catalog_unavailable(error)),
                }
            }
        }
        check_catalog_time(deadline)?;
        Ok(catalog)
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = &String> {
        self.projects.keys()
    }

    pub(crate) fn errors(
        &self,
        project: Option<&str>,
    ) -> impl Iterator<Item = &(String, DesignReadError)> {
        self.error_order
            .iter()
            .filter(move |name| project.is_none_or(|project| project == *name))
            .flat_map(|name| &self.errors[name])
    }

    fn find(
        &self,
        env: &Env,
        root: &Path,
        project: &str,
    ) -> Result<(ProjectRecord, GitRefReader), DesignReadError> {
        match self.projects.get(project).map(Vec::as_slice) {
            Some([branch]) => {
                let reader = branch.open_project(env, root, project)?;
                let record = load_project(&reader, project)?;
                Ok((record, reader))
            }
            Some(branches) => Err(ambiguous_authority(
                project,
                branches.iter().map(|branch| branch.reference.as_str()),
            )),
            None => match self.errors.get(project).and_then(|errors| errors.first()) {
                Some((_, error)) => Err(DesignReadError::Resolution {
                    code: error.code(),
                    message: error.message(),
                    exit_code: error.exit_code(),
                }),
                None => Err(no_project(project)),
            },
        }
    }
}

fn check_catalog_time(deadline: Instant) -> Result<(), DesignReadError> {
    if Instant::now() >= deadline {
        return Err(unknown(
            "cannot enumerate committed design authority: the read deadline expired".into(),
        ));
    }
    Ok(())
}

fn catalog_unavailable(error: AuthorityError) -> DesignReadError {
    unknown(format!(
        "cannot enumerate committed design authority: {error}"
    ))
}

fn ambiguous_authority<'a>(project: &str, refs: impl Iterator<Item = &'a str>) -> DesignReadError {
    let refs = refs.collect::<Vec<_>>().join(", ");
    unknown(format!(
        "ambiguous authority evidence for project {project}: {refs}; select the project's existing registration before reading it"
    ))
}

fn no_project(project: &str) -> DesignReadError {
    not_found(format!(
        "no local registration or committed authority evidence for project {project}"
    ))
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
