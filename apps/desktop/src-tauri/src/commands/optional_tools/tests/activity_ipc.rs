use super::*;
use oah_core::net::RecordingTransport;
use oah_core::tasks::{CancelToken, NoProgress};

fn invoke_activity(
    view: &WebviewWindow<MockRuntime>,
    id: &str,
    input: Value,
) -> Result<Value, Value> {
    get_ipc_response(
        view,
        InvokeRequest {
            cmd: "project_activity".into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: view.url().unwrap(),
            body: InvokeBody::Json(json!({"req": {"project_id": id, "input": input}})),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.into(),
        },
    )
    .map(|reply| reply.deserialize::<Value>().unwrap())
}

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
    let invoke = |id: &str, input: Value| invoke_activity(&view, id, input);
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

#[test]
fn desktop_activity_impact_ipc_matches_release_for_current_and_linked_worktrees() {
    use oah_core::fsx::Fingerprint;
    use oah_core::project_tools::impact_map_manifest::{Generator, capture};
    use oah_core::project_tools::impact_map_store;

    let scratch = canonical_folder(&std::env::temp_dir()).unwrap();
    let dir = Temp(scratch.join(format!("oah-activity-impact-ipc-{}", std::process::id())));
    let home = dir.0.join("home");
    let root = dir.0.join("main worktree");
    let linked = dir.0.join("linked worktree");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(&home).unwrap();
    let mut env = Env::new(&dir.0)
        .unwrap()
        .with("HOME", &home)
        .with("USERPROFILE", &home)
        .with("LOCALAPPDATA", &home)
        .with("OAH_HOME", dir.0.join("unused-device"))
        .with("GIT_CONFIG_NOSYSTEM", "1")
        .with("GIT_ATTR_NOSYSTEM", "1")
        .with(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "nul" } else { "/dev/null" },
        );
    for key in [
        "PATH",
        "SYSTEMROOT",
        "SYSTEMDRIVE",
        "WINDIR",
        "PATHEXT",
        "TMP",
        "TEMP",
    ] {
        if let Some(value) = std::env::var_os(key) {
            env.set(key, value);
        }
    }
    #[cfg(target_os = "macos")]
    env.set("PATH", "/usr/bin:/bin");
    let git = |cwd: &Path, args: &[&str]| {
        let output = Command::new("git")
            .current_dir(cwd)
            .env_clear()
            .envs(env.vars())
            .args([
                "-c",
                "user.name=Synthetic",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git(&root, &["init", "-q", "-b", "main", "--object-format=sha1"]);
    fs::write(root.join(".gitignore"), "graphify-out/\n").unwrap();
    let files = [
        "src/base.py",
        "src/use.py",
        "src/screen.py",
        "src/old-kept.py",
        "src/old-revert.py",
    ];
    for name in files {
        fs::write(root.join(name), "seed\n").unwrap();
    }
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "seed"]);
    let head = git(&root, &["rev-parse", "HEAD"]);
    git(
        &root,
        &["worktree", "add", "--detach", linked.to_str().unwrap()],
    );
    fs::write(linked.join(files[0]), "linked\n").unwrap();
    git(&linked, &["commit", "-qam", "linked change"]);
    let linked_head = git(&linked, &["rev-parse", "HEAD"]);
    git(&root, &["rm", "-q", files[3]]);
    fs::write(root.join(files[0]), "main\n").unwrap();
    fs::write(root.join("outside-new.py"), "outside scope\n").unwrap();
    let lease = |id: &str, worktree: &Path, expires_at: &str, baseline: Value| {
        json!({
            "id": id, "task": id, "agent": "codex", "note": "", "worktree": worktree,
            "scope": ["src"], "branch": null, "created_at": "1999-01-01T00:00:00Z",
            "expires_at": expires_at, "head_at_start": head, "dirty_at_start": baseline,
        })
    };
    let deleted = "ff84a28118028762f0f0472b0f1e56fb09d0219241382af2b8ab4bfd004e4443";
    let future = "2099-01-01T00:00:00Z";
    let state = root.join(".git/oah");
    fs::create_dir(&state).unwrap();
    fs::write(
        state.join("leases.json"),
        json!({"version":1,"leases":[
            lease("main-session", &root, future, json!({(files[3]):deleted,(files[4]):deleted})),
            lease("linked-session", &linked, future, Value::Null),
            lease("expired-session", &root, "2000-01-01T00:00:00Z", Value::Null),
            lease("removed-session", &dir.0.join("removed worktree"), future, Value::Null),
        ]})
        .to_string(),
    )
    .unwrap();

    let transport = Arc::new(RecordingTransport::new());
    let session = Arc::new(app::Session::with_transport(env.clone(), transport.clone()));
    let cancel = CancelToken::new();
    let ctx = session.ctx(&cancel, &NoProgress);
    let select = |path: &Path| app::project_open(&ctx, path).unwrap().id;
    let app = mock_builder()
        .invoke_handler(crate::commands::graph::guard(tauri::generate_handler![
            project_activity
        ]))
        .manage(Shell {
            session: Arc::clone(&session),
        })
        .build(mock_context(noop_assets()))
        .unwrap();
    let view = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    let id = select(&root);
    let oracle = std::env::var_os("OAH_ACTIVITY_ORACLE");
    let first = json!([{"from":files[0],"to":files[1],"binding":"pin"}]);
    let second = json!([{"from":files[1],"to":files[2],"binding":"mention"}]);
    let empty = json!([]);
    let observe = || {
        inventory(&dir.0)
            .into_iter()
            .map(|(path, bytes)| {
                let modified = fs::metadata(&path).unwrap().modified().unwrap();
                (path, modified, bytes)
            })
            .collect::<Vec<_>>()
    };
    let reply =
        |project_id: &str,
         session_id: &str,
         secondary,
         (state, reason, checkout, changed): (&str, Option<&str>, Option<&str>, &Value)| {
            json!({
                "project_id":project_id,"kind":"impact","session_id":session_id,"state":state,"reason":reason,
                "checkout":checkout,"changed":changed,"truncated":false,
                "first": if state == "ready" { &first } else { &empty },
                "second": if state == "ready" && secondary { &second } else { &empty },
            })
        };
    let check = |session_id: &str, secondary: bool, outcome| {
        let before = observe();
        let actual = invoke_activity(
            &view,
            &id,
            json!({"kind":"impact","session_id":session_id,"secondary":secondary}),
        )
        .unwrap();
        assert_eq!(
            actual,
            reply(&id, session_id, secondary, outcome),
            "{session_id}, secondary={secondary}"
        );
        if let Some(oracle) = &oracle {
            let mut expected =
                release_activity(Path::new(oracle), &env, &root, session_id, secondary);
            expected["project_id"] = json!(id);
            assert_eq!(actual, expected, "v1.7.14 Activity reply");
        }
        assert_eq!(observe(), before);
        assert_eq!(session.project().unwrap().id, id);
        assert!(transport.requests().is_empty());
    };
    for (name, reason) in [
        ("missing-session", "session-missing"),
        ("expired-session", "session-expired"),
        ("removed-session", "worktree-unavailable"),
    ] {
        check(name, true, ("unavailable", Some(reason), None, &empty));
    }
    let main_changed = json!([files[0], files[4]]);
    let linked_changed = json!([files[0]]);
    check(
        "main-session",
        false,
        ("unavailable", Some("missing"), Some(&head), &main_changed),
    );
    check(
        "linked-session",
        true,
        (
            "unavailable",
            Some("missing"),
            Some(&linked_head),
            &linked_changed,
        ),
    );

    let digest = |value: &Value| Fingerprint::of(&serde_json::to_vec(value).unwrap()).to_hex();
    for (root, checkout) in [(&root, &head), (&linked, &linked_head)] {
        let graph = root.join("graphify-out/graph.json");
        fs::create_dir(graph.parent().unwrap()).unwrap();
        fs::write(graph, json!({"commit":checkout,"nodes":[
            {"id":"base","path":files[0]},{"id":"use","path":files[1]},{"id":"screen","path":files[2]}
        ],"links":[{"source":"base","target":"use"},{"source":"use","target":"screen"}]}).to_string()).unwrap();
        let map_id = select(root);
        let current = capture(&ctx, &map_id, Generator::Oah1_7_14).unwrap();
        let map = impact_map_store::read(&session, &map_id).unwrap().path;
        let manifest = serde_json::to_value(current.manifest).unwrap();
        let data = json!({"files":{(files[0]):"code",(files[1]):"code",(files[2]):"code"},
            "hits":{(files[0]):[[files[1], 1, "pin"],[files[0], 1, "pin"],["src/not-in-map.py", 1, "pin"]]},
            "db":null,"db_hits":{},"history":[]});
        fs::create_dir_all(map.parent().unwrap()).unwrap();
        fs::write(map, json!({"schema":2,"commit":checkout,"tool":manifest["tool"],"manifest":manifest,
            "manifest_digest":digest(&manifest),"inputs":current.inputs,"result":digest(&data),"data":data,
            "updated_at":"2026-01-01T00:00:00Z"}).to_string()).unwrap();
    }
    assert_eq!(select(&root), id);
    check(
        "main-session",
        false,
        ("ready", None, Some(&head), &main_changed),
    );
    check(
        "main-session",
        true,
        ("ready", None, Some(&head), &main_changed),
    );
    check(
        "linked-session",
        true,
        ("ready", None, Some(&linked_head), &linked_changed),
    );
    fs::write(linked.join(files[0]), "newer linked change\n").unwrap();
    check(
        "linked-session",
        true,
        (
            "stale",
            Some("changed"),
            Some(&linked_head),
            &linked_changed,
        ),
    );
    let linked_id = select(&linked);
    assert_eq!(
        invoke_activity(
            &view,
            &id,
            json!({"kind":"impact","session_id":"main-session","secondary":true})
        )
        .unwrap_err()["code"],
        "OAH_PROJECT_CHANGED"
    );
    let before = observe();
    assert_eq!(
        invoke_activity(
            &view,
            &linked_id,
            json!({"kind":"impact","session_id":"main-session","secondary":true})
        )
        .unwrap(),
        reply(
            &linked_id,
            "main-session",
            true,
            ("ready", None, Some(&head), &main_changed)
        )
    );
    assert_eq!(observe(), before);
    assert!(inventory(&home).is_empty());
    assert!(!dir.0.join("unused-device").exists());
}

