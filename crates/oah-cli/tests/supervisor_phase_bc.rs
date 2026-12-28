// `oah mcp serve`, `oah checkin`, `oah checkin heartbeat`, `oah hook pre-commit`, `oah start`/`oah finish`
// Phase B + C 실제 CLI 바이너리 E2E 통합 시험.

use serde_json::{Value, json};
use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn init_git_repo(repo: &Path) {
    let init = Command::new("git")
        .current_dir(repo)
        .args(["init", "--quiet"])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", repo.join("no-git-config"))
        .status()
        .expect("git init");
    assert!(init.success());
    let _ = Command::new("git")
        .current_dir(repo)
        .args(["config", "user.email", "test@example.com"])
        .status();
    let _ = Command::new("git")
        .current_dir(repo)
        .args(["config", "user.name", "OAH Test"])
        .status();
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(repo.join("src/main.rs"), "fn main() {}\n").unwrap();
    let _ = Command::new("git")
        .current_dir(repo)
        .args(["add", "."])
        .status();
    let _ = Command::new("git")
        .current_dir(repo)
        .args(["commit", "-m", "initial", "--quiet"])
        .status();
}

fn oah_in(dir: &Path, oah_home: &Path, args: &[impl AsRef<OsStr>]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_oah"))
        .current_dir(dir)
        .env_remove("OPEN_AGENT_HARNESS_PYTHON")
        .env_remove("_OAH_PYTHON_HANDOFF")
        .env_remove("OAH_NO_SUPERVISOR")
        .env_remove("OAH_SUPERVISOR")
        .env("HOME", dir)
        .env("USERPROFILE", dir)
        .env("OAH_HOME", oah_home)
        .env("OAH_SUPERVISOR_SCOPE", "project")
        .args(args)
        .output()
        .expect("run oah")
}

#[test]
fn cli_mcp_serve_stdio_conformance_and_clean_eof() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let oah_home = dir.path().join("oah-home");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&oah_home).unwrap();
    init_git_repo(&repo);

    // Start a lease with --no-supervisor first so daemon isn't needed for read-only MCP calls.
    let start_out = oah_in(
        &repo,
        &oah_home,
        &[
            "start",
            "--task",
            "CLI-MCP-1",
            "--agent",
            "codex",
            "--scope",
            "src",
            "--no-supervisor",
        ],
    );
    assert!(
        start_out.status.success(),
        "start failed: {}",
        String::from_utf8_lossy(&start_out.stderr)
    );

    let mut child = Command::new(env!("CARGO_BIN_EXE_oah"))
        .current_dir(&repo)
        .env_remove("OPEN_AGENT_HARNESS_PYTHON")
        .env_remove("_OAH_PYTHON_HANDOFF")
        .env_remove("OAH_NO_SUPERVISOR")
        .env_remove("OAH_SUPERVISOR")
        .env("HOME", dir.path())
        .env("USERPROFILE", dir.path())
        .env("OAH_HOME", &oah_home)
        .env("OAH_SUPERVISOR_SCOPE", "project")
        .args(["mcp", "serve", "--no-auto-start", "--isolated"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn oah mcp serve");

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    let mut call = |msg: Value| -> Value {
        let line = serde_json::to_string(&msg).unwrap();
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
        let mut resp = String::new();
        stdout.read_line(&mut resp).unwrap();
        serde_json::from_str(&resp).unwrap()
    };

    let init = call(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": "2025-11-25" }
    }));
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(init["result"]["serverInfo"]["name"], "oah-supervisor");

    let list = call(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list"
    }));
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 6);

    let bundle = call(json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "oah_rule_bundle",
            "arguments": { "engine": "claude", "task": "CLI-MCP-1" }
        }
    }));
    assert_eq!(bundle["result"]["isError"], false);
    let b_json: Value =
        serde_json::from_str(bundle["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(b_json["effective_effort_cap"], "high");

    let leases = call(json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {
            "name": "oah_lease_status",
            "arguments": { "task": "CLI-MCP-1" }
        }
    }));
    assert_eq!(leases["result"]["isError"], false);
    let l_json: Value =
        serde_json::from_str(leases["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(l_json["leases"][0]["task"], "CLI-MCP-1");

    // Close stdin -> clean EOF exit 0.
    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success(), "oah mcp serve did not exit 0 on EOF");
}

