use super::graph::{GraphData, GraphProject, GraphState as WindowGraphState};
use super::{Ctx, lock};
use crate::Error;
use crate::dto::{
    ImpactGraphState, ImpactGraphSummaryDto, ImpactMapAction, ImpactMapRunDto, ImpactMapRunReq,
    ImpactMapSummaryDto, ImpactQueryDto, ImpactQueryReq, WorkflowProjectReq,
};
use crate::paths::ProjectKind;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
use crate::project_tools::impact_map_manifest::{self as manifest, desktop};
use crate::project_tools::runner::{
    GraphState, ImpactReply, MapState, Performed, QUERY_TARGET_MAX,
};
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
use crate::project_tools::runner::{ImpactAction, ImpactRequest, ProjectTools, QueryRequest};
use crate::tasks::TaskKey;
use crate::workflow::WorkflowError;
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
use std::path::PathBuf;

fn map_timestamp(stamp: &str) -> bool {
    let pattern = b"0000-00-00T00:00:00";
    (20..=40).contains(&stamp.len())
        && stamp.bytes().zip(pattern).all(|(actual, expected)| {
            if *expected == b'0' {
                actual.is_ascii_digit()
            } else {
                actual == *expected
            }
        })
        && stamp
            .bytes()
            .skip(pattern.len())
            .all(|byte| byte.is_ascii_digit() || b"-:+.Z".contains(&byte))
}

pub fn impact_map_key(
    ctx: &Ctx<'_>,
    req: &WorkflowProjectReq<ImpactMapRunReq>,
) -> Result<TaskKey, Error> {
    let open = ctx.session.project().ok_or(WorkflowError::NoProject)?;
    if open.id != req.project_id {
        return Err(WorkflowError::ProjectChanged.into());
    }
    Ok(TaskKey::exclusive("impact-map", req.project_id.clone()))
}

pub fn run_impact_map(
    ctx: &Ctx<'_>,
    req: WorkflowProjectReq<ImpactMapRunReq>,
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))] runner: impl FnOnce() -> PathBuf,
) -> Result<ImpactMapRunDto, Error> {
    ctx.cancel.check()?;
    let (_root, pin, _selection) = {
        let selected = lock(&ctx.session.project);
        let held = selected.held.as_ref().ok_or(WorkflowError::NoProject)?;
        if held.opened.id != req.project_id {
            return Err(WorkflowError::ProjectChanged.into());
        }
        if !matches!(held.opened.project.kind, ProjectKind::Git { .. }) {
            return Ok(ImpactMapRunDto {
                project_id: req.project_id,
                action: req.input.action,
                changed: false,
                graph: None,
                refusal: Some("OAH_PROJECT_TOOLS_GIT_LAYOUT".to_owned()),
                map: None,
                graph_summary: None,
            });
        }
        (
            held.opened.project.root.clone(),
            held.skill_root.clone()?,
            held.stamp.selection,
        )
    };
    pin.verify_selection()?;
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    {
        use crate::error::{Coded, codes};
        use crate::project_tools::impact_map_store::RefreshError;
        use crate::tasks::Progress;

        let phase = match req.input.action {
            ImpactMapAction::Status => "impact-status",
            ImpactMapAction::Refresh => "impact-refresh",
        };
        let progress = |done| {
            ctx.progress.progress(Progress {
                phase,
                done,
                total: Some(2),
            })
        };
        let check_selection = || -> Result<(), Error> {
            if !ctx.session.holds_selection(_selection, &req.project_id) {
                return Err(WorkflowError::ProjectChanged.into());
            }
            pin.verify_selection()?;
            Ok(())
        };
        let check = || {
            ctx.cancel.check()?;
            check_selection()
        };
        progress(0);
        check()?;
        progress(1);
        check()?;
        let reply = match req.input.action {
            ImpactMapAction::Status => {
                desktop::status(ctx, &req.project_id).map_err(RefreshError::Capture)
            }
            ImpactMapAction::Refresh => {
                let res = desktop::refresh(ctx, &req.project_id, _selection);
                if res.is_ok()
                    && ctx.session.holds_selection(_selection, &req.project_id)
                    && let Some(opened) = ctx.session.project()
                    && opened.id == req.project_id
                {
                    refresh_active_lease_worktrees(ctx, &opened, _selection);
                }
                res
            }
        };
        let result = match reply {
            Ok(reply) => run_dto(&req, reply),
            Err(error) => match error.code() {
                codes::TASK_CANCELLED => return Err(crate::tasks::Cancelled.into()),
                codes::PROJECT_NOT_OPEN => return Err(WorkflowError::NoProject.into()),
                codes::PROJECT_CHANGED => return Err(WorkflowError::ProjectChanged.into()),
                code => ImpactMapRunDto {
                    project_id: req.project_id.clone(),
                    action: req.input.action,
                    changed: false,
                    graph: None,
                    refusal: Some(code.into()),
                    map: None,
                    graph_summary: None,
                },
            },
        };
        progress(2);
        if result.changed {
            check_selection()?;
        } else {
            check()?;
        }
        Ok(result)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let action = match req.input.action {
            ImpactMapAction::Status => ImpactAction::Status,
            ImpactMapAction::Refresh => ImpactAction::Refresh,
        };
        let runner = ProjectTools::new(runner());
        let result = runner.impact(
            ctx,
            &ImpactRequest {
                action,
                root: &_root,
                git: None,
            },
        )?;
        Ok(run_dto(&req, result))
    }
}

