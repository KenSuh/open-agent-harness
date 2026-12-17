use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};

const HISTORY: &[u8] = b"{\"event\": \"note\", \"transaction_id\": \"first\"}\n";
const EXPIRY: &str = "2099-01-01T00:00:00-03:00";
const EOL: &str = if cfg!(windows) { "\r\n" } else { "\n" };

fn command(program: &str, cwd: &Path) -> Command {
    let mut command = Command::new(program);
    command.env_clear().current_dir(cwd);
    for key in ["PATH", "SYSTEMROOT", "WINDIR"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", cwd.join("unused-git-config"));
    command
}

struct Fixture {
    repo: tempfile::TempDir,
    state: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let repo = tempfile::tempdir().unwrap();
        let init = command("git", repo.path())
            .args(["init", "--quiet"])
            .output()
            .unwrap();
        assert!(
            init.status.success(),
            "{}",
            String::from_utf8_lossy(&init.stderr)
        );
        let state = repo.path().join(".git/oah");
        fs::create_dir(&state).unwrap();
        fs::write(state.join("events.jsonl"), HISTORY).unwrap();
        Self { repo, state }
    }

    fn write_document(&self, value: &Value) -> Vec<u8> {
        let bytes = serde_json::to_vec_pretty(value).unwrap();
        fs::write(self.state.join("leases.json"), &bytes).unwrap();
        bytes
    }

    fn renew(&self) -> Command {
        let mut command = command(env!("CARGO_BIN_EXE_oah"), self.repo.path());
        command.args(["renew", "--task", "one", "--agent", "codex"]);
        command
    }

    fn read(&self, name: &str) -> Vec<u8> {
        fs::read(self.state.join(name)).unwrap()
    }

    fn clean(&self) {
        assert!(self.state.join(".lock").is_file());
        assert!(!self.state.join("transaction.json").exists());
        assert!(!self.state.join("v1").exists());
    }
}

fn record(task: &str, scope: &str, expiry: &str, root: &Path) -> Value {
    json!({"id": format!("lease-{task}"), "task": task, "agent": "codex", "scope": [scope],
        "note": "keep this note", "worktree": root, "created_at": "2020-01-01T00:00:00Z",
        "expires_at": expiry, "extras": {"ordered": [3, 2, 1]}})
}

fn assert_refused(output: Output, code: i32, diagnostic: &str) {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with(diagnostic)
    );
}

fn updated(fixture: &Fixture, output: Output, scope: &[&str]) -> (Value, Value) {
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let document: Value = serde_json::from_slice(&fixture.read("leases.json")).unwrap();
    let lease = &document["leases"][0];
    let expires = lease["expires_at"].as_str().unwrap();
    assert_ne!(expires, EXPIRY);
    assert!(expires.ends_with('Z'));
    assert_eq!(
        output.stdout,
        format!(
            "OAH_LEASE_RENEWED task=one agent=codex scope={} expires={expires}{EOL}",
            scope.join(",")
        )
        .as_bytes()
    );
    let log = fixture.read("events.jsonl");
    let event: Value = serde_json::from_slice(log.strip_prefix(HISTORY).unwrap()).unwrap();
    assert_eq!(event["event"], "lease_renewed");
    assert_eq!(event["task"], "one");
    assert_eq!(event["agent"], "codex");
    assert_eq!(event["lease_id"], "lease-one");
    assert_eq!(event["expires_at"], expires);
    assert_eq!(event["scope"], json!(scope));
    assert_eq!(event["generation"], lease["generation"]);
    assert_eq!(event["transaction_id"].as_str().unwrap().len(), 32);
    fixture.clean();
    (document, event)
}

#[test]
fn native_renew_keeps_omitted_fields_and_replaces_only_supplied_paths() {
    let fixture = Fixture::new();
    let repo = fixture.repo.path();
    let mut first = record("one", "src", EXPIRY, repo);
    first["gates"] = json!(["old.md"]);
    let sibling = record("two", "occupied", EXPIRY, repo);
    let start = json!({"version": 1, "leases": [first, sibling]});
    fixture.write_document(&start);

    let (updated_doc, receipt) = updated(&fixture, fixture.renew().output().unwrap(), &["src"]);
    let mut expected = start.clone();
    expected["leases"][0]["generation"] = json!(1);
    expected["leases"][0]["expires_at"] = updated_doc["leases"][0]["expires_at"].clone();
    assert_eq!(updated_doc, expected);
    assert_eq!(receipt["old_scope"], json!(["src"]));
    assert_eq!(receipt["gates"], json!(["old.md"]));

    fs::create_dir(repo.join("sub")).unwrap();
    fixture.write_document(&start);
    fs::write(fixture.state.join("events.jsonl"), HISTORY).unwrap();
    let output = fixture
        .renew()
        .env("OPEN_AGENT_HARNESS_PYTHON", "unusable-python")
        .current_dir(repo.join("sub"))
        .args([
            "--scope",
            "other\\lib",
            "--scope",
            "docs",
            "--gates",
            "a.md",
            "--gates",
            "../b.md",
            "--gates",
            "./a.md",
        ])
        .output()
        .unwrap();
    let (updated_doc, receipt) = updated(&fixture, output, &["other/lib", "docs"]);
    expected["leases"][0]["expires_at"] = updated_doc["leases"][0]["expires_at"].clone();
    expected["leases"][0]["scope"] = json!(["other/lib", "docs"]);
    expected["leases"][0]["gates"] = json!(["sub/a.md", "b.md"]);
    assert_eq!(updated_doc, expected);
    assert_eq!(receipt["old_scope"], json!(["src"]));
    assert_eq!(receipt["gates"], json!(["sub/a.md", "b.md"]));
}

