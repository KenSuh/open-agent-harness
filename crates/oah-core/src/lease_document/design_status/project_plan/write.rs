mod reconcile;
mod recovery;
mod revision;
pub use reconcile::reconcile_design;
pub use recovery::recover_design;
pub use revision::{DesignRevisionCommand, DesignRevisionRequest, write_design_revision};

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use serde_json::Value;

use super::super::{design_context, public_read};
use super::{
    DesignDiagnostic, DesignProjectAction, DesignProjectEdit, DesignProjectOperation,
    DesignProjectPlanError, DesignProjectRequest, PlanResult, plan_from_source, projection,
    refused, validate_input, validate_wiki_dir,
};
use crate::design_records::{
    DesignJournal, HistoryBudget, JournalError, JournalKind, PointerState, ProjectRecord,
    RecordSource, WorktreeError, WorktreeReader, checked_part, load_design, pages,
    project_record_path, read_texts,
};
use crate::fsx;
use crate::intent::python_repr;
use crate::lease_document::resolve_with_missing;
use crate::paths::{self, Env, Project, ProjectKind};
use crate::wiki::{self, Wiki, WikiSession};
use crate::{Coded, proc};

const JOURNAL: &str = "design-journal.json";
const README: &str = ".oah/designs/README.md";
const README_BYTES: &str =
    include_str!("../../../../../../src/oah/templates/design/registry-readme.md");

pub fn write_design_project(
    env: &Env,
    repository: &Project,
    project: &str,
    title: &str,
    event: Option<&str>,
    rename: bool,
) -> PlanResult<String> {
    let ProjectKind::Git { common_dir } = &repository.kind else {
        return Err(environment(
            "OAH_NOT_A_REPO",
            format!("{} is not inside a git repository", env.cwd().display()),
        ));
    };
    let generated;
    let event = match event {
        Some(event) => event,
        None => {
            generated = token::<8>()?;
            &generated
        }
    };
    validate_input(project, title, event)?;
    let wiki = Wiki::open(env)?;
    let root = &repository.root;
    let root_text = path_text(root)?;
    let common_text = path_text(common_dir)?;
    let wiki_dir = wiki.relative_dir();
    validate_wiki_dir(wiki_dir)?;
    check_layout_paths(root, wiki.directory(), wiki_dir)?;
    let session = projection_session(&wiki)?;
    let reader = WorktreeReader::new(root, Some(wiki_dir))?;
    reader.write_path(&project_record_path(project), false)?;
    let head = head(env, root)?;
    let uid;
    let operation = if rename {
        DesignProjectOperation::Rename
    } else {
        uid = token::<16>()?;
        DesignProjectOperation::Add { uid: &uid }
    };
    let index = wiki_path(wiki_dir, "index.md");
    let log = wiki_path(wiki_dir, "log.md");
    let mut plan = plan_from_source(
        DesignProjectRequest {
            operation,
            project,
            title,
            event,
            head: head.as_deref(),
            now: Utc::now(),
            today: wiki.today(),
            root: &root_text,
            common_dir: &common_text,
            wiki_dir,
            index_line_limit: wiki.index_line_limit(),
        },
        &reader,
        |path| {
            if path == index || path == log {
                read_file(&root.join(path))
            } else {
                reader.write_path(path, true)?;
                Ok(reader.read_page(path)?)
            }
        },
    )?;
    if let Some(journal) = plan.journal.take() {
        let write = ProjectWrite {
            env,
            root,
            wiki_dir,
            reader: &reader,
            session: &session,
        };
        write.publish(&journal, &mut plan.edits, &mut plan.diagnostics)?;
    }
    let code = match plan.action {
        DesignProjectAction::Registered => "OAH_DESIGN_PROJECT_ADDED",
        DesignProjectAction::Present => "OAH_DESIGN_PROJECT_PRESENT",
        DesignProjectAction::Renamed => "OAH_DESIGN_PROJECT_RENAMED",
        DesignProjectAction::Unchanged => "OAH_DESIGN_UNCHANGED",
    };
    let mut output = format!("{code} {project}\nOAH_DESIGN_PAGE {}\n", plan.page);
    for item in plan.diagnostics {
        use std::fmt::Write;
        writeln!(output, "warning {}: {}", item.code, item.message).expect("writing to String");
    }
    Ok(output)
}