/// Best-effort refreshes stored Impact Maps for linked Git worktrees holding active
/// non-stale leases in the same repository so the Working view stays current after a
/// user refreshes the Impact Map from the main checkout.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn refresh_active_lease_worktrees(
    ctx: &Ctx<'_>,
    opened: &crate::project::OpenProject,
    selection: u64,
) {
    use super::{ProjectSelection, Session};
    use crate::fsx::skill_publish::ProjectRoot;
    use crate::paths::{canonical_folder, folder_id, user_home};
    use crate::project::{ConfigState, OpenProject};
    use std::collections::BTreeSet;
    use std::path::Path;
    use std::time::{Duration, Instant};

    const LINKED_REFRESH_BUDGET: Duration = Duration::from_secs(15);
    let deadline = Instant::now() + LINKED_REFRESH_BUDGET;

    let Ok(home) = user_home(ctx.env) else {
        return;
    };
    let Ok(leases) = crate::supervisor::inject::load_active_leases(ctx.env, &opened.project.root)
    else {
        return;
    };
    let main_canon =
        canonical_folder(&opened.project.root).unwrap_or_else(|_| opened.project.root.clone());
    let mut seen = BTreeSet::new();
    seen.insert(main_canon);

    for lease in leases.into_iter().filter(|l| !l.stale) {
        if ctx.cancel.is_cancelled()
            || !ctx.session.holds_selection(selection, &opened.id)
            || Instant::now() >= deadline
        {
            break;
        }
        let wt_path = Path::new(&lease.worktree);
        if !wt_path.is_absolute() || !wt_path.is_dir() {
            continue;
        }
        let Ok(wt_canon) = canonical_folder(wt_path) else {
            continue;
        };
        if !seen.insert(wt_canon.clone()) {
            continue;
        }
        let Ok(pin) = ProjectRoot::open(&wt_canon, &home) else {
            continue;
        };
        let wt_id = folder_id(&wt_canon);
        let mut wt_project = opened.project.clone();
        wt_project.root = wt_canon;
        let linked = Session::new(ctx.env.clone());
        let stamp = linked.stamp_open();
        let wt_selection = stamp.selection;
        linked.publish_selection(ProjectSelection {
            stamp,
            opened: OpenProject {
                project: wt_project,
                id: wt_id.clone(),
                config: ConfigState::Missing,
                notices: Vec::new(),
            },
            skill_root: Ok(pin),
        });
        let linked_ctx = linked.ctx(ctx.cancel, ctx.progress);
        let _ = desktop::refresh(&linked_ctx, &wt_id, wt_selection);
    }
}

fn run_dto(req: &WorkflowProjectReq<ImpactMapRunReq>, result: ImpactReply) -> ImpactMapRunDto {
    ImpactMapRunDto {
        project_id: req.project_id.clone(),
        action: req.input.action,
        changed: matches!(result.performed, Performed::Built | Performed::Refreshed),
        graph: result.graph.map(|graph| match graph.state {
            GraphState::Absent => ImpactGraphState::Absent,
            GraphState::Available => ImpactGraphState::Available,
            GraphState::Stale => ImpactGraphState::Stale,
            GraphState::Unproven => ImpactGraphState::Unproven,
        }),
        refusal: result.refusal,
        map: result
            .map
            .filter(|_| result.state == MapState::Fresh)
            .map(|map| ImpactMapSummaryDto {
                updated_at: map.updated_at.filter(|stamp| map_timestamp(stamp)),
                files: map.files,
            }),
        graph_summary: result
            .graph
            .filter(|graph| graph.state == GraphState::Available)
            .map(|graph| ImpactGraphSummaryDto {
                nodes: graph.nodes,
                edges: graph.edges,
            }),
    }
}

/// Whether core sends a query target to the tool: a `db_table:`, `db_routine:` or `db_grant:` entity, or a file
/// written relative to the project with `/` that never climbs out of it. Anything else is refused before a start.
fn query_target(target: &str) -> bool {
    let printable = !target.is_empty()
        && target.chars().count() <= QUERY_TARGET_MAX
        && !target.chars().any(char::is_control);
    let entity = ["db_table:", "db_routine:", "db_grant:"]
        .iter()
        .any(|prefix| {
            target
                .strip_prefix(prefix)
                .is_some_and(|name| !name.trim().is_empty())
        });
    let drive = target.as_bytes().get(1) == Some(&b':');
    let path = !target.starts_with('/')
        && !target.contains('\\')
        && !drive
        && !target.split('/').any(|part| part == "..");
    printable && (entity || path)
}

