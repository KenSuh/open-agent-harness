mod projection;
mod write;

pub use write::{
    DesignRevisionCommand, DesignRevisionRequest, reconcile_design, recover_design,
    write_design_project, write_design_revision,
};

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::Path,
};

use chrono::{DateTime, Datelike, SecondsFormat, Utc};
use serde::Serialize;

use super::DesignDiagnostic;
use crate::design_records::{
    DesignError, DesignErrorKind, DesignJournal, JournalKind, JournalLog, JournalPointer,
    JournalPointerRole, MAX_DIRECTORY_ENTRIES, MAX_RECORD_BYTES, ProjectRecord, RecordSource,
    check_id, load_project, pages, project_event_key, project_record_path, valid_branch,
    valid_event, valid_uid,
};
use crate::fsx::Fingerprint;
use crate::intent::{python_repr, python_space};
use crate::{Coded, wiki};

#[derive(Clone, Copy)]
pub enum DesignProjectOperation<'a> {
    Add { uid: &'a str },
    Rename,
}

/// Resolved snapshot inputs. The caller supplies the clock, event, branch and any new UID.
/// `wiki_dir` is the resolved repository-relative POSIX path (`.` for the root).
pub struct DesignProjectRequest<'a> {
    pub operation: DesignProjectOperation<'a>,
    pub project: &'a str,
    pub title: &'a str,
    pub event: &'a str,
    pub head: Option<&'a str>,
    pub now: DateTime<Utc>,
    pub today: wiki::LogDate,
    pub root: &'a str,
    pub common_dir: &'a str,
    pub wiki_dir: &'a str,
    pub index_line_limit: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DesignProjectAction {
    Registered,
    Present,
    Renamed,
    Unchanged,
}

/// Compare the captured bytes before publishing any proposed projection edit.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct DesignProjectEdit {
    pub path: String,
    pub before: Option<Vec<u8>>,
    pub after: Vec<u8>,
}

pub struct DesignProjectPlan {
    pub action: DesignProjectAction,
    pub event: String,
    pub page: String,
    pub journal: Option<DesignJournal>,
    /// Changed project page and index, in that order. Values are snapshot bytes.
    pub edits: Vec<DesignProjectEdit>,
    pub diagnostics: Vec<DesignDiagnostic>,
}

#[derive(Debug)]
pub struct DesignProjectPlanError {
    code: &'static str,
    message: String,
    exit: u8,
}

impl DesignProjectPlanError {
    fn new(code: &'static str, message: impl Into<String>, exit: u8) -> Self {
        Self {
            code,
            message: message.into(),
            exit,
        }
    }

    pub fn exit_code(&self) -> u8 {
        self.exit
    }
}

impl Coded for DesignProjectPlanError {
    fn code(&self) -> &'static str {
        self.code
    }

    fn message(&self) -> String {
        self.message.clone()
    }
}

impl fmt::Display for DesignProjectPlanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for DesignProjectPlanError {}

impl From<DesignError> for DesignProjectPlanError {
    fn from(error: DesignError) -> Self {
        Self::new(error.code(), error.message(), error.exit_code())
    }
}

impl From<wiki::WikiError> for DesignProjectPlanError {
    fn from(error: wiki::WikiError) -> Self {
        Self::new(error.code(), error.message(), error.exit_code())
    }
}

type PlanResult<T> = Result<T, DesignProjectPlanError>;

impl From<crate::design_records::WorktreeError> for DesignProjectPlanError {
    fn from(error: crate::design_records::WorktreeError) -> Self {
        Self::new(error.code(), error.message(), error.exit_code())
    }
}

/// Plan the project mutation from a byte snapshot keyed by repository-relative POSIX paths.
/// Capture and validate the worktree, wiki layout, and recovery state before calling. The plan
/// covers the project record, its project page, and the index. The log is preflighted for its
/// journal intent. Registry scaffolding and individual design pages belong to journal application.
pub fn plan_design_project(
    request: DesignProjectRequest<'_>,
    files: &BTreeMap<String, Vec<u8>>,
) -> PlanResult<DesignProjectPlan> {
    plan_from_source(request, &Records(files), |path| {
        Ok(files.get(path).cloned())
    })
}

fn validate_input<'a>(project: &str, title: &'a str, event: &str) -> PlanResult<&'a str> {
    check_id(project, "project")?;
    let title = title.trim_matches(python_space);
    if title.is_empty()
        || title.chars().count() > 200
        || title.bytes().any(|b| b.is_ascii_control())
    {
        return Err(refused(
            "OAH_DESIGN_INPUT_INVALID",
            "give the title as one line of up to 200 characters, without tabs, control characters or characters UTF-8 cannot store",
        ));
    }
    if !valid_event(event) {
        return Err(refused(
            "OAH_DESIGN_ID_INVALID",
            format!(
                "event ID {}: use letters, digits, '.', '_' or '-' (up to 64, starting with a letter or digit)",
                python_repr(event)
            ),
        ));
    }
    Ok(title)
}