#[test]
fn cli_checkin_heartbeat_precommit_guard_and_finish_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let oah_home = dir.path().join("oah-home");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&oah_home).unwrap();
    init_git_repo(&repo);

    // 1. Start a lease (`oah start` auto-starts Supervisor daemon in isolated project scope).
    let start_out = oah_in(
        &repo,
        &oah_home,
        &[
            "start", "--task", "EXT-1", "--agent", "codex", "--scope", "src",
        ],
    );
    assert!(
        start_out.status.success(),
        "start failed: {}",
        String::from_utf8_lossy(&start_out.stderr)
    );

    // 2. External worker checks in with `oah checkin`.
    let ci_out = oah_in(
        &repo,
        &oah_home,
        &[
            "checkin",
            "--task",
            "EXT-1",
            "--engine",
            "codex",
            "--multiplexer",
            "orca",
            "--scope",
            "src",
            "--effort",
            "max",
            "--emit-bundle",
            "--isolated",
            "--json",
        ],
    );
    assert!(
        ci_out.status.success(),
        "checkin failed: stdout={} stderr={}",
        String::from_utf8_lossy(&ci_out.stdout),
        String::from_utf8_lossy(&ci_out.stderr)
    );
    let ci_val: Value = serde_json::from_slice(&ci_out.stdout).unwrap();
    let worker_id = ci_val["worker"]["worker_id"].as_str().unwrap().to_string();
    assert_eq!(ci_val["worker"]["multiplexer"], "orca");
    assert_eq!(ci_val["worker"]["effort"], "high");
    assert!(
        ci_val["bundle"]["bundle_digest"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    assert!(ci_val["bundle_header"].as_str().is_some());

    // 3. Heartbeat via `oah checkin heartbeat --worker <id> --json`.
    let hb_out = oah_in(
        &repo,
        &oah_home,
        &[
            "checkin",
            "heartbeat",
            "--worker",
            &worker_id,
            "--note",
            "running tests",
            "--isolated",
            "--json",
        ],
    );
    assert!(
        hb_out.status.success(),
        "heartbeat failed: stdout={} stderr={}",
        String::from_utf8_lossy(&hb_out.stdout),
        String::from_utf8_lossy(&hb_out.stderr)
    );
    let hb_val: Value = serde_json::from_slice(&hb_out.stdout).unwrap();
    assert_eq!(hb_val["worker_id"], worker_id);

    // 4. Stage an out-of-scope file and verify `oah hook pre-commit` blocks with OAH_SUP_SCOPE_VIOLATION.
    fs::write(repo.join("FORBIDDEN.txt"), "bad edit\n").unwrap();
    let _ = Command::new("git")
        .current_dir(&repo)
        .args(["add", "FORBIDDEN.txt"])
        .status();
    let pre_out = oah_in(&repo, &oah_home, &["hook", "pre-commit"]);
    assert!(
        !pre_out.status.success(),
        "pre-commit should block out-of-scope file"
    );
    let pre_err = String::from_utf8_lossy(&pre_out.stderr);
    assert!(
        pre_err.contains("OAH_SUP_SCOPE_VIOLATION"),
        "expected OAH_SUP_SCOPE_VIOLATION, got: {pre_err}"
    );

    // Unstage and remove out-of-scope file.
    let _ = Command::new("git")
        .current_dir(&repo)
        .args(["reset", "HEAD", "FORBIDDEN.txt"])
        .status();
    fs::remove_file(repo.join("FORBIDDEN.txt")).unwrap();

    // 5. `oah finish` completes the lease and marks the bound external worker Succeeded!
    let fin_out = oah_in(
        &repo,
        &oah_home,
        &[
            "finish",
            "--task",
            "EXT-1",
            "--agent",
            "codex",
            "--summary",
            "completed cleanly",
            "--allow-structural",
        ],
    );
    assert!(
        fin_out.status.success(),
        "finish failed: stdout={} stderr={}",
        String::from_utf8_lossy(&fin_out.stdout),
        String::from_utf8_lossy(&fin_out.stderr)
    );

    let inspect_out = oah_in(
        &repo,
        &oah_home,
        &["supervisor", "inspect", &worker_id, "--isolated", "--json"],
    );
    assert!(inspect_out.status.success());
    let detail: Value = serde_json::from_slice(&inspect_out.stdout).unwrap();
    assert_eq!(detail["summary"]["state"], "succeeded");

    // 6. Clean up daemon.
    let _ = oah_in(
        &repo,
        &oah_home,
        &["supervisor", "stop", "--force", "--isolated", "--json"],
    );
}

#[test]
fn cli_oah_finish_inside_managed_worker_does_not_trigger_premature_drop_kill() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let oah_home = dir.path().join("oah-home");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&oah_home).unwrap();
    init_git_repo(&repo);

    // 1. Start a lease (`oah start` auto-starts the project-scoped Supervisor daemon).
    let start_out = oah_in(
        &repo,
        &oah_home,
        &[
            "start",
            "--task",
            "MGD-FIN-1",
            "--agent",
            "codex",
            "--scope",
            "src",
        ],
    );
    assert!(
        start_out.status.success(),
        "start failed: {}",
        String::from_utf8_lossy(&start_out.stderr)
    );

    // Ensure the isolated project-scoped Supervisor daemon is explicitly started and ready.
    let sup_start_out = oah_in(
        &repo,
        &oah_home,
        &["supervisor", "start", "--isolated", "--json"],
    );
    assert!(
        sup_start_out.status.success(),
        "supervisor start failed: stdout={} stderr={}",
        String::from_utf8_lossy(&sup_start_out.stdout),
        String::from_utf8_lossy(&sup_start_out.stderr)
    );

    // 2. Spawn a real managed worker whose process runs `oah finish` for the active lease,
    //    then sleeps briefly and prints `POST_FINISH_ALIVE` before exiting 0.
    //    If `CompleteWorker` prematurely dropped `ManagedProcess`, `Drop` would SIGKILL /
    //    TerminateJobObject the process group mid-`oah finish` before `OAH_LEASE_FINISHED`
    //    or `POST_FINISH_ALIVE` is printed.
    let oah_exe = env!("CARGO_BIN_EXE_oah");
    let mut env = oah_core::paths::Env::new(&repo).unwrap();
    for (k, v) in std::env::vars_os() {
        env.set(k, v);
    }
    let env = env
        .without("OPEN_AGENT_HARNESS_PYTHON")
        .without("_OAH_PYTHON_HANDOFF")
        .without("OAH_NO_SUPERVISOR")
        .without("OAH_SUPERVISOR")
        .with("HOME", &repo)
        .with("USERPROFILE", &repo)
        .with("OAH_HOME", &oah_home)
        .with("OAH_SUPERVISOR_SCOPE", "project");
    let canonical_repo = fs::canonicalize(&repo).unwrap();
    let project_id = oah_core::paths::folder_id(&canonical_repo);

    let mut env_overrides = std::collections::BTreeMap::new();
    env_overrides.insert("HOME".into(), repo.display().to_string());
    env_overrides.insert("USERPROFILE".into(), repo.display().to_string());
    env_overrides.insert("OAH_HOME".into(), oah_home.display().to_string());
    env_overrides.insert("OAH_SUPERVISOR_SCOPE".into(), "project".into());
    env_overrides.insert("OAH_BIN".into(), oah_exe.to_string());

    #[cfg(unix)]
    let (program, args) = (
        "/bin/sh".to_string(),
        vec![
            "-c".to_string(),
            "\"$OAH_BIN\" finish --task MGD-FIN-1 --agent codex --summary 'managed finish ok' --allow-structural && sleep 0.15 && echo POST_FINISH_ALIVE".to_string(),
        ],
    );
    #[cfg(windows)]
    let (program, args) = {
        let system_root = std::env::var_os("SystemRoot")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
        env_overrides.insert("SystemRoot".into(), system_root.display().to_string());
        // Write a tiny `.cmd` helper outside `repo` so `git status` stays clean (`changed=0`)
        // while avoiding PowerShell 5.1 CLR/stdin/module hangs under stripped daemon environments
        // and `CreateProcessW` quote-escaping mismatches with inline `cmd.exe /C` strings.
        let script = dir.path().join("managed_finish.cmd");
        fs::write(
            &script,
            "@echo off\r\n\"%OAH_BIN%\" finish --task MGD-FIN-1 --agent codex --summary \"managed finish ok\" --allow-structural || exit /B %ERRORLEVEL%\r\n\"%SystemRoot%\\System32\\PING.EXE\" -n 2 127.0.0.1 >NUL\r\necho POST_FINISH_ALIVE\r\n",
        )
        .unwrap();
        (
            system_root
                .join(r"System32\cmd.exe")
                .to_string_lossy()
                .into_owned(),
            vec![
                "/D".to_string(),
                "/C".to_string(),
                script.to_string_lossy().into_owned(),
            ],
        )
    };

    let sup_opts = oah_core::supervisor::ClientOptions {
        project_root: Some(repo.clone()),
        isolated: true,
        daemon_bin: Some(std::path::PathBuf::from(oah_exe)),
        ..Default::default()
    };
    let spawned = oah_core::supervisor::spawn_worker(
        &env,
        oah_core::supervisor::protocol::SpawnParams {
            program,
            args,
            cwd: repo.display().to_string(),
            env_overrides,
            project_id: Some(project_id),
            task: "MGD-FIN-1".into(),
            engine: "codex".into(),
            role: "implementation".into(),
            effort: Some("high".into()),
            worktree: None,
            lease_id: None,
            lease_expires_at: None,
            scope: vec!["src".into()],
            bundle_digest: None,
            timeout_secs: Some(30),
            stall_warn_secs: Some(0),
            stall_timeout_secs: Some(0),
        },
        &sup_opts,
    )
    .expect("spawn managed worker");

    // 3. Wait for managed worker to finish naturally and verify both markers were captured.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let final_detail = loop {
        let inspect_out = oah_in(
            &repo,
            &oah_home,
            &[
                "supervisor",
                "inspect",
                &spawned.worker_id,
                "--tail",
                "100",
                "--isolated",
                "--json",
            ],
        );
        assert!(
            inspect_out.status.success(),
            "inspect failed: {}",
            String::from_utf8_lossy(&inspect_out.stderr)
        );
        let detail: Value = serde_json::from_slice(&inspect_out.stdout).unwrap();
        let state = detail["summary"]["state"].as_str().unwrap_or("");
        if matches!(state, "succeeded" | "failed" | "killed" | "timed_out") {
            break detail;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for managed worker to finish: {detail}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    };

    assert_eq!(
        final_detail["summary"]["state"], "succeeded",
        "managed worker should exit succeeded, detail={final_detail}"
    );
    assert_eq!(final_detail["summary"]["exit_code"], 0);
    let tail_lines: Vec<&str> = final_detail["summary"]["tail"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|l| l["text"].as_str())
        .collect();
    assert!(
        tail_lines.iter().any(|l| l.contains("OAH_LEASE_FINISHED")),
        "expected OAH_LEASE_FINISHED in managed worker tail, got {tail_lines:?}"
    );
    assert!(
        tail_lines.iter().any(|l| l.contains("POST_FINISH_ALIVE")),
        "expected POST_FINISH_ALIVE after oah finish (no premature Drop kill), got {tail_lines:?}"
    );

    let _ = oah_in(
        &repo,
        &oah_home,
        &["supervisor", "stop", "--force", "--isolated", "--json"],
    );
}

