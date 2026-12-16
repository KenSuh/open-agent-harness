mod run;

use serde_json::json;
use std::collections::HashSet;

use super::super::{Capture, Kind, capture, history as validation, shape};
use super::{Error, Recovery, Redactor, Report, Task, git::Git, history, publication};
use super::{guard_path, locate, paths::Env, read_error, string, task_lock, toolupdate};

const COMPATIBILITY: Error = Error("compatibility");

pub(super) fn run(env: &Env, task: &str, mode: Recovery<'_>) -> Option<Result<Report, Error>> {
    match prepare_and_run(env, task, mode) {
        Err(error) if error.code() == COMPATIBILITY.code() => None,
        result => Some(result),
    }
}

fn prepare_and_run(env: &Env, task: &str, mode: Recovery<'_>) -> Result<Report, Error> {
    let redact = Redactor(toolupdate::credential_redactor(env));
    let state = locate(env, task, &redact)?;
    run::directory(&state)?;
    let folder = state.join("reviews").join(task);
    run::directory(&folder.join(".locks"))?;
    guard_path(&state.join(".lock"))?;
    let target = Task::load(state, task, &redact)?;
    run::directory(&target.root)?;
    let lock = task_lock(&target.folder)?;
    guard_path(&target.folder.join(super::super::INDEX))?;
    let captured = capture(&target.state, task).map_err(read_error)?;
    let attempts = history::collect(&captured, &redact)?;
    let recovery = RecoveryTask {
        name: task,
        target: &target,
        lock: &lock,
        redact: &redact,
    };
    match mode {
        Recovery::Bind { engine } => recovery.bind(
            &env.clone().with("GIT_NO_LAZY_FETCH", "1"),
            &captured,
            &attempts,
            engine,
        ),
        Recovery::Abort => recovery.abort(&captured, &attempts),
    }
}

struct RecoveryTask<'a, F> {
    name: &'a str,
    target: &'a Task,
    lock: &'a super::StateLock,
    redact: &'a Redactor<F>,
}

