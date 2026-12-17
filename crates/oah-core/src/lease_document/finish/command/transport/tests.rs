use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;
use crate::Coded;
use crate::fsx::Fingerprint;
use crate::lease_document::{FinishCommand, FinishCommandError, run_finish};
use crate::paths::Env;

const MANIFEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const LEAF: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const NONCE: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const BASIS: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const ROOT_DIGEST: &str = "sha256:2222222222222222222222222222222222222222222222222222222222222222";
const LIVE_ROOT: &str = "sha256:3333333333333333333333333333333333333333333333333333333333333333";
const INSTANCE: &str = "0123456789abcdef0123456789abcdef";

fn canonical_sha(mut value: Value) -> String {
    value.sort_all_objects();
    let bytes = serde_json::to_vec(&value).expect("canonical json");
    format!("sha256:{}", Fingerprint::of(&bytes).to_hex())
}

struct Fixture {
    _temp: TempDir,
    root: PathBuf,
    state: PathBuf,
    head: String,
    repo_id: String,
    env: Env,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = if cfg!(windows) {
            temp.path().to_path_buf()
        } else {
            temp.path().canonicalize().unwrap()
        };
        let raw_root = base.join("repo");
        fs::create_dir_all(&raw_root).unwrap();
        let state = base.join("state");
        fs::create_dir_all(&state).unwrap();
        let absent_git_config = state.join("absent-git-config");

        let git = |args: &[&str]| {
            let out = Command::new("git")
                .current_dir(&raw_root)
                .env("GIT_CONFIG_GLOBAL", &absent_git_config)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_AUTHOR_NAME", "Fixture")
                .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
                .env("GIT_COMMITTER_NAME", "Fixture")
                .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
                .args(args)
                .output()
                .expect("run git");
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };

        git(&["init", "-q", "-b", "main"]);
        let root = if cfg!(windows) {
            PathBuf::from(git(&["rev-parse", "--show-toplevel"]))
        } else {
            raw_root.clone()
        };
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/main.txt"), "before\n").unwrap();
        fs::create_dir_all(root.join(".oah")).unwrap();
        fs::write(
            root.join(".oah/config.toml"),
            "[updates]\nafter_finish = false\n",
        )
        .unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "fixture"]);
        let head = git(&["rev-parse", "HEAD"]);
        let common = PathBuf::from(git(&[
            "rev-parse",
            "--path-format=absolute",
            "--git-common-dir",
        ]));
        let repo_id = repo_identity(&common).unwrap();

        let env = Env::new(&root)
            .unwrap()
            .with("PATH", std::env::var("PATH").unwrap_or_default())
            .with("OAH_STATE_DIR", state.to_str().unwrap())
            .with("GIT_CONFIG_GLOBAL", absent_git_config.to_str().unwrap())
            .with("GIT_CONFIG_NOSYSTEM", "1");

        let lease_doc = json!({
            "version": 1,
            "leases": [{
                "id": "lease-task",
                "task": "task",
                "agent": "codex",
                "scope": ["src"],
                "worktree": root.to_str().unwrap(),
                "note": "",
                "head_at_start": head,
                "dirty_at_start": {},
                "created_at": "2026-01-01T00:00:00Z",
                "expires_at": "2099-01-01T00:00:00Z",
                "generation": 1
            }]
        });
        fs::write(state.join("leases.json"), format!("{lease_doc}\n")).unwrap();
        fs::write(
            state.join("events.jsonl"),
            "{\"event\":\"note\",\"task\":\"other\",\"transaction_id\":\"prior\"}\n",
        )
        .unwrap();

        Self {
            _temp: temp,
            root,
            state,
            head,
            repo_id,
            env,
        }
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(&self.root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .args(args)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn append_event(&self, event: &Value) {
        use std::io::Write as _;
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(self.state.join("events.jsonl"))
            .unwrap();
        writeln!(file, "{event}").unwrap();
    }

    fn origin_record(&self, task: &str, run: &str, manifest: &str, operation: &str) -> Value {
        json!({
            "version": 1,
            "repo_common_identity": self.repo_id,
            "root_digest": ROOT_DIGEST,
            "task_identity": {
                "repo_common_identity": self.repo_id,
                "task_id": task,
                "task_instance_id": INSTANCE
            },
            "task_basis_digest": BASIS,
            "run": run,
            "epoch": {"lease_id": "lease-task", "generation": 1, "agent": "codex"},
            "profile": {"id": "claude-test", "engine": "claude", "operation": operation},
            "h0": {"head": self.head, "unborn": false},
            "index": {"roster_absent": true},
            "view": {"fingerprint": BASIS},
            "manifest": manifest,
            "data_dir": DATA_DIR,
            "roster": [
                {
                    "name": manifest,
                    "kind": "managed-design-transport-index",
                    "bytes": null,
                    "sha256": format!("sha256:{manifest}"),
                    "obligation": "available"
                },
                {
                    "name": LEAF,
                    "kind": "managed-design-portable-original",
                    "bytes": 6,
                    "sha256": format!("sha256:{LEAF}"),
                    "obligation": "whole"
                }
            ],
            "policy_sha256": BASIS,
            "nonce": NONCE,
            "continuity": {},
            "boot": {},
            "live_root": LIVE_ROOT
        })
    }

    fn push_origin(&self, task: &str, record: &Value) -> (String, Value) {
        let origin = canonical_sha(record.clone());
        let event = json!({
            "event": "design_transport_origin",
            "task": task,
            "design_schema": 2,
            "ts": "2026-01-01T00:00:01Z",
            "transport": {
                "version": 1,
                "origin": origin,
                "record": record
            }
        });
        self.append_event(&event);
        let latest = json!({"sequence": 0, "record_digest": origin});
        (origin, latest)
    }

    fn push_obs(
        &self,
        task: &str,
        origin: &str,
        predecessor: &Value,
        kind: &str,
        fact: Value,
        ts: &str,
    ) -> Value {
        let sequence = predecessor["sequence"].as_u64().unwrap() + 1;
        let record_digest = canonical_sha(json!({
            "origin": origin,
            "sequence": sequence,
            "predecessor": predecessor,
            "kind": kind,
            "fact": fact
        }));
        let event = json!({
            "event": "design_transport_observation",
            "task": task,
            "design_schema": 2,
            "ts": ts,
            "transport": {
                "version": 1,
                "origin": origin,
                "sequence": sequence,
                "predecessor": predecessor,
                "kind": kind,
                "fact": fact,
                "record_digest": record_digest
            }
        });
        self.append_event(&event);
        json!({"sequence": sequence, "record_digest": record_digest})
    }

    fn finish(&self) -> Result<crate::lease_document::FinishCommandResult, FinishCommandError> {
        run_finish(
            &self.env,
            FinishCommand {
                task: "task",
                agent: "codex",
                summary: "done",
                return_file: None,
                allow_out_of_scope: false,
                allow_structural: false,
                allow_missing_wiki_maintenance: false,
            },
            || Ok(Vec::new()),
        )
    }
}

