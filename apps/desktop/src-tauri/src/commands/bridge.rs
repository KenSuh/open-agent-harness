use super::Shell;
use oah_core::bridge::{self, BridgeStatus, SetBridge, SetupAction, SetupStatus};
use oah_core::dto::Empty;
use oah_core::{Error, ErrorDto, paths};
use tauri::State;

#[tauri::command]
pub fn bridge_get(req: Empty, shell: State<'_, Shell>) -> Result<BridgeStatus, ErrorDto> {
    let _ = req;
    let env = shell.session.env();
    bridge::status(env).map_err(|error| error.dto(env))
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
