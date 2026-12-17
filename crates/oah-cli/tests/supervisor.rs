// `oah supervisor` CLI 통합 시험: start·status·events·inspect·stop, 병렬 시작 단일 PID 수렴,
// `--no-supervisor` / `OAH_NO_SUPERVISOR=1` 비활성화, `--idle-timeout` 자동 종료를 실제 바이너리로 검증한다.

use serde_json::Value;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

fn oah_in(dir: &Path, oah_home: &Path, args: &[impl AsRef<OsStr>]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_oah"))
        .current_dir(dir)
        .env_remove("OPEN_AGENT_HARNESS_PYTHON")
        .env_remove("_OAH_PYTHON_HANDOFF")
        .env_remove("OAH_NO_SUPERVISOR")
        .env_remove("OAH_SUPERVISOR")
        .env("HOME", dir)
        .env("OAH_HOME", oah_home)
        .args(args)
        .output()
        .expect("run oah")
}

#[test]
fn supervisor_cli_lifecycle_status_events_inspect_and_stop() {
    let dir = tempfile::tempdir().unwrap();
    let oah_home = dir.path().join("oah-home");
    std::fs::create_dir_all(&oah_home).unwrap();

    // Initially stopped.
    let out = oah_in(
        dir.path(),
        &oah_home,
        &["supervisor", "status", "--isolated", "--json"],
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["running"], false);

    // Start detached daemon.
    let out = oah_in(
        dir.path(),
        &oah_home,
        &[
            "supervisor",
            "start",
            "--isolated",
            "--idle-timeout",
            "30",
            "--json",
        ],
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let started: Value = serde_json::from_slice(&out.stdout).unwrap();
    let pid = started["pid"].as_u64().expect("daemon pid");
    assert!(pid > 0);

    // Status shows running with matching PID.
    let out = oah_in(
        dir.path(),
        &oah_home,
        &["supervisor", "status", "--isolated", "--json"],
    );
    assert!(out.status.success());
    let st: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(st["running"], true);
    assert_eq!(st["daemon"]["pid"], pid);

    // Events returns daemon_started event.
    let out = oah_in(
        dir.path(),
        &oah_home,
        &[
            "supervisor",
            "events",
            "--isolated",
            "--since",
            "0",
            "--limit",
            "10",
            "--json",
        ],
    );
    assert!(out.status.success());
    let ev: Value = serde_json::from_slice(&out.stdout).unwrap();
    let events = ev["events"].as_array().unwrap();
    assert!(events.iter().any(|e| e["kind"] == "daemon_started"));

    // Inspecting nonexistent worker returns OAH_SUP_WORKER_NOT_FOUND.
    let out = oah_in(
        dir.path(),
        &oah_home,
        &[
            "supervisor",
            "inspect",
            "wrk_missing",
            "--isolated",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    let err: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(err["error"]["code"], "OAH_SUP_WORKER_NOT_FOUND");

    // Stop daemon cleanly.
    let out = oah_in(
        dir.path(),
        &oah_home,
        &["supervisor", "stop", "--isolated", "--json"],
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stopped: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(stopped["draining"], true);

    // Wait briefly until status reports stopped.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let out = oah_in(
            dir.path(),
            &oah_home,
            &["supervisor", "status", "--isolated", "--json"],
        );
        let st: Value = serde_json::from_slice(&out.stdout).unwrap();
        if st["running"] == false {
            break;
        }
        assert!(Instant::now() < deadline, "daemon did not stop in time");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn supervisor_cli_parallel_start_converges_to_one_pid() {
    let dir = tempfile::tempdir().unwrap();
    let oah_home = dir.path().join("oah-home");
    std::fs::create_dir_all(&oah_home).unwrap();

    let mut threads = Vec::new();
    for _ in 0..8 {
        let d = dir.path().to_path_buf();
        let h = oah_home.clone();
        threads.push(std::thread::spawn(move || {
            let out = oah_in(
                &d,
                &h,
                &[
                    "supervisor",
                    "start",
                    "--isolated",
                    "--idle-timeout",
                    "30",
                    "--json",
                ],
            );
            assert!(
                out.status.success(),
                "parallel start failed: stdout={} stderr={}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let v: Value = serde_json::from_slice(&out.stdout).unwrap();
            v["pid"].as_u64().unwrap()
        }));
    }

    let pids: HashSet<u64> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(
        pids.len(),
        1,
        "expected 1 converged daemon PID, got {pids:?}"
    );

    let _ = oah_in(
        dir.path(),
        &oah_home,
        &["supervisor", "stop", "--force", "--isolated", "--json"],
    );
}

#[test]
fn supervisor_cli_honors_global_no_supervisor_and_env_opt_out() {
    let dir = tempfile::tempdir().unwrap();
    let oah_home = dir.path().join("oah-home");
    std::fs::create_dir_all(&oah_home).unwrap();

    // Global flag before subcommand.
    let out = oah_in(
        dir.path(),
        &oah_home,
        &[
            "--no-supervisor",
            "supervisor",
            "start",
            "--isolated",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["error"]["code"], "OAH_SUP_DISABLED");

    // Global flag after subcommand.
    let out = oah_in(
        dir.path(),
        &oah_home,
        &[
            "supervisor",
            "start",
            "--no-supervisor",
            "--isolated",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["error"]["code"], "OAH_SUP_DISABLED");

    // Environment variable OAH_NO_SUPERVISOR=1.
    let out = Command::new(env!("CARGO_BIN_EXE_oah"))
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("OAH_HOME", &oah_home)
        .env("OAH_NO_SUPERVISOR", "1")
        .args(["supervisor", "start", "--isolated", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["error"]["code"], "OAH_SUP_DISABLED");
}

#[test]
fn supervisor_cli_idle_timeout_auto_shuts_down() {
    let dir = tempfile::tempdir().unwrap();
    let oah_home = dir.path().join("oah-home");
    std::fs::create_dir_all(&oah_home).unwrap();

    let out = oah_in(
        dir.path(),
        &oah_home,
        &[
            "supervisor",
            "start",
            "--isolated",
            "--idle-timeout",
            "1",
            "--json",
        ],
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Wait 1.5s without pinging so the 1s idle timer fires (pinging would reset it!).
    std::thread::sleep(Duration::from_millis(1600));

    let out = oah_in(
        dir.path(),
        &oah_home,
        &["supervisor", "status", "--isolated", "--json"],
    );
    assert!(out.status.success());
    let st: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        st["running"], false,
        "daemon should have idle-shut down: {st}"
    );
}
