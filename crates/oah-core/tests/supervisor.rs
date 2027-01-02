// Supervisor 통합 시험: 단일 인스턴스 동시 시작 수렴·stale 소켓/PID 복구·비활성화 우선순위·유휴 종료·
// 프로세스 트리 종료·이벤트 기반 Watchdog(스톨/stderr 트랩/비정상 종료/리스 만료)·Unix 소켓 권한(0600)을 검증한다.

#[cfg(unix)]
use chrono::{Duration as ChronoDuration, SecondsFormat, Utc};
use oah_core::Coded;
use oah_core::error::codes;
use oah_core::paths::Env;
use oah_core::supervisor::config::EffectiveSupervisorConfig;
use oah_core::supervisor::daemon::{
    self, ServeOptions, ensure_started_async, ping_once, request_once,
};
#[cfg(unix)]
use oah_core::supervisor::ipc;
use oah_core::supervisor::ipc::IO_TIMEOUT;
use oah_core::supervisor::ipc::{read_reply, write_request};
#[cfg(unix)]
use oah_core::supervisor::protocol::{
    AckAlertParams, DaemonMetadata, EventSeverity, HeartbeatParams, WorkerHealth,
};
use oah_core::supervisor::protocol::{
    CheckinParams, CompleteWorkerParams, EventKind, EventsParams, InspectParams, IpcRequest,
    IpcResponse, KillParams, OutputStream, RequestOp, ResponsePayload, SpawnParams, StatusParams,
    StopParams, StreamItem, SubscribeParams, WorkerState,
};
use oah_core::supervisor::state::StatePaths;
#[cfg(unix)]
use oah_core::supervisor::state::write_daemon_metadata;
use oah_core::supervisor::{ClientOptions, StartReason};
use std::collections::BTreeMap;
#[cfg(unix)]
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{oneshot, watch};
use tokio::time;

fn test_env(base: &Path) -> (Env, PathBuf) {
    let home = base.join("oah-home");
    fs::create_dir_all(&home).unwrap();
    let mut env = Env::new(base).unwrap();
    env.set("HOME", base);
    env.set("OAH_HOME", &home);
    #[cfg(unix)]
    env.set("PATH", "/usr/bin:/bin");
    #[cfg(windows)]
    {
        env.set("USERPROFILE", base);
        for key in ["SystemRoot", "WINDIR", "PATH", "PATHEXT", "TEMP", "TMP"] {
            if let Some(val) = std::env::var_os(key) {
                env.set(key, val);
            }
        }
    }
    (env, home)
}

async fn start_in_process_daemon(
    env: &Env,
    idle_override: Option<Duration>,
) -> (
    EffectiveSupervisorConfig,
    watch::Sender<bool>,
    tokio::task::JoinHandle<()>,
    oah_core::supervisor::protocol::DaemonInfo,
) {
    let cfg = EffectiveSupervisorConfig::resolve(env, Some(env.cwd()), false, true).unwrap();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (ready_tx, ready_rx) = oneshot::channel();
    let opts = ServeOptions {
        idle_shutdown_override: idle_override,
        binary_sha256_override: Some("test-sha".into()),
        foreground: true,
        shutdown_rx: Some(shutdown_rx),
        ready_tx: Some(Arc::new(Mutex::new(Some(ready_tx)))),
    };
    let env_c = env.clone();
    let cfg_c = cfg.clone();
    let handle = tokio::spawn(async move {
        daemon::serve(&env_c, cfg_c, opts).await.unwrap();
    });
    let info = time::timeout(Duration::from_secs(5), ready_rx)
        .await
        .expect("daemon ready timeout")
        .expect("daemon ready channel");
    (cfg, shutdown_tx, handle, info)
}

#[cfg(unix)]
fn create_reexec_daemon_wrapper(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let wrapper = dir.join("fake-oah-daemon.sh");
    let exe = std::env::current_exe().unwrap();
    let script = format!(
        "#!/bin/sh\nexport OAH_TEST_SUPERVISOR_ARGS=\"$*\"\nexec \"{}\" --exact supervisor_reexec_daemon_helper --nocapture\n",
        exe.display()
    );
    fs::write(&wrapper, script).unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    wrapper
}

/// Internal entrypoint invoked by `create_reexec_daemon_wrapper` when testing real detached
/// concurrent `ensure_started` convergence and stale socket recovery.
#[test]
fn supervisor_reexec_daemon_helper() {
    let Ok(raw_args) = std::env::var("OAH_TEST_SUPERVISOR_ARGS") else {
        // Normal test run: nothing to do.
        return;
    };
    let parts: Vec<&str> = raw_args.split_whitespace().collect();
    let mut home: Option<PathBuf> = None;
    let mut project: Option<PathBuf> = None;
    let mut isolated = false;
    let mut idle_secs: Option<u64> = None;
    let mut i = 0;
    while i < parts.len() {
        match parts[i] {
            "--home" if i + 1 < parts.len() => {
                home = Some(PathBuf::from(parts[i + 1]));
                i += 2;
            }
            "--project" if i + 1 < parts.len() => {
                project = Some(PathBuf::from(parts[i + 1]));
                i += 2;
            }
            "--isolated" => {
                isolated = true;
                i += 1;
            }
            "--idle-timeout" if i + 1 < parts.len() => {
                idle_secs = parts[i + 1].parse().ok();
                i += 2;
            }
            _ => i += 1,
        }
    }
    let home = home.expect("helper requires --home");
    let cwd = project.clone().unwrap_or_else(|| home.clone());
    let mut env = Env::new(&cwd).unwrap();
    for (k, v) in std::env::vars_os() {
        env.set(k, v);
    }
    env.set("OAH_HOME", &home);
    let cfg =
        EffectiveSupervisorConfig::resolve(&env, project.as_deref(), false, isolated).unwrap();
    let opts = ServeOptions {
        idle_shutdown_override: Some(Duration::from_secs(idle_secs.unwrap_or(15))),
        binary_sha256_override: None,
        foreground: false,
        shutdown_rx: None,
        ready_tx: None,
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _ = rt.block_on(daemon::serve(&env, cfg, opts));
}

#[cfg(unix)]
#[tokio::test]
async fn supervisor_concurrent_ensure_started_converges_on_single_daemon_pid() {
    let dir = tempfile::tempdir().unwrap();
    let (env, _home) = test_env(dir.path());
    let wrapper = create_reexec_daemon_wrapper(dir.path());
    let opts = ClientOptions {
        project_root: Some(dir.path().to_path_buf()),
        no_supervisor: false,
        isolated: true,
        idle_timeout_secs: Some(15),
        daemon_bin: Some(wrapper),
    };

    let mut tasks = Vec::new();
    for _ in 0..10 {
        let env_c = env.clone();
        let opts_c = opts.clone();
        tasks.push(tokio::spawn(async move {
            ensure_started_async(&env_c, StartReason::ExplicitCli, &opts_c).await
        }));
    }

    let mut pids = HashSet::new();
    for t in tasks {
        let info = t.await.unwrap().expect("concurrent ensure_started failed");
        pids.insert(info.pid);
    }
    assert_eq!(
        pids.len(),
        1,
        "all 10 callers must converge on 1 PID, got {pids:?}"
    );

    // Stop the spawned daemon cleanly.
    let cfg = EffectiveSupervisorConfig::resolve(&env, Some(dir.path()), false, true).unwrap();
    let _ = request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Stop(StopParams {
            force: true,
            if_idle: false,
            reason: Some("test cleanup".into()),
        }),
        IO_TIMEOUT,
    )
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn supervisor_stale_socket_and_dead_pid_recover_cleanly() {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::os::unix::net::UnixListener as StdUnixListener;

    let dir = tempfile::tempdir().unwrap();
    let (env, _home) = test_env(dir.path());
    let cfg = EffectiveSupervisorConfig::resolve(&env, Some(dir.path()), false, true).unwrap();
    let state_paths = StatePaths::new(cfg.state_dir.clone());
    state_paths.ensure_private_dir().unwrap();

    // Plant a dead-PID daemon.json and a stale unlistening Unix socket file.
    let sock_dir = ipc::unix::socket_directory(&cfg.instance_key, &env);
    let _ = fs::DirBuilder::new().mode(0o700).create(&sock_dir);
    let sock_path = ipc::unix::socket_path(&cfg.instance_key, &env);
    let _ = fs::remove_file(&sock_path);
    {
        let _listener = StdUnixListener::bind(&sock_path).unwrap();
        fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600)).unwrap();
        // Dropping StdUnixListener leaves the socket file behind with no listener!
    }
    assert!(sock_path.exists());

    write_daemon_metadata(
        &state_paths.daemon_json,
        &DaemonMetadata {
            pid: 999_999,
            pid_started_at: 1,
            started_at: "2026-01-01T00:00:00Z".into(),
            oah_version: oah_core::VERSION.into(),
            binary_sha256: "stale".into(),
            generation: 1,
            endpoint: sock_path.display().to_string(),
            protocol_version: 1,
            scope_key: cfg.instance_key.clone(),
        },
    )
    .unwrap();

    let wrapper = create_reexec_daemon_wrapper(dir.path());
    let opts = ClientOptions {
        project_root: Some(dir.path().to_path_buf()),
        no_supervisor: false,
        isolated: true,
        idle_timeout_secs: Some(15),
        daemon_bin: Some(wrapper),
    };
    let info = ensure_started_async(&env, StartReason::ExplicitCli, &opts)
        .await
        .expect("stale recovery should start a fresh daemon");
    assert_ne!(info.pid, 999_999);
    assert!(info.generation >= 1);

    let _ = request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Stop(StopParams {
            force: true,
            if_idle: false,
            reason: Some("test cleanup".into()),
        }),
        IO_TIMEOUT,
    )
    .await;
}