#[test]
fn rejected_renewals_leave_the_existing_document_and_log_bytes() {
    let fixture = Fixture::new();
    let repo = fixture.repo.path();
    let bytes = fixture.write_document(&json!({"version": 1, "leases": [
        record("one", "src", EXPIRY, repo),
        record("two", "taken", EXPIRY, repo),
        record("expired", "other", "2001-01-01T00:00:00Z", repo)
    ]}));
    for (args, diagnostic) in [
        (["--agent", "another"], "OAH_LEASE_NOT_YOURS:"),
        (["--task", "missing"], "OAH_LEASE_NOT_FOUND:"),
        (["--task", "expired"], "OAH_LEASE_EXPIRED:"),
        (["--scope", "TAKEN/sub"], "OAH_LEASE_CONFLICT:"),
        (["--ttl-hours", "-1"], "OAH_TTL_INVALID:"),
        (["--gates", "../outside.md"], "OAH_GATES_PATH_INVALID:"),
    ] {
        assert_refused(fixture.renew().args(args).output().unwrap(), 1, diagnostic);
        assert_eq!(fixture.read("leases.json"), bytes);
        assert_eq!(fixture.read("events.jsonl"), HISTORY);
        fixture.clean();
    }
}

#[test]
fn corrupt_event_history_takes_precedence_over_renewal_refusals() {
    let fixture = Fixture::new();
    let lease = record("one", "src", EXPIRY, fixture.repo.path());
    let document = fixture.write_document(&json!({"version": 1, "leases": [lease]}));
    let corrupt_history = [HISTORY, b"{\"event\":\n"].concat();
    fs::write(fixture.state.join("events.jsonl"), &corrupt_history).unwrap();

    for args in [["--agent", "another"], ["--task", "missing"]] {
        assert_refused(
            fixture.renew().args(args).output().unwrap(),
            69,
            "OAH_STATE_CORRUPT:",
        );
        assert_eq!(fixture.read("leases.json"), document);
        assert_eq!(fixture.read("events.jsonl"), corrupt_history);
        fixture.clean();
    }
}

#[test]
fn worker_refuses_pending_renewal_and_dispatcher_recovers_before_checking_owner() {
    let fixture = Fixture::new();
    let state =
        json!({"version": 1, "leases": [record("one", "src", EXPIRY, fixture.repo.path())]});
    let bytes = fixture.write_document(&state);
    let mut pending = state;
    pending["leases"][0]["agent"] = json!("after-recovery");
    pending["leases"][0]["generation"] = json!(9);
    let prior_event = json!({"event": "lease_renewed", "transaction_id": "recover-first"});
    let journal = serde_json::to_vec(&json!({"version":1, "transaction_id":"recover-first",
        "state":pending, "event":prior_event}))
    .unwrap();
    fs::write(fixture.state.join("transaction.json"), &journal).unwrap();

    assert_refused(
        fixture.renew().env("OAH_WORKER", "1").output().unwrap(),
        1,
        "OAH_WORKER_LEASE_REFUSED:",
    );
    assert_eq!(fixture.read("leases.json"), bytes);
    assert_eq!(fixture.read("events.jsonl"), HISTORY);
    assert_eq!(fixture.read("transaction.json"), journal);
    assert!(!fixture.state.join(".lock").exists());

    assert_refused(
        fixture.renew().output().unwrap(),
        1,
        "OAH_LEASE_NOT_YOURS: task one held by after-recovery",
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&fixture.read("leases.json")).unwrap(),
        pending
    );
    let log = fixture.read("events.jsonl");
    assert_eq!(
        serde_json::from_slice::<Value>(log.strip_prefix(HISTORY).unwrap()).unwrap(),
        prior_event
    );
    fixture.clean();
}

#[test]
fn refuse_to_rewrite_unpreserved_invalid_design() {
    let fixture = Fixture::new();
    let mut active = record("one", "src", EXPIRY, fixture.repo.path());
    active["design"] = Value::Null;
    let bytes = fixture.write_document(&json!({"version": 1, "leases": [active]}));
    let output = fixture.renew().output().unwrap();
    assert_refused(output, 69, "OAH_STATE_UNSUPPORTED:");
    assert_eq!(fixture.read("leases.json"), bytes);
    assert_eq!(fixture.read("events.jsonl"), HISTORY);
    assert_eq!(fs::read_dir(&fixture.state).unwrap().count(), 3);
    fixture.clean();
}