fn error_code(error: &FinishCommandError) -> &str {
    match error {
        FinishCommandError::Lease(err) | FinishCommandError::Compatibility(err) => err.code(),
        FinishCommandError::Gates(err) | FinishCommandError::LegacyGates(err) => err.code,
        FinishCommandError::Wiki(err) => err.code(),
    }
}

#[test]
fn malformed_own_origin_refuses_and_sibling_observation_passes_natively() {
    let f = Fixture::new();
    f.append_event(&json!({"event": "design_transport_origin", "task": "task"}));
    let err = f.finish().unwrap_err();
    assert!(matches!(err, FinishCommandError::Lease(_)));
    assert_eq!(error_code(&err), TRANSPORT_HISTORY_UNKNOWN);
    assert!(
        err.to_string().contains(
            "task task: run None of task task: a malformed transport event cannot establish origin absence; the lease stays open"
        ),
        "{err}"
    );

    let f2 = Fixture::new();
    f2.append_event(&json!({"event": "design_transport_observation", "task": "sibling"}));
    let result = f2.finish().unwrap();
    assert_eq!(result.lease.task, "task");
}

#[test]
fn broken_chain_nonterminal_sticky_exposure_and_unresolved_refuse_in_order() {
    // Broken observation chain -> TRANSPORT_HISTORY_UNKNOWN
    let f = Fixture::new();
    let rec = f.origin_record("task", "r1", MANIFEST, "work");
    let (origin, latest) = f.push_origin("task", &rec);
    f.append_event(&json!({
        "event": "design_transport_observation",
        "task": "task",
        "design_schema": 2,
        "ts": "2026-01-01T00:00:02Z",
        "transport": {
            "version": 1,
            "origin": origin,
            "sequence": 1,
            "predecessor": latest,
            "kind": "tampered",
            "fact": {},
            "record_digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000"
        }
    }));
    assert_eq!(
        error_code(&f.finish().unwrap_err()),
        TRANSPORT_HISTORY_UNKNOWN
    );

    // Nonterminal -> TRANSPORT_NONTERMINAL
    let f = Fixture::new();
    let rec = f.origin_record("task", "r1", MANIFEST, "work");
    let (origin, latest) = f.push_origin("task", &rec);
    f.push_obs(
        "task",
        &origin,
        &latest,
        "spawn-intent",
        json!({}),
        "2026-01-01T00:00:02Z",
    );
    assert_eq!(error_code(&f.finish().unwrap_err()), TRANSPORT_NONTERMINAL);

    // Sticky staged exposure -> TRANSPORT_STAGED
    let f = Fixture::new();
    let rec = f.origin_record("task", "r1", MANIFEST, "work");
    let (origin, latest) = f.push_origin("task", &rec);
    let latest = f.push_obs(
        "task",
        &origin,
        &latest,
        "exit-observed",
        json!({"quiescent": true}),
        "2026-01-01T00:00:02Z",
    );
    let latest = f.push_obs(
        "task",
        &origin,
        &latest,
        "exposure",
        json!({"state": "staged", "why": "index held data"}),
        "2026-01-01T00:00:03Z",
    );
    f.push_obs(
        "task",
        &origin,
        &latest,
        "verified-cleaned",
        json!({}),
        "2026-01-01T00:00:04Z",
    );
    assert_eq!(error_code(&f.finish().unwrap_err()), TRANSPORT_STAGED);

    // Unresolved data -> TRANSPORT_RETAINED
    let f = Fixture::new();
    let rec = f.origin_record("task", "r1", MANIFEST, "work");
    let (origin, latest) = f.push_origin("task", &rec);
    let latest = f.push_obs(
        "task",
        &origin,
        &latest,
        "exit-observed",
        json!({"quiescent": true}),
        "2026-01-01T00:00:02Z",
    );
    f.push_obs(
        "task",
        &origin,
        &latest,
        "delivery-complete",
        json!({}),
        "2026-01-01T00:00:03Z",
    );
    assert_eq!(error_code(&f.finish().unwrap_err()), TRANSPORT_RETAINED);
}

