use std::path::Path;

use serde_json::Value;

use crate::Error;
use crate::app::Ctx;
use crate::config::{ProjectTools, WikiIndexDevice};
use crate::dto::{
    WikiIndexHit, WikiIndexInput, WikiIndexMode, WikiIndexResult, WikiIndexSource, WikiIndexState,
};
use crate::fsx::skill_publish::ProjectRoot;
use crate::paths::{self, ProjectKind};
use crate::workflow::WorkflowError;

use super::is_relative_note;
use super::runner::{ReplyProblem, RunnerError};
use super::wiki_active_generation::{SelectedRecords, select_records};
use super::wiki_index_probe as tool;
use super::wiki_index_status::{
    GIT, NOT_A_REPO, Problem, STATE, apply_problem, index_state, model_name, printable, result,
    unavailable,
};
use super::wiki_lexical_search as text;
use super::wiki_source_rules::git_format;
use super::wiki_source_snapshot as source;
use super::wiki_state::{self, State};

mod reply;
mod semantic;
use reply::{describe, fallback};

const NOT_BUILT: Problem = (
    "OAH_WIKI_INDEX_NOT_BUILT",
    "Build the local index to search by meaning.",
);
const INCOMPLETE: Problem = (
    "OAH_WIKI_INDEX_INCOMPLETE",
    "Build again to continue the incomplete local index.",
);
const USAGE: Problem = (
    "OAH_WIKI_INDEX_USAGE",
    "The local wiki index could not complete this action.",
);
const SELECTION: Problem = (
    "OAH_WIKI_INDEX_SELECTION",
    "Choose a project-relative wiki folder and review the index exclusions.",
);

pub(crate) struct Request<'a> {
    pub(crate) project_id: &'a str,
    pub(crate) root: &'a Path,
    pub(crate) pin: &'a ProjectRoot,
    pub(crate) query: &'a str,
}

pub(crate) fn run(
    ctx: &Ctx<'_>,
    request: Request<'_>,
    settings: &ProjectTools,
    device: &WikiIndexDevice,
    check: &dyn Fn() -> Result<(), Error>,
) -> Result<WikiIndexResult, Error> {
    let raw_query = WikiIndexInput::desktop_query(request.query).ok_or(RunnerError::Request)?;
    let Ok(query) = text::query_text(raw_query) else {
        return Ok(unavailable(USAGE));
    };
    let opened = ctx.session.project().ok_or(WorkflowError::ProjectChanged)?;
    check()?;
    let ProjectKind::Git { common_dir } = opened.project.kind else {
        return Ok(unavailable(NOT_A_REPO));
    };
    let env = tool::external_path(ctx.env, request.root, &common_dir);
    let ctx = Ctx { env: &env, ..*ctx };
    let outside_repo =
        |path: &Path| !tool::inside(path, request.root) && !tool::inside(path, &common_dir);
    let Ok(git) = paths::find_git(&env) else {
        return Ok(unavailable(GIT));
    };
    let Ok((git, _)) = tool::qualify_command(&git, None, &|path| !outside_repo(path)) else {
        return Ok(unavailable(GIT));
    };
    let managed = &settings.managed.wiki_index;
    let wiki_dir = &settings.wiki.dir.value;
    let excludes = &managed.exclude.value;
    let Ok(selection) = text::Selection::new(wiki_dir, excludes) else {
        return Ok(unavailable(SELECTION));
    };
    let Ok(source_selection) = source::Selection::new(wiki_dir, excludes) else {
        return Ok(unavailable(SELECTION));
    };
    let snapshot = match source::read(
        &ctx,
        request.project_id,
        &source_selection,
        None,
        source::RELEASED_LIMITS,
    ) {
        Ok(snapshot) => Some(snapshot),
        Err(source::Error::Cancelled) => return Err(cancelled()),
        Err(source::Error::Worktree | source::Error::GitUnavailable) => {
            return Ok(unavailable(GIT));
        }
        Err(_) => None,
    };
    check()?;

    let program = tool::program(&env, device);
    let observed = Records::observe(&ctx, request.project_id);
    let selected = observed.as_ref().ok().map(Records::select);
    let active = selected.as_ref().and_then(|records| records.active);
    let model = model_name(
        &managed.embedding_model.value,
        active.and_then(|record| record.get("model")),
    );
    let mut reply = match selected {
        Some(records) => describe(
            &records,
            snapshot.as_ref(),
            program.is_ok().then_some(model),
        ),
        None => result(true, WikiIndexState::Unavailable),
    };
    let search = semantic::Search {
        ctx: &ctx,
        request: &request,
        selection: &selection,
        query: &query,
        snapshot: snapshot.as_ref(),
        model,
        device,
        git: &git,
        outside_repo: &outside_repo,
        check,
    };
    match program
        .map_err(Stop::from)
        .and_then(|program| search.query(&program, observed, &mut reply))
    {
        Ok((hits, truncated)) => {
            reply.mode = Some(WikiIndexMode::Semantic);
            reply.results = Some(hits);
            reply.truncated = Some(truncated);
            Ok(reply)
        }
        Err(Stop::Fallback(problem)) => fallback(
            &ctx,
            request.project_id,
            raw_query,
            &selection,
            reply,
            problem,
        ),
        Err(Stop::Interrupted(error)) => Err(error),
    }
}

struct Records {
    current: Option<Value>,
    pending: Option<Value>,
    has_current: bool,
    has_generation: bool,
}

impl Records {
    fn observe(ctx: &Ctx<'_>, project_id: &str) -> Result<Self, wiki_state::Error> {
        match wiki_state::read_for_status(ctx.session, project_id) {
            Ok(saved) => Self::decode(&saved),
            Err(wiki_state::Error::Missing) => Ok(Self {
                current: None,
                pending: None,
                has_current: false,
                has_generation: false,
            }),
            Err(error) => Err(error),
        }
    }

    fn decode(saved: &State) -> Result<Self, wiki_state::Error> {
        let (current, pending) = saved.status_records()?;
        Ok(Self {
            current,
            pending,
            has_current: saved.current.is_some(),
            has_generation: saved.generation.is_some(),
        })
    }

    fn select(&self) -> SelectedRecords<'_> {
        select_records(self.current.as_ref(), self.pending.as_ref(), |_| {
            self.has_generation
        })
    }

    fn active<'a>(
        &self,
        records: &SelectedRecords<'a>,
        directory: &str,
    ) -> Result<&'a serde_json::Map<String, Value>, Stop> {
        match records.active {
            Some(active) if active.get("wiki_dir").and_then(Value::as_str) == Some(directory) => {
                Ok(active)
            }
            Some(_) => Err(NOT_BUILT.into()),
            None if self.has_current => Err(STATE.into()),
            None if records.pending.is_some() => Err(INCOMPLETE.into()),
            None => Err(NOT_BUILT.into()),
        }
    }
}

enum Stop {
    Fallback(Problem),
    Interrupted(Error),
}

impl From<Problem> for Stop {
    fn from(problem: Problem) -> Self {
        Self::Fallback(problem)
    }
}

impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        Self::Interrupted(error)
    }
}

impl From<wiki_state::Error> for Stop {
    fn from(_: wiki_state::Error) -> Self {
        STATE.into()
    }
}

fn cancelled() -> Error {
    RunnerError::Cancelled {
        may_have_changed: false,
    }
    .into()
}
