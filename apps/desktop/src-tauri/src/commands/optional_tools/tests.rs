use super::*;
use crate::MAIN_WINDOW;
use oah_core::paths::{Env, canonical_folder};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, mpsc};
use std::time::Duration;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{
    INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets,
};
use tauri::webview::InvokeRequest;
use tauri::{WebviewWindow, WebviewWindowBuilder};

mod activity_ipc;
mod build;
#[cfg(windows)]
#[path = "../../../../../../crates/oah-core/src/project_tools/windows_fixture_owner.rs"]
mod fixture_owner;
mod probe;
mod search;
mod search_fixture;
mod search_ipc;

const ORACLE_CHECKOUT: &str = "OAH_WIKI_STATUS_ORACLE";
#[cfg(target_os = "macos")]
const DIGEST: &str = "df2d8397808bbc20a8894430ae2bcfa9ffec246c346115c77fa6a234dc75709e";
const RELEASE: &str = "a02ace8a61a86562eced2d32a093739584f47150";

#[test]
fn desktop_project_tools_app_apis_accept_no_runner() {
    use app::graph::{GraphData, GraphProject, project_database_graph};
    use oah_core::dto::{ImpactMapRunDto, ImpactMapRunReq, ImpactQueryDto, ImpactQueryReq};
    use oah_core::{Error, app::Ctx};

    let _: fn(&Ctx<'_>, &GraphProject) -> Result<GraphData, Error> = project_database_graph;
    let _: fn(&Ctx<'_>, WorkflowProjectReq<ImpactMapRunReq>) -> Result<ImpactMapRunDto, Error> =
        app::run_impact_map;
    let _: fn(&Ctx<'_>, WorkflowProjectReq<ImpactQueryReq>) -> Result<ImpactQueryDto, Error> =
        app::project_impact_query;
    let _: fn(&Ctx<'_>, WorkflowProjectReq<ActivityInput>) -> Result<ActivityReply, Error> =
        app::project_activity;
    let _: fn(&Ctx<'_>, &JevInput) -> Result<JevDeviceReply, Error> = app::device_jev_action;
    let _: fn(&Ctx<'_>, WorkflowProjectReq<WikiIndexInput>) -> Result<WikiIndexReply, Error> =
        app::project_wiki_index;
}

fn assert_project_tools_sidecar_absent() {
    let executable = std::env::current_exe().unwrap();
    let sidecar = executable
        .parent()
        .unwrap()
        .join(oah_core::project_tools::runner::SIDECAR_NAME);
    assert!(!sidecar.exists(), "sidecar present at {sidecar:?}");
    #[cfg(all(debug_assertions, target_os = "macos"))]
    if tauri::is_dev() {
        let staged = Path::new(env!("CARGO_MANIFEST_DIR")).join("binaries/oah-project-tools-macos");
        assert!(!staged.exists(), "staged sidecar present at {staged:?}");
    }
}

#[test]
fn device_jev_probe_ipc_previews_and_refuses_without_a_project() {
    use oah_core::app::Session;
    use oah_core::net::RecordingTransport;

    let transport = Arc::new(RecordingTransport::new());
    let env = Env::new(std::env::temp_dir()).unwrap();
    let app = mock_builder()
        .invoke_handler(tauri::generate_handler![device_jev_action])
        .manage(Shell {
            session: Arc::new(Session::with_transport(env, transport.clone())),
        })
        .build(mock_context(noop_assets()))
        .unwrap();
    let view = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    let probe = |req| invoke_device_jev(&view, req);
    let preview = probe(json!({ "kind": "prepare-test" }));
    assert_eq!(preview["action"], "prepare-test");
    assert_eq!(preview["status"], "ready");
    assert_eq!(
        preview["destination"]["url"],
        "https://api.typesafe.ai/v1/systemone"
    );
    assert!(preview["token"].as_str().unwrap().starts_with("v1:probe:"));
    assert_eq!(
        probe(json!({ "kind": "test", "token": "wrong" })),
        json!({ "action": "test", "ok": false, "status": "ack-required" }),
    );
    assert!(transport.requests().is_empty());
}

fn invoke_device_jev(view: &WebviewWindow<MockRuntime>, req: Value) -> Value {
    get_ipc_response(
        view,
        InvokeRequest {
            cmd: "device_jev_action".into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: if cfg!(windows) {
                "http://tauri.localhost"
            } else {
                "tauri://localhost"
            }
            .parse()
            .unwrap(),
            body: InvokeBody::Json(json!({ "req": req })),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.into(),
        },
    )
    .unwrap()
    .deserialize()
    .unwrap()
}

#[test]
fn device_jev_auto_ipc_matches_the_public_preference_replies() {
    use oah_core::net::RecordingTransport;

    let scratch = canonical_folder(&std::env::temp_dir()).unwrap();
    let dir = Temp(scratch.join(format!("oah-jev-auto-ipc-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let home = dir.0.join("oah-home");
    let env = Env::new(&dir.0).unwrap().with("OAH_HOME", &home);
    let transport = Arc::new(RecordingTransport::new());
    let app = mock_builder()
        .invoke_handler(tauri::generate_handler![device_jev_action])
        .manage(Shell {
            session: Arc::new(app::Session::with_transport(env, transport.clone())),
        })
        .build(mock_context(noop_assets()))
        .unwrap();
    let view = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();

    for (index, (action, enabled)) in [
        ("auto-status", false),
        ("auto-enable", true),
        ("auto-status", true),
        ("auto-disable", false),
        ("auto-status", false),
    ]
    .into_iter()
    .enumerate()
    {
        let reply = invoke_device_jev(&view, json!({ "kind": action }));
        assert_eq!(
            reply,
            json!({ "action": action, "ok": true, "status": "ok", "auto_enabled": enabled })
        );
        if index == 0 {
            assert!(!home.exists());
        }
        println!("jev-auto-ipc {reply}");
    }
    assert!(transport.requests().is_empty());
}

#[test]
fn project_jev_consent_ipc_uses_only_the_selected_project_and_device_record() {
    use oah_core::net::RecordingTransport;
    use oah_core::tasks::{CancelToken, NoProgress};

    let scratch = canonical_folder(&std::env::temp_dir()).unwrap();
    let dir = Temp(scratch.join(format!("oah-jev-project-ipc-{}", std::process::id())));
    let home = dir.0.join("home");
    let root = dir.0.join("project");
    let device = dir.0.join("device");
    fs::create_dir(&dir.0).unwrap();
    fs::create_dir(&home).unwrap();
    fs::create_dir(&root).unwrap();
    let transport = Arc::new(RecordingTransport::new());
    let env = Env::new(&dir.0)
        .unwrap()
        .with("HOME", &home)
        .with("USERPROFILE", &home)
        .with("OAH_HOME", &device)
        .with("PATH", std::env::var_os("PATH").unwrap());
    #[cfg(windows)]
    let env = env.with("SystemRoot", std::env::var_os("SystemRoot").unwrap());
    let session = Arc::new(app::Session::with_transport(env, transport.clone()));
    let id = app::project_open(&session.ctx(&CancelToken::new(), &NoProgress), &root)
        .unwrap()
        .id;
    let app = mock_builder()
        .invoke_handler(tauri::generate_handler![project_jev_action])
        .manage(Shell { session })
        .build(mock_context(noop_assets()))
        .unwrap();
    let view = WebviewWindowBuilder::new(&app, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    let invoke = |input: Value| -> Value {
        get_ipc_response(
            &view,
            InvokeRequest {
                cmd: "project_jev_action".into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: view.url().unwrap(),
                body: InvokeBody::Json(json!({"req": {"project_id": id, "input": input}})),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.into(),
            },
        )
        .unwrap()
        .deserialize()
        .unwrap()
    };
    let destination = json!({"kind":"official", "url":"https://api.typesafe.ai/v1/systemone", "model":"jev-latest"});
    let status = |consent, scopes| {
        json!({"project_id":id, "action":"status", "ok":true,
        "status":"ok", "consent":consent, "destination":destination, "scopes":scopes,
        "auto_enabled":false, "active_scopes":[]})
    };
    assert_eq!(invoke(json!({"kind":"status"})), status("none", json!([])));
    let preview = invoke(json!({"kind":"prepare"}));
    assert_eq!(preview["status"], "ready");
    assert_eq!(preview["destination"], destination);
    assert_eq!(preview["scopes"][0]["scope"], "impact");
    assert!(!device.exists());
    let scopes = json!([{"scope":"impact", "state":"granted"}]);
    assert_eq!(
        invoke(json!({"kind":"enable", "token":preview["token"]})),
        json!({
            "project_id":id, "action":"enable", "ok":true, "status":"enabled", "scopes":scopes,
        })
    );
    assert_eq!(invoke(json!({"kind":"status"})), status("enabled", scopes));
    assert_eq!(
        invoke(json!({"kind":"disable"})),
        json!({
            "project_id":id, "action":"disable", "ok":true, "status":"disabled",
        })
    );
    assert_eq!(
        invoke(json!({"kind":"status"})),
        status("disabled", json!([]))
    );
    assert!(inventory(&root).is_empty());
    assert!(inventory(&home).is_empty());
    assert_eq!(
        fs::read_dir(device.join("state/jev/projects"))
            .unwrap()
            .count(),
        1
    );
    assert!(transport.requests().is_empty());
}

struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Copy)]
enum WikiFixturePlacement {
    Private,
    AmbientTemp,
}

struct WikiFixturePaths {
    area: Temp,
    home: PathBuf,
    oah: PathBuf,
    local: PathBuf,
    scratch: PathBuf,
}

impl WikiFixturePaths {
    fn new(name: &str, placement: WikiFixturePlacement) -> Self {
        let parent = match placement {
            #[cfg(windows)]
            WikiFixturePlacement::Private => PathBuf::from(
                std::env::var_os("USERPROFILE").expect("Windows Wiki fixture requires USERPROFILE"),
            ),
            #[cfg(not(windows))]
            WikiFixturePlacement::Private => std::env::temp_dir(),
            WikiFixturePlacement::AmbientTemp => std::env::temp_dir(),
        };
        let path = canonical_folder(&parent).unwrap().join(name);
        #[cfg(windows)]
        let private = matches!(placement, WikiFixturePlacement::Private)
            .then(wiki_fixture_acl::PrivateDirectory::new);
        #[cfg(windows)]
        if let Some(acl) = &private {
            acl.create(&path);
        } else {
            fs::create_dir(&path).unwrap();
        }
        #[cfg(not(windows))]
        fs::create_dir(&path).unwrap();

        let area = Temp(path);
        let home = area.0.join("home");
        let oah = home.join(".oah");
        let local = area.0.join("local");
        let scratch = if cfg!(windows) {
            local.join("oah").join("scratch")
        } else {
            home.join("Library/Caches/oah/scratch")
        };
        #[cfg(windows)]
        if let Some(acl) = &private {
            for dir in [&oah, &scratch] {
                fs::create_dir_all(dir.parent().unwrap()).unwrap();
                acl.create(dir);
            }
            let report =
                oah_core::fsx::scratch::diagnose(&Env::new(&area.0).unwrap(), Some(&scratch));
            assert!(
                report.status == oah_core::fsx::scratch::Status::Ready,
                "USERPROFILE Wiki fixture scratch: {:?} ({:?})",
                report.failed_path,
                report.reason
            );
            eprintln!("Verified private Wiki fixture scratch under USERPROFILE");
        } else {
            for dir in [&oah, &scratch] {
                fs::create_dir_all(dir).unwrap();
                probe::private_base(dir);
            }
        }
        #[cfg(not(windows))]
        {
            fs::create_dir_all(&oah).unwrap();
            fs::create_dir_all(&scratch).unwrap();
            probe::private_base(&scratch);
        }
        Self {
            area,
            home,
            oah,
            local,
            scratch,
        }
    }
}

#[cfg(windows)]
mod wiki_fixture_acl {
    use std::{ffi::c_void, io, os::windows::ffi::OsStrExt, path::Path, ptr};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;

    pub(super) struct PrivateDirectory(ptr::NonNull<c_void>);

    impl PrivateDirectory {
        pub(super) fn new() -> Self {
            let sid = super::probe::windows_user_sid();
            let sddl: Vec<_> = format!("O:{sid}D:P(A;OICI;FA;;;{sid})")
                .encode_utf16()
                .chain([0])
                .collect();
            let mut descriptor = ptr::null_mut();
            // SAFETY: The SDDL is NUL-terminated, and Windows writes the allocated descriptor to a live output pointer.
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    ptr::null_mut(),
                )
            };
            assert_ne!(
                ok,
                0,
                "describe private Wiki fixture: {}",
                io::Error::last_os_error()
            );
            Self(ptr::NonNull::new(descriptor).expect("Windows returned a security descriptor"))
        }

        pub(super) fn create(&self, path: &Path) {
            let mut wide: Vec<_> = path.as_os_str().encode_wide().collect();
            assert!(!wide.contains(&0));
            wide.push(0);
            let attributes = SECURITY_ATTRIBUTES {
                nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).unwrap(),
                lpSecurityDescriptor: self.0.as_ptr(),
                bInheritHandle: 0,
            };
            // SAFETY: The path is NUL-terminated and both the attributes and their descriptor are live for the call.
            let ok = unsafe { CreateDirectoryW(wide.as_ptr(), &attributes) };
            assert_ne!(
                ok,
                0,
                "create private Wiki fixture {path:?}: {}",
                io::Error::last_os_error()
            );
        }
    }

    impl Drop for PrivateDirectory {
        fn drop(&mut self) {
            // SAFETY: Conversion allocated this descriptor with LocalAlloc and only this owner frees it.
            let remaining = unsafe { LocalFree(self.0.as_ptr()) };
            debug_assert!(remaining.is_null());
        }
    }
}

fn git(tree: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "maintenance.auto=false", "-c", "commit.gpgsign=false"])
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.com",
        ])
        .arg("-C")
        .arg(tree)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {:?}", output);
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn inventory(path: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(path).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            entries.extend(inventory(&path));
            entries.push((path, None));
        } else {
            entries.push((path.clone(), Some(fs::read(path).unwrap())));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
}

fn invoke(window: &WebviewWindow<MockRuntime>, id: &str) -> Result<Value, Value> {
    invoke_wiki(window, id, "status")
}

fn invoke_wiki(
    window: &WebviewWindow<MockRuntime>,
    id: &str,
    action: &str,
) -> Result<Value, Value> {
    get_ipc_response(
        window,
        InvokeRequest {
            cmd: "start_wiki_index".into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: window.url().unwrap(),
            body: InvokeBody::Json(json!({
                "req": {"project_id": id, "input": {"action": action}},
                "onEvent": "__CHANNEL__:2"
            })),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.into(),
        },
    )
    .map(|answer| answer.deserialize().unwrap())
}

fn reference(checkout: &Path, env: &Env, tree: &Path, action: &str, request: &Value) -> Value {
    let launcher = r#"
import runpy, sys
assert sys.implementation.name == "cpython" and sys.version_info >= (3, 11)
sys.path.insert(0, sys.argv.pop(1) + "/src")
runpy.run_module("oah.project_tools_runner", run_name="__main__")
"#;
    let python = std::env::var_os("OAH_WIKI_STATUS_PYTHON").unwrap_or_else(|| "python3.14".into());
    let mut child = Command::new(python)
        .args(["-I", "-S", "-B", "-c", launcher])
        .arg(checkout)
        .args(["wiki-index", action, "--root"])
        .arg(tree)
        .env_clear()
        .envs(env.vars())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(request).unwrap())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(matches!(output.status.code(), Some(0 | 69)), "{output:?}");
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["version"], "1.7.14");
    assert_eq!(envelope["action"], action);
    envelope["result"].clone()
}