fn release_activity(checkout: &Path, env: &Env, root: &Path, id: &str, secondary: bool) -> Value {
    let python = std::env::var_os("OAH_ACTIVITY_PYTHON").unwrap_or_else(|| "python3.14".into());
    let launcher = r#"
from hashlib import sha256
from pathlib import Path
import runpy, sys
assert sys.version_info[:2] == (3, 14)
src = Path(sys.argv.pop(1)).resolve() / 'src'
assert sha256((src / 'oah' / 'desktop_activity.py').read_bytes()).hexdigest() == 'd1963a788eb37763ee605d98dd9d1d6b6b1c044532d6dff6890424eb1afcc6ec'
sys.path.insert(0, str(src))
runpy.run_module('oah.project_tools_runner', run_name='__main__')
"#;
    let mut command = Command::new(python)
        .env_clear()
        .envs(env.vars())
        .args(["-I", "-S", "-B", "-c", launcher])
        .arg(checkout)
        .args(["activity", "impact", "--root"])
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    serde_json::to_writer(
        command.stdin.take().unwrap(),
        &json!({"session_id":id,"secondary":secondary}),
    )
    .unwrap();
    let output = command.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{} {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    serde_json::from_slice::<Value>(&output.stdout).unwrap()["result"]["report"].clone()
}
