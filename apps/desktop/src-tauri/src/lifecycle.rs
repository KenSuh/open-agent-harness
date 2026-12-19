use crate::{MAIN_WINDOW, commands::Shell};
use oah_core::{ErrorDto, dto::Empty};
use std::sync::{
    Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, Runtime, State, WebviewWindow};

const CLOSE_REQUESTED: &str = "app-close-requested";
#[cfg(target_os = "macos")]
const QUIT_MENU: &str = "oah-app-quit";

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

pub fn request_close<R: Runtime>(app: &AppHandle<R>) -> bool {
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

pub(crate) fn request_quit<R: Runtime>(app: &AppHandle<R>) -> bool {
    let blocked = request_close(app);
    if blocked {
        crate::focus_main_window(app);
    }
    blocked
}

#[cfg(target_os = "macos")]
pub(crate) fn app_menu<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<tauri::menu::Menu<R>> {
    use tauri::menu::{Menu, MenuItem, MenuItemKind};

    let menu = Menu::default(app)?;
    let items = menu.items()?;
    if let Some(application) = items.first().and_then(MenuItemKind::as_submenu) {
        let items = application.items()?;
        if let Some(quit) = items.last().and_then(MenuItemKind::as_predefined_menuitem) {
            let handled_quit =
                MenuItem::with_id(app, QUIT_MENU, quit.text()?, true, Some("Cmd+Q"))?;
            application.remove(quit)?;
            application.append(&handled_quit)?;
        }
    }
    Ok(menu)
}

#[cfg(target_os = "macos")]
pub(crate) fn on_menu_event<R: Runtime>(app: &AppHandle<R>, event: tauri::menu::MenuEvent) {
    if event.id() == QUIT_MENU && !request_quit(app) {
        app.exit(0);
    }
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

#[tauri::command]
pub fn app_restart(
    req: Empty,
    window: WebviewWindow,
    shell: State<'_, Shell>,
) -> Result<(), ErrorDto> {
    let Empty {} = req;
    if window.label() != MAIN_WINDOW {
        return Err(ErrorDto {
            code: "OAH_APP_RESTART_WINDOW".into(),
            message: "Restart OAH from its main window.".into(),
            hint: None,
        });
    }
    shell.require_project_idle()?;
    window.app_handle().request_restart();
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn application_menu_quit_requests_confirmation_in_the_main_window() {
    use std::sync::Arc;
    use tauri::menu::{MenuEvent, MenuId};
    use tauri::test::{mock_builder, mock_context, noop_assets};
    use tauri::{Listener, WebviewWindowBuilder};

    let app = mock_builder()
        .manage(Lifecycle::default())
        .build(mock_context(noop_assets()))
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    let child = WebviewWindowBuilder::new(&app, "wiki-graph", Default::default())
        .build()
        .unwrap();
    child.set_focus().unwrap();
    app.state::<Lifecycle>()
        .ready
        .store(true, Ordering::Release);
    let asked = Arc::new(AtomicBool::new(false));
    let confirmation = Arc::clone(&asked);
    main.listen(CLOSE_REQUESTED, move |_| {
        confirmation.store(true, Ordering::Release)
    });

    on_menu_event(
        app.handle(),
        MenuEvent {
            id: MenuId::new("other"),
        },
    );
    assert!(!asked.load(Ordering::Acquire));
    on_menu_event(
        app.handle(),
        MenuEvent {
            id: MenuId::new(QUIT_MENU),
        },
    );
    assert!(asked.load(Ordering::Acquire));
    assert!(app.get_webview_window("wiki-graph").is_some());
}
