use super::Shell;
use crate::MAIN_WINDOW;
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
use crate::bundled;
use oah_core::ErrorDto;
use oah_core::app::{
    Ctx,
    graph::{self, GraphData, GraphNote, GraphProject, GraphState},
};
use serde::Serialize;
use std::sync::Arc;
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

mod binding;
#[cfg(all(test, any(target_os = "macos", windows)))]
mod tests;
mod window;
use binding::Binding;
pub(crate) use binding::{GraphWindows, selection_changed};
pub(crate) use window::Kind;
use window::{GraphOpenReq, Locale};

pub(crate) fn has_window(app: &AppHandle) -> bool {
    Kind::ALL
        .into_iter()
        .any(|kind| app.get_webview_window(kind.label()).is_some())
}

#[derive(Serialize)]
pub struct GraphAnswer {
    schema: u8,
    kind: Kind,
    project_name: String,
    #[serde(flatten)]
    data: GraphData,
}

impl GraphAnswer {
    fn new(kind: Kind, project: Option<&GraphProject>, data: GraphData) -> Self {
        Self {
            schema: 1,
            kind,
            project_name: project.map_or("", GraphProject::name).into(),
            data,
        }
    }
}

fn window_error() -> ErrorDto {
    error(
        "OAH_GRAPH_WINDOW",
        "This command is unavailable in this window.",
    )
}

fn changed_error() -> ErrorDto {
    error(
        "OAH_PROJECT_CHANGED",
        "The selected project changed. Reopen the graph for the current project.",
    )
}

fn native_error(_cause: tauri::Error) -> ErrorDto {
    error(
        "OAH_GRAPH_OPEN",
        "The graph window could not be opened or focused.",
    )
}

fn error(code: &str, message: &str) -> ErrorDto {
    ErrorDto {
        code: code.into(),
        message: message.into(),
        hint: None,
    }
}

pub(crate) fn guard<R: tauri::Runtime>(
    handle: impl Fn(tauri::ipc::Invoke<R>) -> bool + Send + Sync + 'static,
) -> impl Fn(tauri::ipc::Invoke<R>) -> bool + Send + Sync + 'static {
    move |invoke| {
        let caller = invoke.message.webview();
        if Kind::from_label(caller.label()).is_some()
            && !matches!(invoke.message.command(), "graph_read" | "graph_note")
        {
            invoke.resolver.reject(window_error());
            return true;
        }
        handle(invoke)
    }
}

#[tauri::command]
pub async fn graph_open<R: tauri::Runtime>(
    req: GraphOpenReq,
    window: WebviewWindow<R>,
) -> Result<(), ErrorDto> {
    if window.label() != MAIN_WINDOW {
        return Err(window_error());
    }
    let app = window.app_handle();
    let windows = app.state::<GraphWindows>();
    let shell = app.state::<Shell>();
    let GraphOpenReq { kind, locale, .. } = req;
    let _opening = windows.opening.lock().await;
    if let Some(open) = app.get_webview_window(kind.label()) {
        let title = {
            let mut bindings = windows.bindings();
            let current = GraphProject::current(&shell.session);
            let bound = bindings.get_mut(&kind).ok_or_else(window_error)?;
            bound.follow(&current).then(|| {
                bound.locale = locale;
                kind.title(locale, current.as_ref())
            })
        };
        if let Some(title) = title {
            let url = req.follow_url(&open).map_err(native_error)?;
            open.set_title(&title).map_err(native_error)?;
            open.navigate(url).map_err(native_error)?;
        }
        return window::focus(&open).map_err(native_error);
    }

    let (title, lifetime) = {
        let mut bindings = windows.bindings();
        let project = GraphProject::current(&shell.session);
        let title = kind.title(locale, project.as_ref());
        let binding = Binding::new(project, locale);
        let lifetime = Arc::clone(&binding.lifetime);
        bindings.insert(kind, binding);
        (title, lifetime)
    };
    let opened =
        match WebviewWindowBuilder::new(app, kind.label(), WebviewUrl::App(req.app_path().into()))
            .title(title)
            .inner_size(1200.0, 800.0)
            .min_inner_size(800.0, 560.0)
            .visible(false)
            .on_new_window(|_, _| NewWindowResponse::Deny)
            .build()
        {
            Ok(opened) => opened,
            Err(cause) => {
                windows.retire(kind, &lifetime);
                return Err(native_error(cause));
            }
        };
    binding::retire_on_destroy(&opened, kind, lifetime);
    window::focus(&opened).map_err(native_error)
}