/// `project_impact_query`: one bounded neighbourhood of the open project's stored map, read only. The answer is used
/// only while the project of this request is still the selected one.
pub fn project_impact_query(
    ctx: &Ctx<'_>,
    req: WorkflowProjectReq<ImpactQueryReq>,
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))] runner: impl FnOnce() -> PathBuf,
) -> Result<ImpactQueryDto, Error> {
    ctx.cancel.check()?;
    let refused = |code: &str| ImpactQueryDto {
        project_id: req.project_id.clone(),
        target: req.input.target.clone(),
        state: None,
        refusal: Some(code.to_owned()),
        head: None,
        map_commit: None,
        query: None,
    };
    let held = ctx.session.project_pin().ok_or(WorkflowError::NoProject)?;
    if held.project_id != req.project_id {
        return Err(WorkflowError::ProjectChanged.into());
    }
    let (_root, pin) = {
        let selected = lock(&ctx.session.project);
        let open = selected.held.as_ref().ok_or(WorkflowError::NoProject)?;
        if open.opened.id != req.project_id || open.stamp.selection != held.selection {
            return Err(WorkflowError::ProjectChanged.into());
        }
        if !matches!(open.opened.project.kind, ProjectKind::Git { .. }) {
            return Ok(refused("OAH_PROJECT_TOOLS_GIT_LAYOUT"));
        }
        (open.opened.project.root.clone(), open.skill_root.clone()?)
    };
    if !query_target(&req.input.target) {
        return Ok(refused("OAH_IMPACT_TARGET_INVALID"));
    }
    pin.verify_selection()?;
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    let answer = {
        use crate::project_tools::runner::{
            ReplyProblem, RunnerError, is_commit_id, validate_query,
        };
        use crate::tasks::Progress;

        let progress = |done| {
            ctx.progress.progress(Progress {
                phase: "impact-query",
                done,
                total: Some(2),
            });
        };
        progress(0);
        progress(1);
        if !ctx.session.holds_selection(held.selection, &req.project_id) {
            return Err(WorkflowError::ProjectChanged.into());
        }
        let answer = desktop::query(ctx, &req.project_id, &req.input).map_err(read_error)?;
        if let Some(query) = &answer.query {
            validate_query(query, req.input.offset.unwrap_or(0), req.input.group)?;
        }
        if answer
            .reply
            .map
            .as_ref()
            .is_some_and(|map| !is_commit_id(&map.commit))
        {
            return Err(RunnerError::from(ReplyProblem::Value).into());
        }
        progress(2);
        answer
    };
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    let answer = ProjectTools::new(runner()).impact_query(
        ctx,
        &QueryRequest {
            root: &_root,
            git: None,
            target: &req.input.target,
            offset: req.input.offset.unwrap_or(0),
            group: req.input.group,
        },
    )?;
    pin.verify_selection()?;
    if !ctx.session.holds_selection(held.selection, &req.project_id) {
        return Err(WorkflowError::ProjectChanged.into());
    }
    ctx.cancel.check()?;
    Ok(ImpactQueryDto {
        project_id: req.project_id,
        target: req.input.target,
        state: Some(answer.reply.state),
        refusal: answer.reply.refusal,
        head: answer.reply.head,
        map_commit: answer.reply.map.map(|map| map.commit),
        query: answer.query,
    })
}

pub fn project_database_graph(
    ctx: &Ctx<'_>,
    project: &GraphProject,
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))] runner: impl FnOnce() -> PathBuf,
) -> Result<GraphData, Error> {
    ctx.cancel.check()?;
    let held = project.pin(ctx)?;
    if !project.is_git {
        return Ok(GraphData::unavailable(WindowGraphState::Missing));
    }
    let root = held.pin?;
    root.verify_selection()?;
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    let graph = desktop::database_graph(ctx, &held.project_id).map_err(read_error)?;
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    let graph = ProjectTools::new(runner()).database_graph(ctx, &held.root)?;
    root.verify_selection()?;
    if !ctx
        .session
        .holds_selection(held.selection, &held.project_id)
    {
        return Err(WorkflowError::ProjectChanged.into());
    }
    ctx.cancel.check()?;
    Ok(graph)
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn read_error(error: manifest::Error) -> Error {
    use crate::error::Coded;
    use crate::project_tools::impact_map_store::Error as Selection;
    use crate::project_tools::runner::{RunnerError, SidecarRefusal};
    match error {
        manifest::Error::Cancelled => crate::tasks::Cancelled.into(),
        manifest::Error::Selection(Selection::NoProject) => WorkflowError::NoProject.into(),
        manifest::Error::Selection(Selection::ProjectChanged) => {
            WorkflowError::ProjectChanged.into()
        }
        _ => RunnerError::Refused(SidecarRefusal::native_impact(error.code())).into(),
    }
}
