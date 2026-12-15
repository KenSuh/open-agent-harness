use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};

const NOTE_ARGS: &[&str] = &[
    "log",
    "--task",
    "task-1",
    "--agent",
    "Agent_2",
    "--message",
    "note",
];
const EMPTY: &[u8] = b"{\n  \"leases\": [],\n  \"version\": 1\n}\n";

fn command(program: &str, cwd: &Path) -> Command {
    let mut command = Command::new(program);
    command.env_clear().current_dir(cwd);
    for key in ["PATH", "SYSTEMROOT", "WINDIR"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command.env("GIT_CONFIG_NOSYSTEM", "1");
    command.env("GIT_CONFIG_GLOBAL", cwd.join("unused-git-config"));
    command
}

fn repo() -> tempfile::TempDir {
    let repo = tempfile::tempdir().unwrap();
    let output = command("git", repo.path())
        .args(["init", "--quiet"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    repo
}

#[test]
fn first_native_note_uses_the_released_state_and_event_shape() {
    let repo = repo();
    let state = repo.path().join(".git/oah");
    assert!(!state.exists());
    let output = command(env!("CARGO_BIN_EXE_oah"), repo.path())
        .env("OPEN_AGENT_HARNESS_PYTHON", "unusable-python")
        .args(NOTE_ARGS)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let eol = if cfg!(windows) { "\r\n" } else { "\n" };
    assert_eq!(
        output.stdout,
        format!("OAH_NOTE_LOGGED task=task-1{eol}").as_bytes()
    );
    assert!(output.stderr.is_empty());
    assert_eq!(fs::read(state.join("leases.json")).unwrap(), EMPTY);
    assert!(state.join(".lock").is_file());
    assert!(!state.join("v1").exists());
    assert!(!state.join("transaction.json").exists());
    let log = fs::read(state.join("events.jsonl")).unwrap();
    let mut event: Value = serde_json::from_slice(&log).unwrap();
    let fields = event.as_object_mut().unwrap();
    let transaction = fields.remove("transaction_id").unwrap();
    let transaction = transaction.as_str().unwrap();
    assert_eq!(transaction.len(), 32);
    assert!(
        transaction
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    );
    let timestamp = fields.remove("ts").unwrap();
    assert!(timestamp.as_str().unwrap().ends_with('Z'));
    assert_eq!(
        event,
        json!({
            "agent": "Agent_2", "event": "note", "lease_id": null, "message": "note", "task": "task-1"
        })
    );
}

#[test]
fn worker_note_refuses_before_creating_or_replaying_state() {
    let repo = repo();
    let state = repo.path().join(".git/oah");
    let worker = || {
        let output = command(env!("CARGO_BIN_EXE_oah"), repo.path())
            .env("OAH_WORKER", "1")
            .args(NOTE_ARGS)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(output.stderr.starts_with(b"OAH_WORKER_LEASE_REFUSED:"));
    };
    worker();
    assert!(!state.exists());

    fs::create_dir(&state).unwrap();
    let journal = br#"{"version":1,"state":{"leases":[],"version":1},"transaction_id":"prior","event":{"transaction_id":"prior"}}"#;
    fs::write(state.join("transaction.json"), journal).unwrap();
    worker();
    assert_eq!(fs::read(state.join("transaction.json")).unwrap(), journal);
    assert_eq!(fs::read_dir(&state).unwrap().count(), 1);
}
