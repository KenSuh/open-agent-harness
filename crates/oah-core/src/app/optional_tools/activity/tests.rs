use super::*;
use crate::app::{Session, project_activity, project_open};
use crate::dto::{ActivityInput, WorkflowProjectReq};
use crate::fsx::Fingerprint;
use crate::net::RecordingTransport;
use crate::paths::{Env, canonical_folder, find_git};
use crate::tasks::{CancelToken, NoProgress};
use serde_json::{Value, json};
use std::fs;
use std::process::Command;
use std::sync::Arc;

const RELEASE_LEDGER: &str = ".oah/tasks/desk/GATES.md";
const CHECK: &str = "- [ ] G1: Verify fixture\n  CHECK: must-not-run\n  EXPECT: correct\n";
const PAST: &str = "2000-01-01T00:00:00Z";
const FUTURE: &str = "2099-01-01T00:00:00Z";

struct Fixture {
    _temp: tempfile::TempDir,
    top: PathBuf,
    root: PathBuf,
    state: PathBuf,
    session: Session,
    cancel: CancelToken,
    transport: Arc<RecordingTransport>,
}

impl Fixture {
    fn new() -> Self {
        Self::with_override(None)
    }

    fn with_override(override_path: Option<&str>) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let top = canonical_folder(temp.path()).unwrap();
        let home = top.join("home");
        let root = top.join("repo with spaces");
        fs::create_dir(&home).unwrap();
        fs::create_dir(&root).unwrap();
        let env = Env::new(&top)
            .unwrap()
            .with("PATH", std::env::var_os("PATH").unwrap())
            .with("HOME", &home)
            .with("USERPROFILE", &home)
            .with("OAH_HOME", top.join("unused-device"))
            .with("GIT_CONFIG_NOSYSTEM", "1");
        #[cfg(windows)]
        let env = env.with("SystemRoot", std::env::var_os("SystemRoot").unwrap());
        let env = match override_path {
            Some("absolute") => env.with("OAH_STATE_DIR", top.join("explicit-state")),
            Some(value) => env.with("OAH_STATE_DIR", value),
            None => env,
        };
        let transport = Arc::new(RecordingTransport::new());
        let fixture = Self {
            _temp: temp,
            state: if override_path == Some("absolute") {
                top.join("explicit-state")
            } else {
                root.join(".git/oah")
            },
            root,
            top,
            session: Session::with_transport(env, transport.clone()),
            cancel: CancelToken::new(),
            transport,
        };
        fixture.git(&["init", "-q"]);
        fixture.git(&[
            "-c",
            "user.name=Synthetic",
            "-c",
            "user.email=synthetic@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "seed",
        ]);
        fixture
    }

    fn git(&self, args: &[&str]) {
        let env = self.session.env();
        let output = Command::new(find_git(env).unwrap())
            .current_dir(&self.root)
            .env_clear()
            .envs(env.vars())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TEMPLATE_DIR", self.top.join("no-template"))
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn select(&self, path: &Path) -> String {
        project_open(&self.session.ctx(&self.cancel, &NoProgress), path)
            .unwrap()
            .id
    }

    fn read(&self, id: &str) -> Result<Value, Error> {
        self.activity(id, ActivityInput::Snapshot)
    }

    fn activity(&self, id: &str, input: ActivityInput) -> Result<Value, Error> {
        project_activity(
            &self.session.ctx(&self.cancel, &NoProgress),
            WorkflowProjectReq {
                project_id: id.to_owned(),
                input,
            },
        )
        .map(|result| serde_json::to_value(result).unwrap())
    }

    fn leases(&self, records: Vec<Value>) {
        write(
            &self.state.join("leases.json"),
            json!({"version": 1, "leases": records}).to_string(),
        );
    }

    fn assert_isolated(&self, before: &[(PathBuf, Vec<u8>)]) {
        assert_eq!(inventory(&self.top), before);
        assert!(self.transport.requests().is_empty());
        assert!(!self.top.join("unused-device").exists());
        assert!(
            fs::read_dir(self.top.join("home"))
                .unwrap()
                .next()
                .is_none()
        );
    }
}

#[test]
fn desktop_activity_impact_validates_identity_and_cancellation_without_runner() {
    let fixture = Fixture::new();
    let selected = fixture.select(&fixture.root);
    let impact = |session_id: &str| ActivityInput::Impact {
        session_id: session_id.into(),
        secondary: true,
    };
    let before = inventory(&fixture.top);
    let missing = fixture
        .activity(&selected, impact("missing-session"))
        .unwrap();
    assert_eq!(missing["reason"], "session-missing");
    assert_eq!(
        fixture
            .activity(&selected, impact("invalid/request"))
            .unwrap_err()
            .code(),
        "OAH_PROJECT_TOOLS_REQUEST"
    );
    assert_eq!(
        fixture
            .activity("old-project", impact("missing-session"))
            .unwrap_err()
            .code(),
        "OAH_PROJECT_CHANGED"
    );
    fixture.cancel.cancel();
    assert_eq!(
        fixture
            .activity(&selected, impact("missing-session"))
            .unwrap_err()
            .code(),
        "OAH_TASK_CANCELLED"
    );
    fixture.assert_isolated(&before);
}

