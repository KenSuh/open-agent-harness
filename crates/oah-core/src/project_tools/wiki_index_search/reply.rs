use super::{
    Ctx, Error, GIT, Problem, ReplyProblem, RunnerError, SELECTION, STATE, SelectedRecords, USAGE,
    WikiIndexHit, WikiIndexMode, WikiIndexResult, WikiIndexSource, WorkflowError, apply_problem,
    cancelled, git_format, index_state, is_relative_note, printable, result, source, text,
    unavailable,
};

pub(super) fn describe(
    records: &SelectedRecords<'_>,
    snapshot: Option<&source::Snapshot>,
    model: Option<&str>,
) -> WikiIndexResult {
    let mut reply = result(
        true,
        index_state(records.active, records.pending.is_some(), snapshot, model),
    );
    reply.source = records.active.and_then(|active| {
        let commit = active.get("commit")?.as_str()?;
        git_format(commit)?;
        Some(WikiIndexSource {
            commit: commit.to_owned(),
            notes: None,
        })
    });
    reply
}

pub(super) fn fallback(
    ctx: &Ctx<'_>,
    project_id: &str,
    query: &str,
    selection: &text::Selection,
    mut reply: WikiIndexResult,
    problem: Problem,
) -> Result<WikiIndexResult, Error> {
    let answer = match text::search(ctx, project_id, selection, query, None) {
        Ok(answer) => answer,
        Err(text::Error::Cancelled) => return Err(cancelled()),
        Err(text::Error::Changed) => return Err(WorkflowError::ProjectChanged.into()),
        Err(text::Error::Worktree) => return Ok(unavailable(GIT)),
        Err(text::Error::Selection) => return Ok(unavailable(SELECTION)),
        Err(text::Error::EmptyQuery | text::Error::InvalidLimit) => return Ok(unavailable(USAGE)),
        Err(text::Error::Title) => return Ok(unavailable(STATE)),
    };
    apply_problem(&mut reply, problem);
    reply.mode = Some(WikiIndexMode::Text);
    reply.truncated = Some(answer.truncated);
    reply.results = Some(
        answer
            .results
            .into_iter()
            .map(|hit| desktop_hit(&hit.path, hit.line, &hit.title, &hit.heading, &hit.snippet))
            .collect::<Result<_, _>>()?,
    );
    Ok(reply)
}

pub(super) fn desktop_hit(
    path: &str,
    line: usize,
    title: &str,
    heading: &str,
    snippet: &str,
) -> Result<WikiIndexHit, RunnerError> {
    if !is_relative_note(path) || line == 0 {
        return Err(ReplyProblem::Value.into());
    }
    Ok(WikiIndexHit {
        file: path.to_owned(),
        line: u32::try_from(line).map_err(|_| ReplyProblem::Value)?,
        title: printable(title, 256),
        heading: printable(heading, 256),
        snippet: printable(snippet, 512),
    })
}