fn projection_session(wiki: &Wiki) -> PlanResult<WikiSession<'_>> {
    let session = wiki.design_session()?;
    let journal_path = session.state_path(JOURNAL);
    if let Some(data) = read_file(&journal_path)? {
        return Err(pending(&journal_path, &data));
    }
    for name in ["index.md", "log.md"] {
        let path = wiki.directory().join(name);
        if !path.is_file() {
            return Err(environment(
                "OAH_WIKI_MISSING",
                format!(
                    "{} does not exist. Run `oah init` to scaffold the wiki, or set [wiki] dir in .oah/config.toml.",
                    path.display()
                ),
            ));
        }
    }
    Ok(session)
}

struct ProjectWrite<'a> {
    env: &'a Env,
    root: &'a Path,
    wiki_dir: &'a str,
    reader: &'a WorktreeReader,
    session: &'a WikiSession<'a>,
}

impl ProjectWrite<'_> {
    fn publish(
        &self,
        journal: &DesignJournal,
        edits: &mut Vec<DesignProjectEdit>,
        diagnostics: &mut Vec<DesignDiagnostic>,
    ) -> PlanResult<()> {
        let rebuilt = journal.rebuild().map_err(corrupt)?;
        let project = ProjectRecord::decode(
            rebuilt.pointer_after,
            &rebuilt.pointer_path,
            &journal.project,
        )?;
        let path = self.reader.write_path(&rebuilt.pointer_path, false)?;
        let before = read_file(&path)?;
        if journal
            .verify_change(self.reader)
            .map_err(verification_error)?
            != PointerState::Baseline
            || before.as_deref().map(fsx::Fingerprint::of) != rebuilt.pointer_before
        {
            return Err(pointer_conflict(&rebuilt.pointer_path));
        }

        let mut pages = Vec::new();
        let mut warnings = Vec::new();
        if journal.kind == JournalKind::Renamed {
            for design in projection::design_names(self.reader, &project.id)? {
                match self.design_page(&project, &design, None, &mut pages) {
                    Ok(Some(item)) => warnings.push(item),
                    Ok(None) => (),
                    Err(error) => warnings.push(DesignDiagnostic::warning(
                        error.code(),
                        error.message(),
                        None,
                    )),
                }
            }
        }
        pages.append(edits);
        *edits = pages;
        warnings.append(diagnostics);
        *diagnostics = warnings;

        if journal.kind == JournalKind::Registered {
            self.reader.write_path(README, false)?;
        }
        let log_path = wiki_path(self.wiki_dir, "log.md");
        let log_before = read_file(&self.root.join(&log_path))?.ok_or_else(|| {
            environment(
                "OAH_WIKI_MISSING",
                format!("{} disappeared", self.root.join(&log_path).display()),
            )
        })?;
        let date = wiki::parse_date(&journal.log.date).expect("planner wrote a log date");
        let log_after = self.session.plan_marked_log(
            &self.root.join(self.wiki_dir),
            &log_before,
            &format!("<!-- oah-design: {} -->", journal.log.key),
            &journal.log.title,
            &journal.log.body,
            date,
        )?;
        let journal_path = self.session.state_path(JOURNAL);
        let bytes = journal.encode().map_err(corrupt)?;
        self.verify_branch(journal)?;
        if !self.session.publish_state_file(JOURNAL, &bytes)? {
            return Err(pending(
                &journal_path,
                &read_file(&journal_path)?.unwrap_or_default(),
            ));
        }
        self.verify_branch(journal)?;
        let path = self.reader.write_path(&rebuilt.pointer_path, false)?;
        if !replace(&path, before.as_deref(), rebuilt.pointer_after)? {
            return Err(pointer_conflict(&rebuilt.pointer_path));
        }
        let log = log_after.map(|after| DesignProjectEdit {
            path: log_path,
            before: Some(log_before),
            after,
        });
        self.finish(journal, edits, log.as_ref(), diagnostics)?;
        self.verify_branch(journal)?;
        if journal
            .verify_change(self.reader)
            .map_err(verification_error)?
            != PointerState::Applied
        {
            return Err(environment(
                "OAH_DESIGN_RECOVERY_CONFLICT",
                "the project record changed during publication; the journal still holds the intended bytes. Run `oah design recover` to check it".into(),
            ));
        }
        self.session.clear_state_file(JOURNAL, &bytes)?;
        Ok(())
    }

    fn verify_branch(&self, journal: &DesignJournal) -> PlanResult<()> {
        self.session.verify_lock()?;
        if head(self.env, self.root)?.as_deref() != Some(&journal.branch) {
            return Err(refused(
                "OAH_DESIGN_NOT_AUTHORITY",
                "the worktree changed branches during the design write; check its status before retrying",
            ));
        }
        check_layout_paths(self.root, &self.root.join(self.wiki_dir), self.wiki_dir)
    }

    fn finish(
        &self,
        journal: &DesignJournal,
        edits: &[DesignProjectEdit],
        log: Option<&DesignProjectEdit>,
        diagnostics: &mut Vec<DesignDiagnostic>,
    ) -> PlanResult<usize> {
        self.verify_branch(journal)?;
        if journal.kind == JournalKind::Registered {
            let path = self.reader.write_path(README, false)?;
            wiki::publish_new(&path, README_BYTES.replace("\r\n", "\n").as_bytes())?;
        }
        let written = self.apply_edits(edits, diagnostics)?;
        if let Some(log) = log {
            self.session.verify_lock()?;
            if !replace(
                &self.root.join(&log.path),
                log.before.as_deref(),
                &log.after,
            )? {
                return Err(refused(
                    "OAH_WIKI_CONCURRENT_EDIT",
                    "log.md changed during the design write; run `oah design recover`",
                ));
            }
        }
        Ok(written)
    }

    fn apply_edits(
        &self,
        edits: &[DesignProjectEdit],
        diagnostics: &mut Vec<DesignDiagnostic>,
    ) -> PlanResult<usize> {
        let mut written = 0;
        for edit in edits {
            written += usize::from(self.apply_projection_edit(edit, diagnostics)?);
        }
        Ok(written)
    }

    fn apply_projection_edit(
        &self,
        edit: &DesignProjectEdit,
        diagnostics: &mut Vec<DesignDiagnostic>,
    ) -> PlanResult<bool> {
        self.session.verify_lock()?;
        let path = if edit.path == wiki_path(self.wiki_dir, "index.md") {
            self.root.join(&edit.path)
        } else {
            self.reader.write_path(&edit.path, true)?
        };
        if replace(&path, edit.before.as_deref(), &edit.after)? {
            return Ok(true);
        }
        diagnostics.push(DesignDiagnostic::warning(
            "OAH_DESIGN_LIST_STALE",
            format!("{} changed while oah was writing it, so it was left as it is; run `oah design reconcile`", edit.path),
            Some(edit.path.clone()),
        ));
        Ok(false)
    }

    fn design_page(
        &self,
        project: &ProjectRecord,
        design: &str,
        force: Option<fsx::Fingerprint>,
        edits: &mut Vec<DesignProjectEdit>,
    ) -> PlanResult<Option<DesignDiagnostic>> {
        self.design_page_from(self.reader, project, design, force, edits)
    }

    fn design_page_from<S: RecordSource>(
        &self,
        source: &S,
        project: &ProjectRecord,
        design: &str,
        force: Option<fsx::Fingerprint>,
        edits: &mut Vec<DesignProjectEdit>,
    ) -> PlanResult<Option<DesignDiagnostic>>
    where
        DesignProjectPlanError: From<S::Error>,
    {
        let record = load_design(source, project, design)?;
        let texts = verified_texts(source, &record)?;
        let pid = &project.id;
        let path = wiki_path(self.wiki_dir, &format!("designs/{pid}/{pid}--{design}.md"));
        self.reader.write_path(&path, true)?;
        let before = self.reader.read_page(&path)?;
        let page = design_context::classify_page(
            path.clone(),
            before.as_deref(),
            Some(&record),
            |info, name| part_text(source, info, name),
        )?;
        let forced = page.state == "edited"
            && force.is_some()
            && before.as_deref().map(fsx::Fingerprint::of) == force;
        if matches!(page.state, "edited" | "foreign") && !forced {
            return Ok(public_read::page_diagnostic(pid, design, &page));
        }
        let after = pages::render_design_page(project, record.current(), |name| {
            Ok::<_, std::convert::Infallible>(texts[name].clone())
        })
        .expect("all current parts were verified");
        projection::edit(edits, path, before.as_deref(), after.into_bytes());
        Ok(None)
    }
}