#[test]
fn verified_cleaned_origin_passes_and_recreated_or_staged_or_committed_refuses() {
    // Clean verified-cleaned passes.
    let f = Fixture::new();
    let rec = f.origin_record("task", "r1", MANIFEST, "work");
    let (origin, latest) = f.push_origin("task", &rec);
    let latest = f.push_obs(
        "task",
        &origin,
        &latest,
        "exit-observed",
        json!({"quiescent": true}),
        "2026-01-01T00:00:02Z",
    );
    let latest = f.push_obs(
        "task",
        &origin,
        &latest,
        "delivery-complete",
        json!({}),
        "2026-01-01T00:00:03Z",
    );
    f.push_obs(
        "task",
        &origin,
        &latest,
        "verified-cleaned",
        json!({}),
        "2026-01-01T00:00:04Z",
    );
    assert!(f.finish().is_ok());

    // Recreated DATA directory after verified-cleaned -> TRANSPORT_CHANGED.
    let f = Fixture::new();
    let rec = f.origin_record("task", "r1", MANIFEST, "work");
    let (origin, latest) = f.push_origin("task", &rec);
    let latest = f.push_obs(
        "task",
        &origin,
        &latest,
        "exit-observed",
        json!({"quiescent": true}),
        "2026-01-01T00:00:02Z",
    );
    f.push_obs(
        "task",
        &origin,
        &latest,
        "verified-cleaned",
        json!({}),
        "2026-01-01T00:00:03Z",
    );
    fs::create_dir_all(f.root.join(DATA_DIR).join(MANIFEST)).unwrap();
    assert_eq!(error_code(&f.finish().unwrap_err()), TRANSPORT_CHANGED);

    // Staged DATA file -> TRANSPORT_STAGED.
    let f = Fixture::new();
    let rec = f.origin_record("task", "r1", MANIFEST, "work");
    let (origin, latest) = f.push_origin("task", &rec);
    let latest = f.push_obs(
        "task",
        &origin,
        &latest,
        "exit-observed",
        json!({"quiescent": true}),
        "2026-01-01T00:00:02Z",
    );
    f.push_obs(
        "task",
        &origin,
        &latest,
        "verified-cleaned",
        json!({}),
        "2026-01-01T00:00:03Z",
    );
    let dir = f.root.join(DATA_DIR).join(MANIFEST);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(LEAF), "secret").unwrap();
    f.git(&["add", "-f", &format!("{DATA_DIR}/{MANIFEST}/{LEAF}")]);
    assert_eq!(error_code(&f.finish().unwrap_err()), TRANSPORT_STAGED);

    // Committed DATA file -> TRANSPORT_COMMITTED.
    f.git(&["commit", "-qm", "leaked"]);
    assert_eq!(error_code(&f.finish().unwrap_err()), TRANSPORT_COMMITTED);
}

