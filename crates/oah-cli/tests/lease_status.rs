use std::fs;
use std::path::PathBuf;
use std::process::Command;

use oah_core::lease_document::{
    LeaseStatusSnapshotError, empty_lease_status_text, lease_status_state_dir,
    with_lease_status_entries,
};
use oah_core::paths::Env;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const NOW: &str = "2026-01-01T12:00:00.123456Z";

#[test]
fn native_status_stays_unregistered() {
    let repo = tempfile::tempdir().unwrap();
    let state = repo.path().join("missing state");
    let oah = |args: &[&str], source: Option<PathBuf>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_oah"));
        command
            .current_dir(repo.path())
            .env_remove("_OAH_PYTHON_HANDOFF")
            .env_remove("OPEN_AGENT_HARNESS_PYTHON")
            .env("OAH_STATE_DIR", &state)
            .args(args);
        if let Some(source) = source {
            command.env("OPEN_AGENT_HARNESS_PYTHON", source);
        }
        command.output().unwrap()
    };
    let help = oah(&["--help"], None);
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(
        help.lines()
            .all(|line| !line.trim_start().starts_with("status "))
    );
    for args in [&["status"][..], &["status", "--json"]] {
        let out = oah(args, None);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8(out.stderr).unwrap().contains("status"));
    }
    let refused = oah(
        &["status", "--json"],
        Some(repo.path().join("missing-python")),
    );
    assert_eq!(refused.status.code(), Some(69));
    assert!(refused.stdout.is_empty());
    assert!(refused.stderr.starts_with(b"OAH_SOURCE_PYTHON_INVALID:"));
    assert!(!state.exists());
}

#[test]
fn empty_text_uses_platform_line_ending() {
    let expected = if cfg!(windows) {
        "no leases\r\n"
    } else {
        "no leases\n"
    };
    assert_eq!(empty_lease_status_text(), expected);
}

