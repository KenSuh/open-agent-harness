use crate::{MAIN_WINDOW, commands::Shell};
use oah_core::{ErrorDto, dto::Empty};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

const CLOSE_REQUESTED: &str = "app-close-requested";

#[derive(Default)]
pub struct Lifecycle {
    ready: AtomicBool,
}

pub fn request_close(app: &AppHandle) -> bool {
    if !app.state::<Lifecycle>().ready.load(Ordering::Acquire) {
        return false;
    }
    app.get_webview_window(MAIN_WINDOW).is_some()
        && app.emit_to(MAIN_WINDOW, CLOSE_REQUESTED, ()).is_ok()
}

#[tauri::command]
pub fn app_lifecycle_ready(req: Empty, lifecycle: State<'_, Lifecycle>, window: WebviewWindow) {
    let Empty {} = req;
    if window.label() == MAIN_WINDOW {
        lifecycle.ready.store(true, Ordering::Release);
    }
}

#[tauri::command]
pub fn app_lifecycle_writing(req: Empty, shell: State<'_, Shell>) -> bool {
    let Empty {} = req;
    shell.project_write_in_progress()
}

#[tauri::command]
pub fn app_close(
    req: Empty,
    window: WebviewWindow,
    shell: State<'_, Shell>,
) -> Result<(), ErrorDto> {
    let Empty {} = req;
    if window.label() != MAIN_WINDOW {
        return Err(ErrorDto {
            code: "OAH_APP_CLOSE_WINDOW".into(),
            message: "Close OAH from its main window.".into(),
            hint: None,
        });
    }
    if shell.project_write_in_progress() {
        return Err(ErrorDto {
            code: "OAH_APP_CLOSE_BUSY".into(),
            message: "A project operation is still applying changes.".into(),
            hint: Some("Wait for the project operation to finish, then close OAH.".into()),
        });
    }
    window.app_handle().exit(0);
    Ok(())
}
