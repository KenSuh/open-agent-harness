use super::{Ctx, lock};
use crate::Error;
use crate::dto::{
    ImpactGraphState, ImpactGraphSummaryDto, ImpactMapAction, ImpactMapRunDto, ImpactMapRunReq,
    ImpactMapSummaryDto, WorkflowProjectReq,
};
use crate::paths::ProjectKind;
use crate::project_tools::runner::{
    GraphState, ImpactAction, ImpactRequest, MapState, Performed, ProjectTools,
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
