use super::Shell;
use crate::bundled;
use oah_core::dto::{
    ActivityInput, ActivityReply, JevDeviceReply, JevInput, JevReply, WikiIndexInput,
    WikiIndexReply, WorkflowProjectReq,
};
use oah_core::tasks::{Begin, Listener, TaskEvent, TaskId};
use oah_core::{ErrorDto, app};
use std::sync::Arc;
use tauri::{State, ipc::Channel};

#[tauri::command]
pub async fn project_activity(
    req: WorkflowProjectReq<ActivityInput>,
    shell: State<'_, Shell>,
) -> Result<ActivityReply, ErrorDto> {
    let shell = Shell {
        session: Arc::clone(&shell.session),
    };
    tauri::async_runtime::spawn_blocking(move || {
        shell.call(|ctx| app::project_activity(ctx, req, bundled::project_tools_source()))
    })
    .await
    .map_err(|_| ErrorDto {
        code: "OAH_PROJECT_TOOLS_INTERRUPTED".to_owned(),
        message: "Reading project activity was interrupted.".to_owned(),
        hint: Some("Refresh the project activity to try again.".to_owned()),
    })?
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
        shell.call(|ctx| app::project_jev_action(ctx, req, bundled::project_tools_source()))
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
        shell.call(|ctx| app::device_jev_action(ctx, &req, bundled::project_tools_source))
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
                    app::project_wiki_index(ctx, req, bundled::project_tools_source())
                });
            });
            Ok(id)
        }
    }
}

#[cfg(all(test, any(target_os = "macos", windows)))]
mod tests {
    use super::*;
    use oah_core::app::Session;
    use oah_core::net::RecordingTransport;
    use oah_core::paths::Env;
    use serde_json::{Value, json};

    #[test]
    fn device_jev_probe_ipc_previews_and_refuses_without_a_project() {
        let transport = Arc::new(RecordingTransport::new());
        let env = Env::new(std::env::temp_dir()).unwrap();
        let app = tauri::test::mock_builder()
            .invoke_handler(tauri::generate_handler![device_jev_action])
            .manage(Shell {
                session: Arc::new(Session::with_transport(env, transport.clone())),
            })
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let view = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let invoke = |req| {
            tauri::test::get_ipc_response(
                &view,
                tauri::webview::InvokeRequest {
                    cmd: "device_jev_action".into(),
                    callback: tauri::ipc::CallbackFn(0),
                    error: tauri::ipc::CallbackFn(1),
                    url: if cfg!(windows) {
                        "http://tauri.localhost"
                    } else {
                        "tauri://localhost"
                    }
                    .parse()
                    .unwrap(),
                    body: tauri::ipc::InvokeBody::Json(json!({ "req": req })),
                    headers: Default::default(),
                    invoke_key: tauri::test::INVOKE_KEY.into(),
                },
            )
            .unwrap()
            .deserialize::<Value>()
            .unwrap()
        };
        let preview = invoke(json!({ "kind": "prepare-test" }));
        assert_eq!(preview["action"], "prepare-test");
        assert_eq!(preview["status"], "ready");
        assert_eq!(
            preview["destination"]["url"],
            "https://api.typesafe.ai/v1/systemone"
        );
        assert!(preview["token"].as_str().unwrap().starts_with("v1:probe:"));
        assert_eq!(
            invoke(json!({ "kind": "test", "token": "wrong" })),
            json!({ "action": "test", "ok": false, "status": "ack-required" }),
        );
        assert!(transport.requests().is_empty());
    }
}
