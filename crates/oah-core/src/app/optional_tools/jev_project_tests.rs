use super::*;
use crate::app::{Session, project_open};
use crate::net::RecordingTransport;
use crate::paths::canonical_folder;
use crate::tasks::NoProgress;
use serde_json::{Value, json, to_value};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

const RELEASE: &str = "a02ace8a61a86562eced2d32a093739584f47150";

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    device: PathBuf,
    oracle_device: PathBuf,
    session: Session,
    cancel: CancelToken,
    transport: Arc<RecordingTransport>,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical_folder(temp.path()).unwrap();
        let home = root.join("home");
        fs::create_dir(&home).unwrap();
        let device = root.join("device");
        let transport = Arc::new(RecordingTransport::new());
        let env = Env::new(&root)
            .unwrap()
            .with("PATH", std::env::var_os("PATH").unwrap())
            .with("HOME", &home)
            .with("USERPROFILE", &home)
            .with("OAH_HOME", &device);
        #[cfg(windows)]
        let env = env.with("SystemRoot", std::env::var_os("SystemRoot").unwrap());
        Self {
            _temp: temp,
            oracle_device: root.join("oracle-device"),
            root,
            home,
            device,
            session: Session::with_transport(env, transport.clone()),
            cancel: CancelToken::new(),
            transport,
        }
    }

    fn ctx(&self) -> Ctx<'_> {
        self.session.ctx(&self.cancel, &NoProgress)
    }

    fn select(&self, path: &Path) -> String {
        project_open(&self.ctx(), path).unwrap().id
    }

    fn folder(&self, name: &str) -> PathBuf {
        let folder = self.root.join(name);
        fs::create_dir(&folder).unwrap();
        folder
    }

    fn git(&self, path: &Path, args: &[&str]) {
        let env = self.session.env();
        let git = crate::paths::find_git(env).unwrap();
        let output = Command::new(git)
            .current_dir(path)
            .env_clear()
            .envs(env.vars())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TEMPLATE_DIR", self.root.join("empty-template"))
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn worktrees(&self) -> (PathBuf, PathBuf) {
        let repo = self.folder("repo");
        let linked = self.root.join("linked");
        self.git(&repo, &["init", "-q"]);
        self.git(
            &repo,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "fixture",
                "--allow-empty",
            ],
        );
        self.git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                linked.to_str().unwrap(),
            ],
        );
        (repo, linked)
    }

    fn invoke(
        &self,
        id: &str,
        req: Value,
        available: impl FnOnce() -> bool,
    ) -> Result<Value, Error> {
        project_jev_action_with(
            &self.ctx(),
            WorkflowProjectReq {
                project_id: id.into(),
                input: serde_json::from_value(req).unwrap(),
            },
            available,
        )
        .map(|reply| to_value(reply).unwrap())
    }

    fn call(&self, id: &str, req: Value) -> Value {
        self.invoke(id, req, no_key).unwrap()
    }

    fn drop_checks(&self) {
        assert!(self.transport.requests().is_empty());
        assert_eq!(fs::read_dir(&self.home).unwrap().count(), 0);
    }
}

fn no_key() -> bool {
    panic!("the project action must not check device key availability in this state")
}

fn config(root: &Path, text: &str) {
    fs::create_dir_all(root.join(".oah")).unwrap();
    fs::write(root.join(".oah/config.toml"), text).unwrap();
}

fn action(kind: &str) -> Value {
    json!({"kind":kind})
}

fn enable(preview: &Value) -> Value {
    json!({"kind":"enable", "token":preview["token"]})
}

