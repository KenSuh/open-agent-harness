use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::Command;

use sha2::{Digest, Sha256};

use super::lease_status_call;
use crate::fsx::Fingerprint;
use crate::lease_document::{DOCUMENT_LIMIT, read_lease_document};
use crate::paths::Env;

const NOW: &str = "2026-01-01T12:00:00.123456Z";
const NESTING: usize = 360;
const VALUES: usize = 94_000;
const LEASE: &str = r#"{"version":1,"leases":[{"id":"lease-large","task":"large","agent":"codex",
"scope":["src"],"note":"café \ud800","worktree":".",
"created_at":"2000-01-01T00:00:00Z","expires_at":"2001-01-01T00:00:00Z",
"intent":{"source":"status-writer-fixture-missing.md","id":"large","revision":1,
"digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
"acs":["AC1"],"extension":null}}]}"#;

fn status_repo() -> (tempfile::TempDir, Env, PathBuf) {
    let repo = tempfile::tempdir().unwrap();
    let state = repo.path().join("state");
    let mut env = Env::new(repo.path())
        .unwrap()
        .with("HOME", repo.path())
        .with("USERPROFILE", repo.path())
        .with("GIT_CONFIG_NOSYSTEM", "1")
        .with("GIT_CONFIG_GLOBAL", repo.path().join("unused-git-config"))
        .with("OAH_STATE_DIR", &state);
    for key in ["PATH", "SYSTEMROOT", "WINDIR"] {
        if let Some(value) = std::env::var_os(key) {
            env.set(key, value);
        }
    }
    let git = Command::new("git")
        .args(["init", "-q"])
        .current_dir(repo.path())
        .env_clear()
        .envs(env.vars())
        .output()
        .unwrap();
    assert!(
        git.status.success(),
        "{}",
        String::from_utf8_lossy(&git.stderr)
    );
    fs::create_dir(&state).unwrap();
    (repo, env, state.join("leases.json"))
}

#[derive(Default)]
struct Measure {
    bytes: usize,
    sha256: Sha256,
}

impl Write for Measure {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.bytes += bytes.len();
        self.sha256.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn deep_intent_json_matches_release_above_64_mib() {
    let (_repo, env, path) = status_repo();
    let extension = format!(
        "{}{}0{}",
        "[".repeat(NESTING),
        "0,".repeat(VALUES - 1),
        "]".repeat(NESTING),
    );
    let raw = LEASE.replace("null", &extension);
    assert!(raw.len() < DOCUMENT_LIMIT);
    fs::write(path, &raw).unwrap();

    let status = lease_status_call(
        &env,
        || NOW,
        true,
        |_, _, _, _| ("unbound".into(), "no design is bound to this task".into()),
    )
    .expect("valid deep Intent extension");
    assert_eq!(status.code, 0, "{}", status.stderr);
    assert!(status.stderr.is_empty());
    let mut actual = Measure::default();
    status.write_stdout(&mut actual).unwrap();

    let (bytes, digest) = if cfg!(windows) {
        (
            69_075_346,
            "8a85e2ff22885798c18c674f15eef0029a92a3898e55ab8fc592cfeb3be5e4af",
        )
    } else {
        (
            68_980_593,
            "a4c0198885fbf7d88557213a99c8527eb5c1bcdb210e796d59433272a7d8f2e8",
        )
    };
    assert!(actual.bytes > 64 * 1024 * 1024);
    assert_eq!(actual.bytes, bytes);
    let digest_bytes = Fingerprint::from_hex(digest).unwrap();
    assert_eq!(&actual.sha256.finalize()[..], digest_bytes.as_bytes());
    println!(
        "{} input bytes, {bytes} output bytes, SHA-256 {digest}",
        raw.len()
    );
}

#[test]
fn intent_depth_boundary_precedes_design_and_output() {
    let (_repo, env, path) = status_repo();
    let extension = |arrays: usize| {
        format!(
            r#"{}{{"brackets":"{}","empty":{{}}}}{}"#,
            "[".repeat(arrays),
            r#"\"{["#.repeat(401),
            "]".repeat(arrays),
        )
    };
    let at_limit = extension(400 - 3);
    let over_limit = extension(401 - 3);
    for (raw, expected_code) in [
        (LEASE.replace("null", &at_limit), 0),
        (LEASE.replace("null", &over_limit), 69),
        (
            LEASE.replace(
                r#""intent":{"#,
                &format!(r#""unrecognized":{over_limit},"intent":{{"#),
            ),
            0,
        ),
    ] {
        assert!(read_lease_document(Some(raw.as_bytes())).is_ok());
        fs::write(&path, raw).unwrap();
        for as_json in [false, true] {
            let status = lease_status_call(
                &env,
                || NOW,
                as_json,
                |_, _, _, _| {
                    assert_eq!(expected_code, 0, "over-depth Intent reached Design");
                    ("unbound".into(), "no design is bound to this task".into())
                },
            )
            .expect("Intent depth must produce a native response");
            assert_eq!(status.code, expected_code, "{}", status.stderr);
            let mut stdout = Vec::new();
            status.write_stdout(&mut stdout).unwrap();
            if expected_code == 69 {
                assert!(stdout.is_empty());
                assert_eq!(
                    status.stderr.trim_end(),
                    "OAH_STATE_UNSUPPORTED: lease status supports at most 400 container levels in an Intent binding",
                );
            } else {
                assert!(!stdout.is_empty());
                assert!(status.stderr.is_empty());
            }
        }
    }
}

#[test]
fn unsupported_timestamp_and_intent_prevent_a_response() {
    let (_repo, env, path) = status_repo();
    for raw in [
        LEASE.replace("2001-01-01T00:00:00Z", r"2001-01-01T00:00:01.123456\uDFFFZ"),
        LEASE.replace("status-writer-fixture-missing.md", r"\ud800"),
    ] {
        assert!(read_lease_document(Some(raw.as_bytes())).is_ok());
        fs::write(&path, raw).unwrap();
        for as_json in [false, true] {
            let status = lease_status_call(
                &env,
                || NOW,
                as_json,
                |_, _, _, _| panic!("unsupported lease reached Design acquisition"),
            );
            assert!(status.is_none());
        }
    }
}

#[test]
fn prepared_response_reports_write_and_flush_errors() {
    struct FailingWriter {
        bytes: usize,
        limit: usize,
    }

    impl Write for FailingWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.bytes == self.limit {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            let written = bytes.len().min(self.limit - self.bytes);
            self.bytes += written;
            Ok(written)
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::ErrorKind::TimedOut.into())
        }
    }

    let (_repo, env, _) = status_repo();
    let status = lease_status_call(&env, || NOW, true, |_, _, _, _| unreachable!()).unwrap();
    assert_eq!(status.code, 0);
    let mut writer = FailingWriter { bytes: 0, limit: 5 };
    assert_eq!(
        status.write_stdout(&mut writer).unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
    assert_eq!(writer.bytes, 5);
    let mut writer = FailingWriter {
        bytes: 0,
        limit: usize::MAX,
    };
    assert_eq!(
        status.write_stdout(&mut writer).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
}