#[test]
fn disjoint_other_task_exposure_passes_while_intersecting_other_task_refuses() {
    // Disjoint sibling exposure does not poison this task.
    let f = Fixture::new();
    let rec = f.origin_record("other", "r1", MANIFEST, "work");
    let (origin, latest) = f.push_origin("other", &rec);
    f.push_obs(
        "other",
        &origin,
        &latest,
        "exposure",
        json!({"state": "staged", "why": "other task only"}),
        "2026-01-01T00:00:02Z",
    );
    assert!(f.finish().is_ok());

    // Intersecting sibling origin (staged in this worktree) refuses.
    let f = Fixture::new();
    let rec = f.origin_record("other", "r1", MANIFEST, "work");
    f.push_origin("other", &rec);
    let dir = f.root.join(DATA_DIR).join(MANIFEST);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(LEAF), "secret").unwrap();
    f.git(&["add", "-f", &format!("{DATA_DIR}/{MANIFEST}/{LEAF}")]);
    assert_eq!(error_code(&f.finish().unwrap_err()), TRANSPORT_STAGED);
}

#[test]
fn transport_history_detects_new_transport_event_and_ignores_unrelated_events() {
    let f = Fixture::new();
    let before = FinishTransportHistory::read(&f.state).unwrap();
    f.append_event(&json!({"event": "lease_renewed", "task": "sibling", "transaction_id": "tx1"}));
    assert!(before.unchanged(&f.state).unwrap());
    f.append_event(&json!({"event": "design_transport_observation", "task": "sibling"}));
    assert!(!before.unchanged(&f.state).unwrap());
}