#[test]
fn native_jev_project_selects_explicitly_and_checks_cancellation() {
    let fixture = Fixture::new();
    let first = fixture.folder("first");
    let second = fixture.folder("second");
    let missing = fixture.invoke("none", action("status"), no_key);
    assert!(matches!(
        missing,
        Err(Error::Workflow(WorkflowError::NoProject))
    ));
    let id = fixture.select(&first);
    let preview = fixture.call(&id, action("prepare"));
    assert_eq!(preview["status"], "ready");
    let other = fixture.select(&second);
    let switched = fixture.invoke(&id, enable(&preview), no_key);
    assert!(matches!(
        switched,
        Err(Error::Workflow(WorkflowError::ProjectChanged))
    ));
    assert_eq!(
        fixture.call(&other, enable(&preview))["status"],
        "preview-changed"
    );
    assert!(!fixture.device.exists());
    fixture.cancel.cancel();
    for input in [
        action("status"),
        action("prepare"),
        enable(&preview),
        action("disable"),
    ] {
        assert!(
            fixture
                .invoke(&other, input, no_key)
                .is_err_and(|error| error.is_cancelled())
        );
    }
    assert!(!fixture.device.exists());
    fixture.drop_checks();
}

#[test]
fn native_jev_project_checks_the_selection_again_after_local_status() {
    let fixture = Fixture::new();
    let first = fixture.folder("first");
    let second = fixture.folder("second");
    let id = fixture.select(&first);
    let preview = fixture.call(&id, action("prepare"));
    assert_eq!(fixture.call(&id, enable(&preview))["status"], "enabled");
    device_without_runner(&fixture, JevInput::AutoEnable);
    let saved = snapshot(&fixture.device);
    let switched = fixture.invoke(&id, action("status"), || {
        fixture.select(&second);
        true
    });
    assert!(matches!(
        switched,
        Err(Error::Workflow(WorkflowError::ProjectChanged))
    ));
    let same = fixture.select(&first);
    assert!(
        fixture
            .invoke(&same, action("status"), || {
                fixture.cancel.cancel();
                true
            })
            .is_err_and(|error| error.is_cancelled())
    );
    assert_eq!(snapshot(&fixture.device), saved);
    fixture.drop_checks();
}

#[test]
fn native_jev_project_refuses_device_state_inside_the_project() {
    let fixture = Fixture::new();
    let root = fixture.folder("project");
    let ctx = fixture.ctx();
    let id = fixture.select(&root);
    let preview = fixture.call(&id, action("prepare"));
    let device = root.join("local-device");
    let session = Session::new(ctx.env.clone().with("OAH_HOME", &device));
    let ctx = session.ctx(&fixture.cancel, &NoProgress);
    let id = project_open(&ctx, &root).unwrap().id;
    let invoke = |input| {
        let request = WorkflowProjectReq {
            project_id: id.clone(),
            input: serde_json::from_value(input).unwrap(),
        };
        to_value(project_jev_action_with(&ctx, request, no_key).unwrap()).unwrap()
    };
    assert_eq!(invoke(action("status"))["consent"], "device-state");
    for req in [action("prepare"), enable(&preview), action("disable")] {
        assert_eq!(invoke(req)["status"], "device-state");
    }
    assert!(!device.exists());
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    fixture.drop_checks();
}

#[test]
fn native_jev_project_shares_approval_between_git_worktrees() {
    let fixture = Fixture::new();
    let (repo, linked) = fixture.worktrees();
    let repo_id = fixture.select(&repo);
    let first = fixture.call(&repo_id, action("prepare"));
    let linked_id = fixture.select(&linked);
    let second = fixture.call(&linked_id, action("prepare"));
    assert_ne!(repo_id, linked_id);
    assert_eq!(first["token"], second["token"]);
    assert_eq!(
        fixture.call(&linked_id, enable(&first))["status"],
        "enabled"
    );
    fixture.select(&repo);
    assert_eq!(
        fixture.call(&repo_id, action("status"))["consent"],
        "enabled"
    );
    fixture.drop_checks();
}

fn device_without_runner(fixture: &Fixture, action: JevInput) {
    let result = device_jev_action_with(
        &fixture.ctx(),
        &action,
        || panic!("resolved a runner"),
        |_, _, _| panic!("looked up a key"),
    );
    assert!(result.unwrap().result.ok);
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
    fn visit(base: &Path, folder: &Path, entries: &mut BTreeMap<PathBuf, (u32, Vec<u8>)>) {
        if !folder.exists() {
            return;
        }
        for entry in fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            let file = entry.path();
            let meta = entry.metadata().unwrap();
            #[cfg(unix)]
            let mode = {
                use std::os::unix::fs::PermissionsExt;
                meta.permissions().mode() & 0o777
            };
            #[cfg(not(unix))]
            let mode = 0;
            let data = if meta.is_dir() {
                visit(base, &file, entries);
                Vec::new()
            } else {
                fs::read(&file).unwrap()
            };
            entries.insert(file.strip_prefix(base).unwrap().into(), (mode, data));
        }
    }
    let mut entries = BTreeMap::new();
    visit(root, root, &mut entries);
    entries
}

