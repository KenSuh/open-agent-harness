use crate::{MAIN_WINDOW, commands::Shell};
use oah_core::{ErrorDto, dto::Empty};
use std::sync::{
    Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

const CLOSE_REQUESTED: &str = "app-close-requested";

#[derive(Default)]
pub struct Lifecycle {
    ready: AtomicBool,
    unacknowledged: Mutex<Option<Instant>>,
}

impl Lifecycle {
    pub fn page_started(&self) {
        self.ready.store(false, Ordering::Release);
        *self
            .unacknowledged
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }
}

pub fn request_close(app: &AppHandle) -> bool {
    let lifecycle = app.state::<Lifecycle>();
    let writing = || {
        app.try_state::<Shell>()
            .is_some_and(|shell| shell.project_write_in_progress())
    };
    if !lifecycle.ready.load(Ordering::Acquire) {
        return writing();
    }
    {
        let mut unacknowledged = lifecycle
            .unacknowledged
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if unacknowledged.is_some_and(|sent| sent.elapsed() >= Duration::from_secs(2)) {
            return writing();
        }
        unacknowledged.get_or_insert_with(Instant::now);
    }
    (app.get_webview_window(MAIN_WINDOW).is_some()
        && app.emit_to(MAIN_WINDOW, CLOSE_REQUESTED, ()).is_ok())
        || writing()
}

#[tauri::command]
pub fn app_lifecycle_ready(req: Empty, lifecycle: State<'_, Lifecycle>, window: WebviewWindow) {
    let Empty {} = req;
    if window.label() == MAIN_WINDOW {
        lifecycle.ready.store(true, Ordering::Release);
    }
}

#[tauri::command]
pub fn app_lifecycle_ack_close(req: Empty, lifecycle: State<'_, Lifecycle>, window: WebviewWindow) {
    let Empty {} = req;
    if window.label() == MAIN_WINDOW {
        *lifecycle
            .unacknowledged
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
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
    shell.require_project_idle()?;
    window.app_handle().exit(0);
    Ok(())
}
