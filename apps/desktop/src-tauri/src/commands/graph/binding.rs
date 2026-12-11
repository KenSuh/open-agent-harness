use super::{GraphProject, Kind, Locale, Shell};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tauri::{AppHandle, Emitter, Manager, Runtime, WebviewWindow, WindowEvent};

pub(super) const PROJECT_CHANGED: &str = "graph-project-changed";

#[derive(Default)]
pub(crate) struct GraphWindows {
    pub(super) opening: tauri::async_runtime::Mutex<()>,
    bindings: Mutex<HashMap<Kind, Binding>>,
}

impl GraphWindows {
    pub(super) fn bindings(&self) -> MutexGuard<'_, HashMap<Kind, Binding>> {
        self.bindings.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn retire(&self, kind: Kind, lifetime: &Arc<WindowLifetime>) {
        let mut bindings = self.bindings();
        if let std::collections::hash_map::Entry::Occupied(entry) = bindings.entry(kind)
            && Arc::ptr_eq(&entry.get().lifetime, lifetime)
        {
            entry.remove();
        }
    }
}

pub(super) struct WindowLifetime;

pub(super) struct Binding {
    pub(super) lifetime: Arc<WindowLifetime>,
    pub(super) project: Option<GraphProject>,
    last_seen: Option<GraphProject>,
    pub(super) locale: Locale,
    pub(super) token: Arc<()>,
    pub(super) notes: BTreeMap<String, String>,
}

impl Binding {
    pub(super) fn new(project: Option<GraphProject>, locale: Locale) -> Self {
        Self {
            lifetime: Arc::new(WindowLifetime),
            last_seen: project.clone(),
            project,
            locale,
            token: Arc::new(()),
            notes: BTreeMap::new(),
        }
    }

    fn observe(&mut self, current: &Option<GraphProject>) -> bool {
        if &self.last_seen == current {
            return false;
        }
        self.last_seen.clone_from(current);
        self.notes.clear();
        true
    }

    pub(super) fn follow(&mut self, current: &Option<GraphProject>) -> bool {
        if &self.project == current {
            return false;
        }
        self.project.clone_from(current);
        self.last_seen.clone_from(current);
        self.token = Arc::new(());
        self.notes.clear();
        true
    }

    pub(super) fn holds(&self, ticket: &Arc<()>, current: &Option<GraphProject>) -> bool {
        Arc::ptr_eq(&self.token, ticket) && &self.project == current
    }
}

pub(super) fn retire_on_destroy<R: Runtime>(
    window: &WebviewWindow<R>,
    kind: Kind,
    lifetime: Arc<WindowLifetime>,
) {
    let app = window.app_handle().clone();
    window.on_window_event(move |event| {
        if matches!(event, WindowEvent::Destroyed) {
            app.state::<GraphWindows>().retire(kind, &lifetime);
        }
    });
}

pub(crate) fn selection_changed<R: tauri::Runtime>(app: &AppHandle<R>) {
    let Some(windows) = app.try_state::<GraphWindows>() else {
        return;
    };
    let Some(shell) = app.try_state::<Shell>() else {
        return;
    };
    let changed: Vec<_> = {
        let mut bindings = windows.bindings();
        let current = GraphProject::current(&shell.session);
        bindings
            .iter_mut()
            .filter_map(|(kind, bound)| bound.observe(&current).then_some(*kind))
            .collect()
    };
    for kind in changed {
        let _ = app.emit_to(kind.label(), PROJECT_CHANGED, ());
    }
}
