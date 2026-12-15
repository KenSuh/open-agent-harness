use super::{Ctx, lock};
use crate::Error;
use crate::config::{ToolsBinding, UserSettings, plan_tools_save};
use crate::dto::{
    ActivityInput, ActivityReply, JevDeviceReply, JevInput, JevReply, WikiIndexInput,
    WikiIndexReply, WorkflowProjectReq,
};
use crate::project_tools::{
    jev_probe,
    runner::{ProjectTools, RunnerError},
};
use crate::tasks::TaskKey;
use crate::workflow::WorkflowError;
use std::path::PathBuf;

pub fn project_activity(
    ctx: &Ctx<'_>,
    request: WorkflowProjectReq<ActivityInput>,
    runner: PathBuf,
) -> Result<ActivityReply, Error> {
    ctx.cancel.check()?;
    let held = ctx.session.project_pin().ok_or(WorkflowError::NoProject)?;
    if held.project_id != request.project_id {
        return Err(WorkflowError::ProjectChanged.into());
    }
    let pin = held.pin?;
    pin.verify_selection()?;
    let report = ProjectTools::new(runner).activity(ctx, &held.root, &request.input)?;
    pin.verify_selection()?;
    if !ctx
        .session
        .holds_selection(held.selection, &request.project_id)
    {
        return Err(WorkflowError::ProjectChanged.into());
    }
    Ok(ActivityReply {
        project_id: request.project_id,
        report,
    })
}

fn root(ctx: &Ctx<'_>, project_id: &str) -> Result<PathBuf, Error> {
    let (folder, pin) = {
        let selected = lock(&ctx.session.project);
        let held = selected.held.as_ref().ok_or(WorkflowError::NoProject)?;
        if held.opened.id != project_id {
            return Err(WorkflowError::ProjectChanged.into());
        }
        (held.opened.project.root.clone(), held.skill_root.clone()?)
    };
    pin.verify_selection()?;
    Ok(folder)
}

pub fn project_jev_action(
    ctx: &Ctx<'_>,
    request: WorkflowProjectReq<JevInput>,
    runner: PathBuf,
) -> Result<JevReply, Error> {
    ctx.cancel.check()?;
    if request.input.device_only() {
        return Err(crate::project_tools::runner::RunnerError::Request.into());
    }
    let folder = root(ctx, &request.project_id)?;
    let runner = ProjectTools::new(runner);
    let result = runner.jev(ctx, &folder, &request.input)?;
    Ok(JevReply {
        project_id: request.project_id,
        action: request.input.action(),
        result,
    })
}

pub fn device_jev_action(
    ctx: &Ctx<'_>,
    input: &JevInput,
    runner: impl FnOnce() -> PathBuf,
) -> Result<JevDeviceReply, Error> {
    ctx.cancel.check()?;
    let result = match input {
        JevInput::PrepareTest => jev_probe::prepare_test(),
        JevInput::Test { token } => {
            if !JevInput::valid_token_handoff(token) {
                return Err(RunnerError::Request.into());
            }
            jev_probe::run_test(ctx, token, None)?
        }
        _ => ProjectTools::new(runner()).jev_device(ctx, input)?,
    };
    Ok(JevDeviceReply {
        action: input.action(),
        result,
    })
}

pub fn wiki_index_key(
    ctx: &Ctx<'_>,
    request: &WorkflowProjectReq<WikiIndexInput>,
) -> Result<TaskKey, Error> {
    let open = ctx.session.project().ok_or(WorkflowError::NoProject)?;
    if open.id != request.project_id {
        return Err(WorkflowError::ProjectChanged.into());
    }
    Ok(TaskKey::exclusive("wiki-index", request.project_id.clone()))
}

pub fn project_wiki_index(
    ctx: &Ctx<'_>,
    request: WorkflowProjectReq<WikiIndexInput>,
    runner: PathBuf,
) -> Result<WikiIndexReply, Error> {
    ctx.cancel.check()?;
    let folder = root(ctx, &request.project_id)?;
    let binding = ToolsBinding::new(request.project_id.clone(), folder.clone());
    let plan = plan_tools_save(&binding, &[])?;
    let machine = UserSettings::read(&crate::paths::settings_file(ctx.env)?)?;
    let runner = ProjectTools::new(runner);
    let result = runner.wiki_index(
        ctx,
        &folder,
        plan.tools(),
        &machine.values().wiki_index,
        &request.input,
    )?;
    Ok(WikiIndexReply {
        project_id: request.project_id,
        action: request.input.action(),
        result,
    })
}
