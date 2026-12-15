use super::*;
use oah_core::app::{self, graph::GraphProject};
use oah_core::dto::{ImpactMapAction, ImpactMapRunReq, WorkflowProjectReq};
use oah_core::fsx::Fingerprint;
use oah_core::project_tools::impact_map_manifest::{Generator, capture};
use oah_core::project_tools::impact_map_store;
use oah_core::tasks::{CancelToken, NoProgress};
use std::path::Path;
use std::process::{Command, Output};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, SystemTime};

fn output(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn git(root: &Path, env: &Env, args: &[&str]) -> Vec<u8> {
    output(
        Command::new("git")
            .env_clear()
            .envs(env.vars())
            .current_dir(root)
            .args([
                "-c",
                "core.hooksPath=",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .output()
            .unwrap(),
    )
}

fn inventory(root: &Path) -> Vec<(PathBuf, SystemTime, Option<Fingerprint>)> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(root).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let metadata = fs::metadata(&path).unwrap();
        let hash = if metadata.is_dir() {
            entries.extend(inventory(&path));
            None
        } else {
            Some(Fingerprint::of(&fs::read(&path).unwrap()))
        };
        entries.push((path, metadata.modified().unwrap(), hash));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
}

fn public_reply(checkout: &Path, root: &Path, env: &Env, action: &str) -> Value {
    let python = std::env::var_os("OAH_IMPACT_PYTHON").unwrap_or_else(|| "python3.14".into());
    let launcher = r#"
from hashlib import sha256
from pathlib import Path
import runpy, sys
assert sys.version_info[:2] == (3, 14)
src = Path(sys.argv.pop(1)).resolve() / 'src'
for name, expected in [
    ('project_tools_impact.py', '98d38ece65ad0d368bb05d05d9a4b0c30500c1e1d59f7d28a8e5f36a2ace16dc'),
    ('project_tools_database_graph.py', 'ef8943d45ef73c9c16dce053a0282e6e6696e2ca1e6ed9999987e2b07e05672f'),
    ('impact/query.py', 'e7d72446f73bcf0a972f9bb43a8f1b599773c6213f5bf64d5eea4a823df522b8'),
]:
    assert sha256((src / 'oah' / name).read_bytes()).hexdigest() == expected
sys.path.insert(0, str(src))
runpy.run_module('oah.project_tools_runner', run_name='__main__')
"#;
    serde_json::from_slice(&output(
        Command::new(python)
            .env_clear()
            .envs(env.vars())
            .args(["-I", "-S", "-B", "-c", launcher])
            .arg(checkout)
            .args(["impact", action, "--root"])
            .arg(root)
            .output()
            .unwrap(),
    ))
    .unwrap()
}

fn digest(value: &Value) -> String {
    Fingerprint::of(&serde_json::to_vec(value).unwrap()).to_hex()
}

fn write_map(path: &Path, manifest: &Value, inputs: &Value, data: &Value) -> Value {
    let map = json!({"schema": 2, "commit": manifest["head"], "tool": manifest["tool"], "manifest": manifest,
        "manifest_digest": digest(manifest), "inputs": inputs, "result": digest(data), "data": data,
        "updated_at": "2026-01-01T00:00:00+00:00"});
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_vec(&map).unwrap()).unwrap();
    map
}

#[test]
fn impact_reads_use_native_desktop_ipc() {
    let area = canonical_folder(&std::env::temp_dir()).unwrap();
    let fixture = Fixture(area.join(format!("oah-impact-ipc-{}", std::process::id())));
    let root = fixture.0.join("impact-project");
    let home = fixture.0.join("home");
    let other = fixture.0.join("other");
    for dir in [&root, &home, &other] {
        fs::create_dir_all(dir).unwrap();
    }
    let mut env = Env::new(&fixture.0)
        .unwrap()
        .with("HOME", &home)
        .with("USERPROFILE", &home)
        .with("LOCALAPPDATA", &home)
        .with("OAH_HOME", home.join(".oah"))
        .with(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "nul" } else { "/dev/null" },
        )
        .with("GIT_CONFIG_NOSYSTEM", "1")
        .with("GIT_ATTR_NOSYSTEM", "1")
        .with("GIT_CEILING_DIRECTORIES", &fixture.0);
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
    git(
        &root,
        &env,
        &["init", "-q", "-b", "main", "--object-format=sha1"],
    );
    let session = Arc::new(Session::new(env.clone()));
    let (events_out, events_in) = mpsc::channel();
    let (release_out, release_in) = mpsc::channel();
    let release = Mutex::new(release_in);
    let pause = Arc::new(AtomicBool::new(false));
    let timeout = Duration::from_secs(30);
    let app = mock_builder()
        .manage(Shell {
            session: Arc::clone(&session),
        })
        .manage(GraphWindows::default())
        .manage(AfterRead::default())
        .channel_interceptor({
            let pause = Arc::clone(&pause);
            move |_, callback, _, body| {
                if callback.0 != 2 {
                    return false;
                }
                let event: Value = body.clone().deserialize().unwrap();
                let block = event["event"] == "progress"
                    && event["data"]["done"] == 0
                    && pause.swap(false, Ordering::SeqCst);
                events_out.send(event).unwrap();
                if block {
                    release.lock().unwrap().recv_timeout(timeout).unwrap();
                }
                true
            }
        })
        .invoke_handler(guard(tauri::generate_handler![
            graph_open,
            graph_read,
            commands::impact_map::start_impact_map,
            commands::task_cancel
        ]))
        .build(mock_context(noop_assets()))
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    let select = |path: &Path| {
        let opened = app
            .state::<Shell>()
            .call(|ctx| project_open(ctx, path))
            .unwrap();
        selection_changed(app.handle());
        opened.id
    };
    let id = select(&root);
    invoke(
        &main,
        "graph_open",
        json!({"req":{"kind":"database","theme":"system","locale":"en"}}),
    )
    .unwrap();
    let db = app.get_webview_window("database-graph").unwrap();
    let start = || {
        invoke(
            &main,
            "start_impact_map",
            json!({"req":{"project_id":id,"input":{"action":"status"}},"onEvent":"__CHANNEL__:2"}),
        )
        .unwrap()
    };
    let event = || events_in.recv_timeout(timeout).unwrap();
    let terminal = || loop {
        let next = event();
        if next["event"] != "progress" {
            break next;
        }
    };
    let graph_read = |follow| invoke(&db, "graph_read", json!({"follow":follow})).unwrap();
    let oracle = std::env::var_os("OAH_IMPACT_ORACLE").map(PathBuf::from);
    let check = |map_state: &str, attachment: Option<&str>, graph_state: &str| {
        let before = inventory(&fixture.0);
        start();
        let status = terminal();
        assert_eq!(status["event"], "done", "{status}");
        let status = &status["data"];
        assert_eq!(status["project_id"], id);
        assert_eq!(status["action"], "status");
        assert_eq!(status["changed"], false);
        assert!(status["refusal"].is_null(), "{status}");
        assert_eq!(status["graph"].as_str(), attachment);
        assert_eq!(status.get("map").is_some(), map_state == "fresh");
        let mut graph = graph_read(false);
        assert_eq!(graph["schema"], 1);
        assert_eq!(graph["kind"], "database");
        assert_eq!(graph["project_name"], "impact-project");
        assert_eq!(graph["state"], graph_state);
        for field in ["schema", "kind", "project_name"] {
            graph.as_object_mut().unwrap().remove(field);
        }
        if let Some(checkout) = &oracle {
            let public = public_reply(checkout, &root, &env, "status");
            assert_eq!(public["state"], map_state, "{public}");
            assert_eq!(public["graph"]["state"].as_str(), attachment);
            if map_state == "fresh" {
                assert_eq!(
                    status["map"],
                    json!({"files":public["map"]["files"],"updated_at":public["map"]["updated_at"]})
                );
                assert_eq!(public["map"]["dirty"], 1);
                assert_eq!(public["map"]["untracked"], 1);
                assert_eq!(public["map"]["includes_uncommitted"], true);
            }
            if attachment == Some("available") {
                assert_eq!(
                    status["graph_summary"],
                    json!({"nodes":public["graph"]["nodes"],"edges":public["graph"]["edges"]})
                );
            }
            let public = public_reply(checkout, &root, &env, "database-graph");
            if public["database_graph"].is_null() {
                assert_eq!(
                    graph,
                    json!({"state":"missing","nodes":[],"edges":[],"truncated":false})
                );
            } else {
                assert!(
                    graph == public["database_graph"],
                    "database graph differs from pinned public reply ({graph_state})"
                );
            }
        }
        assert_eq!(
            inventory(&fixture.0),
            before,
            "read changed project or Git state"
        );
        (status.clone(), graph)
    };

    check("no_commit", None, "missing");
    fs::write(root.join(".gitignore"), "graphify-out/\n").unwrap();
    fs::write(root.join("schema.sql"), "CREATE TABLE item (id integer);\n").unwrap();
    git(&root, &env, &["add", "."]);
    git(&root, &env, &["commit", "-qm", "fixture"]);
    check("missing", Some("absent"), "missing");

    fs::write(
        root.join("schema.sql"),
        "CREATE TABLE item (id integer PRIMARY KEY);\n",
    )
    .unwrap();
    fs::write(root.join("added.txt"), "untracked\n").unwrap();
    let capture_token = CancelToken::new();
    let ctx = session.ctx(&capture_token, &NoProgress);
    let current = serde_json::to_value(capture(&ctx, &id, Generator::Oah1_7_14).unwrap()).unwrap();
    let manifest = &current["manifest"];
    assert_eq!(manifest["dirty"].as_object().unwrap().len(), 1);
    assert_eq!(manifest["untracked"].as_object().unwrap().len(), 1);
    let map_path = impact_map_store::read(&session, &id).unwrap().path;
    let data = json!({"files":{"schema.sql":"migration"}, "db":{
        "entities":{"db_table:item":{"name":"항목","kind":"table","events":[["schema.sql",5,"create"]]},
                    "db_view:list":{"name":"list","kind":"view","events":[["schema.sql",12,"drop"]]}},
        "links":[["db_view:list","db_table:item","view-source","schema.sql",9],
                 ["db_view:list","db_table:external","reference","../unsafe.sql",42]],
        "unparsed":[{"file":"schema.sql","line":31,"reason":"test"},{"file":"schema.sql","line":32,"reason":"test"}]
    }});
    let saved = write_map(&map_path, manifest, &current["inputs"], &data);
    let (status, graph) = check("fresh", Some("absent"), "ready");
    assert_eq!(status["map"]["files"], 1);
    assert_eq!(graph["nodes"][0]["group"], "reference");
    assert_eq!(graph["nodes"][2]["group"], "removed");
    assert_eq!(graph["edges"][0]["line"], 9);
    assert!(graph["edges"][1].get("path").is_none());
    assert_eq!(graph["unparsed_files"], 1);

    let graph_path = root.join("graphify-out/graph.json");
    fs::create_dir(graph_path.parent().unwrap()).unwrap();
    let mut attachment = json!({"built_at_commit":manifest["head"],
        "nodes":[{"id":"a","source_file":"schema.sql"},{"id":"b","path":"../outside"}],
        "links":[{"source":"a","target":"b"}]});
    fs::write(&graph_path, attachment.to_string()).unwrap();
    let (status, _) = check("fresh", Some("available"), "ready");
    assert_eq!(status["graph_summary"], json!({"nodes":1,"edges":1}));
    attachment["built_at_commit"] = json!("ff".repeat(20));
    fs::write(&graph_path, attachment.to_string()).unwrap();
    fs::write(root.join("added.txt"), "edited\n").unwrap();
    check("stale", Some("stale"), "stale");
    fs::write(&map_path, b"{").unwrap();
    fs::write(&graph_path, b"{").unwrap();
    check("missing", Some("unproven"), "missing");

    fs::write(root.join("added.txt"), "untracked\n").unwrap();
    let mut unknown = manifest.clone();
    unknown["tool"] = json!("10".repeat(32));
    write_map(&map_path, &unknown, &current["inputs"], &data);
    check("stale", Some("unproven"), "missing");
    write_map(
        &map_path,
        manifest,
        &current["inputs"],
        &json!({"files":{}}),
    );
    check("fresh", Some("unproven"), "empty");

    let entities: serde_json::Map<String, Value> = (0..6001)
        .map(|i| {
            (
                format!("db_table:t{i:04}"),
                json!({"name":format!("t{i:04}"),"kind":"table","events":[]}),
            )
        })
        .collect();
    let links = vec![
        json!([
            "db_table:t0000",
            "db_table:t0001",
            "reference",
            "schema.sql",
            1
        ]);
        12001
    ];
    write_map(
        &map_path,
        manifest,
        &current["inputs"],
        &json!({"files":{},"db":{"entities":entities,"links":links,"unparsed":[]}}),
    );
    let (_, bounded) = check("fresh", Some("unproven"), "ready");
    assert_eq!(bounded["truncated"], true);
    assert_eq!(bounded["total_nodes"], 6001);
    assert_eq!(bounded["total_edges"], 12001);
    assert_eq!(bounded["nodes"].as_array().unwrap().len(), 6000);
    assert_eq!(bounded["edges"].as_array().unwrap().len(), 12000);

    let long_label = "🚀".repeat(512);
    let entities: serde_json::Map<String, Value> = (0..800)
        .map(|i| {
            (
                format!("db_table:b{i:03}"),
                json!({"name":long_label,"kind":"table","events":[]}),
            )
        })
        .collect();
    write_map(
        &map_path,
        manifest,
        &current["inputs"],
        &json!({"files":{},"db":{"entities":entities,"links":[],"unparsed":[]}}),
    );
    let (_, bounded) = check("fresh", Some("unproven"), "ready");
    assert_eq!(bounded["truncated"], true);
    assert_eq!(bounded["total_nodes"], 800);
    assert!(bounded["nodes"].as_array().unwrap().len() < 700);

    fs::File::create(&map_path)
        .unwrap()
        .set_len((64 << 20) + 1)
        .unwrap();
    let (_, oversized) = check("missing", Some("unproven"), "stale");
    assert_eq!(
        oversized,
        json!({"state":"stale","nodes":[],"edges":[],"truncated":true})
    );
    fs::write(&map_path, saved.to_string()).unwrap();

    let before = inventory(&fixture.0);
    pause.store(true, Ordering::SeqCst);
    let running = start();
    assert_eq!(event()["data"]["done"], 0);
    invoke(&main, "task_cancel", json!({"req":{"id":running}})).unwrap();
    release_out.send(()).unwrap();
    assert_eq!(terminal()["event"], "cancelled");

    pause.store(true, Ordering::SeqCst);
    start();
    assert_eq!(event()["data"]["done"], 0);
    select(&other);
    select(&root);
    release_out.send(()).unwrap();
    assert_eq!(terminal()["data"]["code"], "OAH_PROJECT_CHANGED");
    assert_eq!(graph_read(false)["state"], "project-changed");
    assert_eq!(graph_read(true)["state"], "ready");

    let reopened = root.clone();
    let handle = app.handle().clone();
    *app.state::<AfterRead>().0.lock().unwrap() = Some(Box::new(move || {
        handle
            .state::<Shell>()
            .call(|ctx| project_open(ctx, &reopened))
            .unwrap();
        selection_changed(&handle);
    }));
    let changed = graph_read(false);
    assert_eq!(changed["state"], "project-changed");
    assert_eq!(changed["nodes"], json!([]));
    assert_eq!(graph_read(true)["state"], "ready");

    let cancel = CancelToken::new();
    cancel.cancel();
    let ctx = session.ctx(&cancel, &NoProgress);
    let status_req = WorkflowProjectReq {
        project_id: id,
        input: ImpactMapRunReq {
            action: ImpactMapAction::Status,
        },
    };
    assert!(
        app::run_impact_map(&ctx, status_req, || panic!("resolved runner"))
            .unwrap_err()
            .is_cancelled()
    );
    assert!(
        app::graph::project_database_graph(
            &ctx,
            &GraphProject::current(&session).unwrap(),
            || panic!("resolved runner")
        )
        .unwrap_err()
        .is_cancelled()
    );
    assert_eq!(inventory(&fixture.0), before);
}