#[test]
fn cli_start_renew_release_syncs_and_worktree_reconciles_in_supervisor() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let worktree = dir.path().join("orca").join("workspaces").join("wt-1");
    let oah_home = dir.path().join("oah-home");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(worktree.parent().unwrap()).unwrap();
    fs::create_dir_all(&oah_home).unwrap();
    init_git_repo(&repo);

    // Create a linked git worktree under an Orca-style workspace path.
    let wt_status = Command::new("git")
        .current_dir(&repo)
        .args([
            "worktree",
            "add",
            "-b",
            "feat/wt-sync",
            worktree.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(wt_status.success(), "git worktree add failed");

    // Use a shared per-user daemon (the real Desktop/CLI default) instead of isolated scope
    // so main checkout and linked worktree talk to the same daemon instance.
    let run_shared = |cwd: &Path, args: &[&str]| -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_oah"));
        cmd.current_dir(cwd)
            .env_remove("OPEN_AGENT_HARNESS_PYTHON")
            .env_remove("_OAH_PYTHON_HANDOFF")
            .env_remove("OAH_NO_SUPERVISOR")
            .env_remove("OAH_SUPERVISOR")
            .env_remove("OAH_SUPERVISOR_SCOPE")
            .env_remove("ORCA_TERMINAL_ID")
            .env_remove("ORCA_DISPATCH_ID")
            .env_remove("ORCA_WORKTREE")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env("HOME", dir.path())
            .env("USERPROFILE", dir.path())
            .env("OAH_HOME", &oah_home)
            .args(args);
        cmd.output().expect("run oah")
    };

    // 1. `oah start` inside the linked worktree auto-registers a lease-tracked worker.
    let start_out = run_shared(
        &worktree,
        &[
            "start",
            "--task",
            "WT-SYNC-1",
            "--agent",
            "codex",
            "--scope",
            "src",
        ],
    );
    assert!(
        start_out.status.success(),
        "start in worktree failed: {}",
        String::from_utf8_lossy(&start_out.stderr)
    );

    // 2. Querying `oah supervisor status --json` from the MAIN checkout sees the worktree worker
    //    under the same canonical repository project_id.
    let st_main = run_shared(&repo, &["supervisor", "status", "--json"]);
    assert!(
        st_main.status.success(),
        "status from main failed: {}",
        String::from_utf8_lossy(&st_main.stderr)
    );
    let main_val: Value = serde_json::from_slice(&st_main.stdout).unwrap();
    let main_workers = main_val["workers"].as_array().unwrap();
    assert_eq!(main_workers.len(), 1, "expected 1 worker: {main_val}");
    assert_eq!(main_workers[0]["task"], "WT-SYNC-1");
    assert_eq!(main_workers[0]["engine"], "codex");
    assert_eq!(main_workers[0]["origin"], "external");
    assert_eq!(main_workers[0]["multiplexer"], "orca");
    assert_eq!(main_workers[0]["state"], "running");
    assert_eq!(main_workers[0]["health"], "healthy");
    assert!(main_workers[0]["pid"].is_null());
    let main_project_id = main_workers[0]["project_id"].as_str().unwrap().to_string();

    // 3. Querying from the linked worktree returns the exact same worker without duplicates.
    let st_wt = run_shared(&worktree, &["supervisor", "status", "--json"]);
    assert!(st_wt.status.success());
    let wt_val: Value = serde_json::from_slice(&st_wt.stdout).unwrap();
    let wt_workers = wt_val["workers"].as_array().unwrap();
    assert_eq!(
        wt_workers.len(),
        1,
        "expected 1 worker from worktree: {wt_val}"
    );
    assert_eq!(wt_workers[0]["worker_id"], main_workers[0]["worker_id"]);
    assert_eq!(wt_workers[0]["project_id"], main_project_id);

    // 4. `oah renew` updates the worker in place without creating duplicates.
    let renew_out = run_shared(
        &worktree,
        &[
            "renew",
            "--task",
            "WT-SYNC-1",
            "--agent",
            "codex",
            "--ttl-hours",
            "6",
        ],
    );
    assert!(
        renew_out.status.success(),
        "renew failed: {}",
        String::from_utf8_lossy(&renew_out.stderr)
    );
    let st_after_renew = run_shared(&repo, &["supervisor", "status", "--json"]);
    let renew_val: Value = serde_json::from_slice(&st_after_renew.stdout).unwrap();
    assert_eq!(renew_val["workers"].as_array().unwrap().len(), 1);

    // 4b. Supervising check across worktree boundary:
    //     stage an out-of-scope file inside the linked worktree, run `oah hook pre-commit`,
    //     and confirm the `ScopeViolation` Watchdog alert is visible from the MAIN checkout.
    fs::write(worktree.join("OUTSIDE.txt"), "out of scope\n").unwrap();
    let _ = Command::new("git")
        .current_dir(&worktree)
        .args(["add", "OUTSIDE.txt"])
        .status();
    let pre_out = run_shared(&worktree, &["hook", "pre-commit"]);
    assert!(
        !pre_out.status.success(),
        "pre-commit in worktree should block out-of-scope file"
    );
    let ev_main = run_shared(
        &repo,
        &["supervisor", "events", "--severity", "error", "--json"],
    );
    assert!(ev_main.status.success());
    let ev_val: Value = serde_json::from_slice(&ev_main.stdout).unwrap();
    assert!(
        ev_val["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "scope_violation" && e["task"] == "WT-SYNC-1"),
        "expected worktree scope_violation alert visible from main checkout: {ev_val}"
    );
    // Also verify `check_evidence` invoked from the MAIN checkout evaluates the worktree's
    // working-tree scope violations and worktree GATES.md rather than the clean main repo.
    let wt_ledger = worktree
        .join(".oah")
        .join("tasks")
        .join("WT-SYNC-1")
        .join("GATES.md");
    fs::create_dir_all(wt_ledger.parent().unwrap()).unwrap();
    fs::write(
        &wt_ledger,
        "# Gates: WT-SYNC-1\n\n- [ ] G1: Sample gate\n  CHECK: echo ok\n",
    )
    .unwrap();
    let mut check_env = oah_core::paths::Env::new(&repo).unwrap();
    for (k, v) in std::env::vars_os() {
        check_env.set(k, v);
    }
    let check_env = check_env
        .with("HOME", dir.path())
        .with("USERPROFILE", dir.path())
        .with("OAH_HOME", &oah_home);
    let report = oah_core::supervisor::evidence::check_evidence(
        &check_env,
        &oah_core::supervisor::evidence::EvidenceCheckRequest {
            project_root: repo.clone(),
            task: "WT-SYNC-1".into(),
            worker_id: None,
            strict: true,
        },
    )
    .unwrap();
    assert!(
        !report.passed,
        "evidence check from main checkout must catch worktree violations: {report:?}"
    );
    assert!(
        report.out_of_scope_files.iter().any(|f| f == "OUTSIDE.txt"),
        "expected OUTSIDE.txt from worktree in out_of_scope_files: {report:?}"
    );
    assert!(
        report.missing_gates.iter().any(|g| g.starts_with("G1")),
        "expected worktree GATES.md gate G1 in missing_gates: {report:?}"
    );
    // Clean up worktree test file before continuing.
    let _ = Command::new("git")
        .current_dir(&worktree)
        .args(["reset", "HEAD", "OUTSIDE.txt"])
        .status();
    let _ = fs::remove_file(worktree.join("OUTSIDE.txt"));
    let _ = fs::remove_file(&wt_ledger);

    // 5. Stop and restart daemon: pre-existing active lease is reconciled automatically on status!
    let _ = run_shared(&repo, &["supervisor", "stop", "--force", "--json"]);
    let restart_out = run_shared(&repo, &["supervisor", "start", "--json"]);
    assert!(restart_out.status.success());

    let st_reconciled = run_shared(&repo, &["supervisor", "status", "--json"]);
    assert!(st_reconciled.status.success());
    let rec_val: Value = serde_json::from_slice(&st_reconciled.stdout).unwrap();
    let active_after_restart: Vec<&Value> = rec_val["workers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["state"] == "running")
        .collect();
    assert_eq!(
        active_after_restart.len(),
        1,
        "expected reconciled active worker after daemon restart: {rec_val}"
    );
    let reconciled_id = active_after_restart[0]["worker_id"]
        .as_str()
        .unwrap()
        .to_string();

    // 6. Operator killing the reconciled worker must NOT resurrect that same lease_id on next status.
    let kill_out = run_shared(
        &repo,
        &["supervisor", "kill", &reconciled_id, "--force", "--json"],
    );
    assert!(
        kill_out.status.success(),
        "kill failed: {}",
        String::from_utf8_lossy(&kill_out.stderr)
    );
    let st_after_kill = run_shared(&repo, &["supervisor", "status", "--json"]);
    let kill_val: Value = serde_json::from_slice(&st_after_kill.stdout).unwrap();
    let active_after_kill: Vec<&Value> = kill_val["workers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["state"] == "running")
        .collect();
    assert!(
        active_after_kill.is_empty(),
        "killed lease must not resurrect on status: {kill_val}"
    );

    // 7. Release WT-SYNC-1, start WT-SYNC-2, verify it registers, then `oah release` completes it.
    let rel1 = run_shared(
        &worktree,
        &[
            "release",
            "--task",
            "WT-SYNC-1",
            "--agent",
            "codex",
            "--reason",
            "cleanup",
        ],
    );
    assert!(rel1.status.success());

    let start2 = run_shared(
        &worktree,
        &[
            "start",
            "--task",
            "WT-SYNC-2",
            "--agent",
            "claude",
            "--scope",
            "src",
        ],
    );
    assert!(start2.status.success());
    let st2 = run_shared(&repo, &["supervisor", "status", "--json"]);
    let st2_val: Value = serde_json::from_slice(&st2.stdout).unwrap();
    let active2: Vec<&Value> = st2_val["workers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["state"] == "running")
        .collect();
    assert_eq!(active2.len(), 1);
    assert_eq!(active2[0]["task"], "WT-SYNC-2");
    assert_eq!(active2[0]["engine"], "claude");

    let rel2 = run_shared(
        &worktree,
        &[
            "release",
            "--task",
            "WT-SYNC-2",
            "--agent",
            "claude",
            "--reason",
            "done early",
        ],
    );
    assert!(rel2.status.success());
    let st2_after = run_shared(&repo, &["supervisor", "status", "--json"]);
    let st2_after_val: Value = serde_json::from_slice(&st2_after.stdout).unwrap();
    let active2_after: Vec<&Value> = st2_after_val["workers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["state"] == "running")
        .collect();
    assert!(
        active2_after.is_empty(),
        "released lease worker must no longer be running: {st2_after_val}"
    );

    let _ = run_shared(&repo, &["supervisor", "stop", "--force", "--json"]);
}

#[test]
fn cli_merged_worktree_branch_auto_releases_lease_and_completes_worker() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let worktree = dir.path().join("orca").join("workspaces").join("wt-merge");
    let oah_home = dir.path().join("oah-home");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(worktree.parent().unwrap()).unwrap();
    fs::create_dir_all(&oah_home).unwrap();
    init_git_repo(&repo);

    let wt_status = Command::new("git")
        .current_dir(&repo)
        .args([
            "worktree",
            "add",
            "-b",
            "feat/landed-pr",
            worktree.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(wt_status.success(), "git worktree add failed");

    let run_shared = |cwd: &Path, args: &[&str]| -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_oah"));
        cmd.current_dir(cwd)
            .env_remove("OPEN_AGENT_HARNESS_PYTHON")
            .env_remove("_OAH_PYTHON_HANDOFF")
            .env_remove("OAH_NO_SUPERVISOR")
            .env_remove("OAH_SUPERVISOR")
            .env_remove("OAH_SUPERVISOR_SCOPE")
            .env("HOME", dir.path())
            .env("USERPROFILE", dir.path())
            .env("OAH_HOME", &oah_home)
            .args(args);
        cmd.output().expect("run oah")
    };

    // 1. Start a lease on the fresh feature branch (`wt_head == head_at_start`).
    let start_out = run_shared(
        &worktree,
        &[
            "start", "--task", "LANDED-1", "--agent", "codex", "--scope", "src",
        ],
    );
    assert!(
        start_out.status.success(),
        "start failed: {}",
        String::from_utf8_lossy(&start_out.stderr)
    );

    // Fresh branch with no commits yet must NEVER be auto-released!
    let st_fresh = run_shared(&repo, &["supervisor", "status", "--json"]);
    let fresh_val: Value = serde_json::from_slice(&st_fresh.stdout).unwrap();
    assert_eq!(
        fresh_val["workers"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|w| w["state"] == "running")
            .count(),
        1,
        "fresh branch lease must remain active: {fresh_val}"
    );

    // 1b. Syncing a fresh feature branch with newer main commits (`git merge --ff-only main`
    //     or `git rebase main`) and advancing main further must NEVER falsely auto-release!
    let git_in = |dir: &Path, args: &[&str]| {
        let status = Command::new("git")
            .current_dir(dir)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} in {} failed", dir.display());
    };
    let default_branch = String::from_utf8(
        Command::new("git")
            .current_dir(&repo)
            .args(["symbolic-ref", "--short", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();
    fs::write(repo.join("README.md"), "main advance 1\n").unwrap();
    git_in(&repo, &["add", "README.md"]);
    git_in(&repo, &["commit", "-m", "chore: advance main 1"]);
    git_in(&worktree, &["merge", "--ff-only", &default_branch]);
    fs::write(repo.join("README.md"), "main advance 2\n").unwrap();
    git_in(&repo, &["add", "README.md"]);
    git_in(&repo, &["commit", "-m", "chore: advance main 2"]);

    let st_synced = run_shared(&repo, &["supervisor", "status", "--json"]);
    let synced_val: Value = serde_json::from_slice(&st_synced.stdout).unwrap();
    assert_eq!(
        synced_val["workers"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|w| w["state"] == "running")
            .count(),
        1,
        "fast-forwarded/rebased branch on main's first-parent line must remain active: {synced_val}"
    );

    // 2. Commit work on the feature branch (still unmerged -> must remain active!).
    fs::write(worktree.join("src/feature.rs"), "pub fn landed() {}\n").unwrap();
    let git_wt = |args: &[&str]| {
        let status = Command::new("git")
            .current_dir(&worktree)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    };
    git_wt(&["add", "src/feature.rs"]);
    git_wt(&["commit", "-m", "feat: add landed feature"]);

    let st_unmerged = run_shared(&repo, &["supervisor", "status", "--json"]);
    let unmerged_val: Value = serde_json::from_slice(&st_unmerged.stdout).unwrap();
    assert_eq!(
        unmerged_val["workers"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|w| w["state"] == "running")
            .count(),
        1,
        "unmerged feature branch lease must remain active: {unmerged_val}"
    );

    // 3. Merge the feature branch into the main checkout (simulating a merged GitHub PR
    //    where the agent exited without calling `oah finish` or `oah release`).
    let merge_status = Command::new("git")
        .current_dir(&repo)
        .args([
            "merge",
            "--no-ff",
            "feat/landed-pr",
            "-m",
            "Merge pull request #99",
        ])
        .status()
        .unwrap();
    assert!(merge_status.success(), "git merge failed");

    // 4. `oah supervisor status` detects the merged feature branch, auto-releases the lease,
    //    and marks the Supervisor worker `succeeded`.
    let st_merged = run_shared(&repo, &["supervisor", "status", "--json"]);
    assert!(st_merged.status.success());
    let merged_val: Value = serde_json::from_slice(&st_merged.stdout).unwrap();
    let active_after_merge: Vec<&Value> = merged_val["workers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["state"] == "running")
        .collect();
    assert!(
        active_after_merge.is_empty(),
        "merged branch worker must no longer be running: {merged_val}"
    );
    assert!(
        merged_val["workers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["task"] == "LANDED-1" && w["state"] == "succeeded"),
        "merged branch worker should transition to succeeded: {merged_val}"
    );

    let leases_after = run_shared(&repo, &["status", "--json"]);
    assert!(leases_after.status.success());
    let leases_val: Value = serde_json::from_slice(&leases_after.stdout).unwrap();
    assert!(
        leases_val["leases"].as_array().unwrap().is_empty(),
        "merged branch lease must be auto-released: {leases_val}"
    );

    // 5. Already-expired (`stale == true`) leases:
    //    - An unmerged expired lease must remain on disk so its expired warning stays visible.
    //    - Once that branch merges into `main`, `oah supervisor status` must auto-release it
    //      even though it is already expired.
    let wt_exp = dir.path().join("wt-landed-expired");
    let wt_exp_status = Command::new("git")
        .current_dir(&repo)
        .args([
            "worktree",
            "add",
            "-b",
            "feat/landed-expired",
            wt_exp.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(wt_exp_status.success());
    fs::create_dir_all(wt_exp.join("src")).unwrap();

    let start_exp = run_shared(
        &wt_exp,
        &[
            "start",
            "--task",
            "LANDED-EXP-1",
            "--agent",
            "codex",
            "--scope",
            "src",
            "--json",
        ],
    );
    assert!(start_exp.status.success());
    // Force `expires_at` into the past to simulate an already-expired lease.
    let leases_path = repo.join(".git/oah/leases.json");
    let mut leases_doc: Value = serde_json::from_slice(&fs::read(&leases_path).unwrap()).unwrap();
    for entry in leases_doc["leases"].as_array_mut().unwrap() {
        if entry["task"] == "LANDED-EXP-1" {
            entry["expires_at"] = Value::String("2020-01-01T00:00:00Z".into());
        }
    }
    fs::write(
        &leases_path,
        serde_json::to_vec_pretty(&leases_doc).unwrap(),
    )
    .unwrap();

    fs::write(wt_exp.join("src/expired_feature.rs"), "pub fn exp() {}\n").unwrap();
    for args in [
        &["add", "src/expired_feature.rs"][..],
        &["commit", "-m", "feat: add expired feature"][..],
    ] {
        assert!(
            Command::new("git")
                .current_dir(&wt_exp)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }

    // Unmerged expired lease MUST NOT be auto-released.
    let st_exp_unmerged = run_shared(&repo, &["supervisor", "status", "--json"]);
    assert!(st_exp_unmerged.status.success());
    let leases_exp_unmerged = run_shared(&repo, &["status", "--json"]);
    let exp_unmerged_val: Value = serde_json::from_slice(&leases_exp_unmerged.stdout).unwrap();
    assert_eq!(
        exp_unmerged_val["leases"].as_array().unwrap().len(),
        1,
        "unmerged expired lease must remain visible: {exp_unmerged_val}"
    );

    // Merge the expired worktree's branch into main -> now reconcile MUST auto-release it.
    assert!(
        Command::new("git")
            .current_dir(&repo)
            .args([
                "merge",
                "--no-ff",
                "feat/landed-expired",
                "-m",
                "Merge pull request #100",
            ])
            .status()
            .unwrap()
            .success()
    );
    let st_exp_merged = run_shared(&repo, &["supervisor", "status", "--json"]);
    assert!(st_exp_merged.status.success());
    let leases_exp_merged = run_shared(&repo, &["status", "--json"]);
    let exp_merged_val: Value = serde_json::from_slice(&leases_exp_merged.stdout).unwrap();
    assert!(
        exp_merged_val["leases"].as_array().unwrap().is_empty(),
        "already-expired lease whose branch merged into main must be auto-released: {exp_merged_val}"
    );

    let _ = run_shared(&repo, &["supervisor", "stop", "--force", "--json"]);
}
