use super::Shell;
use super::supervisor as supervisor_cmd;
#[cfg(not(any(target_os = "macos", windows)))]
use crate::bundled;
use oah_core::dto::{
    ActivityInput, ActivityReply, JevDeviceReply, JevInput, JevReply, WikiIndexInput,
    WikiIndexReply, WorkflowProjectReq,
};
use oah_core::tasks::{Begin, Listener, TaskEvent, TaskId};
use oah_core::{ErrorDto, app, supervisor};
use serde::Deserialize;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State, ipc::Channel};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseLeaseReq {
    pub project_id: String,
    pub session_id: String,
    pub task: String,
}

#[tauri::command]
pub async fn project_activity(
    req: WorkflowProjectReq<ActivityInput>,
    shell: State<'_, Shell>,
) -> Result<ActivityReply, ErrorDto> {
    let shell = Shell {
        session: Arc::clone(&shell.session),
    };
    tauri::async_runtime::spawn_blocking(move || {
        shell.call(|ctx| {
            app::project_activity(
                ctx,
                req,
                #[cfg(not(any(target_os = "macos", windows)))]
                bundled::project_tools_source,
            )
        })
    })
    .await
    .map_err(|_| ErrorDto {
        code: "OAH_PROJECT_TOOLS_INTERRUPTED".to_owned(),
        message: "Reading project activity was interrupted.".to_owned(),
        hint: Some("Refresh the project activity to try again.".to_owned()),
    })?
}

#[tauri::command]
pub async fn project_release_lease(
    req: ReleaseLeaseReq,
    shell: State<'_, Shell>,
    app: AppHandle,
) -> Result<(), ErrorDto> {
    let shell = Shell {
        session: Arc::clone(&shell.session),
    };
    tauri::async_runtime::spawn_blocking(move || {
        let cancel = oah_core::tasks::CancelToken::new();
        let ctx = shell.session.ctx(&cancel, &oah_core::tasks::NoProgress);
        let root = app::project_release_lease(&ctx, &req.project_id, &req.session_id, &req.task)?;
        let env = shell.session.env();
        let options = supervisor_cmd::client_options(env, Some(root.clone()));
        supervisor::checkin::release_lease_session(
            env,
            &root,
            &req.task,
            "oah-desktop",
            "Released from OAH Desktop Working UI",
            &options,
        );
        Ok::<(), ErrorDto>(())
    })
    .await
    .map_err(|_| ErrorDto {
        code: "OAH_PROJECT_TOOLS_INTERRUPTED".to_owned(),
        message: "Releasing the lease was interrupted.".to_owned(),
        hint: Some("Refresh the Working page to check the lease state.".to_owned()),
    })??;
    let _ = app.emit(supervisor_cmd::SUPERVISOR_CHANGED, ());
    Ok(())
}

#[tauri::command]
pub async fn project_jev_action(
    req: WorkflowProjectReq<JevInput>,
    shell: State<'_, Shell>,
) -> Result<JevReply, ErrorDto> {
    let shell = Shell {
        session: Arc::clone(&shell.session),
    };
    tauri::async_runtime::spawn_blocking(move || {
        shell.call(|ctx| app::project_jev_action(ctx, req))
    })
    .await
    .map_err(|_| ErrorDto {
        code: "OAH_PROJECT_TOOLS_INTERRUPTED".to_owned(),
        message: "The Jev action ended before reporting its result.".to_owned(),
        hint: Some("Reopen Manage Jev to check this device's current state.".to_owned()),
    })?
}

#[tauri::command]
pub async fn device_jev_action(
    req: JevInput,
    shell: State<'_, Shell>,
) -> Result<JevDeviceReply, ErrorDto> {
    let shell = Shell {
        session: Arc::clone(&shell.session),
    };
    tauri::async_runtime::spawn_blocking(move || {
        shell.call(|ctx| app::device_jev_action(ctx, &req))
    })
    .await
    .map_err(|_| ErrorDto {
        code: "OAH_PROJECT_TOOLS_INTERRUPTED".to_owned(),
        message: "The Jev action ended before reporting its result.".to_owned(),
        hint: Some("Open Settings again to check the current key state.".to_owned()),
    })?
}

#[tauri::command]
pub fn start_wiki_index(
    req: WorkflowProjectReq<WikiIndexInput>,
    on_event: Channel<TaskEvent<WikiIndexReply>>,
    shell: State<'_, Shell>,
) -> Result<TaskId, ErrorDto> {
    let key = shell.call(|ctx| app::wiki_index_key(ctx, &req))?;
    let listener: Listener<WikiIndexReply> = Arc::new(move |event| {
        let _ = on_event.send(event.clone());
    });
    let begun = shell
        .session
        .tasks()
        .begin(key, listener)
        .map_err(|error| shell.to_dto(&error))?;
    match begun {
        Begin::Joined(id) => Ok(id),
        Begin::Started(handle) => {
            let id = handle.id().clone();
            let session = Arc::clone(&shell.session);
            tauri::async_runtime::spawn_blocking(move || {
                app::run_task(&session, handle, |ctx| {
                    app::project_wiki_index(
                        ctx,
                        req,
                        #[cfg(not(any(target_os = "macos", windows)))]
                        bundled::project_tools_source,
                    )
                });
            });
            Ok(id)
        }
    }
}

#[cfg(all(test, any(target_os = "macos", windows)))]
mod tests;
