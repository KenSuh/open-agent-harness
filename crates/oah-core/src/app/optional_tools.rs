use super::{Ctx, lock};
use crate::Error;
use crate::config::{ToolsBinding, UserSettings, plan_tools_save};
use crate::dto::{
    ActivityInput, ActivityReply, JevDeviceReply, JevInput, JevReply, WikiIndexInput,
    WikiIndexReply, WorkflowProjectReq,
};
use crate::paths::Env;
#[cfg(not(any(target_os = "macos", windows)))]
use crate::project_tools::runner::ProjectTools;
use crate::project_tools::{
    jev_auto, jev_device_keys::device_key_action, jev_probe, jev_project, runner::RunnerError,
};
use crate::tasks::{CancelToken, TaskKey};
use crate::workflow::WorkflowError;
use std::path::PathBuf;

#[cfg(any(target_os = "macos", windows))]
mod activity;

pub fn project_activity(
    ctx: &Ctx<'_>,
    request: WorkflowProjectReq<ActivityInput>,
    #[cfg(not(any(target_os = "macos", windows)))] runner: impl FnOnce() -> PathBuf,
) -> Result<ActivityReply, Error> {
    ctx.cancel.check()?;
    let held = ctx.session.project_pin().ok_or(WorkflowError::NoProject)?;
    if held.project_id != request.project_id {
        return Err(WorkflowError::ProjectChanged.into());
    }
    let pin = held.pin.as_ref().map_err(Clone::clone)?;
    pin.verify_selection()?;
    #[cfg(any(target_os = "macos", windows))]
    let report = activity::run(ctx, &held, pin, &request.input)?;
    #[cfg(not(any(target_os = "macos", windows)))]
    let report = ProjectTools::new(runner()).activity(ctx, &held.root, &request.input)?;
    ctx.cancel.check()?;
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

fn valid_session_id(id: &str) -> bool {
    id.len() <= 96
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

/// Force-releases a single pinned lease ID in the currently open project (verified against the
/// active project selection and `lease_id`), returning the verified project root on success.
pub fn project_release_lease(
    ctx: &Ctx<'_>,
    project_id: &str,
    session_id: &str,
    task: &str,
) -> Result<PathBuf, crate::ErrorDto> {
    use crate::Coded;

    let to_dto = |err: Error| err.to_dto(ctx.env);
    ctx.cancel.check().map_err(|e| to_dto(e.into()))?;
    if !valid_session_id(session_id) || !crate::gates::valid_task(task) {
        return Err(to_dto(RunnerError::Request.into()));
    }
    let held = ctx
        .session
        .project_pin()
        .ok_or_else(|| to_dto(WorkflowError::NoProject.into()))?;
    if held.project_id != project_id {
        return Err(to_dto(WorkflowError::ProjectChanged.into()));
    }
    let pin = held.pin.as_ref().map_err(|e| to_dto(e.clone().into()))?;
    pin.verify_selection().map_err(|e| to_dto(e.into()))?;
    if !ctx.session.holds_selection(held.selection, project_id) {
        return Err(to_dto(WorkflowError::ProjectChanged.into()));
    }
    let mut release_env = Env::new(&held.root).map_err(|e| to_dto(e.into()))?;
    for (k, v) in ctx.env.vars() {
        release_env.set(k, v);
    }
    crate::lease_document::release_lease_by_id(
        &release_env,
        task,
        "oah-desktop",
        "Released from OAH Desktop Working UI",
        true,
        session_id,
    )
    .map_err(|err| crate::ErrorDto {
        code: err.code().to_string(),
        message: crate::dto::display_text(&release_env, &err.message()),
        hint: crate::error::hint_for(err.code()).map(str::to_string),
    })?;
    Ok(held.root)
}

#[cfg(not(any(target_os = "macos", windows)))]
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
) -> Result<JevReply, Error> {
    project_jev_action_with(ctx, request, || jev_project::device_available(ctx))
}

fn project_jev_action_with(
    ctx: &Ctx<'_>,
    request: WorkflowProjectReq<JevInput>,
    device_available: impl FnOnce() -> bool,
) -> Result<JevReply, Error> {
    ctx.cancel.check()?;
    if request.input.device_only() {
        return Err(RunnerError::Request.into());
    }
    let held = ctx.session.project_pin().ok_or(WorkflowError::NoProject)?;
    if held.project_id != request.project_id {
        return Err(WorkflowError::ProjectChanged.into());
    }
    let pin = held.pin?;
    pin.verify_selection()?;
    let result = jev_project::run(ctx, &held.root, &request.input, device_available)?;

    let selected = lock(&ctx.session.project);
    if !selected.held.as_ref().is_some_and(|current| {
        current.stamp.selection == held.selection
            && current.opened.id == request.project_id
            && current.skill_root.is_ok()
    }) {
        return Err(WorkflowError::ProjectChanged.into());
    }
    pin.verify_selection()?;
    ctx.cancel.check()?;
    Ok(JevReply {
        project_id: request.project_id,
        action: request.input.action(),
        result: result.finish(),
    })
}

pub fn device_jev_action(ctx: &Ctx<'_>, input: &JevInput) -> Result<JevDeviceReply, Error> {
    device_jev_action_with(ctx, input, device_key_action)
}

fn device_jev_action_with(
    ctx: &Ctx<'_>,
    input: &JevInput,
    key_action: impl FnOnce(&Env, &CancelToken, &JevInput) -> Result<JevDeviceReply, Error>,
) -> Result<JevDeviceReply, Error> {
    ctx.cancel.check()?;
    let result = match input {
        JevInput::KeyState | JevInput::StoreKey { .. } | JevInput::DeleteKey => {
            let mut reply = key_action(ctx.env, ctx.cancel, input)?;
            // Desktop reports the device slot only, as it did through the packaged runner.
            if let Some(state) = &mut reply.result.key_state {
                state.environment = false;
            }
            return Ok(reply);
        }
        JevInput::PrepareTest => jev_probe::prepare_test(),
        JevInput::Test { token } => {
            if !JevInput::valid_token_handoff(token) {
                return Err(RunnerError::Request.into());
            }
            jev_probe::run_test(ctx, token, None)?
        }
        JevInput::AutoStatus => jev_auto::preference(ctx.env, ctx.cancel, None)?,
        JevInput::AutoEnable => jev_auto::preference(ctx.env, ctx.cancel, Some(true))?,
        JevInput::AutoDisable => jev_auto::preference(ctx.env, ctx.cancel, Some(false))?,
        JevInput::Status
        | JevInput::Prepare { .. }
        | JevInput::Enable { .. }
        | JevInput::Disable => {
            return Err(RunnerError::Request.into());
        }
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
    #[cfg(not(any(target_os = "macos", windows)))] runner: impl FnOnce() -> PathBuf,
) -> Result<WikiIndexReply, Error> {
    ctx.cancel.check()?;
    #[cfg(any(target_os = "macos", windows))]
    {
        wiki_index_native(ctx, &request.project_id, &request.input)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        wiki_index_runner(ctx, request, runner)
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn wiki_index_runner(
    ctx: &Ctx<'_>,
    request: WorkflowProjectReq<WikiIndexInput>,
    runner: impl FnOnce() -> PathBuf,
) -> Result<WikiIndexReply, Error> {
    let folder = root(ctx, &request.project_id)?;
    let binding = ToolsBinding::new(request.project_id.clone(), folder.clone());
    let plan = plan_tools_save(&binding, &[])?;
    let machine = UserSettings::read(&crate::paths::settings_file(ctx.env)?)?;
    let runner = ProjectTools::new(runner());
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

#[cfg(any(target_os = "macos", windows))]
fn wiki_index_native(
    ctx: &Ctx<'_>,
    project_id: &str,
    action: &WikiIndexInput,
) -> Result<WikiIndexReply, Error> {
    use crate::project_tools::{
        wiki_build, wiki_index_probe, wiki_index_search, wiki_index_status,
    };
    use crate::tasks::Progress;

    let held = ctx.session.project_pin().ok_or(WorkflowError::NoProject)?;
    if held.project_id != project_id {
        return Err(WorkflowError::ProjectChanged.into());
    }
    let pin = held.pin?;
    let check = || -> Result<(), Error> {
        ctx.cancel.check()?;
        if !ctx.session.holds_selection(held.selection, project_id) {
            return Err(WorkflowError::ProjectChanged.into());
        }
        pin.verify_selection()?;
        Ok(())
    };
    let progress = |done| {
        ctx.progress.progress(Progress {
            phase: "wiki-index",
            done,
            total: Some(2),
        })
    };
    progress(0);
    check()?;
    let binding = ToolsBinding::new(project_id, held.root.clone());
    let plan = plan_tools_save(&binding, &[])?;
    let machine = UserSettings::read(&crate::paths::settings_file(ctx.env)?)?;
    progress(1);
    check()?;
    let device = &machine.values().wiki_index;
    let result = match action {
        WikiIndexInput::Status => {
            wiki_index_status::read(ctx, project_id, &held.root, plan.tools(), device)
                .map_err(Error::from)
        }
        WikiIndexInput::Probe => {
            wiki_index_probe::run(ctx, project_id, &held.root, plan.tools(), device, &check)
        }
        WikiIndexInput::Search { query } => wiki_index_search::run(
            ctx,
            wiki_index_search::Request {
                project_id,
                root: &held.root,
                pin: &pin,
                query,
            },
            plan.tools(),
            device,
            &check,
        ),
        WikiIndexInput::Build => {
            wiki_build::desktop(ctx, &binding, &plan, &machine, check, || progress(2))
        }
    };
    if !matches!(action, WikiIndexInput::Build) {
        progress(2);
    }
    check()?;
    Ok(WikiIndexReply {
        project_id: project_id.to_owned(),
        action: action.action(),
        result: result?,
    })
}

#[cfg(test)]
mod tests;

#[cfg(all(test, any(target_os = "macos", windows)))]
#[path = "optional_tools/jev_project_tests.rs"]
mod jev_project_tests;
