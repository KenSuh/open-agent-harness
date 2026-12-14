use super::Shell;
use crate::MAIN_WINDOW;
use oah_core::app::{self, Ctx};
use oah_core::dto::{CliPathStatusDto, Empty};
use oah_core::{Error, ErrorDto};
use tauri::{Runtime, State, WebviewWindow};

#[tauri::command]
pub async fn cli_path_status<R: Runtime>(
    req: Empty,
    window: WebviewWindow<R>,
    shell: State<'_, Shell>,
) -> Result<CliPathStatusDto, ErrorDto> {
    run(req, window, shell, app::cli_path_status).await
}

#[tauri::command]
pub async fn cli_path_install<R: Runtime>(
    req: Empty,
    window: WebviewWindow<R>,
    shell: State<'_, Shell>,
) -> Result<CliPathStatusDto, ErrorDto> {
    run(req, window, shell, app::cli_path_install).await
}

async fn run<R: Runtime>(
    req: Empty,
    window: WebviewWindow<R>,
    shell: State<'_, Shell>,
    operation: fn(&Ctx<'_>, Empty) -> Result<CliPathStatusDto, Error>,
) -> Result<CliPathStatusDto, ErrorDto> {
    if window.label() != MAIN_WINDOW {
        return Err(ErrorDto {
            code: "OAH_CLI_PATH_WINDOW".into(),
            message: "Manage the CLI from the main window.".into(),
            hint: None,
        });
    }
    let shell = Shell {
        session: shell.session.clone(),
    };
    tauri::async_runtime::spawn_blocking(move || shell.call(|ctx| operation(ctx, req)))
        .await
        .map_err(|_| ErrorDto {
            code: "OAH_CLI_PATH_INTERRUPTED".into(),
            message: "CLI registration stopped before reporting its result.".into(),
            hint: Some("Check the CLI status again.".into()),
        })?
}

#[cfg(test)]
mod tests {
    use super::*;
    use oah_core::paths::{Env, canonical_folder};
    use serde_json::{Value, json};
    use std::fs;
    use std::path::PathBuf;
    use tauri::WebviewWindowBuilder;
    use tauri::test::{
        INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets,
    };
    use tauri::webview::InvokeRequest;

    struct Home(PathBuf);

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn invoke(
        view: &WebviewWindow<MockRuntime>,
        command: &str,
        req: Value,
    ) -> Result<Value, Value> {
        get_ipc_response(
            view,
            InvokeRequest {
                cmd: command.into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: view.url().unwrap(),
                body: tauri::ipc::InvokeBody::Json(json!({ "req": req })),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.into(),
            },
        )
        .map(|answer| answer.deserialize().unwrap())
    }

    #[test]
    fn only_main_can_request_the_verified_cli_and_only_with_empty_input() {
        let base = canonical_folder(&std::env::temp_dir())
            .unwrap()
            .join(format!("oah-path-ipc-{}", std::process::id()));
        fs::create_dir(&base).unwrap();
        let home = Home(base);
        let bundle = home.0.join("bundle");
        let env = Env::new(&home.0)
            .unwrap()
            .with(if cfg!(windows) { "USERPROFILE" } else { "HOME" }, &home.0)
            .with("SHELL", "/bin/zsh");
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        fs::write(
            &bundle,
            format!("#!/bin/sh\necho 'oah {}'\n", oah_core::VERSION),
        )
        .unwrap();
        let app = mock_builder()
            .manage(Shell::start(env, &bundle))
            .invoke_handler(crate::commands::graph::guard(tauri::generate_handler![
                cli_path_status,
                cli_path_install,
                crate::commands::app_info,
                crate::commands::retry_cli_setup
            ]))
            .build(mock_context(noop_assets()))
            .unwrap();
        let window = |label| {
            WebviewWindowBuilder::new(&app, label, Default::default())
                .build()
                .unwrap()
        };
        let main = window(MAIN_WINDOW);
        let other = window("untrusted");
        for command in ["cli_path_status", "cli_path_install"] {
            assert_eq!(
                invoke(&other, command, json!({})).unwrap_err()["code"],
                "OAH_CLI_PATH_WINDOW"
            );
            assert!(invoke(&main, command, json!({"path": "/other"})).is_err());
        }
        assert_eq!(
            invoke(&other, "retry_cli_setup", json!({})).unwrap_err()["code"],
            "OAH_CLI_SETUP_WINDOW"
        );
        assert!(invoke(&main, "retry_cli_setup", json!({"path": "/other"})).is_err());
        let retry = invoke(&main, "retry_cli_setup", json!({})).unwrap();
        assert_eq!(invoke(&main, "app_info", json!({})).unwrap(), retry);
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        assert_eq!(retry["cli"]["state"], "unchanged");
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        assert_eq!(retry["cli"]["state"], "missing");
        assert!(!home.0.join(".local").exists());
        let status = || invoke(&main, "cli_path_status", json!({})).unwrap();
        let install = || invoke(&main, "cli_path_install", json!({})).unwrap();
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            assert_eq!(status(), json!({"state": "not-installed", "path": null}));
            assert!(!home.0.join(".local").exists());
            let busy = fs::File::open(&home.0).unwrap();
            busy.try_lock().unwrap();
            let error = invoke(&main, "cli_path_install", json!({})).unwrap_err();
            assert_eq!(error["code"], "OAH_FILE_IO");
            assert!(!home.0.join(".local").exists());
            drop(busy);
            let installed = json!({"state": "installed", "path": "~/.local/bin/oah"});
            assert_eq!(install(), installed);
            assert_eq!(install(), installed);
            assert_eq!(status(), installed);
            fs::write(home.0.join(".zprofile"), "# >>> oah CLI PATH >>>\n").unwrap();
            assert_eq!(
                install(),
                json!({"state": "conflict", "path": "~/.zprofile"})
            );
            fs::remove_file(&bundle).unwrap();
        }
        assert_eq!(status(), json!({"state": "unavailable", "path": null}));
        assert_eq!(install(), status());
    }
}
