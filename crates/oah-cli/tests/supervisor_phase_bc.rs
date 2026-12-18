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
