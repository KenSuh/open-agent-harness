use std::collections::hash_map::RandomState;
use std::fs::File;
use std::hash::BuildHasher;
use std::path::Path;
use std::time::{Instant, SystemTime};

use crate::app::Ctx;
use crate::config::WikiIndexDevice;
use crate::error::codes;
use crate::fsx::skill_publish::Folder;
use crate::paths::{ProjectKind, canonical_folder};

use super::wiki_build_lock as lock;
use super::wiki_build_plan::{self as plan, Decision, publication};
use super::wiki_build_provider::{LocalSetup, Provider, Qualification, Refusal, Timeouts};
use super::wiki_generation_mirror::{self as mirror, Cause};
use super::wiki_index_probe::{external_path, inside, trusted_git};
use super::wiki_index_status::{GIT, NOT_A_REPO, Problem, STATE, source_problem};
use super::wiki_source_snapshot as source;
use super::wiki_state::git_marker;
use publication::{
    Completion, Failure, PendingCleanup, Writer, cleanup_reused, records::Unindexed,
};

pub(crate) use publication::records::Phase;
mod desktop;
pub(crate) use desktop::desktop;

pub(crate) struct CheckedState<'a> {
    pub(crate) root: &'a File,
    pub(crate) index_path: &'a Path,
    pub(crate) index_id: &'a str,
}

pub(crate) struct Request<'a> {
    pub(crate) project_id: &'a str,
    pub(crate) wiki_dir: &'a str,
    pub(crate) exclude: &'a [String],
    pub(crate) commit: Option<&'a str>,
    pub(crate) rebuild: bool,
    pub(crate) device: &'a WikiIndexDevice,
    pub(crate) model: &'a str,
    pub(crate) dimensions: Option<usize>,
    pub(crate) deadline: Instant,
}

pub(crate) struct Progress<'a> {
    pub(crate) phase: Phase,
    pub(crate) done: &'static [&'static str],
    pub(crate) generation: &'a str,
}

#[derive(Debug)]
pub(crate) struct Outcome {
    pub(crate) changed: bool,
    pub(crate) resumed: bool,
    pub(crate) generation: String,
    pub(crate) cleanup_unconfirmed: bool,
}

#[derive(Debug)]
pub(crate) struct Error {
    pub(crate) code: &'static str,
    pub(crate) message: &'static str,
    pub(crate) current_unconfirmed: bool,
    pub(crate) journal_unconfirmed: bool,
}

impl From<Problem> for Error {
    fn from((code, message): Problem) -> Self {
        Self {
            code,
            message,
            current_unconfirmed: false,
            journal_unconfirmed: false,
        }
    }
}

impl From<source::Error> for Error {
    fn from(error: source::Error) -> Self {
        match error {
            source::Error::Cancelled => publication::Error::Cancelled.into(),
            source::Error::TimedOut => publication::Error::Deadline.into(),
            source::Error::Worktree => publication::Error::SelectionChanged.into(),
            other => source_problem(other).into(),
        }
    }
}

impl From<publication::Error> for Error {
    fn from(error: publication::Error) -> Self {
        use publication::Error::*;
        let current_unconfirmed = matches!(error, CurrentUnconfirmed(_));
        let problem = match error {
            Cancelled => (
                "OAH_PROJECT_TOOLS_CANCELLED",
                "The wiki index build was cancelled.",
            ),
            Deadline => (
                "OAH_PROJECT_TOOLS_TIMEOUT",
                "The wiki index build ran out of time.",
            ),
            SelectionChanged => (
                codes::PROJECT_CHANGED,
                "The selected project changed during the wiki index build.",
            ),
            SettingsChanged => (
                crate::config::codes::CHANGED,
                "The Wiki index settings changed during the build. Try again.",
            ),
            CurrentUnconfirmed(_) => (
                STATE.0,
                "The current wiki index update could not be confirmed. Check its status before retrying.",
            ),
            _ => STATE,
        };
        Self {
            current_unconfirmed,
            ..problem.into()
        }
    }
}

impl From<Refusal> for Error {
    fn from(error: Refusal) -> Self {
        error.problem().into()
    }
}

impl From<Cause> for Error {
    fn from(cause: Cause) -> Self {
        match cause {
            Cause::Source(error) | Cause::Git(error) => error.into(),
            _ => STATE.into(),
        }
    }
}

