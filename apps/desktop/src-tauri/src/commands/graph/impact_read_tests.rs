use super::*;
use oah_core::app::{self, graph::GraphProject};
use oah_core::dto::{ImpactMapAction, ImpactMapRunReq, ImpactQueryReq, WorkflowProjectReq};
use oah_core::error::Coded;
use oah_core::fsx::Fingerprint;
use oah_core::project_tools::impact_map_manifest::{Generator, capture};
use oah_core::project_tools::impact_map_store;
use oah_core::tasks::{CancelToken, NoProgress, Progress, ProgressSink};
use std::path::Path;
use std::process::{Command, Output};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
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
    public_reply_with(checkout, root, env, action, &[])
}

fn public_reply_with(
    checkout: &Path,
    root: &Path,
    env: &Env,
    action: &str,
    args: &[&str],
) -> Value {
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
    let run = Command::new(python)
        .env_clear()
        .envs(env.vars())
        .args(["-I", "-S", "-B", "-c", launcher])
        .arg(checkout)
        .args(["impact", action, "--root"])
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    if action == "query" && run.status.code() == Some(69) {
        return serde_json::from_slice(&run.stdout).unwrap();
    }
    serde_json::from_slice(&output(run)).unwrap()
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

fn fixture_env(area: &Path, home: &Path) -> Env {
    let mut env = Env::new(area)
        .unwrap()
        .with("HOME", home)
        .with("USERPROFILE", home)
        .with("LOCALAPPDATA", home)
        .with("OAH_HOME", home.join(".oah"))
        .with(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "nul" } else { "/dev/null" },
        )
        .with("GIT_CONFIG_NOSYSTEM", "1")
        .with("GIT_ATTR_NOSYSTEM", "1")
        .with("GIT_CEILING_DIRECTORIES", area);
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
    env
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
    let env = fixture_env(&fixture.0, &home);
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

#[test]
fn impact_refresh_uses_native_desktop_ipc() {
    let area = canonical_folder(&std::env::temp_dir()).unwrap();
    let fixture = Fixture(area.join(format!("oah-impact-refresh-ipc-{}", std::process::id())));
    let root = fixture.0.join("project");
    let home = fixture.0.join("home");
    let other = fixture.0.join("other");
    for dir in [&root, &home, &other] {
        fs::create_dir_all(dir).unwrap();
    }
    let env = fixture_env(&fixture.0, &home);
    git(
        &root,
        &env,
        &["init", "-q", "-b", "main", "--object-format=sha1"],
    );
    let session = Arc::new(Session::new(env.clone()));
    let (events_out, events_in) = mpsc::channel();
    let (release_out, release_in) = mpsc::channel();
    let release = Mutex::new(release_in);
    let pause_at = Arc::new(AtomicU64::new(u64::MAX));
    let timeout = Duration::from_secs(30);
    let app = mock_builder()
        .manage(Shell {
            session: Arc::clone(&session),
        })
        .channel_interceptor({
            let pause_at = Arc::clone(&pause_at);
            move |_, callback, _, body| {
                if callback.0 != 2 {
                    return false;
                }
                let event: Value = body.clone().deserialize().unwrap();
                let block = event["event"] == "progress"
                    && event["data"]["done"].as_u64().is_some_and(|done| {
                        pause_at
                            .compare_exchange(done, u64::MAX, Ordering::SeqCst, Ordering::SeqCst)
                            .is_ok()
                    });
                events_out.send(event).unwrap();
                if block {
                    release.lock().unwrap().recv_timeout(timeout).unwrap();
                }
                true
            }
        })
        .invoke_handler(guard(tauri::generate_handler![
            commands::impact_map::start_impact_map,
            commands::impact_map::project_impact_query,
            commands::task_cancel
        ]))
        .build(mock_context(noop_assets()))
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    let select = |path: &Path| {
        app.state::<Shell>()
            .call(|ctx| project_open(ctx, path))
            .unwrap()
            .id
    };
    let id = select(&root);
    let start = |action: &str| {
        invoke(
            &main,
            "start_impact_map",
            json!({
                "req":{"project_id":id,"input":{"action":action}},
                "onEvent":"__CHANNEL__:2"
            }),
        )
    };
    let event = || events_in.recv_timeout(timeout).unwrap();
    let step = |action: &str, done| {
        assert_eq!(
            event(),
            json!({
                "event":"progress", "data":{"phase":format!("impact-{action}"),"done":done,"total":2}
            })
        );
    };
    let run = |action: &str| {
        start(action).unwrap();
        for done in 0..=2 {
            step(action, done);
        }
        let finished = event();
        assert_eq!(finished["event"], "done", "{finished}");
        finished["data"].clone()
    };
    let path = impact_map_store::read(&session, &id).unwrap().path;
    let initial = inventory(&fixture.0);
    assert_eq!(
        run("refresh"),
        json!({
            "project_id":id,"action":"refresh","changed":false,"graph":null,
            "refusal":"OAH_IMPACT_NO_COMMIT"
        })
    );
    assert_eq!(inventory(&fixture.0), initial);

    let write = |name: &str, content: &str| {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    };
    let target = "src/tool.py";
    let guide = "docs/guide.md";
    let settings = "[impact]\ngraph_file = 'graphify-out/custom.json'\n";
    write(".oah/config.toml", settings);
    write(".gitignore", "graphify-out/\n");
    write(target, "fixture\n");
    write("migrations/01.sql", "CREATE TABLE things (id int);\n");
    write(guide, "See src/tool.py.\n");
    git(&root, &env, &["add", "."]);
    git(&root, &env, &["commit", "-qm", "fixture"]);
    let head = String::from_utf8(git(&root, &env, &["rev-parse", "HEAD"])).unwrap();
    write(
        "graphify-out/custom.json",
        &json!({
            "commit":head.trim(), "nodes":[{"id":"tool","path":target},{"id":"guide","path":guide}],
            "links":[{"source":"guide","target":"tool","relation":"mentions"}]
        })
        .to_string(),
    );
    assert_eq!(
        run("status"),
        json!({
            "project_id":id,"action":"status","changed":false,"graph":"available","refusal":null,
            "graph_summary":{"nodes":2,"edges":1}
        })
    );
    assert!(!path.exists());

    let revision = || {
        (
            fs::read(&path).unwrap(),
            fs::metadata(&path).unwrap().modified().unwrap(),
        )
    };
    let built = run("refresh");
    let first = revision();
    let saved: Value = serde_json::from_slice(&first.0).unwrap();
    assert_eq!(
        built,
        json!({
            "project_id":id,"action":"refresh","changed":true,"graph":"available","refusal":null,
            "map":{"files":5,"updated_at":saved["updated_at"]},"graph_summary":{"nodes":2,"edges":1}
        })
    );
    assert_eq!(saved["commit"], head.trim());
    assert_eq!(
        saved["data"]["db"]["entities"]["db_table:things"]["name"],
        "things"
    );
    let mut reused = built.clone();
    reused["changed"] = json!(false);
    assert_eq!(run("refresh"), reused);
    assert_eq!(revision(), first);
    reused["action"] = json!("status");
    assert_eq!(run("status"), reused);

    write(guide, "New introduction.\nSee src/tool.py.\n");
    let refreshed = run("refresh");
    let second = revision();
    assert!(second.0 != first.0);
    let saved: Value = serde_json::from_slice(&second.0).unwrap();
    assert_eq!(
        refreshed,
        json!({
            "project_id":id,"action":"refresh","changed":true,"graph":"available","refusal":null,
            "map":{"files":5,"updated_at":saved["updated_at"]},"graph_summary":{"nodes":2,"edges":1}
        })
    );
    let answer = invoke(
        &main,
        "project_impact_query",
        json!({"req":{"project_id":id,"input":{"target":target}}}),
    )
    .unwrap();
    assert_eq!(answer["state"], "fresh");
    assert_eq!(answer["map_commit"], head.trim());
    assert!(
        answer["query"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| { row["source"] == guide && row["line"] == 2 }),
        "{answer}"
    );

    write(
        ".oah/config.toml",
        &format!("{settings}history_limit = 10001\n"),
    );
    assert_eq!(run("refresh")["refusal"], "OAH_IMPACT_INPUT_LIMIT");
    assert_eq!(revision(), second);
    write(".oah/config.toml", settings);
    write(guide, "Another change for a pending refresh.\n");
    pause_at.store(1, Ordering::SeqCst);
    let task = start("refresh").unwrap();
    step("refresh", 0);
    step("refresh", 1);
    invoke(&main, "task_cancel", json!({"req":{"id":task}})).unwrap();
    release_out.send(()).unwrap();
    assert_eq!(event()["event"], "cancelled");
    assert_eq!(revision(), second);

    pause_at.store(1, Ordering::SeqCst);
    start("refresh").unwrap();
    step("refresh", 0);
    step("refresh", 1);
    select(&other);
    assert_eq!(select(&root), id);
    release_out.send(()).unwrap();
    assert_eq!(event()["data"]["code"], "OAH_PROJECT_CHANGED");
    assert_eq!(revision(), second);

    pause_at.store(2, Ordering::SeqCst);
    let task = start("refresh").unwrap();
    for done in 0..=2 {
        step("refresh", done);
    }
    let committed = revision();
    assert_ne!(committed.0, second.0);
    invoke(&main, "task_cancel", json!({"req":{"id":task}})).unwrap();
    release_out.send(()).unwrap();
    let finished = event();
    assert_eq!(finished["event"], "done", "{finished}");
    assert_eq!(finished["data"]["changed"], true);
    assert_eq!(revision(), committed);
}

struct QueryProgress<F>(F);

impl<F: Fn(Progress) + Sync> ProgressSink for QueryProgress<F> {
    fn progress(&self, progress: Progress) {
        (self.0)(progress);
    }
}

#[test]
fn impact_queries_use_native_desktop_ipc() {
    let area = canonical_folder(&std::env::temp_dir()).unwrap();
    let fixture = Fixture(area.join(format!("oah-impact-query-ipc-{}", std::process::id())));
    let root = fixture.0.join("project");
    let home = fixture.0.join("home");
    let folder = fixture.0.join("folder");
    for dir in [&root, &home, &folder] {
        fs::create_dir_all(dir).unwrap();
    }
    let env = fixture_env(&fixture.0, &home);
    git(
        &root,
        &env,
        &["init", "-q", "-b", "main", "--object-format=sha1"],
    );
    let session = Arc::new(Session::new(env.clone()));
    let app = mock_builder()
        .manage(Shell {
            session: Arc::clone(&session),
        })
        .invoke_handler(guard(tauri::generate_handler![
            commands::impact_map::project_impact_query
        ]))
        .build(mock_context(noop_assets()))
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    let select = |path: &Path| {
        app.state::<Shell>()
            .call(|ctx| project_open(ctx, path))
            .unwrap()
            .id
    };
    let id = select(&root);
    let oracle = std::env::var_os("OAH_IMPACT_ORACLE").map(PathBuf::from);
    let invoke_query = |id: &str, target: &str, offset, group: Option<&str>| {
        invoke(
            &main,
            "project_impact_query",
            json!({
                "req": {"project_id": id, "input": {"target": target, "offset": offset, "group": group}}
            }),
        )
    };
    let query = |target: &str, offset: u64, group: Option<&str>| {
        let before = inventory(&fixture.0);
        let answer = invoke_query(&id, target, offset, group).unwrap();
        if let Some(checkout) = &oracle {
            let offset = offset.to_string();
            let mut args = vec!["--target", target, "--offset", &offset];
            if let Some(group) = group {
                args.extend(["--group", group]);
            }
            let public = public_reply_with(checkout, &root, &env, "query", &args);
            assert_eq!(
                answer,
                json!({"project_id": id, "target": target, "state": public["state"],
                    "refusal": public["error"]["code"], "head": public["head"],
                    "map_commit": public["map"]["commit"], "query": public["query"]}),
                "pinned query differs for {target:?}, offset {offset}, group {group:?}"
            );
        }
        assert_eq!(
            inventory(&fixture.0),
            before,
            "query changed project or Git state"
        );
        answer
    };
    let target = "src/tool.py";
    assert_eq!(query(target, 0, None)["state"], "no_commit");
    let ledger = ".oah/tasks/example/GATES.md";
    let graph = "graphify-out/graph.json";
    let write = |path: &str, content: &str| {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    };
    let gates = "# Gates: fixture\n\n- [ ] G1: pin\n  CHECK: shasum src/tool.py\n  EXPECT: pinned\n  EVIDENCE: pending\n\n- [ ] G2: exec\n  CHECK: python src/tool.py | grep out\n  EXPECT: out\n  EVIDENCE: pending\n";
    write(".gitignore", "graphify-out/\n.oah/tasks/\n");
    write(
        ".oah/config.toml",
        "[impact]\nmax_ambiguity = 1\ndb_globs = ['**/migrations/*.sql']\n",
    );
    write(ledger, gates);
    let sql = "db/migrations/001.sql";
    let wiki = "docs/wiki/reference.md";
    let sibling = "src/data.py";
    let mut files = serde_json::Map::new();
    for (file, kind) in [
        (target, "code"),
        (sibling, "code"),
        ("other/tool.py", "code"),
        (wiki, "doc"),
        (sql, "migration"),
        ("queries/ad_hoc.sql", "migration"),
        ("src/café.py", "code"),
    ] {
        write(file, "fixture\n");
        files.insert(file.into(), json!(kind));
    }
    let mut hits = Vec::new();
    for index in 0..55 {
        let path = format!("docs/source_{index:02}.md");
        write(&path, "See src/tool.py.\n");
        hits.push(json!([path, 1, "mention"]));
        files.insert(path, json!("doc"));
    }
    hits.extend([
        json!([wiki, 2, "wikilink"]),
        json!([wiki, 3, "mention"]),
        json!([sibling, 4, "exec"]),
    ]);
    git(&root, &env, &["add", "."]);
    git(&root, &env, &["commit", "-qm", "fixture"]);
    let empty = query("db_table:Things", 0, None);
    assert_eq!(empty["query"]["coverage"]["map_reason"], "missing");
    assert_eq!(empty["query"]["kind"], "db-table");
    let token = CancelToken::new();
    let ctx = session.ctx(&token, &NoProgress);
    let current = serde_json::to_value(capture(&ctx, &id, Generator::Oah1_7_14).unwrap()).unwrap();
    let manifest = &current["manifest"];
    let inputs = &current["inputs"];
    let path = impact_map_store::read(&session, &id).unwrap().path;
    let mut data = json!({
        "files": files,
        "hits": {(target): hits, "tool.py": [[sibling, 99, "pin"]], "tool": [[sibling, 99, "mention"]]},
        "history": [[manifest["head"], [target, sibling, wiki]], ["old", [target, sibling]]],
        "db_hits": {"things": [[target, 9], [target, 4], [sql, 2], ["queries/ad_hoc.sql", 5]]},
        "db": {
            "entities": {"db_table:things":{"name":"things","kind":"table","events":[[sql,1,"create"]],
                "indexes":[["things_unique",sql,2]]}},
            "links": [["db_table:other","db_table:things","foreign-key",sql,3],
                ["db_table:things","db_table:parent","foreign-key",sql,4]],
            "unparsed": []
        }
    });
    let saved = write_map(&path, manifest, inputs, &data);
    let graph_at = |commit: &Value, relation: &str| {
        write(graph, &json!({"built_at_commit":commit,
            "nodes":[{"id":"a","path":target},{"id":"b","source_file":"src\\data.py"}],
            "links":[{"source":"a","target":"b","relation":relation},{"source":"b","target":"a","label":"calls"}]
        }).to_string())
    };
    graph_at(&manifest["head"], "l'usage \"引用\"");
    let first = query(target, 0, None);
    let first = &first["query"];
    assert_eq!(first["coverage"]["map"], "fresh");
    assert_eq!(first["coverage"]["ambiguous_total"], 2);
    assert_eq!(first["rows"][0]["binding"], "pin");
    assert_eq!(first["rows"][0]["source"], format!("{ledger}#G1"));
    assert_eq!(first["rows"][1]["binding"], "exec");
    assert_eq!(first["rows"][1]["source"], format!("{ledger}#G2"));
    assert_eq!(first["rows"].as_array().unwrap().len(), 50);
    let next = query(target, 50, None);
    assert_eq!(first["map_id"], next["query"]["map_id"]);
    assert_ne!(first["rows"][0]["id"], next["query"]["rows"][0]["id"]);
    for (offset, group) in [
        (1, "confirmed"),
        (50, "linked"),
        (0, "possible"),
        (1_000_000, "linked"),
    ] {
        assert_eq!(
            query(target, offset, Some(group))["query"]["map_id"],
            first["map_id"]
        );
    }
    assert_eq!(
        query(target, 1_000_001, None)["refusal"],
        "OAH_IMPACT_TARGET_INVALID"
    );
    assert_eq!(
        invoke_query(&id, "../outside", 0, None).unwrap()["refusal"],
        "OAH_IMPACT_TARGET_INVALID"
    );
    assert_eq!(
        query("src/cafe\u{301}.py", 0, None)["query"]["target"],
        "src/café.py"
    );
    assert_eq!(query("src/missing.py", 0, None)["query"]["known"], false);
    let entity = query("db_table: THINGS ", 0, None);
    assert_eq!(entity["query"]["target"], "db_table:things");
    assert!(
        entity["query"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["entity"] == "db_table:other")
    );
    assert_eq!(
        query("db_routine:unknown", 0, None)["query"]["refusal"],
        "OAH_IMPACT_UNKNOWN_ENTITY"
    );
    assert!(
        query(sql, 0, None)["query"]["layers"]["db"]
            .as_u64()
            .unwrap()
            >= 2
    );

    write(ledger, gates.split("\n- [ ] G2:").next().unwrap());
    let changed_gate = query(target, 50, None);
    assert_ne!(changed_gate["query"]["map_id"], first["map_id"]);
    assert_eq!(changed_gate["query"]["coverage"]["gate_count"], 1);
    write(ledger, gates);
    graph_at(&manifest["head"], "imports");
    assert_ne!(query(target, 50, None)["query"]["map_id"], first["map_id"]);
    graph_at(&json!("ff".repeat(20)), "imports");
    assert_eq!(
        query(target, 0, None)["query"]["coverage"]["graph"],
        "stale"
    );
    write(ledger, &format!("{gates}\n- [ ] G1: duplicate\n"));
    let stale = query(target, 0, None);
    assert_eq!(stale["query"]["coverage"]["map_reason"], "changed");
    assert_eq!(stale["query"]["coverage"]["gates"], "invalid");
    assert_eq!(stale["query"]["counts"]["pin"], 0);
    write(ledger, gates);

    let mut swapped = manifest.clone();
    swapped["worktree"] = json!("a".repeat(64));
    write_map(&path, &swapped, inputs, &data);
    let swapped = query(target, 0, None);
    assert_eq!(swapped["query"]["coverage"]["map_reason"], "other-worktree");
    assert_eq!(swapped["query"]["known"], false);
    assert!(swapped["map_commit"].is_null() && swapped["query"]["map_id"].is_null());
    let mut corrupt = saved.clone();
    corrupt["result"] = json!("0".repeat(64));
    fs::write(&path, corrupt.to_string()).unwrap();
    assert_eq!(
        query(target, 0, None)["query"]["coverage"]["map_reason"],
        "digest-mismatch"
    );
    fs::write(&path, b"{").unwrap();
    assert_eq!(
        query(target, 0, None)["query"]["coverage"]["map_reason"],
        "unreadable"
    );
    data["db"] = Value::Null;
    write_map(&path, manifest, inputs, &data);
    assert_eq!(
        query("db_grant:unknown", 0, None)["query"]["refusal"],
        "OAH_IMPACT_DB_UNAVAILABLE"
    );
    fs::write(&path, saved.to_string()).unwrap();
    git(&root, &env, &["commit", "--allow-empty", "-qm", "next"]);
    let stale = query(target, 0, None);
    assert_ne!(stale["map_commit"], stale["head"]);
    assert_eq!(stale["query"]["known"], true);

    let make_req = || WorkflowProjectReq {
        project_id: id.clone(),
        input: ImpactQueryReq {
            target: target.into(),
            offset: None,
            group: None,
        },
    };
    let cancel = CancelToken::new();
    let progress = QueryProgress(|progress: Progress| {
        if progress.done == 1 {
            cancel.cancel();
        }
    });
    let ctx = session.ctx(&cancel, &progress);
    assert!(
        app::project_impact_query(&ctx, make_req(), || panic!("resolved runner"))
            .unwrap_err()
            .is_cancelled()
    );
    let progress = QueryProgress(|progress: Progress| {
        if progress.done == 2 {
            let reopened = project_open(&session.ctx(&token, &NoProgress), &root).unwrap();
            assert_eq!(reopened.id, id);
        }
    });
    let ctx = session.ctx(&token, &progress);
    assert_eq!(
        app::project_impact_query(&ctx, make_req(), || panic!("resolved runner"))
            .unwrap_err()
            .code(),
        "OAH_PROJECT_CHANGED"
    );
    let folder_id = select(&folder);
    assert_eq!(
        invoke_query(&folder_id, target, 0, None).unwrap()["refusal"],
        "OAH_PROJECT_TOOLS_GIT_LAYOUT"
    );
    assert!(invoke_query(&id, target, 0, None).is_err());
}