#[test]
fn stored_text_translates_newlines_and_keeps_escaped_surrogates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("leases.json");
    let raw = br#"{"version":1,"leases":[{"id":"entry","task":"t","agent":"codex",
        "scope":["p\udc80","q\nchild\r\nother\rtail"],"note":"\udc81","worktree":"/a space/\ud800",
        "created_at":"2000-01-01T00:00:00Z","expires_at":"2001-01-01T00:00:00Z",
        "gates":null,"intent":null,"design":null,"unknown":"keep on disk"}]}"#;
    fs::write(&path, raw).unwrap();
    with_lease_status_entries(
        dir.path(),
        || NOW,
        |_, entries| {
            let [entry] = entries else {
                panic!("expected one lease")
            };
            assert_eq!(entry.worktree().as_ref(), b"/a space/\xed\xa0\x80");
            let (scope, eol) = if cfg!(windows) {
                ("p\\udc80,q\r\nchild\r\r\nother\rtail", "\r\n")
            } else {
                ("p\\udc80,q\nchild\r\nother\rtail", "\n")
            };
            assert_eq!(
                entry.text("unbound", "invalid"),
                format!(
                    "STALE   task=t agent=codex scope={scope} expires=2001-01-01T00:00:00Z  \
                     intent=unbound  design=invalid  worktree=/a space/\\ud800{eol}"
                )
            );
            let json = serde_json::to_string(
                &entry.json(("unbound", "no intent"), ("invalid", "invalid value")),
            )
            .unwrap();
            assert!(json.contains(r#""scope":["p\udc80","q\nchild\r\nother\rtail"]"#));
            assert!(json.contains(r#""worktree":"/a space/\ud800""#));
            assert!(json.contains(r#""note":"\udc81""#));
            assert!(json.contains(r#""branch":null,"head_at_start":null"#));
            assert!(json.contains(r#""gates":[]"#));
            for hidden in ["intent", "design", "unknown"] {
                assert!(!json.contains(&format!("\"{hidden}\":")), "{json}");
            }
        },
    )
    .unwrap();
    assert_eq!(fs::read(path).unwrap(), raw);
}

#[derive(Deserialize)]
struct Baseline {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    cwd: PathBuf,
    home: PathBuf,
    state: Option<PathBuf>,
    #[serde(rename = "override")]
    state_override: Option<String>,
    text: Captured,
    json: Captured,
}

#[derive(Deserialize)]
struct Captured {
    code: u8,
    stdout: String,
    stderr: String,
}

#[derive(Serialize)]
struct Status<T> {
    leases: Vec<T>,
}

#[derive(Deserialize)]
struct Judgment {
    intent_state: String,
    intent_reason: String,
    design_state: String,
    design_reason: String,
}

#[test]
#[ignore = "invoke using lease_status_oracle.py --probe against the pinned release"]
fn compare_pinned_status_projection() {
    let path = std::env::var_os("OAH_STATUS_CASES").expect("run the pinned Python CLI oracle");
    let baseline: Baseline = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let mut output_matches = 0;
    for case in baseline.cases {
        let name = &case.name;
        let mut context = Env::new(case.cwd)
            .unwrap()
            .with("HOME", &case.home)
            .with("USERPROFILE", case.home);
        for key in ["PATH", "SYSTEMROOT", "WINDIR"] {
            if let Some(value) = std::env::var_os(key) {
                context.set(key, value);
            }
        }
        context.set("GIT_CONFIG_NOSYSTEM", "1");
        context.set(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "nul" } else { "/dev/null" },
        );
        if let Some(value) = case.state_override {
            context.set("OAH_STATE_DIR", value);
        }
        let state = lease_status_state_dir(&context).unwrap();
        assert_eq!(state, case.state, "{name}");
        assert_eq!(case.text.code, case.json.code, "{name}");
        let Some(state) = state else {
            assert_eq!(case.text.code, 69, "{name}");
            assert!(case.text.stderr.starts_with("OAH_NOT_A_REPO:"), "{name}");
            continue;
        };

        let result = with_lease_status_entries(
            &state,
            || NOW,
            |_, entries| {
                let expected: Value = serde_json::from_str(&case.json.stdout).unwrap();
                let judgments: Vec<Judgment> =
                    serde_json::from_value(expected["leases"].clone()).unwrap();
                assert_eq!(entries.len(), judgments.len(), "{name}");
                let mut text = String::new();
                let mut status = Status { leases: Vec::new() };
                if entries.is_empty() {
                    text = empty_lease_status_text();
                }
                for (entry, judged) in entries.iter().zip(&judgments) {
                    text.push_str(&entry.text(&judged.intent_state, &judged.design_state));
                    status.leases.push(entry.json(
                        (&judged.intent_state, &judged.intent_reason),
                        (&judged.design_state, &judged.design_reason),
                    ));
                }
                let json = serde_json::to_string_pretty(&status).unwrap() + "\n";
                assert_eq!(
                    serde_json::from_str::<Value>(&json).unwrap(),
                    expected,
                    "{name}"
                );
                assert_eq!(text, case.text.stdout, "{name}");
                if json != case.json.stdout {
                    println!("{name}: JSON values match, serialized bytes differ");
                }
            },
        );
        if case.text.code == 0 {
            result.unwrap();
            output_matches += 1;
        } else {
            let error = match result.unwrap_err() {
                LeaseStatusSnapshotError::Storage(error) => error.to_string() + "\n",
                error => panic!("{name}: unexpected error {error}"),
            };
            if name == "pending-before-corrupt-lease" {
                assert_eq!(error, case.text.stderr, "{name}");
                assert_eq!(error, case.json.stderr, "{name}");
            } else {
                assert_eq!(name, "corrupt-lease");
                assert!(error.starts_with("OAH_STATE_CORRUPT:"));
                assert_ne!(error, case.text.stderr);
                println!("{name}: corruption wording differs: {}", error.trim_end());
            }
        }
    }
    println!("{output_matches} successful fixtures matched projected text bytes and JSON values");
}