pub(super) fn run(
    ctx: &Ctx<'_>,
    state: CheckedState<'_>,
    request: Request<'_>,
    check_context: impl Fn() -> Result<(), publication::Error>,
    progress: impl FnMut(Progress<'_>),
) -> Result<Outcome, Error> {
    let held = ctx
        .session
        .project_pin()
        .ok_or((codes::PROJECT_NOT_OPEN, "Open a Git project first."))?;
    let pin = held.pin.map_err(|_| publication::Error::SelectionChanged)?;
    let check = || {
        source::remaining(ctx.cancel, request.deadline).map_err(|error| match error {
            source::Error::Cancelled => publication::Error::Cancelled,
            _ => publication::Error::Deadline,
        })?;
        if !ctx
            .session
            .holds_selection(held.selection, request.project_id)
            || pin.verify_selection().is_err()
        {
            return Err(publication::Error::SelectionChanged);
        }
        Ok(())
    };
    check()?;
    let opened = ctx
        .session
        .project()
        .ok_or(publication::Error::SelectionChanged)?;
    let ProjectKind::Git { common_dir } = opened.project.kind else {
        return Err(NOT_A_REPO.into());
    };
    let root = canonical_folder(&held.root).map_err(|_| publication::Error::SelectionChanged)?;
    let check = || {
        check()?;
        git_marker(&held.root).map_err(|_| publication::Error::SelectionChanged)?;
        check_context()
    };
    check()?;
    let state_path = checked_state_path(&state)?;
    if inside(state.index_path, &root) || inside(state.index_path, &common_dir) {
        return Err(STATE.into());
    }
    let env = external_path(ctx.env, &root, &common_dir);
    let forbidden = |path: &Path| {
        inside(path, &root) || inside(path, &common_dir) || inside(path, state.index_path)
    };
    trusted_git(&env, &forbidden).ok_or(GIT)?;
    let ctx = Ctx { env: &env, ..*ctx };

    let selection = source::Selection::new(request.wiki_dir, request.exclude)?;
    let snapshot = source::read_before(
        &ctx,
        request.project_id,
        &selection,
        request.commit,
        source::RELEASED_LIMITS,
        request.deadline,
    )?;
    check()?;
    if !snapshot.matches_index(state.index_id) {
        return Err(STATE.into());
    }

    let qualification = Qualification::check(
        &ctx,
        state.index_path,
        &snapshot.worktree,
        LocalSetup {
            device: request.device,
            model: request.model,
            dimensions: request.dimensions,
            timeouts: Timeouts::default(),
        },
        request.deadline,
    )?;
    check()?;
    let guard = lock::acquire(state.root, state.index_id).map_err(|error| match error {
        lock::Error::Busy => (
            "OAH_WIKI_INDEX_BUSY",
            "Wait for the other local index action to finish.",
        ),
        _ => STATE,
    })?;
    check()?;
    let plan = plan::prepare(
        &guard,
        state_path,
        &snapshot,
        &qualification.model,
        request.rebuild,
    )
    .map_err(|_| STATE)?;
    check()?;
    let generation = plan
        .checked_path()
        .map_err(|_| STATE)?
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(STATE)?
        .to_owned();
    let resumed = matches!(plan.decision, Decision::Resume { .. });
    let (changed, cleanup) = if plan.decision == Decision::Reuse {
        (false, cleanup_reused(&plan)?)
    } else {
        let mut writer = Writer::open(plan, SystemTime::now())?;
        let cleanup = match build(
            &ctx,
            &snapshot,
            &qualification,
            resumed,
            &mut writer,
            check,
            progress,
        ) {
            Ok(cleanup) => cleanup,
            Err(mut error) => {
                if !error.current_unconfirmed {
                    error.journal_unconfirmed = writer
                        .fail(
                            Failure {
                                code: error.code,
                                message: error.message,
                            },
                            SystemTime::now(),
                        )
                        .is_err();
                }
                return Err(error);
            }
        };
        (true, cleanup)
    };
    Ok(Outcome {
        changed,
        resumed,
        generation,
        cleanup_unconfirmed: matches!(cleanup, PendingCleanup::Unconfirmed(_)),
    })
}

fn checked_state_path<'a>(state: &CheckedState<'a>) -> Result<&'a Path, Error> {
    let path = state.index_path;
    if !path.is_absolute() || !path.ends_with(Path::new("wiki-index").join(state.index_id)) {
        return Err(STATE.into());
    }
    let root = path.parent().and_then(Path::parent).ok_or(STATE)?;
    let held = state.root.try_clone().map_err(|_| STATE)?;
    Folder::open_bound(root, held)
        .map_err(|_| STATE)?
        .check()
        .map_err(|_| STATE)?;
    Ok(root)
}

fn build(
    ctx: &Ctx<'_>,
    snapshot: &source::Snapshot,
    qualification: &Qualification<'_>,
    resumed: bool,
    writer: &mut Writer<'_>,
    check: impl Fn() -> Result<(), publication::Error>,
    mut progress: impl FnMut(Progress<'_>),
) -> Result<PendingCleanup, Error> {
    let mut note = |writer: &mut Writer<'_>, phase: Phase| -> Result<(), Error> {
        check()?;
        writer.note(phase, SystemTime::now())?;
        progress(Progress {
            phase,
            done: phase.done(),
            generation: writer.generation_name()?,
        });
        check()?;
        Ok(())
    };
    let start = writer.resume_at();
    note(writer, start)?;
    let (path, directory) = writer.checked_directory()?;
    let reopened = if resumed {
        mirror::reopen(ctx, snapshot, path, &directory, qualification.deadline)?
    } else {
        None
    };
    let prepared = match reopened {
        Some(prepared) => prepared,
        None if start == Phase::Mirror => mirror::prepare_reserved(
            ctx,
            snapshot,
            path,
            directory,
            RandomState::new().hash_one(path),
            qualification.deadline,
        )
        .map_err(|error| error.cause)?,
        None => return Err(STATE.into()),
    };
    let provider = Provider::bind(ctx, &prepared, qualification)?;
    let evidence = writer.generation(&prepared)?;
    if start <= Phase::Brain {
        if start < Phase::Brain {
            note(writer, Phase::Brain)?;
        }
        provider.initialize()?;
    }
    if start <= Phase::Sync {
        if start < Phase::Sync {
            note(writer, Phase::Sync)?;
        }
        provider.sync()?;
    }
    if start < Phase::Embed {
        note(writer, Phase::Embed)?;
    }
    provider.embed(|| note(writer, Phase::Embed))?;
    note(writer, Phase::Verify)?;
    let verified = provider.verify()?;
    let version = provider.version()?;
    let completion = Completion {
        model: &qualification.model,
        mirror_commit: provider.mirror_commit(),
        pages: verified.pages,
        chunks: verified.chunks,
        embedded: verified.embedded,
        unindexed: verified.unindexed.as_ref().map(|report| Unindexed {
            count: report.count,
            paths: &report.paths,
        }),
        endpoint: qualification.endpoint,
        command: qualification.invocation(),
        tool_version: &version,
        now: SystemTime::now(),
    };
    Ok(writer.publish(&evidence, completion, check)?)
}