async fn read<T: Send + 'static, R: tauri::Runtime>(
    window: &WebviewWindow<R>,
    task: impl FnOnce(&Ctx<'_>) -> Result<T, oah_core::Error> + Send + 'static,
) -> Result<T, ErrorDto> {
    let shell = Shell {
        session: Arc::clone(&window.state::<Shell>().session),
    };
    let result = tauri::async_runtime::spawn_blocking(move || shell.call(task))
        .await
        .map_err(|_| {
            error(
                "OAH_GRAPH_INTERRUPTED",
                "The graph read ended before returning a result.",
            )
        })?;
    #[cfg(all(test, any(target_os = "macos", windows)))]
    tests::after_read(window);
    result
}

#[tauri::command]
pub async fn graph_read<R: tauri::Runtime>(
    follow: Option<bool>,
    window: WebviewWindow<R>,
) -> Result<GraphAnswer, ErrorDto> {
    let kind = Kind::from_label(window.label()).ok_or_else(window_error)?;
    let windows = window.state::<GraphWindows>();
    let shell = window.state::<Shell>();
    let (project, ticket, title) = {
        let mut bindings = windows.bindings();
        let current = GraphProject::current(&shell.session);
        let binding = bindings.get_mut(&kind).ok_or_else(window_error)?;
        let title = (follow == Some(true) && binding.follow(&current))
            .then(|| kind.title(binding.locale, current.as_ref()));
        if binding.project != current {
            return Ok(GraphAnswer::new(
                kind,
                current.as_ref(),
                GraphData::unavailable(GraphState::ProjectChanged),
            ));
        }
        (current, Arc::clone(&binding.token), title)
    };
    if let Some(title) = title {
        let _ = window.set_title(&title);
    }
    let Some(project) = project else {
        return Ok(GraphAnswer::new(
            kind,
            None,
            GraphData::unavailable(GraphState::Missing),
        ));
    };
    let result = read(&window, move |ctx| match kind {
        Kind::Wiki => graph::project_wiki_graph(ctx, &project),
        Kind::Database => graph::project_database_graph(
            ctx,
            &project,
            #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
            bundled::project_tools_source,
        ),
    })
    .await;
    let mut bindings = windows.bindings();
    let current = GraphProject::current(&shell.session);
    let Some(binding) = bindings
        .get_mut(&kind)
        .filter(|bound| bound.holds(&ticket, &current))
    else {
        return Ok(GraphAnswer::new(
            kind,
            current.as_ref(),
            GraphData::unavailable(GraphState::ProjectChanged),
        ));
    };
    let data = result?;
    if kind == Kind::Wiki {
        binding.notes = data
            .nodes
            .iter()
            .filter_map(|node| Some((node.id.clone(), node.path.clone()?)))
            .collect();
    }
    Ok(GraphAnswer::new(kind, current.as_ref(), data))
}

#[tauri::command]
pub async fn graph_note<R: tauri::Runtime>(
    id: String,
    window: WebviewWindow<R>,
) -> Result<GraphNote, ErrorDto> {
    if Kind::from_label(window.label()) != Some(Kind::Wiki) {
        return Err(window_error());
    }
    let windows = window.state::<GraphWindows>();
    let shell = window.state::<Shell>();
    let (project, ticket, path) = {
        let bindings = windows.bindings();
        let current = GraphProject::current(&shell.session);
        let bound = bindings
            .get(&Kind::Wiki)
            .filter(|bound| bound.project == current)
            .ok_or_else(changed_error)?;
        let project = current.ok_or_else(changed_error)?;
        let path = bound.notes.get(&id).ok_or_else(|| {
            error(
                "OAH_GRAPH_NOTE",
                "This note is outside the displayed graph.",
            )
        })?;
        (project, Arc::clone(&bound.token), path.clone())
    };
    let result = read(&window, move |ctx| {
        graph::project_wiki_graph_note(ctx, &project, &path)
    })
    .await;
    let bindings = windows.bindings();
    let current = GraphProject::current(&shell.session);
    if !bindings
        .get(&Kind::Wiki)
        .is_some_and(|bound| bound.holds(&ticket, &current) && bound.notes.contains_key(&id))
    {
        return Err(changed_error());
    }
    result
}