#[tokio::test]
async fn supervisor_opt_out_hierarchy_returns_oah_sup_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let (env, _home) = test_env(dir.path());

    let env_disabled = env.clone().with("OAH_NO_SUPERVISOR", "1");
    let err = ensure_started_async(
        &env_disabled,
        StartReason::ExplicitCli,
        &ClientOptions::default(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code(), codes::SUP_DISABLED);

    let env_off = env.clone().with("OAH_SUPERVISOR", "off");
    let err = ensure_started_async(&env_off, StartReason::AutoCli, &ClientOptions::default())
        .await
        .unwrap_err();
    assert_eq!(err.code(), codes::SUP_DISABLED);

    let err = ensure_started_async(
        &env,
        StartReason::ExplicitCli,
        &ClientOptions {
            no_supervisor: true,
            ..ClientOptions::default()
        },
    )
    .await
    .unwrap_err();
    assert_eq!(err.code(), codes::SUP_DISABLED);
}

#[tokio::test]
async fn supervisor_idle_auto_shutdown_stops_daemon_cleanly_when_unreferenced() {
    let dir = tempfile::tempdir().unwrap();
    let (env, _home) = test_env(dir.path());
    let (cfg, _shutdown_tx, handle, info) =
        start_in_process_daemon(&env, Some(Duration::from_millis(250))).await;

    let pinged = ping_once(&cfg.instance_key, &env, Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(pinged.pid, info.pid);

    // Wait for idle auto-shutdown to complete (should exit well within 3s).
    time::timeout(Duration::from_secs(3), handle)
        .await
        .expect("daemon did not idle-shutdown in time")
        .unwrap();

    // Verify daemon.json was removed and endpoint is no longer reachable.
    let state_paths = StatePaths::new(cfg.state_dir.clone());
    assert!(!state_paths.daemon_json.exists());
    assert!(
        ping_once(&cfg.instance_key, &env, Duration::from_millis(200))
            .await
            .is_err()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn supervisor_managed_spawn_output_capture_effort_clamp_and_tree_kill() {
    let dir = tempfile::tempdir().unwrap();
    let (env, _home) = test_env(dir.path());
    let (cfg, shutdown_tx, handle, _info) =
        start_in_process_daemon(&env, Some(Duration::ZERO)).await;

    let pid_file = dir.path().join("gc.pid");
    let script = format!(
        "echo stdout-marker; echo stderr-marker >&2; sleep 30 & echo $! > \"{}\"; wait",
        pid_file.display()
    );

    let spawned = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Spawn(SpawnParams {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script],
            cwd: dir.path().display().to_string(),
            env_overrides: BTreeMap::new(),
            project_id: Some("proj-alpha".into()),
            task: "T-TREE".into(),
            engine: "codex".into(),
            role: "implementation".into(),
            effort: Some("max".into()), // must clamp to "high"!
            worktree: None,
            lease_id: Some("lease-1".into()),
            lease_expires_at: None,
            scope: vec!["src/**".into()],
            bundle_digest: None,
            timeout_secs: Some(60),
            stall_warn_secs: Some(30),
            stall_timeout_secs: Some(45),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Spawned(s) => s,
        other => panic!("expected Spawned, got {other:?}"),
    };

    assert_eq!(spawned.effort, "high");
    assert_eq!(spawned.effort_clamped_from.as_deref(), Some("max"));

    // Wait briefly until grandchild pid file and stdout/stderr lines are captured.
    let deadline = time::Instant::now() + Duration::from_secs(5);
    loop {
        if pid_file.exists() {
            let detail = match request_once(
                &cfg.instance_key,
                &env,
                RequestOp::Inspect(InspectParams {
                    worker_id: spawned.worker_id.clone(),
                    tail_lines: Some(20),
                }),
                IO_TIMEOUT,
            )
            .await
            .unwrap()
            {
                ResponsePayload::Inspect(d) => d,
                other => panic!("expected Inspect, got {other:?}"),
            };
            let has_out = detail
                .summary
                .tail
                .iter()
                .any(|l| l.stream == OutputStream::Stdout && l.text.contains("stdout-marker"));
            let has_err = detail
                .summary
                .tail
                .iter()
                .any(|l| l.stream == OutputStream::Stderr && l.text.contains("stderr-marker"));
            if has_out && has_err {
                break;
            }
        }
        assert!(
            time::Instant::now() < deadline,
            "timed out waiting for captured output"
        );
        time::sleep(Duration::from_millis(25)).await;
    }

    // Stop without --force must refuse with OAH_SUP_WORKERS_ACTIVE while worker is active.
    let stop_refused = request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Stop(StopParams {
            force: false,
            if_idle: false,
            reason: None,
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap();
    match stop_refused {
        ResponsePayload::Error(e) => assert_eq!(e.code, codes::SUP_WORKERS_ACTIVE),
        other => panic!("expected SUP_WORKERS_ACTIVE error, got {other:?}"),
    }

    // Cross-project kill must be rejected (§10.3 #5).
    let cross_proj = request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Kill(KillParams {
            worker_id: spawned.worker_id.clone(),
            force: true,
            reason: None,
            project_id: Some("proj-other".into()),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap();
    match cross_proj {
        ResponsePayload::Error(e) => assert_eq!(e.code, codes::SUP_SCOPE_VIOLATION),
        other => panic!("expected SUP_SCOPE_VIOLATION, got {other:?}"),
    }

    // Forced tree kill kills both leader and grandchild.
    let gc_pid: i32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let killed = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Kill(KillParams {
            worker_id: spawned.worker_id.clone(),
            force: true,
            reason: Some("test force kill".into()),
            project_id: Some("proj-alpha".into()),
        }),
        Duration::from_secs(10),
    )
    .await
    .unwrap()
    {
        ResponsePayload::Killed(s) => s,
        other => panic!("expected Killed, got {other:?}"),
    };
    assert_eq!(killed.state, WorkerState::Killed);

    // Terminal state MUST already be durably persisted in state.json before Kill acknowledges.
    let persisted: oah_core::supervisor::state::PersistedState =
        serde_json::from_slice(&fs::read(cfg.state_dir.join("state.json")).unwrap()).unwrap();
    let rec = persisted
        .workers
        .iter()
        .find(|w| w.worker_id == spawned.worker_id)
        .expect("killed worker must be recorded in state.json");
    assert_eq!(rec.state, WorkerState::Killed);
    assert_eq!(rec.health, WorkerHealth::Finished);

    time::sleep(Duration::from_millis(100)).await;
    // SAFETY: kill(pid, 0) probes process liveness without delivering a signal.
    assert_ne!(
        unsafe { libc::kill(gc_pid, 0) },
        0,
        "grandchild should be dead"
    );

    let _ = shutdown_tx.send(true);
    handle.await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn supervisor_watchdog_delivers_stall_stderr_trap_exit_and_lease_expiry_events_via_subscription()
 {
    let dir = tempfile::tempdir().unwrap();
    let (env, _home) = test_env(dir.path());
    let (cfg, shutdown_tx, handle, _info) =
        start_in_process_daemon(&env, Some(Duration::ZERO)).await;

    // Open a live event subscription stream BEFORE spawning workers.
    let mut sub_stream = daemon::connect_authenticated(&cfg.instance_key, &env, IO_TIMEOUT)
        .await
        .unwrap();
    write_request(
        &mut sub_stream,
        &IpcRequest::new(
            1,
            RequestOp::Subscribe(SubscribeParams {
                since_seq: Some(0),
                worker_id: None,
                project_id: None,
                min_severity: None,
            }),
        ),
    )
    .await
    .unwrap();

    // 1. Spawn a silent worker with short stall timers (1s warn, 2s stall) and 1s lease expiry.
    let lease_exp =
        (Utc::now() + ChronoDuration::seconds(1)).to_rfc3339_opts(SecondsFormat::Secs, true);
    let stalled_worker = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Spawn(SpawnParams {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "sleep 30".into()],
            cwd: dir.path().display().to_string(),
            env_overrides: BTreeMap::new(),
            project_id: Some("proj-wd".into()),
            task: "T-STALL".into(),
            engine: "claude".into(),
            role: "implementation".into(),
            effort: Some("high".into()),
            worktree: None,
            lease_id: Some("lease-wd".into()),
            lease_expires_at: Some(lease_exp),
            scope: vec![],
            bundle_digest: None,
            timeout_secs: Some(60),
            stall_warn_secs: Some(1),
            stall_timeout_secs: Some(2),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Spawned(s) => s,
        other => panic!("expected Spawned, got {other:?}"),
    };

    // 2. Spawn a failing worker that triggers a stderr panic trap and exits with code 42.
    let failing_worker = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Spawn(SpawnParams {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "echo \"thread 'main' panicked at src/lib.rs:10\" >&2; exit 42".into(),
            ],
            cwd: dir.path().display().to_string(),
            env_overrides: BTreeMap::new(),
            project_id: Some("proj-wd".into()),
            task: "T-FAIL".into(),
            engine: "codex".into(),
            role: "implementation".into(),
            effort: Some("medium".into()),
            worktree: None,
            lease_id: None,
            lease_expires_at: None,
            scope: vec![],
            bundle_digest: None,
            timeout_secs: Some(30),
            stall_warn_secs: Some(10),
            stall_timeout_secs: Some(20),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Spawned(s) => s,
        other => panic!("expected Spawned, got {other:?}"),
    };

    // Collect streamed events until we observe all 4 expected Watchdog alerts.
    let mut saw_stall_warn = false;
    let mut saw_stall_timeout = false;
    let mut saw_lease_expired = false;
    let mut saw_stderr_trap = false;
    let mut saw_nonzero_exit = false;
    let mut stall_seq = None;

    let deadline = time::Instant::now() + Duration::from_secs(8);
    while !(saw_stall_warn
        && saw_stall_timeout
        && saw_lease_expired
        && saw_stderr_trap
        && saw_nonzero_exit)
    {
        let remaining = deadline.saturating_duration_since(time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "missing expected watchdog events: stall_warn={saw_stall_warn} stall_timeout={saw_stall_timeout} lease_expired={saw_lease_expired} stderr_trap={saw_stderr_trap} nonzero_exit={saw_nonzero_exit}"
        );
        let resp: IpcResponse = time::timeout(remaining, read_reply(&mut sub_stream))
            .await
            .expect("subscribe read timeout")
            .unwrap();
        if let ResponsePayload::StreamItem(StreamItem::Event(ev)) = resp.payload {
            if ev.worker_id.as_deref() == Some(stalled_worker.worker_id.as_str()) {
                match ev.kind {
                    EventKind::WorkerStalledWarn => saw_stall_warn = true,
                    EventKind::WorkerStalled => {
                        assert_eq!(ev.code.as_deref(), Some(codes::SUP_WORKER_STALLED));
                        stall_seq = Some(ev.seq);
                        saw_stall_timeout = true;
                    }
                    EventKind::LeaseExpired => {
                        assert_eq!(ev.severity, EventSeverity::Error);
                        saw_lease_expired = true;
                    }
                    _ => {}
                }
            }
            if ev.worker_id.as_deref() == Some(failing_worker.worker_id.as_str()) {
                match ev.kind {
                    EventKind::WorkerStderrTrap => {
                        assert_eq!(ev.severity, EventSeverity::Error);
                        saw_stderr_trap = true;
                    }
                    EventKind::WorkerExited => {
                        assert_eq!(ev.severity, EventSeverity::Error);
                        assert_eq!(ev.details["exit_code"], 42);
                        saw_nonzero_exit = true;
                    }
                    _ => {}
                }
            }
        }
    }

    // Acknowledge the stall alert and verify via Events query.
    let seq = stall_seq.unwrap();
    let acked = request_once(
        &cfg.instance_key,
        &env,
        RequestOp::AckAlert(AckAlertParams { seq }),
        IO_TIMEOUT,
    )
    .await
    .unwrap();
    assert!(matches!(acked, ResponsePayload::Acked { acked: true, .. }));

    // Verify stalled worker health is Stalled, then send heartbeat and verify it resets to Healthy!
    let detail = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Inspect(InspectParams {
            worker_id: stalled_worker.worker_id.clone(),
            tail_lines: Some(10),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Inspect(d) => d,
        other => panic!("expected Inspect, got {other:?}"),
    };
    assert_eq!(detail.summary.health, WorkerHealth::Stalled);

    let _ = request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Heartbeat(HeartbeatParams {
            worker_id: stalled_worker.worker_id.clone(),
            note: Some("alive".into()),
            lease_id: None,
            lease_expires_at: None,
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap();

    // Clean up stalled worker & daemon.
    let _ = request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Kill(KillParams {
            worker_id: stalled_worker.worker_id,
            force: true,
            reason: Some("test done".into()),
            project_id: None,
        }),
        Duration::from_secs(10),
    )
    .await;

    drop(sub_stream);
    let _ = shutdown_tx.send(true);
    handle.await.unwrap();
}

#[tokio::test]
async fn supervisor_external_checkin_heartbeat_and_detach_on_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let (env, _home) = test_env(dir.path());
    let (cfg, shutdown_tx, handle, _info) =
        start_in_process_daemon(&env, Some(Duration::ZERO)).await;

    let checked_in = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Checkin(CheckinParams {
            project_id: Some("proj-ext".into()),
            task: "T-EXT".into(),
            engine: "claude".into(),
            role: "review".into(),
            multiplexer: "tmux".into(),
            external_id: Some("%42".into()),
            pid: std::process::id(),
            pid_started_at: None,
            cwd: dir.path().display().to_string(),
            worktree: None,
            lease_id: None,
            lease_expires_at: None,
            scope: vec![],
            bundle_digest: None,
            effort: Some("xhigh".into()), // clamped to high
            stall_warn_secs: Some(30),
            stall_timeout_secs: Some(60),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::CheckedIn(s) => s,
        other => panic!("expected CheckedIn, got {other:?}"),
    };

    assert_eq!(checked_in.effort, "high");
    assert_eq!(checked_in.effort_clamped_from.as_deref(), Some("xhigh"));
    assert_eq!(checked_in.multiplexer, "tmux");

    let status = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Status(StatusParams {
            project_id: Some("proj-ext".into()),
            include_tail_lines: None,
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Status(s) => s,
        other => panic!("expected Status, got {other:?}"),
    };
    assert_eq!(status.daemon.active_checked_in_workers, 1);
    assert_eq!(status.workers.len(), 1);

    // Events query (non-waiting) returns WorkerCheckedIn.
    let batch = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Events(EventsParams {
            since_seq: Some(0),
            limit: Some(50),
            worker_id: Some(checked_in.worker_id.clone()),
            project_id: None,
            min_severity: None,
            wait_secs: None,
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Events(b) => b,
        other => panic!("expected Events, got {other:?}"),
    };
    assert!(
        batch
            .events
            .iter()
            .any(|e| e.kind == EventKind::WorkerCheckedIn)
    );

    // Daemon shutdown must NOT kill our own process (external worker) and should mark it detached.
    let _ = shutdown_tx.send(true);
    handle.await.unwrap();

    let persisted: oah_core::supervisor::state::PersistedState =
        serde_json::from_slice(&fs::read(cfg.state_dir.join("state.json")).unwrap()).unwrap();
    let rec = persisted
        .workers
        .iter()
        .find(|w| w.worker_id == checked_in.worker_id)
        .unwrap();
    assert_eq!(rec.state, WorkerState::DetachedOnShutdown);
}

#[tokio::test]
async fn supervisor_dropped_external_shutdown_sender_does_not_spin_or_block_idle_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let (env, _home) = test_env(dir.path());
    let (cfg, shutdown_tx, handle, info) =
        start_in_process_daemon(&env, Some(Duration::from_millis(300))).await;

    // Dropping the optional external shutdown sender closes the watch channel without sending
    // `true`. The daemon select loop must disarm the closed branch instead of busy-spinning.
    drop(shutdown_tx);

    let pinged = ping_once(&cfg.instance_key, &env, Duration::from_secs(2))
        .await
        .expect("daemon must remain responsive after external shutdown sender drops");
    assert_eq!(pinged.pid, info.pid);

    time::timeout(Duration::from_secs(3), handle)
        .await
        .expect("daemon must still idle-shutdown cleanly after external shutdown sender drops")
        .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn supervisor_watchdog_keeps_stall_lease_and_heartbeat_active_after_pipe_eof() {
    let dir = tempfile::tempdir().unwrap();
    let (env, _home) = test_env(dir.path());
    let (cfg, shutdown_tx, handle, _info) =
        start_in_process_daemon(&env, Some(Duration::ZERO)).await;

    let mut sub_stream = daemon::connect_authenticated(&cfg.instance_key, &env, IO_TIMEOUT)
        .await
        .unwrap();
    write_request(
        &mut sub_stream,
        &IpcRequest::new(
            1,
            RequestOp::Subscribe(SubscribeParams {
                since_seq: Some(0),
                worker_id: None,
                project_id: None,
                min_severity: None,
            }),
        ),
    )
    .await
    .unwrap();

    // Worker closes stdout & stderr immediately (causing pipe EOF) while staying alive for 30s.
    let lease_exp =
        (Utc::now() + ChronoDuration::seconds(1)).to_rfc3339_opts(SecondsFormat::Secs, true);
    let worker = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Spawn(SpawnParams {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "exec >/dev/null 2>&1; sleep 30".into()],
            cwd: dir.path().display().to_string(),
            env_overrides: BTreeMap::new(),
            project_id: Some("proj-eof".into()),
            task: "T-EOF".into(),
            engine: "codex".into(),
            role: "implementation".into(),
            effort: Some("high".into()),
            worktree: None,
            lease_id: Some("lease-eof".into()),
            lease_expires_at: Some(lease_exp),
            scope: vec![],
            bundle_digest: None,
            timeout_secs: Some(60),
            stall_warn_secs: Some(1),
            stall_timeout_secs: Some(2),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Spawned(s) => s,
        other => panic!("expected Spawned, got {other:?}"),
    };

    // Even though stdout/stderr hit EOF immediately, stall warn, stall timeout, and lease expiry
    // MUST still fire while the process is running.
    let mut saw_stall_warn = false;
    let mut saw_stall_timeout = false;
    let mut saw_lease_expired = false;
    let deadline = time::Instant::now() + Duration::from_secs(8);
    while !(saw_stall_warn && saw_stall_timeout && saw_lease_expired) {
        let remaining = deadline.saturating_duration_since(time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "missing post-EOF watchdog events: stall_warn={saw_stall_warn} stall_timeout={saw_stall_timeout} lease_expired={saw_lease_expired}"
        );
        let resp: IpcResponse = time::timeout(remaining, read_reply(&mut sub_stream))
            .await
            .expect("subscribe read timeout")
            .unwrap();
        if let ResponsePayload::StreamItem(StreamItem::Event(ev)) = resp.payload
            && ev.worker_id.as_deref() == Some(worker.worker_id.as_str())
        {
            match ev.kind {
                EventKind::WorkerStalledWarn => saw_stall_warn = true,
                EventKind::WorkerStalled => saw_stall_timeout = true,
                EventKind::LeaseExpired => saw_lease_expired = true,
                _ => {}
            }
        }
    }

    // Heartbeat after pipe EOF MUST still be honored, update note/lease, and restore Healthy.
    let renewed_exp =
        (Utc::now() + ChronoDuration::seconds(60)).to_rfc3339_opts(SecondsFormat::Secs, true);
    let hb_resp = request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Heartbeat(HeartbeatParams {
            worker_id: worker.worker_id.clone(),
            note: Some("alive-after-pipe-eof".into()),
            lease_id: None,
            lease_expires_at: Some(renewed_exp.clone()),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap();
    assert!(matches!(hb_resp, ResponsePayload::HeartbeatAck { .. }));

    let detail = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Inspect(InspectParams {
            worker_id: worker.worker_id.clone(),
            tail_lines: Some(10),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Inspect(d) => d,
        other => panic!("expected Inspect, got {other:?}"),
    };
    assert_eq!(detail.summary.health, WorkerHealth::Healthy);
    assert_eq!(detail.last_note.as_deref(), Some("alive-after-pipe-eof"));
    assert_eq!(
        detail.summary.lease_expires_at.as_deref(),
        Some(renewed_exp.as_str())
    );

    let killed = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Kill(KillParams {
            worker_id: worker.worker_id.clone(),
            force: true,
            reason: Some("test cleanup".into()),
            project_id: Some("proj-eof".into()),
        }),
        Duration::from_secs(10),
    )
    .await
    .unwrap()
    {
        ResponsePayload::Killed(s) => s,
        other => panic!("expected Killed, got {other:?}"),
    };
    assert_eq!(killed.state, WorkerState::Killed);

    drop(sub_stream);
    let _ = shutdown_tx.send(true);
    handle.await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn supervisor_graceful_kill_escalates_when_leader_exits_with_live_descendant() {
    let dir = tempfile::tempdir().unwrap();
    let (env, _home) = test_env(dir.path());
    let (cfg, shutdown_tx, handle, _info) =
        start_in_process_daemon(&env, Some(Duration::ZERO)).await;

    let pid_file = dir.path().join("stubborn_child.pid");
    // Leader exits immediately upon SIGTERM, while its child ignores SIGTERM and sleeps.
    let script = format!(
        "trap 'exit 0' TERM; (trap '' TERM; sleep 30) & echo $! > \"{}\"; echo ready; wait",
        pid_file.display()
    );
    let spawned = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Spawn(SpawnParams {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script],
            cwd: dir.path().display().to_string(),
            env_overrides: BTreeMap::new(),
            project_id: Some("proj-grace".into()),
            task: "T-GRACE".into(),
            engine: "codex".into(),
            role: "implementation".into(),
            effort: Some("high".into()),
            worktree: None,
            lease_id: None,
            lease_expires_at: None,
            scope: vec![],
            bundle_digest: None,
            timeout_secs: Some(60),
            stall_warn_secs: Some(30),
            stall_timeout_secs: Some(45),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Spawned(s) => s,
        other => panic!("expected Spawned, got {other:?}"),
    };

    let deadline = time::Instant::now() + Duration::from_secs(5);
    loop {
        if pid_file.exists() {
            let detail = match request_once(
                &cfg.instance_key,
                &env,
                RequestOp::Inspect(InspectParams {
                    worker_id: spawned.worker_id.clone(),
                    tail_lines: Some(10),
                }),
                IO_TIMEOUT,
            )
            .await
            .unwrap()
            {
                ResponsePayload::Inspect(d) => d,
                other => panic!("expected Inspect, got {other:?}"),
            };
            if detail.summary.tail.iter().any(|l| l.text.contains("ready")) {
                break;
            }
        }
        assert!(
            time::Instant::now() < deadline,
            "timed out waiting for ready marker"
        );
        time::sleep(Duration::from_millis(25)).await;
    }

    let child_pid: i32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    // Graceful kill (force = false) must NOT stop when the leader exits; it must escalate to
    // SIGKILL on the full PGID and durably persist Killed in state.json before replying.
    let killed = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Kill(KillParams {
            worker_id: spawned.worker_id.clone(),
            force: false,
            reason: Some("graceful escalation regression".into()),
            project_id: Some("proj-grace".into()),
        }),
        Duration::from_secs(15),
    )
    .await
    .unwrap()
    {
        ResponsePayload::Killed(s) => s,
        other => panic!("expected Killed, got {other:?}"),
    };
    assert_eq!(killed.state, WorkerState::Killed);

    // SAFETY: kill(pid, 0) only probes process liveness.
    assert_ne!(
        unsafe { libc::kill(child_pid, 0) },
        0,
        "stubborn descendant {child_pid} must be terminated after graceful kill escalation"
    );

    let persisted: oah_core::supervisor::state::PersistedState =
        serde_json::from_slice(&fs::read(cfg.state_dir.join("state.json")).unwrap()).unwrap();
    let rec = persisted
        .workers
        .iter()
        .find(|w| w.worker_id == spawned.worker_id)
        .unwrap();
    assert_eq!(rec.state, WorkerState::Killed);

    let _ = shutdown_tx.send(true);
    handle.await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn supervisor_kill_flush_failure_keeps_worker_non_terminal_and_retries_honestly() {
    let dir = tempfile::tempdir().unwrap();
    let (env, _home) = test_env(dir.path());
    let (cfg, shutdown_tx, handle, _info) =
        start_in_process_daemon(&env, Some(Duration::ZERO)).await;

    let spawned = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Spawn(SpawnParams {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "echo ready; sleep 30".into()],
            cwd: dir.path().display().to_string(),
            env_overrides: BTreeMap::new(),
            project_id: Some("proj-flush".into()),
            task: "T-FLUSH".into(),
            engine: "codex".into(),
            role: "implementation".into(),
            effort: Some("high".into()),
            worktree: None,
            lease_id: None,
            lease_expires_at: None,
            scope: vec![],
            bundle_digest: None,
            timeout_secs: Some(60),
            stall_warn_secs: Some(30),
            stall_timeout_secs: Some(45),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Spawned(s) => s,
        other => panic!("expected Spawned, got {other:?}"),
    };

    // Wait briefly for the worker to emit output so state.json exists.
    let deadline = time::Instant::now() + Duration::from_secs(5);
    loop {
        let detail = match request_once(
            &cfg.instance_key,
            &env,
            RequestOp::Inspect(InspectParams {
                worker_id: spawned.worker_id.clone(),
                tail_lines: Some(10),
            }),
            IO_TIMEOUT,
        )
        .await
        .unwrap()
        {
            ResponsePayload::Inspect(d) => d,
            other => panic!("expected Inspect, got {other:?}"),
        };
        if detail.summary.tail.iter().any(|l| l.text.contains("ready")) {
            break;
        }
        assert!(
            time::Instant::now() < deadline,
            "timed out waiting for ready"
        );
        time::sleep(Duration::from_millis(20)).await;
    }

    // Make `state.json` unwritable by replacing it with a directory so atomic rename fails.
    let state_json = cfg.state_dir.join("state.json");
    let _ = fs::remove_file(&state_json);
    fs::create_dir(&state_json).unwrap();

    // First kill MUST return an I/O error rather than falsely claiming `Killed`.
    let first_kill = request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Kill(KillParams {
            worker_id: spawned.worker_id.clone(),
            force: true,
            reason: Some("flush failure test".into()),
            project_id: Some("proj-flush".into()),
        }),
        Duration::from_secs(10),
    )
    .await
    .unwrap();
    match first_kill {
        ResponsePayload::Error(e) => assert_eq!(e.code, codes::SUP_IO),
        other => panic!("expected SUP_IO error on flush failure, got {other:?}"),
    }

    // In-memory state MUST remain non-terminal while `state.json` is unwritable.
    let inspected = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Inspect(InspectParams {
            worker_id: spawned.worker_id.clone(),
            tail_lines: Some(5),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Inspect(d) => d,
        other => panic!("expected Inspect, got {other:?}"),
    };
    assert!(
        !inspected.summary.state.is_terminal(),
        "worker must remain non-terminal in memory after flush failure, got {:?}",
        inspected.summary.state
    );

    // Retry while `state.json` is STILL unwritable MUST ALSO fail (never falsely return Killed).
    let retry_kill = request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Kill(KillParams {
            worker_id: spawned.worker_id.clone(),
            force: true,
            reason: Some("retry while unwritable".into()),
            project_id: Some("proj-flush".into()),
        }),
        Duration::from_secs(10),
    )
    .await
    .unwrap();
    match retry_kill {
        ResponsePayload::Error(e) => assert_eq!(e.code, codes::SUP_IO),
        other => panic!("expected SUP_IO error on retry while unwritable, got {other:?}"),
    }

    // Restore `state.json` writability and retry: now Kill MUST succeed and durably persist Killed.
    fs::remove_dir(&state_json).unwrap();
    let final_kill = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Kill(KillParams {
            worker_id: spawned.worker_id.clone(),
            force: true,
            reason: Some("retry after restore".into()),
            project_id: Some("proj-flush".into()),
        }),
        Duration::from_secs(10),
    )
    .await
    .unwrap()
    {
        ResponsePayload::Killed(s) => s,
        other => panic!("expected Killed after restoring state.json, got {other:?}"),
    };
    assert_eq!(final_kill.state, WorkerState::Killed);

    let persisted: oah_core::supervisor::state::PersistedState =
        serde_json::from_slice(&fs::read(&state_json).unwrap()).unwrap();
    let rec = persisted
        .workers
        .iter()
        .find(|w| w.worker_id == spawned.worker_id)
        .expect("killed worker must be durably persisted in state.json");
    assert_eq!(rec.state, WorkerState::Killed);

    let _ = shutdown_tx.send(true);
    handle.await.unwrap();
}

#[tokio::test]
async fn supervisor_external_kill_flush_failure_keeps_worker_non_terminal_and_retries_honestly() {
    let dir = tempfile::tempdir().unwrap();
    let (env, _home) = test_env(dir.path());
    let (cfg, shutdown_tx, handle, _info) =
        start_in_process_daemon(&env, Some(Duration::ZERO)).await;

    let checked_in = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Checkin(CheckinParams {
            project_id: Some("proj-ext-flush".into()),
            task: "T-EXT-FLUSH".into(),
            engine: "claude".into(),
            role: "review".into(),
            multiplexer: "tmux".into(),
            external_id: Some("%99".into()),
            pid: std::process::id(),
            pid_started_at: None,
            cwd: dir.path().display().to_string(),
            worktree: None,
            lease_id: None,
            lease_expires_at: None,
            scope: vec![],
            bundle_digest: None,
            effort: Some("high".into()),
            stall_warn_secs: Some(30),
            stall_timeout_secs: Some(60),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::CheckedIn(s) => s,
        other => panic!("expected CheckedIn, got {other:?}"),
    };

    // Replace `state.json` with a directory so flush fails on both Unix and Windows.
    let state_json = cfg.state_dir.join("state.json");
    let _ = fs::remove_file(&state_json);
    fs::create_dir(&state_json).unwrap();

    let first_kill = request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Kill(KillParams {
            worker_id: checked_in.worker_id.clone(),
            force: true,
            reason: Some("external flush failure".into()),
            project_id: Some("proj-ext-flush".into()),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap();
    match first_kill {
        ResponsePayload::Error(e) => assert_eq!(e.code, codes::SUP_IO),
        other => panic!("expected SUP_IO error on external flush failure, got {other:?}"),
    }

    let inspected = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Inspect(InspectParams {
            worker_id: checked_in.worker_id.clone(),
            tail_lines: Some(5),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Inspect(d) => d,
        other => panic!("expected Inspect, got {other:?}"),
    };
    assert!(!inspected.summary.state.is_terminal());

    let retry_kill = request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Kill(KillParams {
            worker_id: checked_in.worker_id.clone(),
            force: true,
            reason: Some("external retry while unwritable".into()),
            project_id: Some("proj-ext-flush".into()),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap();
    match retry_kill {
        ResponsePayload::Error(e) => assert_eq!(e.code, codes::SUP_IO),
        other => panic!("expected SUP_IO error on external retry, got {other:?}"),
    }

    fs::remove_dir(&state_json).unwrap();
    let final_kill = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Kill(KillParams {
            worker_id: checked_in.worker_id.clone(),
            force: true,
            reason: Some("external retry after restore".into()),
            project_id: Some("proj-ext-flush".into()),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Killed(s) => s,
        other => panic!("expected Killed after restoring state.json, got {other:?}"),
    };
    assert_eq!(final_kill.state, WorkerState::Killed);

    let persisted: oah_core::supervisor::state::PersistedState =
        serde_json::from_slice(&fs::read(&state_json).unwrap()).unwrap();
    let rec = persisted
        .workers
        .iter()
        .find(|w| w.worker_id == checked_in.worker_id)
        .unwrap();
    assert_eq!(rec.state, WorkerState::Killed);

    let _ = shutdown_tx.send(true);
    handle.await.unwrap();
}

#[cfg(windows)]
#[tokio::test]
async fn supervisor_windows_managed_spawn_output_capture_effort_clamp_and_job_tree_kill() {
    let dir = tempfile::tempdir().unwrap();
    let (env, _home) = test_env(dir.path());
    let (cfg, shutdown_tx, handle, _info) =
        start_in_process_daemon(&env, Some(Duration::ZERO)).await;

    let late = dir.path().join("late.cmd");
    fs::write(
        &late,
        "@echo off\r\n\"%SystemRoot%\\System32\\PING.EXE\" -n 4 127.0.0.1 >NUL\r\necho late>\"%~dp0mark.txt\"\r\n",
    )
    .unwrap();
    let helper = dir.path().join("helper.cmd");
    fs::write(
        &helper,
        "@echo off\r\necho stdout-marker\r\necho stderr-marker 1>&2\r\nstart \"\" /B \"%SystemRoot%\\System32\\cmd.exe\" /D /C \"%~dp0late.cmd\"\r\n\"%SystemRoot%\\System32\\PING.EXE\" -n 30 127.0.0.1 >NUL\r\n",
    )
    .unwrap();

    let system_root = std::env::var_os("SystemRoot").expect("SystemRoot is set on Windows");
    let cmd_exe = PathBuf::from(system_root).join("System32").join("cmd.exe");

    let spawned = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Spawn(SpawnParams {
            program: cmd_exe.display().to_string(),
            args: vec!["/D".into(), "/C".into(), helper.display().to_string()],
            cwd: dir.path().display().to_string(),
            env_overrides: BTreeMap::new(),
            project_id: Some("proj-win".into()),
            task: "T-WIN-TREE".into(),
            engine: "codex".into(),
            role: "implementation".into(),
            effort: Some("max".into()),
            worktree: None,
            lease_id: Some("lease-win".into()),
            lease_expires_at: None,
            scope: vec!["src/**".into()],
            bundle_digest: None,
            timeout_secs: Some(60),
            stall_warn_secs: Some(30),
            stall_timeout_secs: Some(45),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Spawned(s) => s,
        other => panic!("expected Spawned, got {other:?}"),
    };
    assert_eq!(spawned.effort, "high");
    assert_eq!(spawned.effort_clamped_from.as_deref(), Some("max"));

    let deadline = time::Instant::now() + Duration::from_secs(10);
    loop {
        let detail = match request_once(
            &cfg.instance_key,
            &env,
            RequestOp::Inspect(InspectParams {
                worker_id: spawned.worker_id.clone(),
                tail_lines: Some(20),
            }),
            IO_TIMEOUT,
        )
        .await
        .unwrap()
        {
            ResponsePayload::Inspect(d) => d,
            other => panic!("expected Inspect, got {other:?}"),
        };
        let has_out = detail
            .summary
            .tail
            .iter()
            .any(|l| l.stream == OutputStream::Stdout && l.text.contains("stdout-marker"));
        let has_err = detail
            .summary
            .tail
            .iter()
            .any(|l| l.stream == OutputStream::Stderr && l.text.contains("stderr-marker"));
        if has_out && has_err {
            break;
        }
        assert!(
            time::Instant::now() < deadline,
            "timed out waiting for captured Windows stdout/stderr"
        );
        time::sleep(Duration::from_millis(25)).await;
    }

    let killed = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Kill(KillParams {
            worker_id: spawned.worker_id.clone(),
            force: false,
            reason: Some("windows job tree kill".into()),
            project_id: Some("proj-win".into()),
        }),
        Duration::from_secs(15),
    )
    .await
    .unwrap()
    {
        ResponsePayload::Killed(s) => s,
        other => panic!("expected Killed, got {other:?}"),
    };
    assert_eq!(killed.state, WorkerState::Killed);

    let persisted: oah_core::supervisor::state::PersistedState =
        serde_json::from_slice(&fs::read(cfg.state_dir.join("state.json")).unwrap()).unwrap();
    let rec = persisted
        .workers
        .iter()
        .find(|w| w.worker_id == spawned.worker_id)
        .unwrap();
    assert_eq!(rec.state, WorkerState::Killed);

    time::sleep(Duration::from_secs(5)).await;
    assert!(
        !dir.path().join("mark.txt").exists(),
        "Windows Job Object descendant must not outlive Kill"
    );

    let _ = shutdown_tx.send(true);
    handle.await.unwrap();
}

#[tokio::test]
async fn supervisor_stop_if_idle_ignores_passive_event_subscribers() {
    let dir = tempfile::tempdir().unwrap();
    let (env, _home) = test_env(dir.path());
    let (cfg, _shutdown_tx, handle, _info) =
        start_in_process_daemon(&env, Some(Duration::ZERO)).await;

    // Connect a passive event subscriber (simulating Desktop's `ensure_event_forwarder`).
    let mut sub_stream = daemon::connect_authenticated(&cfg.instance_key, &env, IO_TIMEOUT)
        .await
        .unwrap();
    write_request(
        &mut sub_stream,
        &IpcRequest::new(
            1,
            RequestOp::Subscribe(SubscribeParams {
                since_seq: Some(0),
                worker_id: None,
                project_id: None,
                min_severity: None,
            }),
        ),
    )
    .await
    .unwrap();

    // Wait briefly until subscriber is registered.
    let deadline = time::Instant::now() + Duration::from_secs(3);
    loop {
        let info = ping_once(&cfg.instance_key, &env, IO_TIMEOUT)
            .await
            .unwrap();
        if info.active_subscribers >= 1 {
            break;
        }
        assert!(
            time::Instant::now() < deadline,
            "subscriber never registered"
        );
        time::sleep(Duration::from_millis(20)).await;
    }

    // With 0 active workers and >=1 passive subscriber, `Stop(if_idle=true)` MUST still drain.
    let stop_res = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Stop(StopParams {
            force: false,
            if_idle: true,
            reason: Some("desktop_update".into()),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Stopped(res) => res,
        other => panic!("expected Stopped, got {other:?}"),
    };
    assert!(
        stop_res.draining,
        "passive subscribers must not block if_idle stop"
    );
    assert_eq!(stop_res.active_workers, 0);

    // Subscriber receives End frame and daemon exits cleanly.
    let mut saw_end = false;
    let end_deadline = time::Instant::now() + Duration::from_secs(3);
    while time::Instant::now() < end_deadline {
        if let Ok(Ok(resp)) = time::timeout(
            Duration::from_millis(500),
            read_reply::<_, IpcResponse>(&mut sub_stream),
        )
        .await
            && matches!(
                resp.payload,
                ResponsePayload::StreamItem(StreamItem::End { .. })
            )
        {
            saw_end = true;
            break;
        }
    }
    assert!(
        saw_end,
        "subscriber should receive StreamItem::End on drain"
    );
    time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("daemon should exit promptly after if_idle stop")
        .unwrap();
}

#[tokio::test]
async fn supervisor_complete_worker_enforces_cross_project_isolation() {
    let dir = tempfile::tempdir().unwrap();
    let (env, _home) = test_env(dir.path());
    let (cfg, shutdown_tx, handle, _info) =
        start_in_process_daemon(&env, Some(Duration::ZERO)).await;

    let checked_in = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Checkin(CheckinParams {
            project_id: Some("proj-alpha".into()),
            task: "TASK-ISO".into(),
            engine: "codex".into(),
            role: "implementation".into(),
            multiplexer: "orca".into(),
            external_id: Some("pane-1".into()),
            pid: std::process::id(),
            pid_started_at: None,
            cwd: dir.path().display().to_string(),
            worktree: None,
            scope: vec!["src".into()],
            lease_id: Some("lease-alpha".into()),
            lease_expires_at: None,
            bundle_digest: None,
            effort: Some("high".into()),
            stall_warn_secs: Some(60),
            stall_timeout_secs: Some(120),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::CheckedIn(w) => w,
        other => panic!("expected CheckedIn, got {other:?}"),
    };

    // Completing from a different project_id must fail with SUP_SCOPE_VIOLATION.
    let err = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::CompleteWorker(CompleteWorkerParams {
            worker_id: Some(checked_in.worker_id.clone()),
            task: None,
            project_id: Some("proj-beta".into()),
            summary: Some("cross-project hijack attempt".into()),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Error(e) => e,
        other => panic!("expected Error(SUP_SCOPE_VIOLATION), got {other:?}"),
    };
    assert_eq!(err.code, codes::SUP_SCOPE_VIOLATION);

    // Worker must still be active.
    let detail = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Inspect(InspectParams {
            worker_id: checked_in.worker_id.clone(),
            tail_lines: Some(0),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Inspect(d) => d,
        other => panic!("expected Inspect, got {other:?}"),
    };
    assert_eq!(detail.summary.state, WorkerState::Running);

    // Completing from the owning project_id succeeds.
    let completed = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::CompleteWorker(CompleteWorkerParams {
            worker_id: Some(checked_in.worker_id.clone()),
            task: None,
            project_id: Some("proj-alpha".into()),
            summary: Some("legitimate completion".into()),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Completed(w) => w,
        other => panic!("expected Completed, got {other:?}"),
    };
    assert_eq!(completed.state, WorkerState::Succeeded);

    let _ = shutdown_tx.send(true);
    handle.await.unwrap();
}

#[tokio::test]
async fn supervisor_complete_worker_on_managed_worker_does_not_drop_kill_process() {
    let dir = tempfile::tempdir().unwrap();
    let (env, _home) = test_env(dir.path());
    let (cfg, shutdown_tx, handle, _info) =
        start_in_process_daemon(&env, Some(Duration::ZERO)).await;

    #[cfg(unix)]
    let (program, args) = (
        "/bin/sh".to_string(),
        vec![
            "-c".to_string(),
            "echo BEFORE_COMPLETE; sleep 0.4; echo AFTER_COMPLETE; exit 0".to_string(),
        ],
    );
    #[cfg(windows)]
    let (program, args) = (
        std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
            .join(r"System32\cmd.exe")
            .to_string_lossy()
            .into_owned(),
        vec![
            "/D".to_string(),
            "/C".to_string(),
            "echo BEFORE_COMPLETE & ping -n 2 127.0.0.1 >nul & echo AFTER_COMPLETE".to_string(),
        ],
    );

    let spawned = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::Spawn(SpawnParams {
            program,
            args,
            cwd: dir.path().display().to_string(),
            env_overrides: BTreeMap::new(),
            project_id: Some("proj-managed".into()),
            task: "T-MGD-COMPLETE".into(),
            engine: "codex".into(),
            role: "implementation".into(),
            effort: Some("high".into()),
            worktree: None,
            lease_id: None,
            lease_expires_at: None,
            scope: vec![],
            bundle_digest: None,
            timeout_secs: Some(30),
            stall_warn_secs: Some(0),
            stall_timeout_secs: Some(0),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Spawned(w) => w,
        other => panic!("expected Spawned, got {other:?}"),
    };

    // Wait until BEFORE_COMPLETE is observed so we know the managed worker is running.
    let deadline = time::Instant::now() + Duration::from_secs(5);
    loop {
        let detail = match request_once(
            &cfg.instance_key,
            &env,
            RequestOp::Inspect(InspectParams {
                worker_id: spawned.worker_id.clone(),
                tail_lines: Some(50),
            }),
            IO_TIMEOUT,
        )
        .await
        .unwrap()
        {
            ResponsePayload::Inspect(d) => d,
            other => panic!("expected Inspect, got {other:?}"),
        };
        if detail
            .summary
            .tail
            .iter()
            .any(|l| l.text.contains("BEFORE_COMPLETE"))
        {
            break;
        }
        assert!(
            time::Instant::now() < deadline,
            "managed worker did not print BEFORE_COMPLETE"
        );
        time::sleep(Duration::from_millis(20)).await;
    }

    // 1. Task-based CompleteWorker (used by `oah finish`) must NOT match managed workers.
    let task_complete = request_once(
        &cfg.instance_key,
        &env,
        RequestOp::CompleteWorker(CompleteWorkerParams {
            worker_id: None,
            task: Some("T-MGD-COMPLETE".into()),
            project_id: Some("proj-managed".into()),
            summary: Some("Lease finished".into()),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap();
    assert!(
        matches!(
            task_complete,
            ResponsePayload::Error(ref e) if e.code == codes::SUP_WORKER_NOT_FOUND
        ),
        "task-based CompleteWorker must skip managed workers, got {task_complete:?}"
    );

    // 2. Explicit worker_id CompleteWorker on a managed worker must record finish_signaled
    //    WITHOUT dropping ManagedProcess / SIGKILLing the worker mid-flight.
    let signaled = match request_once(
        &cfg.instance_key,
        &env,
        RequestOp::CompleteWorker(CompleteWorkerParams {
            worker_id: Some(spawned.worker_id.clone()),
            task: None,
            project_id: Some("proj-managed".into()),
            summary: Some("finish_signaled from test".into()),
        }),
        IO_TIMEOUT,
    )
    .await
    .unwrap()
    {
        ResponsePayload::Completed(w) => w,
        other => panic!("expected Completed summary, got {other:?}"),
    };
    assert_eq!(
        signaled.state,
        WorkerState::Running,
        "managed worker must remain Running until natural process exit"
    );

    // Wait for natural exit and confirm AFTER_COMPLETE was printed (proving no Drop SIGKILL).
    let exit_deadline = time::Instant::now() + Duration::from_secs(10);
    let final_detail = loop {
        let detail = match request_once(
            &cfg.instance_key,
            &env,
            RequestOp::Inspect(InspectParams {
                worker_id: spawned.worker_id.clone(),
                tail_lines: Some(50),
            }),
            IO_TIMEOUT,
        )
        .await
        .unwrap()
        {
            ResponsePayload::Inspect(d) => d,
            other => panic!("expected Inspect, got {other:?}"),
        };
        if detail.summary.state.is_terminal() {
            break detail;
        }
        assert!(
            time::Instant::now() < exit_deadline,
            "managed worker did not exit naturally"
        );
        time::sleep(Duration::from_millis(30)).await;
    };

    assert_eq!(final_detail.summary.state, WorkerState::Succeeded);
    assert_eq!(final_detail.summary.exit_code, Some(0));
    assert!(
        final_detail
            .summary
            .tail
            .iter()
            .any(|l| l.text.contains("AFTER_COMPLETE")),
        "managed worker must survive CompleteWorker and emit AFTER_COMPLETE, tail={:?}",
        final_detail.summary.tail
    );
    assert_eq!(
        final_detail.last_note.as_deref(),
        Some("finish_signaled from test")
    );

    let _ = shutdown_tx.send(true);
    handle.await.unwrap();
}

#[tokio::test]
async fn supervisor_ensure_started_converges_via_ipc_while_start_lock_is_held() {
    use oah_core::fsx::{FileLock, LockOptions};

    let dir = tempfile::tempdir().unwrap();
    let (env, _home) = test_env(dir.path());
    let fake_bin = dir.path().join("fake-oah-bin");
    fs::write(&fake_bin, b"synthetic-oah-binary-for-convergence-test").unwrap();
    let expected_sha = daemon::binary_sha256(&fake_bin).unwrap();

    let cfg = EffectiveSupervisorConfig::resolve(&env, Some(dir.path()), false, true).unwrap();
    let state_paths = StatePaths::new(cfg.state_dir.clone());
    state_paths.ensure_private_dir().unwrap();

    // Hold `start.lock` before any daemon is live, simulating a slow parallel starter on Windows.
    let held_start_lock =
        FileLock::acquire(&state_paths.start_lock_target, LockOptions::default()).unwrap();

    let opts = ClientOptions {
        project_root: Some(dir.path().to_path_buf()),
        no_supervisor: false,
        isolated: true,
        idle_timeout_secs: Some(30),
        daemon_bin: Some(fake_bin),
    };
    let env_c = env.clone();
    let caller =
        tokio::spawn(
            async move { ensure_started_async(&env_c, StartReason::ExplicitCli, &opts).await },
        );

    // Let caller miss the initial fast-path and enter the `start.lock` polling loop.
    time::sleep(Duration::from_millis(150)).await;

    // Bring up the daemon while `held_start_lock` is STILL held.
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (ready_tx, ready_rx) = oneshot::channel();
    let serve_opts = ServeOptions {
        idle_shutdown_override: Some(Duration::from_secs(30)),
        binary_sha256_override: Some(expected_sha),
        foreground: true,
        shutdown_rx: Some(shutdown_rx),
        ready_tx: Some(Arc::new(Mutex::new(Some(ready_tx)))),
    };
    let env_s = env.clone();
    let cfg_s = cfg.clone();
    let daemon_handle = tokio::spawn(async move {
        daemon::serve(&env_s, cfg_s, serve_opts).await.unwrap();
    });
    let daemon_info = time::timeout(Duration::from_secs(5), ready_rx)
        .await
        .expect("daemon ready timeout")
        .expect("daemon ready channel");

    // Caller must converge on the live daemon via IPC without waiting for `held_start_lock` release.
    let converged = time::timeout(Duration::from_secs(3), caller)
        .await
        .expect("ensure_started_async did not converge while start.lock was held")
        .unwrap()
        .expect("ensure_started_async returned error");
    assert_eq!(converged.pid, daemon_info.pid);
    assert!(!converged.version_drift);

    drop(held_start_lock);
    let _ = shutdown_tx.send(true);
    daemon_handle.await.unwrap();
}

#[test]
fn supervisor_stop_delivers_draining_true_before_single_thread_exit() {
    let dir = tempfile::tempdir().unwrap();
    let (env, _home) = test_env(dir.path());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        let cfg = EffectiveSupervisorConfig::resolve(&env, Some(dir.path()), false, true).unwrap();
        let (ready_tx, ready_rx) = oneshot::channel();
        let serve_opts = ServeOptions {
            idle_shutdown_override: Some(Duration::from_secs(30)),
            binary_sha256_override: Some("stop-test-sha".into()),
            foreground: true,
            shutdown_rx: None,
            ready_tx: Some(Arc::new(Mutex::new(Some(ready_tx)))),
        };
        let env_s = env.clone();
        let cfg_s = cfg.clone();
        let daemon_handle = tokio::spawn(async move {
            daemon::serve(&env_s, cfg_s, serve_opts).await.unwrap();
        });
        let _info = time::timeout(Duration::from_secs(5), ready_rx)
            .await
            .expect("daemon ready timeout")
            .expect("daemon ready channel");

        let reply = request_once(
            &cfg.instance_key,
            &env,
            RequestOp::Stop(StopParams {
                force: false,
                if_idle: false,
                reason: Some("single-thread-stop-test".into()),
            }),
            IO_TIMEOUT,
        )
        .await
        .expect("Stop request must receive reply before daemon exits");
        match reply {
            ResponsePayload::Stopped(res) => {
                assert!(res.draining, "expected draining=true on Stop reply");
                assert_eq!(res.active_workers, 0);
            }
            other => panic!("expected Stopped reply, got {other:?}"),
        }

        time::timeout(Duration::from_secs(5), daemon_handle)
            .await
            .expect("daemon did not exit after Stop")
            .unwrap();
    });
}

#[tokio::test]
async fn subscribe_disconnect_reclaims_permits_and_overload_returns_typed_code() {
    let dir = tempfile::tempdir().unwrap();
    let (env, _home) = test_env(dir.path());
    let cfg = EffectiveSupervisorConfig::resolve(&env, Some(dir.path()), false, true).unwrap();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (ready_tx, ready_rx) = oneshot::channel();
    let serve_opts = ServeOptions {
        idle_shutdown_override: Some(Duration::ZERO),
        binary_sha256_override: Some("overload-test-sha".into()),
        foreground: true,
        shutdown_rx: Some(shutdown_rx),
        ready_tx: Some(Arc::new(Mutex::new(Some(ready_tx)))),
    };
    let env_s = env.clone();
    let cfg_s = cfg.clone();
    let daemon_handle = tokio::spawn(async move {
        daemon::serve_with_max_connections(&env_s, cfg_s, serve_opts, 3)
            .await
            .unwrap();
    });
    let _info = time::timeout(Duration::from_secs(5), ready_rx)
        .await
        .expect("daemon ready timeout")
        .expect("daemon ready channel");

    // 1. Repeatedly subscribe and drop far beyond the connection limit (3) to verify
    //    disconnected subscriber sockets immediately reclaim FDs and Semaphore permits.
    for i in 0..20u64 {
        let mut sub = daemon::connect_authenticated(&cfg.instance_key, &env, IO_TIMEOUT)
            .await
            .unwrap_or_else(|e| panic!("subscribe connect #{i} failed: {e}"));
        let req = oah_core::supervisor::protocol::IpcRequest::new(
            i + 1,
            RequestOp::Subscribe(oah_core::supervisor::protocol::SubscribeParams {
                since_seq: Some(0),
                ..Default::default()
            }),
        );
        oah_core::supervisor::ipc::write_request(&mut sub, &req)
            .await
            .unwrap();
        // Read initial DaemonStarted backlog event, then drop the socket abruptly.
        let _frame: oah_core::supervisor::protocol::IpcResponse =
            time::timeout(IO_TIMEOUT, oah_core::supervisor::ipc::read_reply(&mut sub))
                .await
                .unwrap()
                .unwrap();
        drop(sub);
    }

    // Ping must succeed promptly after 20 abrupt subscriber disconnects and observe all 20
    // subscribers fully reclaimed (`active_subscribers == 0`), far below the 30s keepalive interval.
    let mut all_reclaimed = false;
    for _ in 0..40 {
        if let Ok(info) = ping_once(&cfg.instance_key, &env, IO_TIMEOUT).await
            && info.active_subscribers == 0
        {
            all_reclaimed = true;
            break;
        }
        time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        all_reclaimed,
        "all 20 disconnected subscribers must be reclaimed promptly"
    );

    // 2. Hold all 3 connection permits with active subscribers; a 4th request must receive
    //    `OAH_SUP_IPC_OVERLOADED` instead of `OAH_SUP_IPC_UNAUTHENTICATED: unexpected end of file`.
    let mut held = Vec::new();
    for i in 0..3u64 {
        let mut sub = daemon::connect_authenticated(&cfg.instance_key, &env, IO_TIMEOUT)
            .await
            .unwrap();
        let req = oah_core::supervisor::protocol::IpcRequest::new(
            100 + i,
            RequestOp::Subscribe(oah_core::supervisor::protocol::SubscribeParams {
                since_seq: Some(0),
                ..Default::default()
            }),
        );
        oah_core::supervisor::ipc::write_request(&mut sub, &req)
            .await
            .unwrap();
        let frame: oah_core::supervisor::protocol::IpcResponse =
            time::timeout(IO_TIMEOUT, oah_core::supervisor::ipc::read_reply(&mut sub))
                .await
                .unwrap()
                .unwrap();
        assert!(
            matches!(frame.payload, ResponsePayload::StreamItem(_)),
            "expected StreamItem for held subscriber #{i}, got: {:?}",
            frame.payload
        );
        held.push(sub);
    }

    let overloaded = ping_once(&cfg.instance_key, &env, IO_TIMEOUT)
        .await
        .expect_err("4th connection beyond cap must be rejected");
    assert_eq!(
        overloaded.code(),
        codes::SUP_IPC_OVERLOADED,
        "expected OAH_SUP_IPC_OVERLOADED, got: {overloaded}"
    );

    // 3. Dropping the 3 held subscribers must release permits immediately (< 1s, not 30s keepalive).
    drop(held);
    let mut recovered = false;
    for _ in 0..20 {
        if ping_once(&cfg.instance_key, &env, IO_TIMEOUT).await.is_ok() {
            recovered = true;
            break;
        }
        time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        recovered,
        "daemon must immediately reclaim permits after held subscribers drop"
    );

    let _ = shutdown_tx.send(true);
    time::timeout(Duration::from_secs(5), daemon_handle)
        .await
        .expect("daemon shutdown timeout")
        .unwrap();
}
