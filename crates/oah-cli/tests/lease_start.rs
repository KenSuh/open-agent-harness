use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

fn command(program: &str, repo: &Path) -> Command {
    let mut command = Command::new(program);
    command.env_clear().current_dir(repo);
    for key in ["PATH", "SYSTEMROOT", "WINDIR"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", repo.join("absent-git-config"));
    command
}

#[test]
fn competing_starts_publish_one_lease_and_keep_older_state() {
    let fixture = tempfile::tempdir().unwrap();
    let repo = fixture.path().canonicalize().unwrap();
    let init = command("git", &repo)
        .args(["init", "--quiet"])
        .output()
        .unwrap();
    assert!(init.status.success(), "{init:?}");
    let state = repo.join(".git/oah");
    fs::create_dir(&state).unwrap();
    let document = state.join("leases.json");
    let previous = json!({
        "task": "older", "agent": "codex", "id": "old-lease", "scope": ["outside"],
        "note": "retained", "worktree": &repo,
        "created_at": "2000-01-01T00:00:00Z", "expires_at": "2099-01-01T00:00:00Z",
        "future": {"metadata": [1, 2, 3]}
    });
    let outer = json!({"version": 1, "leases": [&previous], "future": "keep"});
    fs::write(&document, serde_json::to_vec(&outer).unwrap()).unwrap();

    let start = |task| {
        command(env!("CARGO_BIN_EXE_oah"), &repo)
            .env("OPEN_AGENT_HARNESS_PYTHON", repo.join("absent-python"))
            .args([
                "start", "--task", task, "--agent", "codex", "--scope", "src", "--json",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = start("first");
    let second = start("second");
    let outcomes = [
        first.wait_with_output().unwrap(),
        second.wait_with_output().unwrap(),
    ];
    let successes: Vec<_> = outcomes.iter().filter(|run| run.status.success()).collect();
    assert_eq!(successes.len(), 1, "{outcomes:?}");
    let failed = outcomes.iter().find(|run| !run.status.success()).unwrap();
    assert_eq!(failed.status.code(), Some(1));
    assert!(
        failed.stderr.starts_with(b"OAH_LEASE_CONFLICT:"),
        "{failed:?}"
    );
    let winner: Value = serde_json::from_slice(&successes[0].stdout).unwrap();
    let live: Value = serde_json::from_slice(&fs::read(&document).unwrap()).unwrap();
    assert_eq!(live["future"], outer["future"]);
    assert_eq!(live["leases"][0], previous);
    assert_eq!(live["leases"].as_array().unwrap().len(), 2);
    assert_eq!(live["leases"][1]["id"], winner["id"]);
    assert_eq!(live["leases"][1]["generation"], 1);
    let event: Value =
        serde_json::from_slice(&fs::read(state.join("events.jsonl")).unwrap()).unwrap();
    assert_eq!(event["event"], "lease_started");
    assert_eq!(event["lease_id"], winner["id"]);
    assert!(!state.join("transaction.json").exists());
}