#[test]
fn status_uses_the_desktop_command_and_task_reply() {
    exercise(None);
}

#[test]
#[ignore = "requires CPython and the unchanged public 1.7.14 checkout"]
fn desktop_status_matches_the_public_runner() {
    let checkout = PathBuf::from(std::env::var_os(ORACLE_CHECKOUT).unwrap());
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"]), RELEASE);
    assert!(
        git(
            &checkout,
            &[
                "status",
                "--porcelain",
                "--untracked-files=all",
                "--ignored=matching",
                "--",
                "src"
            ]
        )
        .is_empty()
    );
    exercise(Some(&checkout));
}

fn exercise(oracle: Option<&Path>) {
    let scratch = canonical_folder(&std::env::temp_dir()).unwrap();
    let dir = Temp(scratch.join(format!(
        "oah-wiki-status-{}-{}",
        std::process::id(),
        oracle.is_some()
    )));
    fs::create_dir(&dir.0).unwrap();
    let home = dir.0.join("home");
    let oah = home.join(".oah");
    let tree = dir.0.join("tree");
    fs::create_dir_all(&oah).unwrap();
    fs::create_dir(&tree).unwrap();
    git(&tree, &["init", "-q", "--object-format=sha1"]);
    git(&tree, &["config", "core.autocrlf", "false"]);
    let env = Env::from_process()
        .unwrap()
        .with("HOME", &home)
        .with("USERPROFILE", &home)
        .with("OAH_HOME", &oah)
        .with("OAH_STATE_DIR", dir.0.join("unused-machine-state"))
        .with("GIT_CEILING_DIRECTORIES", &dir.0);
    let fake_program = dir.0.join("missing-gbrain");
    let device = json!({"gbrain": fake_program, "bun_entry": "", "ollama_port": 11434});
    fs::write(
        oah.join("settings.toml"),
        format!("[wiki_index]\ngbrain = {}\n", device["gbrain"]),
    )
    .unwrap();
    let session = Arc::new(app::Session::new(env.clone()));
    let shell = Shell {
        session: Arc::clone(&session),
    };
    let select = || shell.call(|ctx| app::project_open(ctx, &tree)).unwrap().id;
    let id = select();
    let (send, recv) = mpsc::channel();
    let before_return = Arc::new(Mutex::new(None::<Box<dyn FnOnce() + Send>>));
    let mock = mock_builder()
        .manage(Shell { session })
        .channel_interceptor({
            let before_return = Arc::clone(&before_return);
            move |_, callback, _, body| {
                if callback.0 != 2 {
                    return false;
                }
                let event = body.clone().deserialize::<Value>().unwrap();
                if event["event"] == "progress"
                    && event["data"]["done"] == 2
                    && let Some(action) = before_return.lock().unwrap().take()
                {
                    action();
                }
                send.send(event).unwrap();
                true
            }
        })
        .invoke_handler(crate::commands::graph::guard(tauri::generate_handler![
            start_wiki_index
        ]))
        .build(mock_context(noop_assets()))
        .unwrap();
    let window = WebviewWindowBuilder::new(&mock, MAIN_WINDOW, Default::default())
        .build()
        .unwrap();
    assert_eq!(
        invoke(&window, "wrong-selection").unwrap_err()["code"],
        "OAH_PROJECT_CHANGED"
    );
    if std::env::var_os("OAH_WIKI_STATUS_REQUIRE_NO_RUNNER").is_some() {
        assert_project_tools_sidecar_absent();
    }
    let run = || {
        assert!(invoke(&window, &id).unwrap().is_string());
        loop {
            let event = recv.recv_timeout(Duration::from_secs(20)).unwrap();
            if event["event"] != "progress" {
                return event;
            }
        }
    };
    let config_folder = tree.join(".oah");
    fs::create_dir(&config_folder).unwrap();
    let config = config_folder.join("config.toml");
    let check = |label,
                 wiki: &str,
                 excludes: &[&str],
                 model: &str,
                 state,
                 source_code,
                 counts: (usize, &str)| {
        fs::write(&config, format!(
            "[wiki]\ndir = {}\n[project_tools.wiki_index]\nexclude = {}\nembedding_model = {}\n",
            json!(wiki), json!(excludes), json!(model)
        )).unwrap();
        let before = inventory(&dir.0);
        let mut event = run();
        assert_eq!(event["event"], "done", "{label}: {event}");
        let reply = event["data"].as_object_mut().unwrap();
        assert_eq!(reply.remove("project_id").unwrap(), id);
        assert_eq!(reply.remove("action").unwrap(), "status");
        assert_eq!(reply["state"], state, "{label}: {reply:?}");
        assert_eq!(
            reply.get("code").and_then(Value::as_str),
            source_code,
            "{label}"
        );
        if counts.0 > 0 {
            assert_eq!(
                reply["source"],
                json!({"commit": counts.1, "notes": counts.0}),
                "{label}"
            );
        } else {
            assert!(!reply.contains_key("source"), "{label}");
        }
        for key in [
            "reasons",
            "active",
            "pending",
            "head",
            "worktree",
            "state_dir",
        ] {
            assert!(!reply.contains_key(key), "{label}: {key}");
        }
        if let Some(checkout) = oracle {
            let expected = reference(
                checkout,
                &env,
                &tree,
                "status",
                &json!({
                    "wiki_dir": wiki, "exclude": excludes, "model": model, "device": device
                }),
            );
            assert_eq!(Value::Object(reply.clone()), expected, "{label}");
        }
        assert_eq!(before, inventory(&dir.0), "{label} changed the fixture");
        println!("status: {label} => {reply:?}");
        Value::Object(reply.clone())
    };
    check(
        "unborn",
        "docs/wiki",
        &[],
        "",
        "not_built",
        Some("OAH_WIKI_INDEX_NO_SNAPSHOT"),
        (0, ""),
    );
    fs::create_dir_all(tree.join("docs/wiki")).unwrap();
    fs::write(tree.join("docs/wiki/one.md"), "# One\n").unwrap();
    git(&tree, &["add", "docs/wiki/one.md"]);
    git(&tree, &["commit", "-qm", "one"]);
    let head = git(&tree, &["rev-parse", "HEAD"]);
    check(
        "missing state",
        "docs/wiki",
        &[],
        "",
        "not_built",
        None,
        (1, &head),
    );
    check(
        "missing notes",
        "docs/missing",
        &[],
        "",
        "not_built",
        Some("OAH_WIKI_INDEX_NO_NOTES"),
        (0, ""),
    );
    check(
        "invalid selection",
        "docs/../wiki",
        &[],
        "",
        "unavailable",
        Some("OAH_WIKI_INDEX_SELECTION"),
        (0, ""),
    );

    #[cfg(target_os = "macos")]
    {
        let index = oah.join("state/wiki-index").join(&id);
        let generation = index.join("generations/g-old");
        fs::create_dir_all(&generation).unwrap();
        use std::os::unix::fs::PermissionsExt;
        let generations = generation.parent().unwrap();
        for path in [index.parent().unwrap(), &index, generations, &generation] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let pending = index.join("pending.json");
        let current = index.join("current.json");
        fs::write(
            &pending,
            br#"{"schema":1,"generation":"g-next","fingerprint":"f"}"#,
        )
        .unwrap();
        check(
            "pending only",
            "docs/wiki",
            &[],
            "",
            "incomplete",
            None,
            (1, &head),
        );
        let saved = json!({
            "schema": 1, "rule": 1, "generation": "g-old", "manifest_digest": DIGEST,
            "wiki_dir": "docs/wiki", "model": {"name": "old\u{200b} model", "resolved": "qwen3-embedding:0.6b", "dimensions": 1024}
        });
        fs::write(&current, saved.to_string()).unwrap();
        check(
            "missing manifest",
            "docs/wiki",
            &[],
            "",
            "incomplete",
            None,
            (1, &head),
        );
        fs::write(generation.join("manifest.json"), b"{}").unwrap();
        let ready = check(
            "legacy current",
            "docs/wiki",
            &["unused/**"],
            "",
            "ready",
            None,
            (1, &head),
        );
        assert_eq!(
            ready["model"],
            json!({"name": "old model", "dimensions": 1024})
        );
        check(
            "model changed",
            "docs/wiki",
            &[],
            "bge-m3",
            "stale",
            None,
            (1, &head),
        );
        check(
            "source unavailable",
            "docs/missing",
            &[],
            "",
            "stale",
            Some("OAH_WIKI_INDEX_NO_NOTES"),
            (0, ""),
        );
        let mut changed_dimensions = saved.clone();
        changed_dimensions["model"]["dimensions"] = json!(768);
        fs::write(&current, changed_dimensions.to_string()).unwrap();
        assert_eq!(
            check(
                "stored dimensions",
                "docs/wiki",
                &[],
                "",
                "ready",
                None,
                (1, &head)
            )["model"]["dimensions"],
            768
        );
        fs::write(&current, b"{").unwrap();
        check(
            "malformed current",
            "docs/wiki",
            &[],
            "",
            "incomplete",
            None,
            (1, &head),
        );
        fs::write(&current, saved.to_string()).unwrap();
        fs::write(tree.join("docs/wiki/one.md"), "# Revised\n").unwrap();
        check(
            "uncommitted text",
            "docs/wiki",
            &[],
            "",
            "ready",
            None,
            (1, &head),
        );
        git(&tree, &["commit", "-qam", "revise"]);
        let head = git(&tree, &["rev-parse", "HEAD"]);
        check(
            "committed text",
            "docs/wiki",
            &[],
            "",
            "stale",
            None,
            (1, &head),
        );

        let blob = git(&tree, &["rev-parse", "HEAD:docs/wiki/one.md"]);
        git(
            &tree,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                "100644",
                &blob,
                "docs/ /other.md",
            ],
        );
        git(&tree, &["commit", "-qm", "folder with trailing space"]);
        let head = git(&tree, &["rev-parse", "HEAD"]);
        check(
            "raw folder changed",
            "docs/ ",
            &[],
            "",
            "stale",
            None,
            (1, &head),
        );
    }

    let tree = tree.clone();
    *before_return.lock().unwrap() = Some(Box::new(move || {
        shell.call(|ctx| app::project_open(ctx, &tree)).unwrap();
    }));
    let changed = run();
    assert_eq!(changed["event"], "failed", "{changed}");
    assert_eq!(changed["data"]["code"], "OAH_PROJECT_CHANGED");
}