fn normalized_device(root: &Path) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
    let mut entries = snapshot(root);
    for (path, (_, bytes)) in &mut entries {
        if path
            .parent()
            .is_some_and(|parent| parent.ends_with("projects"))
        {
            let record: Value = serde_json::from_slice(bytes).unwrap();
            let updated = record["updated"].as_str().unwrap_or("");
            if !updated.is_empty() {
                let stamp = regex::Regex::new(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$").unwrap();
                assert!(stamp.is_match(updated));
                *bytes = std::str::from_utf8(bytes)
                    .unwrap()
                    .replace(updated, "<timestamp>")
                    .into_bytes();
            }
        }
    }
    entries
}

fn python(fixture: &Fixture) -> Command {
    let mut command = Command::new("python3");
    command
        .env_clear()
        .envs(fixture.session.env().vars())
        .env("OAH_HOME", &fixture.oracle_device)
        .current_dir(&fixture.root)
        .args(["-I", "-S", "-B"]);
    command
}

fn unpack_release(fixture: &Fixture) -> PathBuf {
    let extract = fixture.folder("release");
    let archive = Command::new("git")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .env_clear()
        .envs(fixture.session.env().vars())
        .args(["archive", RELEASE, "src/oah"])
        .output()
        .unwrap();
    assert!(
        archive.status.success(),
        "{}",
        String::from_utf8_lossy(&archive.stderr)
    );
    let mut child = python(fixture).arg("-c")
        .arg("import sys, tarfile; tarfile.open(fileobj=sys.stdin.buffer, mode='r|').extractall(sys.argv[1], filter='data')")
        .arg(&extract).stdin(Stdio::piped()).spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&archive.stdout)
        .unwrap();
    assert!(child.wait().unwrap().success());
    extract.join("src")
}

