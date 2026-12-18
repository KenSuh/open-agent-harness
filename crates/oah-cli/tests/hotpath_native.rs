use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::Value;
#[cfg(any(target_os = "macos", windows))]
use serde_json::json;

fn private_tempdir() -> tempfile::TempDir {
    if cfg!(windows) {
        let base =
            PathBuf::from(std::env::var_os("USERPROFILE").expect("USERPROFILE is set on Windows"));
        tempfile::tempdir_in(base).unwrap()
    } else {
        tempfile::tempdir().unwrap()
    }
}

fn fixture_root(dir: &tempfile::TempDir) -> PathBuf {
    if cfg!(windows) {
        dir.path().to_path_buf()
    } else {
        dir.path().canonicalize().unwrap()
    }
}

fn command(program: &str, home: &Path, cwd: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear().current_dir(cwd);
    for key in ["PATH", "SYSTEMROOT", "WINDIR"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd.env("HOME", home)
        .env("USERPROFILE", home)
        .env("OAH_HOME", home.join(".oah"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join("absent-git-config"));
    cmd
}

fn init_repo(home: &Path, repo: &Path) {
    fs::create_dir_all(home).unwrap();
    fs::create_dir_all(repo).unwrap();
    for args in [
        &["init", "-q"][..],
        &["config", "user.name", "Test"],
        &["config", "user.email", "test@example.com"],
    ] {
        let out = command("git", home, repo).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    }
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(repo.join("README.md"), "# Sample\n").unwrap();
    fs::write(repo.join("src/main.txt"), "initial\n").unwrap();
    for args in [&["add", "."][..], &["commit", "-qm", "initial"]] {
        let out = command("git", home, repo).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    }
}

#[test]
fn finish_hotpath_runs_natively_and_bypasses_source_compat() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let home = root.join("home");
    let repo = root.join("work");
    init_repo(&home, &repo);

    let oah = |args: &[&str], with_compat: bool| {
        let mut cmd = command(env!("CARGO_BIN_EXE_oah"), &home, &repo);
        // Keep this non-supervisor hotpath unit test from leaving a background daemon in its temp OAH_HOME.
        cmd.env("OAH_NO_SUPERVISOR", "1");
        if with_compat {
            cmd.env("OPEN_AGENT_HARNESS_PYTHON", "must-not-be-called");
        }
        cmd.args(args).output().unwrap()
    };

    let started = oah(
        &[
            "start", "--task", "t1", "--agent", "codex", "--scope", "src",
        ],
        true,
    );
    assert!(started.status.success(), "{started:?}");

    fs::write(repo.join("src/main.txt"), "updated\n").unwrap();

    let finished = oah(
        &[
            "finish",
            "--task",
            "t1",
            "--agent",
            "codex",
            "--summary",
            "native finish",
        ],
        true,
    );
    assert!(finished.status.success(), "{finished:?}");
    let stdout = String::from_utf8(finished.stdout).unwrap();
    assert!(
        stdout.contains("OAH_LEASE_FINISHED task=t1 agent=codex changed=1 gates=none"),
        "{stdout}"
    );
    assert!(finished.stderr.is_empty());

    let missing = oah(
        &[
            "finish",
            "--task",
            "missing",
            "--agent",
            "codex",
            "--summary",
            "none",
        ],
        true,
    );
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
    assert!(
        String::from_utf8(missing.stderr)
            .unwrap()
            .contains("OAH_LEASE_NOT_FOUND")
    );

    // Malformed Design transport history refuses natively with EXIT_REFUSED (1)
    // regardless of OPEN_AGENT_HARNESS_PYTHON.
    let started_t2 = oah(
        &[
            "start", "--task", "t2", "--agent", "codex", "--scope", "src",
        ],
        true,
    );
    assert!(started_t2.status.success(), "{started_t2:?}");
    let events_path = repo.join(".git/oah/events.jsonl");
    let mut events = fs::read_to_string(&events_path).unwrap();
    events.push_str("{\"event\":\"design_transport_origin\",\"task\":\"t2\"}\n");
    fs::write(&events_path, events).unwrap();

    let native_refusal = oah(
        &[
            "finish",
            "--task",
            "t2",
            "--agent",
            "codex",
            "--summary",
            "transport",
        ],
        false,
    );
    assert_eq!(native_refusal.status.code(), Some(1), "{native_refusal:?}");
    assert!(
        String::from_utf8(native_refusal.stderr)
            .unwrap()
            .contains("OAH_DESIGN_TRANSPORT_HISTORY_UNKNOWN")
    );

    let with_env = oah(
        &[
            "finish",
            "--task",
            "t2",
            "--agent",
            "codex",
            "--summary",
            "transport",
        ],
        true,
    );
    assert_eq!(with_env.status.code(), Some(1), "{with_env:?}");
    assert!(
        String::from_utf8(with_env.stderr)
            .unwrap()
            .contains("OAH_DESIGN_TRANSPORT_HISTORY_UNKNOWN")
    );
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
#[test]
fn impact_hotpath_runs_natively_and_bypasses_source_compat() {
    let fixture = private_tempdir();
    let root = fixture_root(&fixture);
    let home = root.join("home");
    let repo = root.join("work");
    init_repo(&home, &repo);

    let oah = |args: &[&str]| {
        command(env!("CARGO_BIN_EXE_oah"), &home, &repo)
            .env("OPEN_AGENT_HARNESS_PYTHON", "must-not-be-called")
            .args(args)
            .output()
            .unwrap()
    };

    let status = oah(&["impact", "status", "--json"]);
    assert!(status.status.success(), "{status:?}");
    let parsed: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(parsed.is_object(), "{parsed:?}");

    let build = oah(&["impact", "build"]);
    assert!(build.status.success(), "{build:?}");

    let query = oah(&["impact", "README.md", "--offline"]);
    assert!(query.status.success(), "{query:?}");
}

#[test]
fn design_task_hotpath_runs_natively_and_bypasses_source_compat() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let home = root.join("home");
    let repo = root.join("work");
    init_repo(&home, &repo);

    let oah = |args: &[&str]| {
        command(env!("CARGO_BIN_EXE_oah"), &home, &repo)
            .env("OPEN_AGENT_HARNESS_PYTHON", "must-not-be-called")
            .args(args)
            .output()
            .unwrap()
    };

    let history = oah(&["design", "task", "t1", "--gate-history"]);
    assert!(history.status.success(), "{history:?}");
    assert!(
        String::from_utf8(history.stdout)
            .unwrap()
            .contains("page=live entries=0")
    );

    let run = oah(&["design", "task", "t1", "--run", "r1"]);
    assert!(run.status.success(), "{run:?}");

    #[cfg(any(target_os = "macos", windows))]
    {
        use oah_core::fsx::Fingerprint;

        let payload = b"native design blob\n";
        let blob_id = Fingerprint::of(payload).to_hex();
        let plan = json!({
            "target_identity": {
                "run": "r1",
                "task_identity": { "task_id": "t1" }
            },
            "files": [{
                "id": blob_id,
                "bytes": payload.len(),
                "sha256": format!("sha256:{blob_id}")
            }]
        });
        let plan_bytes = serde_json::to_vec(&plan).unwrap();
        let manifest_id = Fingerprint::of(&plan_bytes).to_hex();
        let folder = repo.join(".oah-design-data").join(&manifest_id);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(&manifest_id), &plan_bytes).unwrap();
        fs::write(folder.join(&blob_id), payload).unwrap();

        let blob = oah(&[
            "design",
            "task",
            "t1",
            "--run",
            "r1",
            "--evidence-plan",
            &manifest_id,
            "--blob",
            &blob_id,
        ]);
        assert!(blob.status.success(), "{blob:?}");
        let chunk: Value = serde_json::from_slice(&blob.stdout).unwrap();
        assert_eq!(chunk["version"], 1);
        assert_eq!(chunk["encoding"], "utf-8");
        assert_eq!(chunk["data"], "native design blob\n");
    }
}