impl<F: Fn(&str) -> String> RecoveryTask<'_, F> {
    fn bind(
        &self,
        env: &Env,
        captured: &Capture,
        attempts: &[history::Attempt<'_>],
        engine: Option<&str>,
    ) -> Result<Report, Error> {
        if engine.is_some_and(|engine| !matches!(engine, "claude" | "codex" | "human")) {
            return Err(Error("OAH_USAGE"));
        }
        if attempts.iter().any(|attempt| attempt.outcome.is_none()) {
            return Err(Error("OAH_FIX_ATTEMPT_UNFINISHED"));
        }
        let mut waiting = attempts
            .iter()
            .filter(|a| a.applied() && a.after().is_none());
        let attempt = waiting.next().ok_or(Error("OAH_FIX_NOTHING_TO_BIND"))?;
        let start = &attempt
            .start
            .ok_or(Error("OAH_FIX_HISTORY_INVALID"))?
            .record;
        let id = string(&start["attempt_id"]);
        if waiting.next().is_some() {
            return Err(Error("OAH_FIX_HISTORY_INVALID"));
        }
        check_problems(captured, &[id], validation::UNBOUND)?;
        let git = Git::new(env, &self.target.root)?;
        let before = string(&start["before_head"]);
        let head = git.head()?;
        let manifest = run::manifest(&self.target.state, self.name, start, self.redact)?;
        if head == before {
            return Err(Error("OAH_FIX_NOT_COMMITTED"));
        }
        if !git.ancestor(before, &head) {
            return Err(Error("OAH_FIX_HEAD_UNRELATED"));
        }
        let clean = || -> Result<bool, Error> {
            Ok(git.clean(&head)? && !git.untracked_matches(manifest.new_file_digests())?)
        };
        if !clean()? {
            return Err(Error("OAH_FIX_DIRTY_TREE"));
        }
        let original = string(&start["engine"]);
        let author = engine.unwrap_or(original);
        let commits = git.authored(before, &head, author)?;
        let authors = commits
            .iter()
            .rev()
            .map(|(sha, engine)| format!("{} ({engine})", &sha[..12]))
            .collect::<Vec<_>>()
            .join(", ");
        let mut evidence = format!(
            "bound to {head} by oah fix --bind: {} commit(s) {authors}",
            commits.len()
        );
        if author != original {
            evidence.push_str(&format!("; written by {author}, not by the attempt's engine {original}: the commits replace its changes (--engine {author})"));
        }
        let plan = publication::recovery(
            self.name,
            id,
            Kind::AttemptHead,
            json!({
                "after_head": head, "evidence": (self.redact.0)(&evidence), "engine": author,
                "bound_at": publication::timestamp(),
            }),
            self.redact,
        )?;

        let state_lock = self.target.publication_lock()?;
        let check = |owned: &[&str]| {
            self.check_publication(&state_lock, captured, owned)?;
            if !manifest.unchanged()? || git.head()? != head || !clean()? {
                return Err(Error("OAH_FIX_STATE_CHANGED"));
            }
            Ok(())
        };
        check(&[])?;
        let records = publication::publish(&self.target.folder, plan, index(captured), check)?;
        Ok(Report {
            lines: vec![format!("OAH_FIX_BOUND: {} commit(s), head {head}; run oah review next.", commits.len())],
            next_command: Some(super::NEXT),
            ..report("OAH_FIX_BOUND", id, "applied", records,
                "OAH_FIX_BOUND: the committed correction is bound; run oah review --task <task> for the next round.".into())
        })
    }

    fn abort(
        &self,
        captured: &Capture,
        attempts: &[history::Attempt<'_>],
    ) -> Result<Report, Error> {
        let unfinished = attempts
            .iter()
            .filter(|attempt| attempt.outcome.is_none())
            .map(|a| {
                a.start
                    .filter(|_| a.head.is_none())
                    .map(|entry| &entry.record)
                    .ok_or(Error("OAH_FIX_HISTORY_INVALID"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let ids: Vec<_> = unfinished
            .iter()
            .map(|start| string(&start["attempt_id"]))
            .collect();
        let last = ids.last().ok_or(Error("OAH_FIX_NOTHING_TO_ABORT"))?;
        check_problems(captured, &ids, validation::UNFINISHED)?;
        let mut run_ids = HashSet::new();
        let mut plans = Vec::new();
        for (id, start) in ids.iter().zip(unfinished) {
            let run_id = start["run_id"].as_str();
            if run_id.is_some_and(|id| !run_ids.insert(id)) {
                return Err(COMPATIBILITY);
            }
            let saved = run::abort(&self.target.state, self.name, start, self.redact)?;
            let mut fields = json!({
                "outcome": "aborted", "after_head": null, "finished_at": publication::timestamp(),
                "evidence": format!("recorded by oah fix --abort; interrupted attempt; its run was last {}", saved.status),
            });
            if let Some(run_id) = run_id {
                fields["run_id"] = json!(run_id);
            }
            let plan =
                publication::recovery(self.name, id, Kind::AttemptOutcome, fields, self.redact)?;
            plans.push((plan, saved));
        }

        let state_lock = self.target.publication_lock()?;
        self.check_publication(&state_lock, captured, &[])?;
        for (_, saved) in &plans {
            saved.check()?;
        }
        let held = publication::Hold::install().map_err(|_| Error("OAH_STATE_IO"))?;
        let mut published = Vec::new();
        let mut plans = plans.into_iter().peekable();
        let mut latest = None;
        while let Some((plan, saved)) = plans.next() {
            let captured = latest.as_ref().unwrap_or(captured);
            let next = plans.peek().map(|_| plan.next_index(index(captured)));
            published.extend(publication::publish_held(
                &held,
                &self.target.folder,
                plan,
                index(captured),
                |owned| {
                    self.check_publication(&state_lock, captured, owned)?;
                    saved.check()
                },
            )?);
            saved.mark_lost(|| self.check_authority(&state_lock))?;
            if let Some(next) = next {
                let updated = capture(&self.target.state, self.name).map_err(read_error)?;
                if updated.index.as_deref() != Some(&next)
                    || updated.rounds != captured.rounds
                    || !updated
                        .records
                        .entries()
                        .starts_with(captured.records.entries())
                    || updated.records.entries().len() != captured.records.entries().len() + 1
                    || updated.record_problem_count + 1 != captured.record_problem_count
                {
                    return Err(Error("OAH_FIX_STATE_CHANGED"));
                }
                latest = Some(updated);
            }
        }
        let verb = if ids.len() == 1 { "is" } else { "are" };
        Ok(report(
            "OAH_FIX_ABORTED",
            last,
            "aborted",
            published,
            format!(
                "OAH_FIX_ABORTED: {} {verb} recorded as aborted. An interrupted correction may have left changes in the leased worktree: inspect it, then commit or discard them before the next oah fix or oah review",
                ids.join(", ")
            ),
        ))
    }

    fn check_publication(
        &self,
        state: &super::StateLock,
        history: &Capture,
        owned: &[&str],
    ) -> Result<(), Error> {
        self.check_authority(state)?;
        if !publication::unchanged(&self.target.state, self.name, history, owned)? {
            return Err(Error("OAH_FIX_STATE_CHANGED"));
        }
        Ok(())
    }

    fn check_authority(&self, state: &super::StateLock) -> Result<(), Error> {
        self.target.check_publication(self.name, state, self.lock)?;
        let locks = self.target.folder.join(".locks");
        for path in [&self.target.root, &locks] {
            if !run::directory(path).map_err(|_| Error("OAH_FIX_STATE_CHANGED"))? {
                return Err(Error("OAH_FIX_STATE_CHANGED"));
            }
        }
        Ok(())
    }
}

fn check_problems(captured: &Capture, ids: &[&str], diagnostic: &str) -> Result<(), Error> {
    let mut expected: HashSet<_> = ids.iter().map(|id| format!("{id}: {diagnostic}")).collect();
    let actual = &captured.records.problems()[..captured.record_problem_count];
    if actual.len() != expected.len() || !actual.iter().all(|problem| expected.remove(problem)) {
        return Err(Error("OAH_FIX_HISTORY_INVALID"));
    }
    Ok(())
}

fn index(captured: &Capture) -> &[u8] {
    captured.index.as_deref().unwrap_or_default()
}

fn report(
    code: &'static str,
    id: &str,
    outcome: &'static str,
    records: Vec<publication::Published>,
    message: String,
) -> Report {
    Report {
        code,
        exit_code: 0,
        message,
        lines: Vec::new(),
        warnings: Vec::new(),
        attempt_id: id.into(),
        outcome,
        records,
        commands: Vec::new(),
        next_command: None,
        run_dir: None,
        run_id: None,
    }
}