fn verified_texts<S: RecordSource>(
    reader: &S,
    record: &crate::design_records::DesignRecord<'_>,
) -> PlanResult<std::collections::BTreeMap<String, String>>
where
    DesignProjectPlanError: From<S::Error>,
{
    let mut budget = HistoryBudget::new();
    if let Some(info) = record
        .accepted()
        .and_then(|accepted| record.revision(&accepted.revision))
        && info.revision != record.current().revision
    {
        read_texts(reader, info, &mut budget)?;
    }
    Ok(read_texts(reader, record.current(), &mut budget)?)
}

fn part_text<S: RecordSource>(
    reader: &S,
    info: &crate::design_records::RevisionInfo,
    name: &str,
) -> PlanResult<String>
where
    DesignProjectPlanError: From<S::Error>,
{
    let path = format!(
        ".oah/designs/{}/{}/revisions/r{}/{name}.md",
        info.project, info.design, info.revision
    );
    Ok(checked_part(&path, reader.read(&path)?, &info.parts[name])?)
}

fn path_text(path: &Path) -> PlanResult<String> {
    path.to_str().map(str::to_owned).ok_or_else(|| {
        environment(
            "OAH_DESIGN_PATH_INVALID",
            format!(
                "{} cannot be recorded in a UTF-8 design journal",
                path.display()
            ),
        )
    })
}

