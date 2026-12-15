use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use crate::Coded;
use crate::lease_document::{
    DesignOutputReport, LeaseStatusEntry, LeaseWriteError, StateLock, check_finish_design,
    lease_design_outputs, project_lease_status, read_lease_document,
};
use crate::paths::{Env, canonical_folder};

const NOW: &[u8] = b"2026-01-01T00:00:00+00:00";

fn env(root: &Path) -> Env {
    let mut env = Env::new(root).unwrap();
    for name in ["PATH", "SystemRoot", "PATHEXT", "HOME", "USERPROFILE"] {
        if let Some(value) = std::env::var_os(name) {
            env.set(name, value);
        }
    }
    env
}

fn result<T: serde::Serialize>(value: Result<T, LeaseWriteError>) -> Value {
    match value {
        Ok(value) => json!(value),
        Err(error) => json!({"code": error.code(), "message": error.message()}),
    }
}

fn entry<'d, 'raw>(
    document: &'d crate::lease_document::LeaseDocumentV1<'raw>,
) -> LeaseStatusEntry<'d, 'raw> {
    project_lease_status(document, NOW).unwrap().pop().unwrap()
}

#[test]
fn origin_free_lease_and_a_later_packet_origin() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_folder(temp.path()).unwrap();
    let state = root.join("state");
    let common_dir = root.join(".git");
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );
    let bytes = serde_json::to_vec(&json!({"version":1,"leases":[{
        "id":"L","task":"t1","agent":"a","worktree":root,"scope":["src"],"note":"",
        "created_at":"2025-01-01T00:00:00+00:00","expires_at":"2099-01-01T00:00:00+00:00"
    }]}))
    .unwrap();
    let doc = read_lease_document(Some(&bytes)).unwrap();
    let lease = entry(&doc);
    let env = env(&root);
    let check = || check_finish_design(&env, &common_dir, &state, &doc, &lease);
    assert!(check().unwrap().is_none());
    let file = root.join(".oah/tasks/t1/PACKET.md");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"## Design\n<!-- The product design this task implements; oah packet design <task> rewrites this section. -->\n").unwrap();
    assert_eq!(check().unwrap_err().code(), "OAH_DESIGN_BINDING_REQUIRED");
    assert!(!state.exists());
}

#[test]
fn finish_design_release_replay() {
    let Some(python) = std::env::var_os("OAH_LEASE_FINISH_ORACLE_PYTHON") else {
        eprintln!("set OAH_LEASE_FINISH_ORACLE_PYTHON to enable the pinned release replay");
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let base = canonical_folder(temp.path()).unwrap();
    let root = base.join("repo");
    let state = base.join("state");
    let common_dir = root.join(".git");
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/lease_document/design_status/finish_replay.py");
    let mut child = Command::new(python)
        .arg("-B")
        .arg(script)
        .arg(&base)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut check = None;
    let mut preliminary: Option<DesignOutputReport> = None;
    let mut seen = 0;
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let case: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let lock = (case["stage"] == "locked").then(|| {
            StateLock::acquire_named(&state, OsStr::new(".lock"), Default::default()).unwrap()
        });
        let bytes = fs::read(state.join("leases.json")).unwrap();
        let doc = read_lease_document(Some(&bytes)).unwrap();
        let lease = entry(&doc);
        let env = env(&root);
        let changed: Option<Vec<String>> = serde_json::from_value(case["paths"].clone()).unwrap();
        let actual = if lock.is_none() {
            preliminary = None;
            let checked = check_finish_design(&env, &common_dir, &state, &doc, &lease);
            let outcome = match &checked {
                Ok(Some(_)) => {
                    if let Some(paths) = changed {
                        preliminary =
                            lease_design_outputs(&env, &state, &doc, lease.record, &paths).unwrap();
                    }
                    json!({"bound": true, "outputs": preliminary})
                }
                Ok(None) => Value::Null,
                Err(error) => json!({"code": error.code(), "message": error.message()}),
            };
            check = checked.ok().flatten();
            outcome
        } else {
            result(
                check
                    .as_ref()
                    .unwrap()
                    .check_locked(&env, &doc, &lease, preliminary.as_ref(), || Ok(changed))
                    .map(|report| json!({"design_report": report})),
            )
        };
        drop(lock);
        eprintln!("{} {} => {}", case["name"], case["stage"], actual);
        assert_eq!(
            actual, case["expected"],
            "{} {}",
            case["name"], case["stage"]
        );
        writeln!(input, "checked").unwrap();
        seen += 1;
    }
    assert!(child.wait().unwrap().success());
    assert!(seen >= 20);
}
