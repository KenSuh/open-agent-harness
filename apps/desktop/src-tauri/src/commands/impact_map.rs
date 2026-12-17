use super::Shell;
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
use crate::bundled;
use oah_core::ErrorDto;
use oah_core::app;
use oah_core::dto::{
    ImpactMapRunDto, ImpactMapRunReq, ImpactQueryDto, ImpactQueryReq, WorkflowProjectReq,
};
use oah_core::tasks::{Begin, Listener, TaskEvent, TaskId};
use std::sync::Arc;
use tauri::State;
use tauri::ipc::Channel;

#[tauri::command]
pub fn start_impact_map(
    req: WorkflowProjectReq<ImpactMapRunReq>,
    on_event: Channel<TaskEvent<ImpactMapRunDto>>,
    shell: State<'_, Shell>,
) -> Result<TaskId, ErrorDto> {
    let key = shell.call(|ctx| app::impact_map_key(ctx, &req))?;
    let listener: Listener<ImpactMapRunDto> = Arc::new(move |event| {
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
                    app::run_impact_map(
                        ctx,
                        req,
                        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
                        bundled::project_tools_source,
                    )
                });
            });
            Ok(id)
        }
    }
}

/// One bounded neighbourhood of the stored Impact Map, read on the blocking pool. It cannot be interrupted; the
/// webview drops an answer that arrives after the project changed, and core refuses one when the selection moved.
#[tauri::command]
pub async fn project_impact_query(
    req: WorkflowProjectReq<ImpactQueryReq>,
    shell: State<'_, Shell>,
) -> Result<ImpactQueryDto, ErrorDto> {
    let shell = Shell {
        session: Arc::clone(&shell.session),
    };
    tauri::async_runtime::spawn_blocking(move || {
        shell.call(|ctx| {
            app::project_impact_query(
                ctx,
                req,
                #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
                bundled::project_tools_source,
            )
        })
    })
    .await
    .map_err(|_| ErrorDto {
        code: "OAH_PROJECT_TOOLS_INTERRUPTED".to_owned(),
        message: "The Impact Map query ended before reporting its result.".to_owned(),
        hint: Some("Ask again from the Impact Map explorer.".to_owned()),
    })?
}
