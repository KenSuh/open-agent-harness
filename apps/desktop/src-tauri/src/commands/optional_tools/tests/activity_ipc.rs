use super::*;
use oah_core::net::RecordingTransport;
use oah_core::tasks::{CancelToken, NoProgress};

#[test]
fn desktop_activity_snapshot_ipc_keeps_the_selected_project_and_wire_shape() {
    let scratch = canonical_folder(&std::env::temp_dir()).unwrap();
    let dir = Temp(scratch.join(format!("oah-activity-ipc-{}", std::process::id())));
    let home = dir.0.join("home");
    let root = dir.0.join("project");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(root.join(".git/objects")).unwrap();
    fs::create_dir_all(root.join(".git/refs")).unwrap();
    fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(root.join("GATES.md"), "- [ ] G1: Synthetic gate\n").unwrap();
    let env = Env::new(&dir.0)
        .unwrap()
        .with("PATH", std::env::var_os("PATH").unwrap())
        .with("HOME", &home)
        .with("USERPROFILE", &home)
        .with("OAH_HOME", dir.0.join("unused-device"))
        .with("GIT_CONFIG_NOSYSTEM", "1");
    #[cfg(windows)]
    let env = env.with("SystemRoot", std::env::var_os("SystemRoot").unwrap());
    let transport = Arc::new(RecordingTransport::new());
    let session = Arc::new(app::Session::with_transport(env, transport.clone()));
    let id = app::project_open(&session.ctx(&CancelToken::new(), &NoProgress), &root)
        .unwrap()
        .id;
    let app = mock_builder()
        .invoke_handler(crate::commands::graph::guard(tauri::generate_handler![
            project_activity
        ]))
        .manage(Shell { session })
        .build(mock_context(noop_assets()))
        .unwrap();
    let view = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    let invoke = |id: &str, input: Value| {
        get_ipc_response(
            &view,
            InvokeRequest {
                cmd: "project_activity".into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: if cfg!(windows) {
                    "http://tauri.localhost"
                } else {
                    "tauri://localhost"
                }
                .parse()
                .unwrap(),
                body: InvokeBody::Json(json!({"req": {"project_id": id, "input": input}})),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.into(),
            },
        )
        .map(|reply| reply.deserialize::<Value>().unwrap())
    };
    assert_eq!(
        invoke("other", json!({"kind": "snapshot"})).unwrap_err()["code"],
        "OAH_PROJECT_CHANGED"
    );
    let before = inventory(&root);
    let expected = json!({
        "project_id": id, "kind": "snapshot", "state": "ready", "reason": null, "truncated": false,
        "sessions": [], "gates": [{
            "id":"G1", "title":"Synthetic gate", "ledger":"GATES.md", "session_id":null, "state":"pending", "evidence":null,
        }],
    });
    assert_eq!(invoke(&id, json!({"kind": "snapshot"})).unwrap(), expected);
    assert_eq!(
        invoke(&id, json!({"kind": "snapshot", "root": home})).unwrap(),
        expected
    );
    assert_eq!(inventory(&root), before);
    assert!(inventory(&home).is_empty());
    assert!(!dir.0.join("unused-device").exists());
    assert!(transport.requests().is_empty());
}