fn plan_from_source<S: RecordSource>(
    request: DesignProjectRequest<'_>,
    source: &S,
    read_wiki: impl Fn(&str) -> PlanResult<Option<Vec<u8>>>,
) -> PlanResult<DesignProjectPlan>
where
    DesignProjectPlanError: From<S::Error>,
{
    use DesignProjectAction::*;
    let DesignProjectRequest {
        operation,
        project,
        event,
        head,
        wiki_dir,
        ..
    } = request;
    let title = validate_input(project, request.title, event)?;
    validate_wiki_dir(wiki_dir)?;
    let wiki_path = |name: &str| {
        if wiki_dir == "." {
            name.into()
        } else {
            format!("{wiki_dir}/{name}")
        }
    };
    let index_path = wiki_path("index.md");
    let log_path = wiki_path("log.md");
    let missing = |path: &str| {
        let path = Path::new(request.root).join(path.replace('/', std::path::MAIN_SEPARATOR_STR));
        DesignProjectPlanError::new(
            "OAH_WIKI_MISSING",
            format!(
                "{} does not exist. Run `oah init` to scaffold the wiki, or set [wiki] dir in .oah/config.toml.",
                path.display()
            ),
            69,
        )
    };
    let index = read_wiki(&index_path)?.ok_or_else(|| missing(&index_path))?;
    let log = read_wiki(&log_path)?.ok_or_else(|| missing(&log_path))?;
    let page = wiki_path(&format!("designs/{project}.md"));
    let record_path = project_record_path(project);
    let input_invalid = |message| refused("OAH_DESIGN_INPUT_INVALID", message);

    let (action, kind, record, former) = match operation {
        DesignProjectOperation::Add { uid } => {
            if let Some(data) = source.read(&record_path)? {
                let old = ProjectRecord::decode(&data, &record_path, project)?;
                if old.title == title {
                    return Ok(noop(Present, page, old.event));
                }
                return Err(refused(
                    "OAH_DESIGN_EXISTS",
                    format!(
                        "project {project} is already registered as {}; rename it with `oah design project rename {project} --title <title>`",
                        python_repr(&old.title)
                    ),
                ));
            }
            let branch = head.ok_or_else(|| refused("OAH_DESIGN_NOT_AUTHORITY", "HEAD is detached; check out the branch where this project's designs will change, then retry"))?;
            if !valid_uid(uid) || !valid_branch(branch) || !(1..=9999).contains(&request.now.year())
            {
                return Err(input_invalid(
                    "project registration needs a 32-character lowercase hex UID, a local branch ref, and a valid UTC timestamp",
                ));
            }
            let at = request.now.to_rfc3339_opts(SecondsFormat::Secs, false);
            (
                Registered,
                JournalKind::Registered,
                ProjectRecord::registered(project, uid, title, branch, &at, event),
                None,
            )
        }
        DesignProjectOperation::Rename => {
            let mut old = load_project(source, project)?;
            require_authority(head, &old)?;
            if old.title == title {
                return Ok(noop(Unchanged, page, old.event));
            }
            let former = std::mem::replace(&mut old.title, title.into());
            old.former_titles.push(former.clone());
            old.title_revision += 1u8;
            (Renamed, JournalKind::Renamed, old, Some(former))
        }
    };

    let mut plan = noop(action, page, event.into());
    let current_page = read_wiki(&plan.page)?;
    projection::plan(
        &mut plan,
        source,
        &record,
        current_page.as_deref(),
        (index_path, &index),
        request.index_line_limit,
        projection::Mode::Strict,
    )?;
    let mut after = serde_json::to_vec_pretty(&record).expect("project fields serialize to JSON");
    after.push(b'\n');
    let before = former
        .as_ref()
        .map(|_| Fingerprint::of(&record.record_bytes).to_hex());
    ProjectRecord::decode(&after, &record_path, project)?;
    let alias = pages::clean(title, project);
    let link = format!("[[designs/{project}|{alias}]]");
    let (verb, body) = match former {
        Some(old) => (
            "renamed",
            format!("Project {link} was called {}.", pages::clean(&old, project)),
        ),
        None => (
            "registered",
            format!(
                "Project {link} is registered; its designs change on branch `{}`.",
                short_ref(&record.authority)
            ),
        ),
    };
    let key = project_event_key(kind, &record)?;
    let log_title = format!("Design project {project} {verb}");
    if !(1..=9999).contains(&request.today.year()) || !(1..=9999).contains(&request.now.year()) {
        return Err(input_invalid(
            "project changes need a valid UTC timestamp and log date",
        ));
    }
    wiki::add_entry(
        &log,
        &log_title,
        &format!("<!-- oah-design: {key} -->\n{body}"),
        request.today,
    )?;
    plan.journal = Some(DesignJournal {
        kind,
        root: request.root.into(),
        common_dir: request.common_dir.into(),
        branch: record.authority,
        created_at: Some(request.now.to_rfc3339_opts(SecondsFormat::Secs, false)),
        wiki_dir: Some(wiki_dir.into()),
        project: project.into(),
        design: None,
        event: event.into(),
        files: Vec::new(),
        pointer: JournalPointer {
            role: JournalPointerRole::Project,
            before,
            after,
        },
        log: JournalLog {
            key,
            title: log_title,
            body,
            date: request.today.to_string(),
        },
        page: None,
    });
    Ok(plan)
}

