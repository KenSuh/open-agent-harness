use super::Shell;
use oah_core::bridge::{
    self, BridgeStatus, SetBridge, SetupAction, SetupStatus, WorkerAccess, WorkerStatus,
};
use oah_core::dto::Empty;
use oah_core::{Error, ErrorDto, paths};
use tauri::State;

#[tauri::command]
pub fn bridge_get(req: Empty, shell: State<'_, Shell>) -> Result<BridgeStatus, ErrorDto> {
    let _ = req;
    let env = shell.session.env();
    bridge::status(env).map_err(|error| error.dto(env))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerAccessRequest {
    project_id: String,
    action: WorkerAccess,
}

#[tauri::command]
pub async fn bridge_worker_access(
    req: WorkerAccessRequest,
    shell: State<'_, Shell>,
) -> Result<WorkerStatus, ErrorDto> {
    let env = shell.session.env().clone();
    let project = shell
        .session
        .project()
        .filter(|active| active.id == req.project_id)
        .ok_or_else(|| ErrorDto {
            code: "OAH_BRIDGE_PROJECT_CHANGED".into(),
            message: "The open project changed. Check its worker permission again.".into(),
            hint: None,
        })?;
    tauri::async_runtime::spawn_blocking(move || {
        bridge::worker_access_from_desktop(&env, &project.project.root, req.action)
            .map_err(|error| error.dto(&env))
    })
    .await
    .map_err(|_| ErrorDto {
        code: "OAH_BRIDGE_INTERRUPTED".into(),
        message: "The worker permission check was interrupted.".into(),
        hint: None,
    })?
}

#[tauri::command]
pub async fn bridge_set(req: SetBridge, shell: State<'_, Shell>) -> Result<BridgeStatus, ErrorDto> {
    let env = shell.session.env().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let cli = paths::cli_bin(&env).map_err(|error| Error::from(error).to_dto(&env))?;
        if req.enabled && !cli.is_file() {
            return Err(ErrorDto {
                code: "OAH_BRIDGE_CLI_MISSING".into(),
                message: "The bundled OAH CLI is not installed.".into(),
                hint: Some(
                    "Restart the desktop app or enable the bridge from the installed OAH CLI."
                        .into(),
                ),
            });
        }
        bridge::configure(&env, &cli, req).map_err(|error| error.dto(&env))
    })
    .await
    .map_err(|_| ErrorDto {
        code: "OAH_BRIDGE_INTERRUPTED".into(),
        message: "The Gemini Bridge settings update was interrupted.".into(),
        hint: Some("Reopen Settings to check the current state.".into()),
    })?
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetupRequest {
    action: SetupAction,
}

#[tauri::command]
pub async fn bridge_setup(
    req: SetupRequest,
    shell: State<'_, Shell>,
) -> Result<SetupStatus, ErrorDto> {
    let env = shell.session.env().clone();
    tauri::async_runtime::spawn_blocking(move || {
        if matches!(req.action, SetupAction::Check)
            && bridge::status(&env)
                .map_err(|error| error.dto(&env))?
                .enabled
        {
            bridge::register_desktop(&env).map_err(|error| error.dto(&env))?;
        }
        bridge::setup(&env, req.action).map_err(|error| error.dto(&env))
    })
    .await
    .map_err(|_| ErrorDto {
        code: "OAH_BRIDGE_INTERRUPTED".into(),
        message: "The Chrome setup check was interrupted.".into(),
        hint: Some("Reopen Settings to continue Bridge setup.".into()),
    })?
}