fn inventory(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(root).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            paths.push((entry.path(), Vec::new()));
            paths.extend(inventory(&entry.path()));
        } else if kind.is_file() {
            paths.push((entry.path(), fs::read(entry.path()).unwrap()));
        } else if kind.is_symlink() {
            paths.push((
                entry.path(),
                fs::read_link(entry.path())
                    .unwrap()
                    .to_string_lossy()
                    .as_bytes()
                    .to_vec(),
            ));
        }
    }
    paths.sort();
    paths
}

fn write(path: &Path, contents: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn lease(
    id: &str,
    task: &str,
    root: &Path,
    created: &str,
    expiry: &str,
    scope: Value,
    gates: Value,
) -> Value {
    json!({
        "id": id, "task": task, "agent": "codex", "note": "", "worktree": root,
        "branch": null, "created_at": created, "expires_at": expiry, "scope": scope, "gates": gates,
    })
}

fn states(report: &Value) -> Vec<(&str, Option<&str>)> {
    report["gates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["state"].as_str().unwrap(), row["session_id"].as_str()))
        .collect()
}

#[test]
fn desktop_activity_snapshot_shared_git_scope_order_and_limits() {
    let fixture = Fixture::new();
    let linked = fixture.top.join("linked worktree");
    let removed = fixture.top.join("removed worktree");
    fixture.git(&[
        "worktree",
        "add",
        "-q",
        "--detach",
        linked.to_str().unwrap(),
    ]);
    fixture.git(&[
        "worktree",
        "add",
        "-q",
        "--detach",
        removed.to_str().unwrap(),
    ]);
    write(&fixture.root.join("GATES.md"), "- [ ] G1: Main ledger\n");
    write(&linked.join(RELEASE_LEDGER), CHECK);
    let scope: Vec<_> = (0..25).map(|i| format!("src/file-{i}")).collect();
    fixture.leases(vec![
        lease(
            "stale",
            "expired",
            &linked,
            PAST,
            PAST,
            json!(["repo"]),
            json!([RELEASE_LEDGER]),
        ),
        lease(
            "missing",
            "removed",
            &removed,
            PAST,
            FUTURE,
            json!(["src"]),
            json!([]),
        ),
        lease(
            "live",
            "desk",
            &linked,
            "2001-01-01T00:00:00Z",
            FUTURE,
            json!(scope),
            json!([]),
        ),
        lease(
            "bad/id",
            "bad",
            &fixture.root,
            PAST,
            FUTURE,
            json!(["repo"]),
            json!([]),
        ),
    ]);
    fixture.git(&["worktree", "remove", removed.to_str().unwrap()]);
    let main = fixture.select(&fixture.root);
    let before = inventory(&fixture.top);
    let report = fixture.read(&main).unwrap();
    assert_eq!(report["project_id"], main);
    assert_eq!(report["state"], "ready");
    assert_eq!(report["reason"], Value::Null);
    assert_eq!(report["truncated"], true);
    assert_eq!(report["sessions"][0]["id"], "missing");
    assert_eq!(report["sessions"][0]["worktree_available"], false);
    assert_eq!(report["sessions"][0]["overlaps"], json!(["live"]));
    assert_eq!(report["sessions"][1]["id"], "live");
    assert_eq!(report["sessions"][1]["worktree_available"], true);
    assert_eq!(report["sessions"][1]["overlaps"], json!(["missing"]));
    assert_eq!(report["sessions"][1]["scope"].as_array().unwrap().len(), 24);
    assert_eq!(report["sessions"][2]["state"], "expired");
    assert_eq!(report["sessions"][2]["overlaps"], json!([]));
    assert_eq!(
        states(&report),
        [("pending", None), ("pending", Some("live"))]
    );
    fixture.assert_isolated(&before);

    let linked_id = fixture.select(&linked);
    assert_eq!(
        fixture.read(&main).unwrap_err().code(),
        "OAH_PROJECT_CHANGED"
    );
    assert_eq!(
        states(&fixture.read(&linked_id).unwrap()),
        [("pending", Some("live"))]
    );
    fixture.cancel.cancel();
    assert_eq!(
        fixture.read(&linked_id).unwrap_err().code(),
        "OAH_TASK_CANCELLED"
    );
}

#[test]
fn desktop_activity_snapshot_observes_released_records_without_guessing() {
    let fixture = Fixture::new();
    let root = &fixture.root;
    let ledger = root.join(RELEASE_LEDGER);
    let text = format!(
        "{CHECK}- [x] G2: Earlier manual verification\n  EVIDENCE: Maintainer review\n\
- [x] G3: Missing evidence\n- [ ] G4: Retired\n- [ ] G5: Landing\n\
ABANDON: G4 no longer relevant\nABANDON: G5 ci-check: \"fixture-validation\"\n"
    );
    write(&ledger, &text);
    let primary = lease(
        "assigned",
        "desk",
        root,
        PAST,
        FUTURE,
        json!(["repo"]),
        json!([]),
    );
    let secondary = lease(
        "recorded",
        "other",
        root,
        PAST,
        FUTURE,
        json!(["repo"]),
        json!([RELEASE_LEDGER]),
    );
    fixture.leases(vec![primary.clone()]);
    let id = fixture.select(root);
    assert_eq!(
        states(&fixture.read(&id).unwrap()),
        [
            ("pending", Some("assigned")),
            ("passed", None),
            ("missing-evidence", Some("assigned")),
            ("abandoned", Some("assigned")),
            ("landing", Some("assigned")),
        ]
    );
    fixture.leases(vec![primary, secondary]);
    let empty = states(&fixture.read(&id).unwrap())
        .into_iter()
        .map(|(state, _)| state.to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        empty,
        [
            "pending",
            "passed",
            "missing-evidence",
            "abandoned",
            "landing"
        ]
    );
    assert!(
        fixture.read(&id).unwrap()["gates"]
            .as_array()
            .unwrap()
            .iter()
            .all(|gate| gate["session_id"].is_null())
    );

    let root_text = root.to_str().unwrap();
    #[cfg(windows)]
    let root_text = root_text.to_lowercase();
    let tag = Fingerprint::of(format!("{root_text}\0{RELEASE_LEDGER}").as_bytes()).to_hex();
    let directory = fixture.state.join("gate-activity");
    let digest = Fingerprint::of(text.as_bytes()).to_hex();
    write(
        &directory.join(format!("{tag}.json")),
        json!({
            "ledger": digest, "session": "recorded", "actions": {"G1": "failed", "G2": "run"}
        })
        .to_string(),
    );
    write(
        &directory.join(format!("{tag}.running.json")),
        json!({
            "ledger": digest, "session": "recorded"
        })
        .to_string(),
    );
    let lock_path = directory.join(format!("{tag}.lock"));
    write(&lock_path, b"");
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock_path)
        .unwrap();
    lock.try_lock().unwrap();
    assert_eq!(
        states(&fixture.read(&id).unwrap())[..2],
        [("running", Some("recorded")), ("passed", None)]
    );
    lock.unlock().unwrap();
    drop(lock);
    let before = inventory(&fixture.top);
    assert_eq!(
        states(&fixture.read(&id).unwrap())[..2],
        [("failed", Some("recorded")), ("passed", Some("recorded"))]
    );
    fixture.assert_isolated(&before);
    write(&ledger, text.replace("EXPECT: correct", "EXPECT: changed"));
    assert_eq!(
        states(&fixture.read(&id).unwrap())[..2],
        [("pending", None), ("passed", None)]
    );
}

#[test]
fn desktop_activity_snapshot_unavailable_malformed_linked_and_response_bounds() {
    let fixture = Fixture::with_override(Some("absolute"));
    let nonrepo = fixture.top.join("plain");
    fs::create_dir(&nonrepo).unwrap();
    let id = fixture.select(&nonrepo);
    assert_eq!(fixture.read(&id).unwrap()["reason"], "not-a-repository");
    let id = fixture.select(&fixture.root);
    assert_eq!(fixture.read(&id).unwrap()["state"], "ready");
    assert!(!fixture.state.exists());
    write(&fixture.state.join("transaction.json"), b"{}");
    assert_eq!(fixture.read(&id).unwrap()["reason"], "OAH_STATE_PENDING");
    fs::remove_file(fixture.state.join("transaction.json")).unwrap();
    write(&fixture.state.join("leases.json"), b"broken");
    assert_eq!(fixture.read(&id).unwrap()["reason"], "OAH_STATE_CORRUPT");
    fs::remove_file(fixture.state.join("leases.json")).unwrap();
    let outside = fixture.top.join("outside.md");
    write(
        &outside,
        "- [x] G1: private text\n  EVIDENCE: private evidence\n",
    );
    let file = fixture.root.join("GATES.md");
    #[cfg(target_os = "macos")]
    let linked = std::os::unix::fs::symlink(&outside, &file);
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_file(&outside, &file);
    let linked = match linked {
        Ok(()) => true,
        Err(error) if cfg!(windows) && error.raw_os_error() == Some(1314) => {
            fs::hard_link(&outside, &file).unwrap();
            false
        }
        Err(error) => panic!("{error}"),
    };
    assert_eq!(states(&fixture.read(&id).unwrap()), [("unavailable", None)]);
    if linked {
        let transaction = fixture.state.join("transaction.json");
        #[cfg(target_os = "macos")]
        std::os::unix::fs::symlink(&outside, &transaction).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&outside, &transaction).unwrap();
        assert_eq!(fixture.read(&id).unwrap()["reason"], UNREADABLE);
        fs::remove_file(transaction).unwrap();
    }
    fs::remove_file(&file).unwrap();
    write(&file, b"\xff");
    assert_eq!(states(&fixture.read(&id).unwrap()), [("invalid", None)]);
    let ledger: String = (0..121)
        .map(|i| {
            format!(
                "- [x] G{i}: {}\n  EVIDENCE: {}\n",
                "가".repeat(200),
                "한".repeat(250)
            )
        })
        .collect();
    write(&file, ledger);
    fixture.leases(
        (0..25)
            .map(|i| {
                lease(
                    &format!("l{i}"),
                    &format!("task-{i}"),
                    &fixture.root,
                    PAST,
                    FUTURE,
                    json!(["src"]),
                    json!([]),
                )
            })
            .collect(),
    );
    let before = inventory(&fixture.top);
    let report = fixture.read(&id).unwrap();
    assert_eq!(report["truncated"], true);
    assert_eq!(report["sessions"].as_array().unwrap().len(), SESSION_LIMIT);
    assert!((1..GATE_LIMIT).contains(&report["gates"].as_array().unwrap().len()));
    assert!(json_bytes(&report) <= RESULT_BYTES + 128);
    fixture.assert_isolated(&before);

    let relative = Fixture::with_override(Some("relative"));
    assert_eq!(
        relative.read(&relative.select(&relative.root)).unwrap()["reason"],
        UNSAFE_STORE
    );
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn desktop_impact_refresh_also_refreshes_linked_active_lease_worktrees() {
    use crate::app::impact_map::run_impact_map;
    use crate::dto::{ImpactMapAction, ImpactMapRunReq, WorkflowProjectReq};

    let fixture = Fixture::new();
    let linked = fixture.top.join("linked-wt");
    fixture.git(&[
        "worktree",
        "add",
        "-b",
        "feat/linked-impact",
        linked.to_str().unwrap(),
    ]);
    let linked = canonical_folder(&linked).unwrap();
    write(
        &linked.join("src/app.ts"),
        "export const hello = 'world';\n",
    );
    fixture.leases(vec![lease(
        "lease-linked",
        "linked-task",
        &linked,
        PAST,
        FUTURE,
        json!(["src"]),
        json!([]),
    )]);

    let main_id = fixture.select(&fixture.root);
    let ctx = fixture.session.ctx(&fixture.cancel, &NoProgress);
    let reply = run_impact_map(
        &ctx,
        WorkflowProjectReq {
            project_id: main_id.clone(),
            input: ImpactMapRunReq {
                action: ImpactMapAction::Refresh,
            },
        },
    )
    .unwrap();
    assert!(
        reply.refusal.is_none(),
        "main refresh should succeed: {reply:?}"
    );

    let impact = fixture
        .activity(
            &main_id,
            ActivityInput::Impact {
                session_id: "lease-linked".into(),
                secondary: true,
            },
        )
        .unwrap();
    assert_eq!(
        impact["state"], "ready",
        "linked active lease worktree map must be fresh right after main Impact Map refresh: {impact}"
    );
}

#[test]
fn desktop_project_release_lease_pins_project_and_session_id() {
    use crate::app::project_release_lease;

    let fixture = Fixture::new();
    fixture.leases(vec![lease(
        "expired-id-1",
        "expired-task",
        &fixture.root,
        PAST,
        PAST,
        json!(["src"]),
        json!([]),
    )]);
    let main_id = fixture.select(&fixture.root);
    let ctx = fixture.session.ctx(&fixture.cancel, &NoProgress);

    // Wrong project ID is refused.
    assert!(project_release_lease(&ctx, "wrong-project", "expired-id-1", "expired-task").is_err());
    // Wrong session ID is refused without releasing the lease.
    assert!(project_release_lease(&ctx, &main_id, "other-id", "expired-task").is_err());

    // Exact pinned session ID releases cleanly.
    let root = project_release_lease(&ctx, &main_id, "expired-id-1", "expired-task").unwrap();
    assert_eq!(root, fixture.root);

    let after = fixture.read(&main_id).unwrap();
    assert!(
        after["sessions"].as_array().unwrap().is_empty(),
        "released expired lease should no longer appear in activity snapshot: {after}"
    );
}