fn noop(action: DesignProjectAction, page: String, event: String) -> DesignProjectPlan {
    DesignProjectPlan {
        action,
        event,
        page,
        journal: None,
        edits: Vec::new(),
        diagnostics: Vec::new(),
    }
}

fn refused(code: &'static str, message: impl Into<String>) -> DesignProjectPlanError {
    DesignProjectPlanError::new(code, message, 1)
}

fn short_ref(branch: &str) -> &str {
    branch.strip_prefix("refs/heads/").unwrap_or(branch)
}

fn require_authority(head: Option<&str>, project: &ProjectRecord) -> PlanResult<()> {
    let branch = short_ref(&project.authority);
    let id = &project.id;
    let message = match head {
        None => format!(
            "HEAD is detached; designs of {id} change only on branch {branch}. Check it out (or use its worktree), then retry; reads work everywhere"
        ),
        Some(head) if head != project.authority => format!(
            "this worktree is on {}, but designs of {id} change only on {branch}. Switch to that branch (or its worktree), then retry; reads work here",
            short_ref(head)
        ),
        Some(_) => return Ok(()),
    };
    Err(refused("OAH_DESIGN_NOT_AUTHORITY", message))
}

fn validate_wiki_dir(dir: &str) -> PlanResult<()> {
    if dir != "."
        && (dir.contains(['\\', ':', '\0'])
            || dir.split('/').any(|part| matches!(part, "" | "." | "..")))
    {
        return Err(DesignProjectPlanError::new(
            "OAH_WIKI_MISSING",
            "[wiki] dir is outside this repository. Set [wiki] dir in .oah/config.toml to a folder inside the repository, then retry.",
            69,
        ));
    }
    let folded = caseless::default_case_fold_str(dir);
    if folded == ".oah" || folded == ".oah/designs" || folded.starts_with(".oah/designs/") {
        return Err(DesignProjectPlanError::new(
            "OAH_CONFIG_INVALID",
            format!(
                "[wiki] dir = {} puts the design pages ({dir}/designs) on top of the design records (.oah/designs). Set [wiki] dir in .oah/config.toml to another folder, then retry.",
                python_repr(dir)
            ),
            69,
        ));
    }
    Ok(())
}

struct Records<'a>(&'a BTreeMap<String, Vec<u8>>);

impl RecordSource for Records<'_> {
    type Error = DesignError;

    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, DesignError> {
        let bytes = self.0.get(path);
        if bytes.is_some_and(|data| data.len() > MAX_RECORD_BYTES) {
            return Err(record_limit(
                path,
                format!("over the {MAX_RECORD_BYTES}-byte limit"),
            ));
        }
        Ok(bytes.cloned())
    }

    fn list_dir(&self, path: &str) -> Result<Vec<String>, DesignError> {
        let prefix = format!("{path}/");
        let mut entries = BTreeSet::new();
        for (key, _) in self.0.range(prefix.clone()..) {
            let Some(relative) = key.strip_prefix(&prefix) else {
                break;
            };
            let name = relative
                .split('/')
                .next()
                .expect("split has at least one entry");
            entries.insert(name);
            if entries.len() > MAX_DIRECTORY_ENTRIES {
                return Err(record_limit(
                    path,
                    format!("over the {MAX_DIRECTORY_ENTRIES}-entry directory limit"),
                ));
            }
        }
        Ok(entries.into_iter().map(str::to_owned).collect())
    }
}

fn record_limit(path: &str, problem: String) -> DesignError {
    DesignError {
        kind: DesignErrorKind::Limit,
        path: path.into(),
        problem,
    }
}