fn output_with_timeout(mut cmd: Command, timeout: Duration, label: &str) -> Output {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(cmd.output());
    });
    rx.recv_timeout(timeout)
        .unwrap_or_else(|_| {
            panic!(
                "{label} did not finish within {}s (possible inherited stdio pipe hang from background Supervisor daemon)",
                timeout.as_secs()
            )
        })
        .expect("spawn oah")
}

#[test]
fn start_and_finish_with_auto_supervisor_return_promptly_over_piped_output() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let home = root.join("home");
    let repo = root.join("work");
    init_repo(&home, &repo);

    struct StopDaemonGuard {
        home: PathBuf,
        repo: PathBuf,
    }
    impl Drop for StopDaemonGuard {
        fn drop(&mut self) {
            let mut stop = command(env!("CARGO_BIN_EXE_oah"), &self.home, &self.repo);
            stop.args(["supervisor", "stop", "--force", "--json"]);
            let _ = stop.output();
            // Wait briefly for the daemon to release daemon.lock before TempDir drops (important on Windows).
            let lock_path = self
                .home
                .join(".oah")
                .join("supervisor")
                .join("daemon.lock");
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while lock_path.exists() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
    let _guard = StopDaemonGuard {
        home: home.clone(),
        repo: repo.clone(),
    };

    let run_oah = |args: &[&str], label: &str| {
        let mut cmd = command(env!("CARGO_BIN_EXE_oah"), &home, &repo);
        cmd.args(args);
        output_with_timeout(cmd, Duration::from_secs(15), label)
    };

    let started = run_oah(
        &[
            "start", "--task", "t-sup", "--agent", "codex", "--scope", "src",
        ],
        "oah start with auto-supervisor",
    );
    assert!(started.status.success(), "{started:?}");

    let status = run_oah(&["supervisor", "status", "--json"], "oah supervisor status");
    assert!(status.status.success(), "{status:?}");
    let parsed: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(
        parsed["running"], true,
        "expected auto-started Supervisor daemon to be running: {parsed}"
    );

    fs::write(repo.join("src/main.txt"), "updated-with-supervisor\n").unwrap();

    let finished = run_oah(
        &[
            "finish",
            "--task",
            "t-sup",
            "--agent",
            "codex",
            "--summary",
            "auto-supervisor finish",
        ],
        "oah finish with auto-supervisor",
    );
    assert!(finished.status.success(), "{finished:?}");
    let stdout = String::from_utf8(finished.stdout).unwrap();
    assert!(
        stdout.contains("OAH_LEASE_FINISHED task=t-sup agent=codex changed=1 gates=none"),
        "{stdout}"
    );
    assert!(finished.stderr.is_empty());
}
