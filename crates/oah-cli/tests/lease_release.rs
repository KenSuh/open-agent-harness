use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

const RELEASE: &[&str] = &["release", "--task", "target", "--agent", "codex"];
const HISTORY: &[u8] = b"{\"event\":\"note\",\"transaction_id\":\"previous\"}\n";

struct Fixture {
    repo: tempfile::TempDir,
    state: PathBuf,
}

impl Fixture {
    fn new(document: &str) -> Self {
        let repo = tempfile::tempdir().unwrap();
        let git = command("git", repo.path())
            .args(["init", "-q"])
            .output()
            .unwrap();
        assert!(git.status.success(), "{git:?}");
        let state = repo.path().join(".git/oah");
        fs::create_dir(&state).unwrap();
        fs::write(state.join("leases.json"), document).unwrap();
        fs::write(state.join("events.jsonl"), HISTORY).unwrap();
        Self { repo, state }
    }

    fn release(&self) -> Command {
        let mut cmd = command(env!("CARGO_BIN_EXE_oah"), self.repo.path());
        cmd.env("OPEN_AGENT_HARNESS_PYTHON", "must-not-be-called")
            .args(RELEASE);
        cmd
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.state.join(file)).unwrap()
    }
}

fn command(program: &str, cwd: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear().current_dir(cwd);
    for key in ["PATH", "SYSTEMROOT", "WINDIR"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd.env("GIT_CONFIG_NOSYSTEM", "1");
    cmd.env("GIT_CONFIG_GLOBAL", cwd.join("unused-git-config"));
    cmd
}

fn record(task: &str) -> Value {
    json!({
        "id": format!("{task}-id"), "task": task, "agent": "codex", "scope": ["src", "docs"],
        "worktree": "old checkout", "note": "", "created_at": "2000-01-01T00:00:00Z",
        "expires_at": "2001-01-01T00:00:00Z"
    })
}

#[test]
fn release_preserves_sibling_and_envelope_bytes_and_appends_one_event() {
    let sibling = record("sibling").to_string();
    let extension = r#""future" : {"unknown":18446744073709551616}"#;
    let input = format!(
        r#"{{"version":1,"leases":[{},{sibling}],{extension}}}"#,
        record("target")
    );
    let fixture = Fixture::new(&input);
    let other = fixture.state.join("unrelated.json");
    fs::write(&other, b"unchanged").unwrap();
    let output = fixture
        .release()
        .args(["--reason", "\u{1c} Café closed \n", "--force"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim_end(),
        "OAH_LEASE_RELEASED task=target holder=codex by=codex"
    );
    assert!(fixture.state.join(".lock").is_file());
    assert!(!fixture.state.join("transaction.json").exists());
    assert_eq!(fs::read(&other).unwrap(), b"unchanged");
    assert_eq!(
        fixture.read("leases.json"),
        format!("{{\n  \"leases\": [\n    {sibling}\n  ],\n  \"version\": 1,\n  {extension}\n}}\n")
    );
    let journal = fixture.read("events.jsonl");
    let new_line = journal
        .strip_prefix(std::str::from_utf8(HISTORY).unwrap())
        .unwrap();
    let mut event: Value = serde_json::from_str(new_line).unwrap();
    let fields = event.as_object_mut().unwrap();
    let id = fields.remove("transaction_id").unwrap();
    assert_eq!(id.as_str().unwrap().len(), 32);
    assert!(
        fields
            .remove("ts")
            .unwrap()
            .as_str()
            .unwrap()
            .ends_with('Z')
    );
    assert_eq!(
        event,
        json!({
            "event": "lease_released", "task": "target", "agent": "codex", "lease_id": "target-id",
            "reason": "Café closed", "forced": false, "holder": "codex"
        })
    );
}

#[test]
fn competing_releases_can_only_close_the_lease_once() {
    let input = json!({"version":1, "leases":[record("target"), record("sibling")]}).to_string();
    let fixture = Fixture::new(&input);
    let launch = || {
        fixture
            .release()
            .args(["--reason", "release concurrently"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = launch();
    let second = launch();
    let outputs = [
        first.wait_with_output().unwrap(),
        second.wait_with_output().unwrap(),
    ];
    let mut exits = outputs.each_ref().map(|output| output.status.code());
    exits.sort();
    assert_eq!(exits, [Some(0), Some(1)], "{outputs:?}");
    let refused = outputs
        .iter()
        .find(|output| !output.status.success())
        .unwrap();
    assert!(refused.stderr.starts_with(b"OAH_LEASE_NOT_FOUND:"));
    assert_eq!(fixture.read("events.jsonl").lines().count(), 2);
    let state: Value = serde_json::from_str(&fixture.read("leases.json")).unwrap();
    assert_eq!(state, json!({"version":1,"leases":[record("sibling")]}));
    assert!(!fixture.state.join("transaction.json").exists());
}

#[test]
fn release_refuses_unpreserved_design_before_creating_a_transaction() {
    let mut sibling = record("sibling");
    sibling["design"] = json!("unpreserved");
    let input = json!({"version":1,"leases":[record("target"),sibling]}).to_string();
    let fixture = Fixture::new(&input);
    let output = fixture
        .release()
        .args(["--reason", "keep the sibling evidence"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(69));
    assert!(output.stdout.is_empty());
    assert!(output.stderr.starts_with(
        b"OAH_STATE_UNSUPPORTED: the lease document contains unpreserved invalid design data"
    ));
    assert_eq!(fixture.read("leases.json"), input);
    assert_eq!(
        fs::read(fixture.state.join("events.jsonl")).unwrap(),
        HISTORY
    );
    assert!(!fixture.state.join("transaction.json").exists());
}
