use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;

fn run(dir: &Path, process: &str, args: &[&str]) -> Output {
    let mut command = Command::new(process);
    command.current_dir(dir).env_clear();
    for key in ["PATH", "SYSTEMROOT", "WINDIR"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command
        .env("HOME", dir)
        .env("USERPROFILE", dir)
        .env("OAH_HOME", dir.join("oah-home"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("OPEN_AGENT_HARNESS_PYTHON", dir.join("absent/python3"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn sources_reads_run_with_an_unavailable_python_and_preserve_state() {
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    assert!(
        run(dir, "git", &["init", "-q", "--template="])
            .status
            .success()
    );
    let native = |args: &[&str]| run(dir, env!("CARGO_BIN_EXE_oah"), args);
    let state = dir.join(".git/oah");
    let help = native(&["sources", "--help"]);
    assert!(help.status.success() && String::from_utf8_lossy(&help.stdout).contains("list "));
    let diff_help = native(&["sources", "diff", "--help"]);
    assert!(diff_help.status.success());
    assert!(String::from_utf8_lossy(&diff_help.stdout).contains("--from SNAPSHOT --to SNAPSHOT"));
    let absent = format!("sha256:{}", "0".repeat(64));
    let diff = native(&[
        "sources", "diff", "absent", "--from", &absent, "--to", &absent, "--json",
    ]);
    assert_eq!(diff.status.code(), Some(1));
    assert!(diff.stderr.is_empty());
    let report: Value = serde_json::from_slice(&diff.stdout).unwrap();
    assert_eq!(report["completeness"], "unavailable");
    assert_eq!(report["from"]["snapshot"], absent);
    let list = native(&["sources", "list", "--json"]);
    assert!(list.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&list.stdout).unwrap(),
        serde_json::json!({"sources": [], "unreadable": []})
    );
    let proposals = native(&["sources", "proposals"]);
    assert!(proposals.status.success());
    assert!(proposals.stdout.is_empty() && proposals.stderr.is_empty());
    let proposals = native(&["sources", "proposals", "list", "--json"]);
    assert!(proposals.status.success() && proposals.stderr.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&proposals.stdout).unwrap(),
        serde_json::json!({"proposals": [], "findings": []})
    );
    let assess = native(&["sources", "proposals", "--json", "assess"]);
    assert_eq!(assess.status.code(), Some(69));
    assert!(assess.stderr.starts_with(b"OAH_SOURCE_PYTHON_INVALID:"));
    assert!(!state.exists());

    let sources = state.join("sources");
    fs::create_dir_all(&sources).unwrap();
    let path = sources.join("registry.json");
    let bytes =
        br#"{"version":1,"kind":"oah-sources-registry","sources":{"wrong/identifier":null}}"#;
    fs::write(&path, bytes).unwrap();
    let list = native(&["sources", "list", "--json"]);
    assert!(list.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&list.stdout).unwrap(),
        serde_json::json!({"sources": [], "unreadable": ["wrong/identifier"]})
    );
    let unreadable = native(&["sources", "show", "wrong/identifier", "--json"]);
    assert_eq!(unreadable.status.code(), Some(69));
    assert!(unreadable.stdout.is_empty());
    assert!(unreadable.stderr.starts_with(b"OAH_SOURCES_STATE_CORRUPT:"));
    let missing = native(&["sources", "show", "missing", "--json"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty());
    assert!(missing.stderr.starts_with(b"OAH_SOURCES_NOT_FOUND:"));
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert_eq!(sources.read_dir().unwrap().count(), 1);
    assert!(!dir.join("oah-home").exists());

    for action in ["register", "remove"] {
        let help = native(&["sources", action, "--help"]);
        assert!(help.status.success());
        assert!(String::from_utf8_lossy(&help.stdout).contains(action));
    }
    let check_help = native(&["sources", "check", "--help"]);
    assert!(check_help.status.success() && check_help.stderr.is_empty());
    assert!(
        String::from_utf8_lossy(&check_help.stdout).contains("[--scheduled] [--json] [id ...]")
    );
}