#[cfg(unix)]
#[test]
fn posix_acknowledged_retained_leaves_pass_exempt_from_scope_and_detect_tampering() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    fn build_retained_fact(root: &Path, manifest: &str, leaf_name: &str, data: &[u8]) -> Value {
        let data_dir = root.join(DATA_DIR);
        let m_dir = data_dir.join(manifest);
        fs::create_dir_all(&m_dir).unwrap();
        let leaf_path = m_dir.join(leaf_name);
        fs::write(&leaf_path, data).unwrap();
        fs::set_permissions(&leaf_path, fs::Permissions::from_mode(0o444)).unwrap();
        fs::set_permissions(&m_dir, fs::Permissions::from_mode(0o555)).unwrap();

        let anchor_of = |path: &Path, mode_override: Option<u32>| {
            let meta = fs::symlink_metadata(path).unwrap();
            let mode = mode_override.unwrap_or(meta.mode() & 0o7777);
            canonical_sha(json!({
                "dev": meta.dev(),
                "gid": meta.gid(),
                "ino": meta.ino(),
                "mode": mode,
                "type": Value::Null,
                "uid": meta.uid(),
            }))
        };

        let leaf_meta = fs::symlink_metadata(&leaf_path).unwrap();
        let sha256 = format!("sha256:{}", Fingerprint::of(data).to_hex());
        let leaf_id = canonical_sha(json!([
            leaf_meta.dev(),
            leaf_meta.ino(),
            leaf_meta.mode() & 0o7777,
            leaf_meta.nlink(),
            leaf_meta.len(),
            leaf_meta.uid(),
            leaf_meta.gid(),
            sha256,
        ]));

        let resolved = fs::canonicalize(root).unwrap();
        let mut cur = PathBuf::new();
        let mut stamps = Vec::new();
        for comp in resolved.components() {
            cur.push(comp);
            let meta = fs::symlink_metadata(&cur).unwrap();
            stamps.push(json!({
                "dev": meta.dev(),
                "gid": meta.gid(),
                "ino": meta.ino(),
                "mode": meta.mode() & 0o7777,
                "type": Value::Null,
                "uid": meta.uid(),
            }));
        }
        let mut stamps_val = Value::Array(stamps);
        stamps_val.sort_all_objects();
        let stamps_bytes = serde_json::to_vec(&stamps_val).unwrap();
        let nonce_bytes: Vec<u8> = (0..manifest.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&manifest[i..i + 2], 16).unwrap())
            .collect();
        let label = |name: &str, payload: &[u8]| {
            let mut buf = Vec::new();
            buf.extend_from_slice(name.as_bytes());
            buf.push(0);
            buf.extend_from_slice(&nonce_bytes);
            buf.extend_from_slice(payload);
            format!("sha256:{}", Fingerprint::of(&buf).to_hex())
        };
        let path_digest = label(
            "oah-live-role-path",
            std::os::unix::ffi::OsStrExt::as_bytes(resolved.as_os_str()),
        );
        let anchor_digest = label("oah-live-role-anchors", &stamps_bytes);

        json!({
            "leaves": {
                leaf_name: {"state": "present-unchanged"}
            },
            "retained_identity": {
                "data_dir_created": true,
                "anchors": {
                    "root": anchor_of(&resolved, None),
                    "data": anchor_of(&data_dir, None),
                    "m": anchor_of(&m_dir, None),
                    "m_writable": anchor_of(&m_dir, Some(0o700)),
                    "m_unsealed": anchor_of(&m_dir, Some(0o755)),
                },
                "leaves": [{
                    "name": leaf_name,
                    "bytes": data.len(),
                    "sha256": sha256,
                    "mode": 0o444,
                    "nlink": 1,
                    "identity_digest": leaf_id,
                }],
                "root_anchors": {
                    "version": 1,
                    "profile": "posix-no-link-handles-v1",
                    "roots": [{
                        "roles": ["retained-root"],
                        "path_digest": path_digest,
                        "anchor_digest": anchor_digest,
                    }]
                }
            }
        })
    }

    // 1. Exact retained leaf passes AND is exempt from scope (lease scope is only ["src"]).
    let f = Fixture::new();
    let rec = f.origin_record("task", "r1", MANIFEST, "work");
    let (origin, latest) = f.push_origin("task", &rec);
    let latest = f.push_obs(
        "task",
        &origin,
        &latest,
        "exit-observed",
        json!({"quiescent": true}),
        "2026-01-01T00:00:02Z",
    );
    let ack = build_retained_fact(&f.root, MANIFEST, LEAF, b"hello\n");
    f.push_obs(
        "task",
        &origin,
        &latest,
        "ack-retained",
        ack,
        "2026-01-01T00:00:03Z",
    );
    let result = f.finish().unwrap();
    assert_eq!(result.changed_count, 0);
    assert!(result.lease.out_of_scope.is_empty());

    // 2. Same-byte replacement (different inode) refuses with TRANSPORT_CHANGED.
    let f = Fixture::new();
    let rec = f.origin_record("task", "r1", MANIFEST, "work");
    let (origin, latest) = f.push_origin("task", &rec);
    let latest = f.push_obs(
        "task",
        &origin,
        &latest,
        "exit-observed",
        json!({"quiescent": true}),
        "2026-01-01T00:00:02Z",
    );
    let ack = build_retained_fact(&f.root, MANIFEST, LEAF, b"hello\n");
    f.push_obs(
        "task",
        &origin,
        &latest,
        "ack-retained",
        ack,
        "2026-01-01T00:00:03Z",
    );
    let m_dir = f.root.join(DATA_DIR).join(MANIFEST);
    let leaf_path = m_dir.join(LEAF);
    fs::set_permissions(&m_dir, fs::Permissions::from_mode(0o755)).unwrap();
    let repl = m_dir.join("replacement");
    fs::write(&repl, b"hello\n").unwrap();
    fs::set_permissions(&repl, fs::Permissions::from_mode(0o444)).unwrap();
    fs::rename(&repl, &leaf_path).unwrap();
    fs::set_permissions(&m_dir, fs::Permissions::from_mode(0o555)).unwrap();
    assert_eq!(error_code(&f.finish().unwrap_err()), TRANSPORT_CHANGED);

    // 3. Parent directory mode change refuses with TRANSPORT_CHANGED.
    let f = Fixture::new();
    let rec = f.origin_record("task", "r1", MANIFEST, "work");
    let (origin, latest) = f.push_origin("task", &rec);
    let latest = f.push_obs(
        "task",
        &origin,
        &latest,
        "exit-observed",
        json!({"quiescent": true}),
        "2026-01-01T00:00:02Z",
    );
    let ack = build_retained_fact(&f.root, MANIFEST, LEAF, b"hello\n");
    f.push_obs(
        "task",
        &origin,
        &latest,
        "ack-retained",
        ack,
        "2026-01-01T00:00:03Z",
    );
    let m_dir = f.root.join(DATA_DIR).join(MANIFEST);
    fs::set_permissions(&m_dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(error_code(&f.finish().unwrap_err()), TRANSPORT_CHANGED);
}