fn read_file(path: &Path) -> PlanResult<Option<Vec<u8>>> {
    fsx::read_regular_optional(path)
        .map(|entry| entry.map(|(data, _)| data))
        .map_err(|error| storage(path, error))
}

fn replace(path: &Path, before: Option<&[u8]>, after: &[u8]) -> PlanResult<bool> {
    let result = if let Some(before) = before {
        let (mut file, metadata) = match fsx::open_regular(path) {
            Ok(value) => value,
            Err(fsx::RegularOpenError::Inspect(error) | fsx::RegularOpenError::Open(error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                ) =>
            {
                return Ok(false);
            }
            Err(fsx::RegularOpenError::Inspect(error) | fsx::RegularOpenError::Open(error)) => {
                return Err(storage(path, error));
            }
        };
        let mut data = Vec::new();
        if metadata.len() != before.len() as u64 {
            return Ok(false);
        }
        (&mut file)
            .take(metadata.len() + 1)
            .read_to_end(&mut data)
            .map_err(|error| storage(path, error))?;
        if data != before {
            return Ok(false);
        }
        fsx::write_atomic_preserving_access(path, after, (before, file))
    } else {
        let parent = path.parent().expect("publication paths have parents");
        fs::create_dir_all(parent)
            .map_err(|error| wiki::WikiError::storage(path, mkdir_error(&error, parent)))?;
        return Ok(wiki::publish_new(path, after)?);
    };
    match result {
        Ok(_) => Ok(true),
        Err(error)
            if error
                .io_error()
                .is_some_and(|io| io.kind() == io::ErrorKind::InvalidData) =>
        {
            Ok(false)
        }
        Err(error) => Err(storage(path, error)),
    }
}

fn mkdir_error(error: &io::Error, parent: &Path) -> String {
    #[cfg(windows)]
    if let Some(number) = error.raw_os_error() {
        let text = error.to_string();
        let message = text.split(" (os error ").next().unwrap_or(&text);
        return format!(
            "[WinError {number}] {}: {}",
            message.trim_end_matches(|ch| ch <= ' ' || ch == '.'),
            python_repr(&parent.to_string_lossy())
        );
    }
    wiki::os_error(error, parent)
}

fn wiki_path(dir: &str, name: &str) -> String {
    if dir == "." {
        name.into()
    } else {
        format!("{dir}/{name}")
    }
}

fn token<const N: usize>() -> PlanResult<String> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|error| {
        environment(
            "OAH_STORAGE_ERROR",
            format!("cannot generate design identity: {error}"),
        )
    })?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn head(env: &Env, root: &Path) -> PlanResult<Option<String>> {
    let git = paths::find_git(env)
        .map_err(|_| environment("OAH_GIT_MISSING", "git was not found on PATH".into()))?;
    let result = proc::run_args_in(
        env,
        &git,
        &["symbolic-ref", "--quiet", "HEAD"],
        Duration::from_secs(30),
        64 * 1024,
        Some(root),
        None,
    )
    .map_err(|error| environment("OAH_DESIGN_NOT_AUTHORITY", error.to_string()))?;
    if !result.status.success() {
        return Ok(None);
    }
    let head = std::str::from_utf8(&result.stdout)
        .map_err(|_| {
            refused(
                "OAH_DESIGN_NOT_AUTHORITY",
                "HEAD names a branch that cannot be recorded in a UTF-8 design journal",
            )
        })?
        .trim_matches(crate::intent::python_space);
    Ok(head.starts_with("refs/heads/").then(|| head.to_owned()))
}

