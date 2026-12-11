use super::graph::{GraphData, GraphProject, GraphState as WindowGraphState};
use super::{Ctx, lock};
use crate::Error;
use crate::dto::{
    ImpactGraphState, ImpactGraphSummaryDto, ImpactMapAction, ImpactMapRunDto, ImpactMapRunReq,
    ImpactMapSummaryDto, ImpactQueryDto, ImpactQueryReq, WorkflowProjectReq,
};
use crate::paths::ProjectKind;
use crate::project_tools::runner::{
    GraphState, ImpactAction, ImpactRequest, MapState, Performed, ProjectTools, QUERY_TARGET_MAX,
    QueryRequest,
};
use crate::tasks::TaskKey;
use crate::workflow::WorkflowError;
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
    runner: PathBuf,
) -> Result<ImpactMapRunDto, Error> {
    ctx.cancel.check()?;
    let (root, pin) = {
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
        (held.opened.project.root.clone(), held.skill_root.clone()?)
    };
    pin.verify_selection()?;
    let action = match req.input.action {
        ImpactMapAction::Status => ImpactAction::Status,
        ImpactMapAction::Refresh => ImpactAction::Refresh,
    };
    let runner = ProjectTools::new(runner);
    let result = runner.impact(
        ctx,
        &ImpactRequest {
            action,
            root: &root,
            git: None,
        },
    )?;
    Ok(ImpactMapRunDto {
        project_id: req.project_id,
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
    })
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
    runner: PathBuf,
) -> Result<ImpactQueryDto, Error> {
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
    let (root, pin) = {
        let selected = lock(&ctx.session.project);
        let open = selected.held.as_ref().ok_or(WorkflowError::NoProject)?;
        if open.opened.id != req.project_id {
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
    let answer = ProjectTools::new(runner).impact_query(
        ctx,
        &QueryRequest {
            root: &root,
            git: None,
            target: &req.input.target,
            offset: req.input.offset.unwrap_or(0),
            group: req.input.group,
        },
    )?;
    // A project opened while the tool ran makes this answer another project's.
    if !ctx.session.holds_selection(held.selection, &req.project_id) {
        return Err(WorkflowError::ProjectChanged.into());
    }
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
    runner: PathBuf,
) -> Result<GraphData, Error> {
    let held = project.pin(ctx)?;
    if !project.is_git {
        return Ok(GraphData::unavailable(WindowGraphState::Missing));
    }
    let root = held.pin?;
    root.verify_selection()?;
    let graph = ProjectTools::new(runner).database_graph(ctx, &held.root)?;
    root.verify_selection()?;
    Ok(graph)
}
