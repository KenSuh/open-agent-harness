use super::*;
use crate::commands;
use oah_core::app::{Session, project_open};
use oah_core::paths::{Env, canonical_folder};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::Listener;
use tauri::test::{
    INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets,
};
use tauri::webview::InvokeRequest;

#[path = "impact_read_tests.rs"]
mod impact_read;

struct Fixture(PathBuf);

#[derive(Default)]
struct AfterRead(Mutex<Option<Box<dyn FnOnce() + Send>>>);

pub(super) fn after_read<R: tauri::Runtime>(window: &WebviewWindow<R>) {
    if let Some(hook) = window.try_state::<AfterRead>() {
        let action = hook.0.lock().unwrap().take();
        if let Some(action) = action {
            action();
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn invoke(view: &WebviewWindow<MockRuntime>, command: &str, body: Value) -> Result<Value, Value> {
    get_ipc_response(
        view,
        InvokeRequest {
            cmd: command.into(),
            callback: tauri::ipc::CallbackFn(0),
            error: tauri::ipc::CallbackFn(1),
            url: view.url().unwrap(),
            body: tauri::ipc::InvokeBody::Json(body),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.into(),
        },
    )
    .map(|answer| answer.deserialize().unwrap())
}

#[test]
fn graph_ipc_reuses_windows_and_only_reveals_evidence_for_the_bound_selection() {
    let home = canonical_folder(&std::env::temp_dir()).unwrap();
    let fixture = Fixture(home.join(format!("oah-graph-ipc-{}", std::process::id())));
    for name in ["first", "second"] {
        let wiki = fixture.0.join(name).join("docs/wiki");
        fs::create_dir_all(&wiki).unwrap();
        fs::write(wiki.join("note.md"), format!("# {name}\n")).unwrap();
    }
    let mut env = Env::from_process().unwrap();
    env.set(
        if cfg!(windows) { "USERPROFILE" } else { "HOME" },
        &fixture.0,
    );
    env.set("GIT_CEILING_DIRECTORIES", &fixture.0);
    let app = mock_builder()
        .manage(Shell {
            session: Arc::new(Session::new(env)),
        })
        .manage(GraphWindows::default())
        .manage(AfterRead::default())
        .invoke_handler(guard(tauri::generate_handler![
            graph_open,
            graph_read,
            graph_note,
            commands::project_current
        ]))
        .build(mock_context(noop_assets()))
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    let select = |project| {
        app.state::<Shell>()
            .call(|ctx| project_open(ctx, &fixture.0.join(project)))
            .unwrap();
        selection_changed(app.handle());
    };
    let launch = |kind, locale, theme| {
        invoke(
            &main,
            "graph_open",
            json!({"req": {"kind": kind, "locale": locale, "theme": theme}}),
        )
    };
    select("first");
    assert!(
        invoke(
            &main,
            "graph_open",
            json!({"req": {
                "kind": "wiki", "locale": "en", "theme": "dark", "project": "another-project"
            }})
        )
        .is_err()
    );
    assert!(app.get_webview_window("wiki-graph").is_none());
    launch("wiki", "en", "dark").unwrap();
    launch("database", "ko", "system").unwrap();
    let wiki = app.get_webview_window("wiki-graph").unwrap();
    let db = app.get_webview_window("database-graph").unwrap();
    assert_eq!(
        wiki.url().unwrap().query(),
        Some("graph=wiki&locale=en&theme=dark")
    );
    assert_eq!(
        db.url().unwrap().query(),
        Some("graph=database&locale=ko&theme=system")
    );
    let request = |view, follow| invoke(view, "graph_read", json!({"follow": follow})).unwrap();
    let first = request(&wiki, false);
    let id = first["nodes"][0]["id"].as_str().unwrap();
    assert_eq!(first["schema"], 1);
    assert_eq!(first["project_name"], "first");
    assert_eq!(request(&db, false)["kind"], "database");
    assert_eq!(
        invoke(&wiki, "graph_note", json!({"id": id})).unwrap()["content"],
        "# first\n"
    );
    assert_eq!(
        invoke(&wiki, "graph_note", json!({"id": "docs/wiki/note.md"})).unwrap_err()["code"],
        "OAH_GRAPH_NOTE"
    );
    assert_eq!(
        invoke(&db, "graph_note", json!({"id": id})).unwrap_err()["code"],
        "OAH_GRAPH_WINDOW"
    );
    assert_eq!(
        invoke(&wiki, "project_current", json!({"req": {}})).unwrap_err()["code"],
        "OAH_GRAPH_WINDOW"
    );
    assert_eq!(
        invoke(&main, "graph_read", json!({"follow": false})).unwrap_err()["code"],
        "OAH_GRAPH_WINDOW"
    );
    let changes = Arc::new(std::sync::Mutex::new(Vec::new()));
    for view in [&main, &wiki, &db] {
        let events = Arc::clone(&changes);
        let label = view.label().to_owned();
        view.listen(binding::PROJECT_CHANGED, move |event| {
            events
                .lock()
                .unwrap()
                .push((label.clone(), event.payload().to_owned()));
        });
    }
    launch("wiki", "ko", "light").unwrap();
    assert_eq!(app.webview_windows().len(), 3);
    assert_eq!(
        wiki.url().unwrap().query(),
        Some("graph=wiki&locale=en&theme=dark")
    );
    assert!(changes.lock().unwrap().is_empty());

    select("second");
    changes.lock().unwrap().sort();
    assert_eq!(
        *changes.lock().unwrap(),
        [
            ("database-graph".to_string(), "null".to_string()),
            ("wiki-graph".into(), "null".into())
        ]
    );
    let changed = request(&wiki, false);
    assert_eq!(
        (
            changed["state"].as_str(),
            changed["nodes"].as_array().unwrap().len()
        ),
        (Some("project-changed"), 0)
    );
    assert_eq!(
        invoke(&wiki, "graph_note", json!({"id": id})).unwrap_err()["code"],
        "OAH_PROJECT_CHANGED"
    );
    let second = request(&wiki, true);
    let second_id = second["nodes"][0]["id"].as_str().unwrap();
    assert_ne!(second_id, id);
    assert_eq!(
        invoke(&wiki, "graph_note", json!({"id": second_id})).unwrap()["content"],
        "# second\n"
    );

    select("first");
    launch("wiki", "ko", "light").unwrap();
    assert_eq!(
        wiki.url().unwrap().query(),
        Some("graph=wiki&locale=ko&theme=light")
    );
    let back = request(&wiki, false);
    assert_eq!(back["project_name"], "first");
    assert_ne!(back["nodes"][0]["id"], id);
    assert_eq!(
        invoke(&wiki, "graph_note", json!({"id": id})).unwrap_err()["code"],
        "OAH_GRAPH_NOTE"
    );
    assert_eq!(request(&db, false)["state"], "project-changed");
    assert!(app.get_webview_window(MAIN_WINDOW).is_some());

    let change_during_read = |project| {
        let handle = app.handle().clone();
        let root = fixture.0.join(project);
        *app.state::<AfterRead>().0.lock().unwrap() = Some(Box::new(move || {
            handle
                .state::<Shell>()
                .call(|ctx| project_open(ctx, &root))
                .unwrap();
            selection_changed(&handle);
        }));
    };
    change_during_read("second");
    assert_eq!(
        invoke(&wiki, "graph_note", json!({"id": back["nodes"][0]["id"]})).unwrap_err()["code"],
        "OAH_PROJECT_CHANGED"
    );
    let second_again = request(&wiki, true);
    assert_eq!(second_again["project_name"], "second");
    change_during_read("first");
    let changed = request(&wiki, false);
    assert_eq!(changed["state"], "project-changed");
    assert_eq!(changed["nodes"], json!([]));
}

#[test]
fn closed_window_retires_its_reads_and_cannot_retire_a_reopened_window() {
    let windows = GraphWindows::default();
    let wiki = Binding::new(None, Locale::En);
    let lifetime = Arc::clone(&wiki.lifetime);
    let pending = Arc::clone(&wiki.token);
    windows.bindings().insert(Kind::Wiki, wiki);
    windows
        .bindings()
        .insert(Kind::Database, Binding::new(None, Locale::Ko));

    windows.retire(Kind::Wiki, &lifetime);
    assert!(!windows.bindings().contains_key(&Kind::Wiki));
    let reopened = Binding::new(None, Locale::Ko);
    let reopened_read = Arc::clone(&reopened.token);
    windows.bindings().insert(Kind::Wiki, reopened);
    windows.retire(Kind::Wiki, &lifetime);

    let bindings = windows.bindings();
    let active = &bindings[&Kind::Wiki];
    assert!(!active.holds(&pending, &None));
    assert!(active.holds(&reopened_read, &None));
    assert!(bindings.contains_key(&Kind::Database));
}