fn oracle(fixture: &Fixture, source: &Path, root: &Path, req: &Value, available: bool) -> Value {
    let result = python(fixture)
        .arg("-c")
        .arg(include_str!("jev_project_oracle.py"))
        .arg(source)
        .arg(root)
        .arg(req.to_string())
        .arg(if available { "present" } else { "missing" })
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
#[ignore = "requires Python and the pinned release object in the local Git repository"]
fn native_jev_project_matches_pinned_release() {
    let fixture = Fixture::new();
    let source = unpack_release(&fixture);
    let plain = fixture.folder("plain");
    let (repo, linked) = fixture.worktrees();
    let plain_id = fixture.select(&plain);
    let ipc = |root: &Path, id: &str, req: Value, available| {
        let before = snapshot(root);
        let device_before = snapshot(&fixture.device);
        let oracle_before = snapshot(&fixture.oracle_device);
        let expected = oracle(&fixture, &source, root, &req, available);
        let key_reads = Cell::new(0);
        let actual = fixture
            .invoke(id, req.clone(), || {
                key_reads.set(key_reads.get() + 1);
                available
            })
            .unwrap();
        let expected_reads = expected["key_reads"].as_u64().unwrap();
        assert_eq!(key_reads.get(), expected_reads, "{req}");
        let mut reply = expected["reply"].clone();
        reply["action"] = req["kind"].clone();
        reply["project_id"] = json!(id);
        assert_eq!(actual, reply, "{} {req}", root.display());
        assert_eq!(snapshot(root), before, "project files changed during {req}");
        if !matches!(req["kind"].as_str().unwrap(), "enable" | "disable") || actual["ok"] == false {
            assert_eq!(snapshot(&fixture.device), device_before, "{req}");
            assert_eq!(snapshot(&fixture.oracle_device), oracle_before, "{req}");
        }
        assert_eq!(
            normalized_device(&fixture.device),
            normalized_device(&fixture.oracle_device),
            "{req}"
        );
        actual
    };
    let compare = |req, available| ipc(&plain, &plain_id, req, available);
    compare(action("status"), false);
    compare(action("prepare"), false);
    compare(json!({"kind":"enable", "token":"wrong"}), false);
    assert!(!fixture.device.exists());
    assert!(!fixture.oracle_device.exists());
    let selection = json!({"kind":"prepare", "scopes":["model", "skills", "impact", "difficulty"]});
    let preview = compare(selection.clone(), false);
    config(&plain, "[rerank.typesafe]\nmodel = 'jev-한😀'\n");
    compare(enable(&preview), false);
    let unicode = compare(selection, false);
    compare(enable(&unicode), false);
    compare(action("status"), true);
    oracle(&fixture, &source, &plain, &action("auto-enable"), false);
    device_without_runner(&fixture, JevInput::AutoEnable);
    compare(action("status"), false);
    compare(action("status"), true);
    config(
        &plain,
        "[rerank.typesafe]\nmodel = 'jev-한😀'\n[impact]\nrerank = false\n",
    );
    compare(action("status"), true);
    config(
        &plain,
        "[rerank]\nenabled = false\n[rerank.typesafe]\nmodel = 'jev-한😀'\n",
    );
    compare(action("status"), true);
    config(
        &plain,
        "[rerank]\nprovider = 'custom'\n[rerank.typesafe]\nmodel = 'jev-한😀'\n",
    );
    compare(action("status"), true);
    config(&plain, "[rerank.typesafe]\nmodel = 'changed'\n");
    compare(action("status"), true);
    compare(enable(&unicode), true);
    config(
        &plain,
        "[rerank.typesafe]\nurl = 'https://example.invalid/v1'\nkey_name = 'ALTERNATE_KEY'\n",
    );
    compare(action("status"), true);
    compare(action("prepare"), true);
    compare(enable(&unicode), true);
    config(
        &plain,
        "[rerank.typesafe]\nurl = 'https://example.invalid/v1?private=1'\nkey_name = 'ALTERNATE_KEY'\n",
    );
    compare(action("status"), true);
    config(&plain, "[rerank]\nunlisted = true\n");
    compare(action("status"), true);
    compare(action("prepare"), true);
    compare(action("disable"), false);
    config(&plain, "");
    compare(action("status"), true);

    let repo_id = fixture.select(&repo);
    let git_preview = ipc(&repo, &repo_id, action("prepare"), false);
    let linked_id = fixture.select(&linked);
    assert_ne!(repo_id, linked_id);
    config(&linked, "[rerank.typesafe]\nmodel = 'other-worktree'\n");
    ipc(&linked, &linked_id, enable(&git_preview), false);
    config(&linked, "");
    let linked_preview = ipc(&linked, &linked_id, action("prepare"), false);
    assert_eq!(linked_preview["token"], git_preview["token"]);
    ipc(&linked, &linked_id, enable(&git_preview), false);
    let repo_id = fixture.select(&repo);
    ipc(&repo, &repo_id, action("status"), true);
    let install_legacy = |home: &Path| {
        let path = home.join("state/jev/projects");
        let record = fs::read_dir(&path)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|file| {
                let value: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
                value["project"]["kind"] == "git"
            })
            .unwrap();
        let value: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        let legacy = format!(
            r#"{{"schema":1,"state":"enabled","project":{},"destination":{},"scopes":{{"skills":"{stale}","impact":{impact}}},"retained":true}}"#,
            value["project"],
            value["destination"],
            stale = "0".repeat(64),
            impact = value["scopes"]["impact"]
        );
        fs::write(record, legacy).unwrap();
    };
    install_legacy(&fixture.device);
    install_legacy(&fixture.oracle_device);
    ipc(&repo, &repo_id, action("status"), true);
    oracle(&fixture, &source, &repo, &action("auto-disable"), false);
    device_without_runner(&fixture, JevInput::AutoDisable);
    ipc(&repo, &repo_id, action("status"), true);
    fixture.drop_checks();
}
