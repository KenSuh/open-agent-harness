use std::time::{Duration, Instant};

use crate::Error;
use crate::app::Ctx;
use crate::config::{ConfigError, ToolsBinding, ToolsPlan, UserSettings, codes, plan_tools_save};
use crate::dto::WikiIndexResult;
use crate::paths::{ProjectKind, find_git, user_state_dir};
use crate::workflow::WorkflowError;

use super::super::runner::RunnerError;
use super::super::wiki_active_generation::select_records;
use super::super::wiki_index_probe::{external_path, inside, trusted_git};
use super::super::wiki_index_status::{self as status, GIT, NOT_A_REPO, STATE};
use super::super::wiki_state::Location;
use super::{CheckedState, Request, publication, run};

pub(crate) fn desktop(
    ctx: &Ctx<'_>,
    binding: &ToolsBinding,
    plan: &ToolsPlan,
    machine: &UserSettings,
    check_project: impl Fn() -> Result<(), Error>,
    complete: impl FnOnce(),
) -> Result<WikiIndexResult, Error> {
    let check_settings = || {
        let same_project = plan_tools_save(binding, &[]).is_ok_and(|now| now.id() == plan.id());
        let file = machine.file();
        let same_device = UserSettings::read(file.path())
            .is_ok_and(|now| now.file().source_bytes() == file.source_bytes());
        if !same_project || !same_device {
            return Err(publication::Error::SettingsChanged);
        }
        Ok(())
    };
    let check = || {
        check_project()?;
        let settings = check_settings();
        check_project()?;
        settings.map_err(|_| settings_changed())
    };

    let project_id = binding.project_id();
    let project = ctx.session.project().ok_or(WorkflowError::ProjectChanged)?;
    check()?;
    let location = match project.project.kind {
        ProjectKind::Git { common_dir } => {
            let safe = user_state_dir(ctx.env)
                .is_ok_and(|state| !inside(&state, plan.root()) && !inside(&state, &common_dir));
            if safe {
                Location::for_build(ctx.session, project_id)
                    .map(|location| (location, common_dir))
                    .map_err(|_| STATE)
            } else {
                Err(STATE)
            }
        }
        _ if find_git(ctx.env).is_err() => Err(GIT),
        _ => Err(NOT_A_REPO),
    };
    let (location, common_dir) = match location {
        Ok(selection) => selection,
        Err(problem) => {
            complete();
            check()?;
            return Ok(status::unavailable(problem));
        }
    };
    let check_location = || -> Result<(), Error> {
        location
            .check()
            .map_err(|_| WorkflowError::ProjectChanged.into())
    };
    check()?;
    check_location()?;
    let settings = plan.tools();
    let managed = &settings.managed.wiki_index;
    let device = &machine.values().wiki_index;
    let saved_model = if managed.embedding_model.value.is_empty() {
        active_model(&location)
    } else {
        None
    };
    let index_path = location.index_path();
    let env = external_path(ctx.env, plan.root(), &common_dir);
    let forbidden = |path: &std::path::Path| {
        inside(path, plan.root()) || inside(path, &common_dir) || inside(path, &index_path)
    };
    let ctx = &Ctx { env: &env, ..*ctx };
    let outcome = run(
        ctx,
        CheckedState {
            root: location.state(),
            index_path: &index_path,
            index_id: location.index_id(),
        },
        Request {
            project_id,
            wiki_dir: &settings.wiki.dir.value,
            exclude: &managed.exclude.value,
            commit: None,
            rebuild: false,
            device,
            model: status::model_name(&managed.embedding_model.value, saved_model.as_ref()),
            dimensions: None,
            deadline: Instant::now() + Duration::from_secs(60 * 60),
        },
        || {
            let settings = check_settings();
            check_project().map_err(|error| {
                if error.is_cancelled() {
                    publication::Error::Cancelled
                } else {
                    publication::Error::SelectionChanged
                }
            })?;
            location
                .check()
                .map_err(|_| publication::Error::SelectionChanged)?;
            if ctx.cancel.is_cancelled() {
                return Err(publication::Error::Cancelled);
            }
            settings
        },
        |_| {},
    );
    check()?;
    check_location()?;
    if let Err(error) = &outcome {
        match error.code {
            "OAH_PROJECT_TOOLS_CANCELLED" => {
                return Err(RunnerError::Cancelled {
                    may_have_changed: true,
                }
                .into());
            }
            "OAH_PROJECT_TOOLS_TIMEOUT" => {
                return Err(RunnerError::TimedOut {
                    may_have_changed: true,
                }
                .into());
            }
            crate::error::codes::PROJECT_CHANGED => {
                return Err(WorkflowError::ProjectChanged.into());
            }
            codes::CHANGED => return Err(settings_changed()),
            _ => {}
        }
    }
    let mut reply = if trusted_git(ctx.env, &forbidden).is_some() {
        status::read_with_state(ctx, project_id, plan.root(), settings, device, || {
            location.read(true).map_err(|error| error.into_state())
        })?
    } else {
        status::unavailable(GIT)
    };
    if let Err(error) = outcome {
        reply = status::result(false, reply.state);
        status::apply_problem(&mut reply, (error.code, error.message));
    }
    complete();
    check()?;
    check_location()?;
    ctx.cancel.check()?;
    Ok(reply)
}

fn active_model(location: &Location<'_>) -> Option<serde_json::Value> {
    let saved = location.read(true).ok()?;
    let (current, pending) = saved.status_records().ok()?;
    let records = select_records(current.as_ref(), pending.as_ref(), |_| {
        saved.generation.is_some()
    });
    records.active?.get("model").cloned()
}

fn settings_changed() -> Error {
    ConfigError::new(
        codes::CHANGED,
        "The Wiki index settings changed during the build. Try again.",
    )
    .into()
}