#[test]
fn history_rewrites_and_unresolved_retirement_refuse() {
    // 1. h0 not an ancestor of HEAD -> TRANSPORT_HISTORY_UNKNOWN.
    let f = Fixture::new();
    let mut rec = f.origin_record("task", "r1", MANIFEST, "work");
    rec["h0"] = json!({"head": "0000000000000000000000000000000000000000", "unborn": false});
    let (origin, latest) = f.push_origin("task", &rec);
    let latest = f.push_obs(
        "task",
        &origin,
        &latest,
        "exit-observed",
        json!({"quiescent": true}),
        "2026-01-01T00:00:02Z",
    );
    f.push_obs(
        "task",
        &origin,
        &latest,
        "verified-cleaned",
        json!({}),
        "2026-01-01T00:00:03Z",
    );
    assert_eq!(
        error_code(&f.finish().unwrap_err()),
        TRANSPORT_HISTORY_UNKNOWN
    );

    // 2. info/grafts present -> TRANSPORT_HISTORY_UNKNOWN.
    let f = Fixture::new();
    let rec = f.origin_record("task", "r1", MANIFEST, "work");
    let (origin, latest) = f.push_origin("task", &rec);
    let latest = f.push_obs(
        "task",
        &origin,
        &latest,
        "exit-observed",
        json!({"quiescent": true}),
        "2026-01-01T00:00:02Z",
    );
    f.push_obs(
        "task",
        &origin,
        &latest,
        "verified-cleaned",
        json!({}),
        "2026-01-01T00:00:03Z",
    );
    let grafts = f.root.join(".git/info/grafts");
    fs::create_dir_all(grafts.parent().unwrap()).unwrap();
    fs::write(&grafts, "").unwrap();
    assert_eq!(
        error_code(&f.finish().unwrap_err()),
        TRANSPORT_HISTORY_UNKNOWN
    );

    // 3. Unresolved retirement refuses with TRANSPORT_RETAINED; adding `retired` passes.
    let f = Fixture::new();
    let mut rec = f.origin_record("task", "r1", MANIFEST, "inspect");
    let descriptor = json!({
        "allocation": {
            "run": "r1",
            "task_identity": rec["task_identity"],
            "task_basis_digest": BASIS
        }
    });
    let desc_sha = canonical_sha(descriptor.clone())
        .trim_start_matches("sha256:")
        .to_owned();
    rec["retirement"] = json!({
        "descriptor": descriptor,
        "sha256": desc_sha,
        "pages_relative": ["design-retirement", "r1"]
    });
    let (origin, latest) = f.push_origin("task", &rec);
    let latest = f.push_obs(
        "task",
        &origin,
        &latest,
        "exit-observed",
        json!({"quiescent": true}),
        "2026-01-01T00:00:02Z",
    );
    let latest = f.push_obs(
        "task",
        &origin,
        &latest,
        "verified-cleaned",
        json!({}),
        "2026-01-01T00:00:03Z",
    );
    assert_eq!(error_code(&f.finish().unwrap_err()), TRANSPORT_RETAINED);
    f.push_obs(
        "task",
        &origin,
        &latest,
        "retired",
        json!({}),
        "2026-01-01T00:00:04Z",
    );
    assert!(f.finish().is_ok());
}

