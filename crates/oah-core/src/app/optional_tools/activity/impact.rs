use super::{Ctx, Error, LeaseStatusEntry, PATH_LIMIT, ProjectRoot, RESULT_BYTES, field, git};
use crate::Coded;
use crate::app::{ProjectSelection, Session};
use crate::dto::{ActivityImpactState, ActivityReport};
use crate::intent::python_printable;
use crate::lease_document::{lease_changed_files, ordered_wtf8_members};
use crate::paths::{ProjectKind, folder_id, user_home};
use crate::project::{ConfigState, OpenProject};
use crate::project_tools::impact_map_manifest::{self as manifest, desktop};
use crate::project_tools::runner::is_commit_id;
use std::collections::HashSet;

const CHANGED_LIMIT: usize = 24;

pub(super) struct Lease {
    worktree: String,
    head: Option<String>,
    baseline: Option<Vec<(String, String)>>,
    scope: Vec<String>,
}

pub(super) fn find(
    entries: &[LeaseStatusEntry<'_, '_>],
    id: &str,
) -> Result<Result<Lease, &'static str>, serde_json::Error> {
    let Some(entry) = entries
        .iter()
        .find(|entry| field::<String>(entry, "id").is_ok_and(|value| value == id))
    else {
        return Ok(Err("session-missing"));
    };
    if entry.stale {
        return Ok(Err("session-expired"));
    }
    let head = field::<Option<String>>(entry, "head_at_start")?;
    if head.as_deref().is_some_and(|id| !is_commit_id(id)) {
        return Ok(Err("worktree-unavailable"));
    }
    let baseline = entry
        .core_field("dirty_at_start")
        .and_then(ordered_wtf8_members)
        .map(|members| {
            members
                .into_iter()
                .filter_map(|(path, hash)| Some((String::from_utf8(path.into_owned()).ok()?, hash)))
                .map(|(path, hash)| Ok((path, serde_json::from_str(hash)?)))
                .collect::<Result<Vec<_>, serde_json::Error>>()
        })
        .transpose()?;
    Ok(Ok(Lease {
        worktree: field(entry, "worktree")?,
        scope: field(entry, "scope")?,
        head,
        baseline,
    }))
}

pub(super) fn report(
    ctx: &Ctx<'_>,
    opened: &OpenProject,
    worktrees: &git::Worktrees,
    session_id: &str,
    lease: Lease,
    secondary: bool,
) -> Result<ActivityReport, Error> {
    ctx.cancel.check()?;
    let Some((root, folder)) = worktrees.bind(&lease.worktree) else {
        return Ok(unavailable(session_id, "worktree-unavailable"));
    };
    let ProjectKind::Git { common_dir } = &opened.project.kind else {
        return Ok(unavailable(session_id, git::GIT_LAYOUT));
    };
    let git_env = match desktop::activity_git_env(ctx.env, &root, common_dir) {
        Ok(env) => env,
        Err(error) => return Ok(unavailable(session_id, error.code())),
    };
    let changed = lease_changed_files(
        &git_env,
        common_dir,
        &root,
        lease.head.as_deref(),
        lease.baseline.as_deref(),
        &lease.scope,
    );
    ctx.cancel.check()?;
    let mut changed = match changed {
        Ok(changed) => changed,
        Err(error) => return Ok(unavailable(session_id, error.code())),
    };
    let scope: Vec<_> = lease.scope.iter().map(String::as_str).collect();
    let outside: HashSet<_> = crate::scope::outside(&scope, changed.iter().map(String::as_str))
        .into_iter()
        .map(str::to_owned)
        .collect();
    changed.retain(|path| {
        super::safe_relative(path)
            && path.chars().count() <= PATH_LIMIT
            && path.chars().all(python_printable)
            && !outside.contains(path)
    });
    let truncated = changed.len() > CHANGED_LIMIT;
    changed.truncate(CHANGED_LIMIT);
    if !worktrees.accepts(&root, &folder) {
        return Ok(unavailable(session_id, "worktree-unavailable"));
    }

    let linked_read_session;
    let (map_ctx, project_id) = if root == opened.project.root {
        (*ctx, opened.id.clone())
    } else {
        let home = user_home(ctx.env)?;
        let Ok(pin) = ProjectRoot::open(&root, &home) else {
            return Ok(unavailable(session_id, "worktree-unavailable"));
        };
        let id = folder_id(&root);
        let mut project = opened.project.clone();
        project.root = root.clone();
        linked_read_session = Session::new(ctx.env.clone());
        linked_read_session.publish_selection(ProjectSelection {
            stamp: linked_read_session.stamp_open(),
            opened: OpenProject {
                project,
                id: id.clone(),
                config: ConfigState::Missing,
                notices: Vec::new(),
            },
            skill_root: Ok(pin),
        });
        (linked_read_session.ctx(ctx.cancel, ctx.progress), id)
    };
    let result = desktop::activity_report(
        &map_ctx,
        &project_id,
        session_id,
        changed,
        secondary,
        truncated,
    );
    ctx.cancel.check()?;
    if !worktrees.accepts(&root, &folder) {
        return Ok(unavailable(session_id, "worktree-unavailable"));
    }
    let mut result = match result {
        Ok(result) => result,
        Err(manifest::Error::Cancelled) => return Err(crate::tasks::Cancelled.into()),
        Err(error) => return Ok(unavailable(session_id, error.code())),
    };
    bound(&mut result);
    Ok(result)
}

fn bound(report: &mut ActivityReport) {
    while super::json_bytes(report) > RESULT_BYTES {
        let ActivityReport::Impact {
            first,
            second,
            truncated,
            ..
        } = report
        else {
            unreachable!("only Activity Impact is bounded here");
        };
        if second.pop().or_else(|| first.pop()).is_none() {
            break;
        }
        *truncated = true;
    }
}

pub(super) fn unavailable(session_id: &str, reason: &str) -> ActivityReport {
    ActivityReport::Impact {
        session_id: session_id.to_owned(),
        state: ActivityImpactState::Unavailable,
        reason: Some(reason.to_owned()),
        checkout: None,
        changed: Vec::new(),
        first: Vec::new(),
        second: Vec::new(),
        truncated: false,
    }
}

#[cfg(test)]
#[test]
fn activity_impact_byte_budget_drops_secondary_edges_first() {
    use crate::dto::{ActivityBinding, ActivityEdge};

    let path = "𐐀".repeat(PATH_LIMIT);
    let edge = || ActivityEdge {
        from: path.clone(),
        to: path.clone(),
        binding: ActivityBinding::Pin,
    };
    let mut report = ActivityReport::Impact {
        session_id: "test".into(),
        state: ActivityImpactState::Ready,
        reason: None,
        checkout: Some("a".repeat(40)),
        changed: vec![path.clone(); CHANGED_LIMIT],
        first: (0..2).map(|_| edge()).collect(),
        second: (0..24).map(|_| edge()).collect(),
        truncated: false,
    };
    bound(&mut report);
    assert!(super::json_bytes(&report) <= RESULT_BYTES);
    let ActivityReport::Impact {
        first,
        second,
        changed,
        truncated,
        ..
    } = report
    else {
        unreachable!()
    };
    assert!(truncated);
    assert_eq!(changed.len(), CHANGED_LIMIT);
    assert_eq!(first.len(), 2);
    assert_eq!(second.len(), 5);
}