fn check_layout_paths(root: &Path, wiki: &Path, relative: &str) -> PlanResult<()> {
    let resolve = |path: &Path| resolve_with_missing(path).map_err(|error| storage(path, error));
    let requested = wiki;
    let wiki = resolve(requested)?;
    if !wiki.starts_with(root) || wiki != requested {
        return Err(environment(
            "OAH_WIKI_MISSING",
            format!(
                "{} changed while opening the design store; check [wiki] dir in .oah/config.toml",
                requested.display()
            ),
        ));
    }
    let folder = resolve(&wiki.join("designs"))?;
    let registry = resolve(&root.join(".oah/designs"))?;
    let folded =
        |path: &Path| PathBuf::from(caseless::default_case_fold_str(&path.to_string_lossy()));
    let (wiki, folder, registry) = (folded(&wiki), folded(&folder), folded(&registry));
    if wiki.starts_with(&registry) || folder.starts_with(&registry) || registry.starts_with(&folder)
    {
        return Err(environment(
            "OAH_CONFIG_INVALID",
            format!(
                "[wiki] dir = {} puts the design pages ({}) on top of the design records (.oah/designs). Set [wiki] dir in .oah/config.toml to another folder, then retry.",
                python_repr(relative),
                wiki_path(relative, "designs")
            ),
        ));
    }
    Ok(())
}

fn pending(path: &Path, bytes: &[u8]) -> DesignProjectPlanError {
    let data = serde_json::from_slice::<Value>(bytes).ok();
    let display = |value: Option<&Value>, default: &str| match value {
        Some(Value::String(value)) => value.clone(),
        Some(value) if !value.is_null() => value.to_string(),
        _ => default.into(),
    };
    let (kind, project, design) = match data.as_ref() {
        Some(Value::Object(fields)) => (
            display(fields.get("kind"), "None"),
            display(fields.get("project"), "None"),
            display(fields.get("design"), "-"),
        ),
        Some(Value::Null) => ("None".into(), "None".into(), "-".into()),
        _ => ("unreadable".into(), "None".into(), "-".into()),
    };
    environment(
        "OAH_DESIGN_RECOVERY_PENDING",
        format!(
            "an interrupted design write ({kind}, {project}/{design}) left {}. Nothing was changed. Run `oah design recover`, then retry.",
            path.display()
        ),
    )
}

fn pointer_conflict(path: &str) -> DesignProjectPlanError {
    refused(
        "OAH_DESIGN_REVISION_CONFLICT",
        format!(
            "{path} changed while oah was saving; nothing was published as current. Read the design again, then retry"
        ),
    )
}

fn corrupt(error: JournalError) -> DesignProjectPlanError {
    environment(error.code(), error.message())
}

fn verification_error(error: JournalError<WorktreeError>) -> DesignProjectPlanError {
    match error {
        JournalError::Invalid(error) => corrupt(JournalError::Invalid(error)),
        JournalError::Read(error) => error.into(),
    }
}

fn storage(path: &Path, error: impl std::fmt::Display) -> DesignProjectPlanError {
    wiki::WikiError::storage(path, error).into()
}

fn environment(code: &'static str, message: String) -> DesignProjectPlanError {
    DesignProjectPlanError::new(code, message, 69)
}