#[test]
fn missing_delivery_refuses_and_later_whole_inline_delivery_passes_with_transport_report() {
    use crate::lease_document::design_status::check_finish_design;
    use crate::lease_document::{project_lease_status, read_lease_document};

    let f = Fixture::new();
    // Set up a minimal design + packet + design-bound lease.
    let uid = "abcdef0123456789abcdef0123456789";
    let part_text = "Show reservations\n";
    let part_digest = format!("sha256:{}", Fingerprint::of(part_text.as_bytes()).to_hex());
    let rev_content = json!({
        "design": "page",
        "parts": {"design": part_digest},
        "project": "sample",
        "title": "Page",
        "uid": uid
    });
    let content_digest = canonical_sha(rev_content);
    let rev_manifest = json!({
        "at": "2026-01-01T00:00:00+00:00",
        "design": "page",
        "digest": content_digest,
        "event": "R-1",
        "kind": "oah-design-revision",
        "origin": "new",
        "parent": null,
        "parts": {"design": part_digest},
        "project": "sample",
        "reason": "initial",
        "revision": 1,
        "title": "Page",
        "uid": uid,
        "version": 1
    });
    let manifest_digest = canonical_sha(rev_manifest.clone());
    let acc_record = json!({
        "at": "2026-01-01T00:00:00+00:00",
        "design": "page",
        "digest": content_digest,
        "event": "A-1",
        "kind": "oah-design-acceptance",
        "manifest": manifest_digest,
        "previous": null,
        "project": "sample",
        "reason": "approved",
        "revision": 1,
        "sequence": 1,
        "uid": uid,
        "version": 1
    });
    let acc_digest = canonical_sha(acc_record.clone());

    let project_dir = f.root.join(".oah/designs/sample");
    let design_dir = project_dir.join("page");
    fs::create_dir_all(design_dir.join("revisions/r1")).unwrap();
    fs::create_dir_all(design_dir.join("acceptances")).unwrap();
    fs::write(
        project_dir.join("project.json"),
        serde_json::to_vec_pretty(&json!({
            "authority": "refs/heads/main",
            "created_at": "2026-01-01T00:00:00+00:00",
            "event": "P-1",
            "former_titles": [],
            "id": "sample",
            "kind": "oah-design-project",
            "title": "Sample",
            "title_revision": 1,
            "uid": uid,
            "version": 1
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        design_dir.join("design.json"),
        serde_json::to_vec_pretty(&json!({
            "accepted": {
                "digest": content_digest,
                "record": acc_digest,
                "revision": 1,
                "sequence": 1
            },
            "created_at": "2026-01-01T00:00:00+00:00",
            "current": {
                "digest": content_digest,
                "manifest": manifest_digest,
                "revision": 1
            },
            "id": "page",
            "kind": "oah-design",
            "project": "sample",
            "uid": uid,
            "version": 1
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        design_dir.join("revisions/r1/revision.json"),
        serde_json::to_vec_pretty(&rev_manifest).unwrap(),
    )
    .unwrap();
    fs::write(design_dir.join("revisions/r1/design.md"), part_text).unwrap();
    fs::write(
        design_dir.join("acceptances/a1.json"),
        serde_json::to_vec_pretty(&acc_record).unwrap(),
    )
    .unwrap();

    let packet_rel = ".oah/tasks/task/PACKET.md";
    let packet_text = format!(
        "# Task\n\n<!-- OAH_INTENT:BEGIN -->\n## Intent\nIntent-ID: task\nRevision: 1\nStatus: accepted\n### Problem\nCheck transport.\n### Desired outcome\nVerify delivery.\n### Success conditions\n- AC1: Passes\n### Constraints\n### Non-goals\n### Open questions\n<!-- OAH_INTENT:END -->\n\n## Design\n- design: sample/page\n- project uid: {uid}\n- revision: 1\n- digest: {content_digest}\n"
    );
    fs::create_dir_all(f.root.join(".oah/tasks/task")).unwrap();
    fs::write(f.root.join(packet_rel), &packet_text).unwrap();
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "design and packet"]);
    let head = f.git(&["rev-parse", "HEAD"]);
    let common = PathBuf::from(f.git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]));

    let intent_parsed = crate::intent::parse(&packet_text).unwrap();
    let intent_json = json!({
        "source": packet_rel,
        "id": intent_parsed.id,
        "revision": 1,
        "digest": intent_parsed.digest,
        "acs": intent_parsed.acs().collect::<Vec<_>>(),
    });
    let task_identity = json!({
        "repo_common_identity": f.repo_id,
        "task_id": "task",
        "task_instance_id": INSTANCE
    });
    let basis = canonical_sha(json!({
        "version": 2,
        "task_identity": task_identity,
        "project_uid": uid,
        "design_id": "page",
        "intent": intent_json,
        "scope": ["src"],
        "gates": []
    }));
    let design_record = json!({
        "version": 2,
        "task_identity": task_identity,
        "basis": basis,
        "binding": {
            "project": "sample",
            "uid": uid,
            "design": "page",
            "revision": 1,
            "digest": content_digest
        },
        "carried": [],
        "draft_ack": null
    });
    let lease_doc = json!({
        "version": 1,
        "leases": [{
            "id": "lease-task",
            "task": "task",
            "agent": "codex",
            "scope": ["src"],
            "worktree": f.root.to_str().unwrap(),
            "note": "",
            "head_at_start": head,
            "dirty_at_start": {},
            "intent": intent_json,
            "design": design_record,
            "created_at": "2026-01-01T00:00:00Z",
            "expires_at": "2099-01-01T00:00:00Z",
            "generation": 1
        }]
    });
    fs::write(f.state.join("leases.json"), format!("{lease_doc}\n")).unwrap();

    // Compute exact expected evidence_key & fingerprint from check_finish_design.
    let raw_doc = fs::read(f.state.join("leases.json")).unwrap();
    let parsed_doc = read_lease_document(Some(&raw_doc)).unwrap();
    let entries = project_lease_status(&parsed_doc, b"2026-01-02T00:00:00Z").unwrap();
    let checked_design = check_finish_design(&f.env, &common, &f.state, &parsed_doc, &entries[0])
        .unwrap()
        .unwrap();
    let expected_report = checked_design.prepared_report(None);

    // Register a cleaned, quiescent, UNDELIVERED work origin for the current basis.
    let mut rec = f.origin_record("task", "r1", MANIFEST, "work");
    rec["task_basis_digest"] = Value::String(basis.clone());
    rec["h0"] = json!({"head": head, "unborn": false});
    let (origin, latest) = f.push_origin("task", &rec);
    let latest = f.push_obs(
        "task",
        &origin,
        &latest,
        "exit-observed",
        json!({"quiescent": true}),
        "2026-01-01T00:00:02Z",
    );
    f.push_obs(
        "task",
        &origin,
        &latest,
        "verified-cleaned",
        json!({}),
        "2026-01-01T00:00:03Z",
    );

    let return_text = format!(
        "INTENT {}@r1 {}\nAC1: met — verified\n",
        intent_parsed.id, intent_parsed.digest
    );
    let run_finish_bound = || {
        run_finish(
            &f.env,
            FinishCommand {
                task: "task",
                agent: "codex",
                summary: "done",
                return_file: Some("-"),
                allow_out_of_scope: false,
                allow_structural: false,
                allow_missing_wiki_maintenance: false,
            },
            || Ok(return_text.as_bytes().to_vec()),
        )
    };

    // Missing delivery refuses with TRANSPORT_NOT_DELIVERED.
    assert_eq!(
        error_code(&run_finish_bound().unwrap_err()),
        TRANSPORT_NOT_DELIVERED
    );

    // Earlier (cutoff >= started_at) run does NOT satisfy later_delivery.
    let run_dir = f.state.join("runs/task/r2");
    fs::create_dir_all(&run_dir).unwrap();
    let write_run = |started_at: &str, status: &str| {
        fs::write(
            run_dir.join("result.json"),
            serde_json::to_vec(&json!({
                "started_at": started_at,
                "finished_at": "2026-01-01T00:00:10Z",
                "status": status,
                "stage": "correction",
                "exit_code": 0,
                "timed_out": false
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            run_dir.join("design.json"),
            serde_json::to_vec(&json!({
                "evidence_key": expected_report.evidence_key,
                "fingerprint": expected_report.fingerprint,
                "inline_complete": true,
                "delivered": true,
                "receiving": {
                    "delivered": true,
                    "reference_delivery": "not-required"
                }
            }))
            .unwrap(),
        )
        .unwrap();
    };
    write_run("2026-01-01T00:00:01Z", "finished");
    assert_eq!(
        error_code(&run_finish_bound().unwrap_err()),
        TRANSPORT_NOT_DELIVERED
    );
    write_run("2026-01-01T00:00:05Z", "failed");
    assert_eq!(
        error_code(&run_finish_bound().unwrap_err()),
        TRANSPORT_NOT_DELIVERED
    );

    // Valid later whole-inline delivery passes AND writes transport_report to lease_finished!
    write_run("2026-01-01T00:00:05Z", "finished");
    assert!(run_finish_bound().is_ok());

    let log = fs::read_to_string(f.state.join("events.jsonl")).unwrap();
    let last: Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
    assert_eq!(last["event"], "lease_finished");
    assert_eq!(
        last["transport_report"],
        json!({
            "version": 1,
            "origins": [origin],
            "exempt": []
        })
    );
}

#[test]
fn unverified_windows_retained_check_fails_closed_natively_in_both_paths() {
    let check = retained::AcknowledgedCheck::Unverified(retained::WINDOWS_RETAINED_UNVERIFIED);
    let origin = origin_check_for_acknowledged(check).expect("unverified must not pass");
    assert!(origin.state == CheckState::Unknown);
    assert_eq!(origin.why, retained::WINDOWS_RETAINED_UNVERIFIED);

    let recheck = recheck_acknowledged_outcome(
        "task",
        "run r1 of task task",
        retained::AcknowledgedCheck::Unverified(retained::WINDOWS_RETAINED_UNVERIFIED),
    )
    .expect_err("recheck must refuse unverified retained acknowledgments");
    match &recheck {
        FinishCommandError::Lease(err) => {
            assert_eq!(err.code(), TRANSPORT_HISTORY_UNKNOWN);
            assert!(
                err.message()
                    .contains(retained::WINDOWS_RETAINED_UNVERIFIED)
            );
            assert!(!err.message().contains("OPEN_AGENT_HARNESS_PYTHON"));
        }
        other => panic!("expected native Lease refusal, got {other:?}"),
    }
}
