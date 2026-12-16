use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use oah_core::{fsx::Fingerprint, intent, paths};
use serde_json::{Value, json};

const TASK: &str = "manual-fixture";
const SOURCE: &str = ".oah/tasks/manual-fixture/PACKET.md";
const PACKET: &str = "<!-- OAH_INTENT:BEGIN -->\n## Intent\nIntent-ID: manual-fixture\nRevision: 1\nStatus: accepted\n### Problem\nA fixture.\n### Desired outcome\nA result.\n### Success conditions\n- AC1: It works.\n### Constraints\nSynthetic only.\n### Non-goals\nNone.\n### Open questions\nNone.\n<!-- OAH_INTENT:END -->\n";
const AT: &str = "2026-01-02T03:04:05Z";
const HUMAN: &str = "manual\n\nAgent-Engine: HUMAN";
const CLAUDE: &str = "manual\n\nCo-Authored-By: Claude <example@example.invalid>";
const KINDS: [&str; 3] = ["start", "outcome", "head"];

#[cfg(target_os = "macos")]
#[path = "manual_fix/recovery.rs"]
mod recovery;

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", Fingerprint::of(bytes).to_hex())
}

fn isolated(program: impl AsRef<OsStr>, root: &Path) -> Command {
    let mut command = Command::new(program);
    for (name, _) in std::env::vars_os() {
        let name_text = name.to_string_lossy().to_ascii_uppercase();
        if name_text.starts_with("GIT_")
            || name_text.starts_with("OAH_")
            || name_text == "OPEN_AGENT_HARNESS_PYTHON"
            || name_text == "_OAH_PYTHON_HANDOFF"
        {
            command.env_remove(name);
        }
    }
    command
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("absent-global-config"))
        .env("GIT_AUTHOR_DATE", AT)
        .env("GIT_COMMITTER_DATE", AT)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_TERMINAL_PROMPT", "0");
    command
}

fn json_bytes(value: &Value) -> Vec<u8> {
    let mut data = serde_json::to_vec_pretty(value).unwrap();
    data.push(b'\n');
    data
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    state: PathBuf,
    records: PathBuf,
    base: String,
    reviewed: String,
    binding: Value,
    receipt: String,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let parent = paths::canonical_folder(temp.path()).unwrap();
        let root = parent.join("work tree");
        let state = parent.join("task state");
        let records = state.join("reviews").join(TASK);
        fs::create_dir(&root).unwrap();
        fs::create_dir_all(records.join(".locks")).unwrap();
        fs::write(state.join(".lock"), []).unwrap();
        fs::write(records.join(".locks/task.lock"), []).unwrap();
        let binding = json!({"source": SOURCE, "id": TASK, "revision": 1,
            "digest": intent::parse(PACKET).unwrap().digest, "acs": ["AC1"]});
        let mut fixture = Self {
            _temp: temp,
            root,
            state,
            records,
            base: String::new(),
            reviewed: String::new(),
            binding,
            receipt: String::new(),
        };
        fixture.git(&["init", "--quiet", "--template=", "--initial-branch=main"]);
        fixture.git(&["config", "core.autocrlf", "false"]);
        fixture.git(&["config", "core.eol", "lf"]);
        fixture.git(&["config", "user.name", "Fixture"]);
        fixture.git(&["config", "user.email", "fixture@example.invalid"]);
        fixture.git(&["config", "commit.gpgsign", "false"]);
        fixture.write(SOURCE, PACKET);
        fixture.write(".gitattributes", "code.txt filter=fixture\n");
        fixture.base = fixture.commit("base");
        fixture.write("code.txt", "reviewed\n");
        fixture.reviewed = fixture.commit("reviewed\n\nAgent-Engine: codex");
        fixture.lease(&fixture.binding, &json!(["code.txt"]), None);
        fixture.receipt = fixture.save("R1.json", json!({
            "schema": 1, "kind": "receipt", "task": TASK, "round": 1, "series_round": 1,
            "base": fixture.base, "head": fixture.reviewed, "verdict": "request_changes",
            "outcome": "changes-requested", "intent": fixture.binding, "intent_digest": fixture.binding["digest"],
            "findings": [
                {"finding_id": "R1-F1", "class_id": "R1-C1", "severity": "P1"},
                {"finding_id": "R1-F2", "class_id": "R1-C1", "severity": "P0"},
                {"finding_id": "R1-F3", "class_id": "R1-C1", "severity": "P2"}
            ],
            "classes": [{"class_id": "R1-C1", "mechanism": "fixture", "rule": "fixture"}]
        }));
        fixture
    }

    fn lease(&self, binding: &Value, scope: &Value, expires: Option<&str>) {
        let lease = json!({"task": TASK, "id": "0123456789abcdef", "agent": "codex", "worktree": self.root, "note": "fixture",
            "created_at": AT, "expires_at": expires.unwrap_or("2099-01-01T01:00:00Z"), "scope": scope, "intent": binding});
        fs::write(
            self.state.join("leases.json"),
            json_bytes(&json!({"version": 1, "leases": [lease]})),
        )
        .unwrap();
    }

    fn save(&self, name: &str, value: Value) -> String {
        let bytes = json_bytes(&value);
        let hash = digest(&bytes);
        fs::write(self.records.join(name), bytes).unwrap();
        let mut index = fs::read(self.records.join("index.jsonl")).unwrap_or_default();
        index.extend(
            serde_json::to_vec(
                &json!({"kind": value["kind"], "name": name, "digest": hash, "recorded_at": AT}),
            )
            .unwrap(),
        );
        index.push(b'\n');
        fs::write(self.records.join("index.jsonl"), index).unwrap();
        hash
    }

    fn start(&self, run_id: Option<&str>) {
        let mut start = json!({
            "schema": 1, "kind": "attempt-start", "task": digest(TASK.as_bytes()),
            "attempt_id": "A1", "source_receipt": "R1.json", "source_receipt_digest": self.receipt,
            "finding_ids": ["R1-F1"], "class_ids": ["R1-C1"], "engine": "codex", "manual": false,
            "before_head": self.reviewed, "started_at": AT,
        });
        if let Some(run_id) = run_id {
            start["run_id"] = json!(run_id);
        }
        self.save("A1-start.json", start);
    }

    fn end(&self, outcome: &str) {
        self.save("A1-outcome.json", json!({
            "schema": 1, "kind": "attempt-outcome", "task": digest(TASK.as_bytes()), "attempt_id": "A1",
            "outcome": outcome, "after_head": null, "evidence": digest(b"earlier attempt"), "finished_at": AT,
        }));
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn git(&self, args: &[&str]) -> String {
        let result = isolated("git", &self.root).args(args).output().unwrap();
        assert!(result.status.success(), "{args:?} {result:?}");
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    }

    fn commit(&self, label: &str) -> String {
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "--allow-empty", "-m", label]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn read(&self, name: &str) -> Value {
        serde_json::from_slice(&fs::read(self.records.join(name)).unwrap()).unwrap()
    }

    fn snapshot(&self) -> BTreeMap<String, Vec<u8>> {
        fs::read_dir(&self.records)
            .unwrap()
            .map(Result::unwrap)
            .filter(|entry| entry.path().is_file())
            .map(|entry| {
                (
                    entry.file_name().into_string().unwrap(),
                    fs::read(entry.path()).unwrap(),
                )
            })
            .collect()
    }

    fn cmd(&self, program: impl AsRef<OsStr>) -> Command {
        let mut cmd = isolated(program, &self.root);
        cmd.env("OAH_STATE_DIR", &self.state);
        cmd
    }

    fn native(&self) -> Command {
        self.cmd(env!("CARGO_BIN_EXE_oah"))
    }

    fn released(&self) -> Option<Command> {
        let source = std::env::var_os("OAH_FIX_BASELINE_SRC")?;
        let python =
            std::env::var_os("OAH_FIX_BASELINE_PYTHON").expect("set the baseline interpreter");
        let mut cmd = self.cmd(python);
        cmd.env("PYTHONPATH", source).args(["-B", "-m", "oah"]);
        Some(cmd)
    }

    fn fix(&self, engine: &str, args: &[&str]) -> Output {
        self.native()
            .args(["fix", "--task", TASK, "--manual", "--engine", engine])
            .args(args)
            .output()
            .unwrap()
    }

    fn refuse(&self, engine: &str, args: &[&str], code: &str, status: i32) {
        let before = self.snapshot();
        let out = self.fix(engine, args);
        refusal(&out, code, status);
        if let Some(mut released) = self.released() {
            let expected = released
                .args(["fix", "--task", TASK, "--manual", "--engine", engine])
                .args(args)
                .output()
                .unwrap();
            compare(&out, &expected);
        }
        assert_eq!(self.snapshot(), before);
    }

    fn assert_publication(&self, id: &str, out: &Output) -> Value {
        assert!(out.status.success(), "{out:?}");
        assert!(out.stderr.is_empty());
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["code"], "OAH_FIX_RECORDED");
        assert_eq!(report["attempt_id"], id);
        assert_eq!(report["outcome"], "applied");
        let index = fs::read_to_string(self.records.join("index.jsonl")).unwrap();
        let index: Vec<Value> = index
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        for (i, (&suffix, line)) in KINDS.iter().zip(&index[index.len() - 3..]).enumerate() {
            let name = format!("{id}-{suffix}.json");
            let bytes = fs::read(self.records.join(&name)).unwrap();
            assert_eq!(bytes, json_bytes(&self.read(&name)));
            assert_eq!(line["name"], name);
            assert_eq!(line["kind"], format!("attempt-{suffix}"));
            assert_eq!(line["digest"], digest(&bytes));
            assert_eq!(line["digest"], report["records"][i]["digest"]);
        }
        assert!(
            oah_core::review_records::load(&self.state, TASK)
                .unwrap()
                .problems()
                .is_empty()
        );
        report
    }
}

fn refusal(out: &Output, code: &str, status: i32) {
    assert_eq!(out.status.code(), Some(status), "{out:?}");
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["code"], code);
    assert_eq!(json["exit_code"], status);
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).trim_end(),
        json["message"].as_str().unwrap()
    );
}

fn compare(native: &Output, released: &Output) {
    let text = |data: &[u8]| String::from_utf8_lossy(data).replace("\r\n", "\n");
    assert_eq!(
        native.status.code(),
        released.status.code(),
        "{native:?} vs {released:?}"
    );
    assert_eq!(text(&native.stderr), text(&released.stderr));
    assert_eq!(text(&native.stdout), text(&released.stdout));
}

#[test]
fn clean_history_records_canonical_sequence_and_reuses_applied_history() {
    let fixture = Fixture::new();
    fixture.write("code.txt", "corrected\n");
    let head = fixture.commit(HUMAN);
    let initial = fixture.snapshot();
    let out = fixture.fix(
        "human",
        &[
            "--json",
            "--finding",
            "R1-F2",
            "R1-F1",
            "--finding",
            "R1-F2",
        ],
    );
    let mut report = fixture.assert_publication("A1", &out);
    let start = fixture.read("A1-start.json");
    let end = fixture.read("A1-outcome.json");
    let bound = fixture.read("A1-head.json");
    assert_eq!(start["finding_ids"], json!(["R1-F1", "R1-F2"]));
    assert_eq!(start["class_ids"], json!(["R1-C1"]));
    assert_eq!(start["source_receipt_digest"], fixture.receipt);
    assert_eq!(start["before_head"], fixture.reviewed);
    assert_eq!(start["manual"], true);
    assert_eq!(start["task"], digest(TASK.as_bytes()));
    assert_eq!(end["after_head"], Value::Null);
    assert_eq!(bound["after_head"], head);
    assert_eq!(bound["engine"], "human");
    assert_eq!(start["started_at"], end["finished_at"]);
    assert_eq!(start["started_at"], bound["bound_at"]);
    assert_eq!(
        end["evidence"],
        digest(
            format!(
                "human corrected 2 finding(s) by hand in 1 commit(s) after {} (oah fix --manual)",
                &fixture.reviewed[..12]
            )
            .as_bytes()
        )
    );
    assert_eq!(
        bound["evidence"],
        digest(
            format!(
                "bound to {head} by oah fix --manual: {} (human)",
                &head[..12]
            )
            .as_bytes()
        )
    );
    fixture.refuse("human", &["--json"], "OAH_FIX_NOTHING_TO_FIX", 1);
    fixture.refuse(
        "human",
        &["--json", "--finding", "R1-F1"],
        "OAH_FIX_NOT_COMMITTED",
        1,
    );
    if let Some(mut released) = fixture.released() {
        for suffix in KINDS {
            fs::remove_file(fixture.records.join(format!("A1-{suffix}.json"))).unwrap();
        }
        fs::write(fixture.records.join("index.jsonl"), &initial["index.jsonl"]).unwrap();
        let expected = released
            .args([
                "fix", "--task", TASK, "--manual", "--engine", "human", "--json",
            ])
            .output()
            .unwrap();
        let mut expected = fixture.assert_publication("A1", &expected);
        for value in [&mut report, &mut expected] {
            for item in value["records"].as_array_mut().unwrap() {
                item.as_object_mut().unwrap().remove("digest");
            }
        }
        assert_eq!(report, expected);
        for (suffix, key, mut actual) in [
            ("start", "started_at", start),
            ("outcome", "finished_at", end),
            ("head", "bound_at", bound),
        ] {
            let mut expected = fixture.read(&format!("A1-{suffix}.json"));
            actual.as_object_mut().unwrap().remove(key);
            expected.as_object_mut().unwrap().remove(key);
            assert_eq!(actual, expected);
        }
    }
}

#[test]
fn existing_history_and_two_writers_use_the_latest_bound_commit() {
    let fixture = Fixture::new();
    fixture.start(None);
    fixture.end("aborted");
    fixture.write("code.txt", "first correction\n");
    let first = fixture.commit(HUMAN);
    let out = fixture.fix("human", &["--json", "--finding", "R1-F1"]);
    fixture.assert_publication("A2", &out);
    fixture.write("code.txt", "second correction\n");
    let second = fixture.commit(CLAUDE);
    let args = [
        "fix", "--task", TASK, "--manual", "--engine", "claude", "--json",
    ];
    let a = fixture
        .native()
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let b = fixture.native().args(args).output().unwrap();
    let a = a.wait_with_output().unwrap();
    let (success, refused) = if a.status.success() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    assert!(!refused.status.success());
    let error: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert!(matches!(
        error["code"].as_str(),
        Some("OAH_FIX_BUSY" | "OAH_FIX_NOTHING_TO_FIX")
    ));
    fixture.assert_publication("A3", success);
    assert_eq!(fixture.read("A3-start.json")["before_head"], first);
    assert_eq!(
        fixture.read("A3-start.json")["finding_ids"],
        json!(["R1-F2"])
    );
    assert_eq!(fixture.read("A3-head.json")["after_head"], second);
}

#[test]
fn refuses_held_task_lock_pending_or_invalid_history_with_no_state_changes() {
    let fixture = Fixture::new();
    fixture.commit(HUMAN);
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .open(fixture.records.join(".locks/task.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    fixture.refuse("human", &["--json"], "OAH_FIX_BUSY", 1);
    drop(lock);
    let journal = fixture.state.join("transaction.json");
    let pending = json_bytes(
        &json!({"version": 1, "transaction_id": "fixture", "state": {},
        "event": {"transaction_id": "fixture"}}),
    );
    fs::write(&journal, &pending).unwrap();
    fixture.refuse("human", &["--json"], "OAH_STATE_PENDING", 69);
    assert_eq!(fs::read(&journal).unwrap(), pending);
    fs::remove_file(journal).unwrap();
    fixture.start(Some("r20260102T030405Z-01234567"));
    fixture.refuse("human", &["--json"], "OAH_FIX_ATTEMPT_UNFINISHED", 1);
    fixture.end("applied");
    fixture.refuse("human", &["--json"], "OAH_FIX_BIND_REQUIRED", 1);
    fs::write(fixture.records.join("A1-outcome.json"), b"tampered").unwrap();
    fixture.refuse("human", &["--json"], "OAH_STATE_CORRUPT", 69);
    fs::write(fixture.records.join("A1-outcome.json"), b"{}").unwrap();
    fixture.refuse("human", &["--json"], "OAH_FIX_ATTEMPT_UNFINISHED", 1);
    fs::write(fixture.records.join("R1.json"), b"{}").unwrap();
    fs::write(fixture.records.join("A1-start.json"), b"{}").unwrap();
    fixture.refuse("human", &["--json"], "OAH_FIX_HISTORY_INVALID", 1);
}

#[test]
fn validates_lease_intent_decision_selection_and_git_attribution_in_order() {
    let fixture = Fixture::new();
    fixture.refuse("human", &["--json"], "OAH_FIX_NOT_COMMITTED", 1);
    fixture.refuse(
        "human",
        &["--json", "--finding", "R1-F3"],
        "OAH_FIX_FINDING_UNKNOWN",
        1,
    );
    fixture.commit("no attribution");
    fixture.refuse("human", &["--json"], "OAH_FIX_TRAILER_MISSING", 1);
    fixture.git(&[
        "commit",
        "--amend",
        "--allow-empty",
        "--quiet",
        "-m",
        CLAUDE,
    ]);
    fixture.refuse("human", &["--json"], "OAH_FIX_ENGINE_MISMATCH", 1);
    fixture.write("code.txt", "dirty\n");
    fixture.refuse(
        "human",
        &["--json", "--finding", "unknown"],
        "OAH_FIX_DIRTY_TREE",
        1,
    );
    fixture.git(&["checkout", "--", "code.txt"]);
    fs::write(fixture.records.join("rounds.jsonl"), b"").unwrap();
    fixture.refuse("claude", &["--json"], "OAH_REVIEW_STATE_INVALID", 1);
    fs::write(
        fixture.records.join("rounds.jsonl"),
        format!(
            "{}\n",
            json!({"event": "finish", "base": fixture.base, "round": 2,
            "series_round": 2, "code": "OAH_REVIEW_NEEDS_DECISION", "counted": false})
        ),
    )
    .unwrap();
    fixture.refuse("claude", &["--json"], "OAH_FIX_NOT_REQUESTED", 1);
    fixture.lease(&fixture.binding, &json!(["code.txt"]), Some(AT));
    fixture.refuse("claude", &["--json"], "OAH_INTENT_NOT_CURRENT", 1);
}

#[test]
fn intent_section_must_match_the_reviewed_blob() {
    let fixture = Fixture::new();
    fixture.write(SOURCE, &PACKET.replace("\n", "\r\n"));
    fixture.commit(HUMAN);
    fixture.refuse("human", &["--json"], "OAH_INTENT_SOURCE_MISMATCH", 1);
}

#[test]
fn dirty_check_ignores_untracked_files_and_does_not_run_filters_or_trust_index_flags() {
    let fixture = Fixture::new();
    fixture.commit(HUMAN);
    fixture.git(&["update-index", "--assume-unchanged", "code.txt"]);
    fixture.git(&["config", "filter.fixture.clean", "exit 7"]);
    fixture.git(&["config", "filter.fixture.required", "true"]);
    fixture.write("code.txt", "changed\n");
    fixture.refuse("human", &["--json"], "OAH_FIX_DIRTY_TREE", 1);
    fixture.write("code.txt", "reviewed\n");
    fixture.write("untracked file", "untracked\n");
    fixture.assert_publication("A1", &fixture.fix("human", &["--json"]));
}

#[cfg(unix)]
#[test]
fn failed_record_creation_does_not_change_the_index() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    fixture.commit(HUMAN);
    let probe = fixture.records.join("permission probe");
    let original = fixture.records.metadata().unwrap().permissions();
    fs::set_permissions(&fixture.records, fs::Permissions::from_mode(0o555)).unwrap();
    let denied = fs::write(&probe, []).is_err();
    if denied {
        fixture.refuse("human", &["--json"], "OAH_STATE_IO", 69);
    }
    fs::set_permissions(&fixture.records, original).unwrap();
    if !denied {
        fs::remove_file(probe).unwrap();
    }
    fixture.assert_publication("A1", &fixture.fix("human", &["--json"]));
}

#[cfg(windows)]
#[test]
fn denied_index_replacement_preserves_history_and_allows_retry() {
    use std::os::windows::fs::OpenOptionsExt;

    let fixture = Fixture::new();
    fixture.commit(HUMAN);
    let index = fixture.records.join("index.jsonl");
    let before = fixture.snapshot();
    let held = OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(&index)
        .unwrap();
    refusal(&fixture.fix("human", &["--json"]), "OAH_STATE_IO", 69);
    drop(held);
    assert_eq!(fixture.snapshot(), before);
    fixture.assert_publication("A1", &fixture.fix("human", &["--json"]));
}

#[test]
fn help_and_source_compatibility_modes_route_before_state_access() {
    let fixture = Fixture::new();
    let out = fixture.native().args(["fix", "--help"]).output().unwrap();
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .starts_with("usage: oah fix [-h] --task TASK [--bind | --manual | --abort]")
    );
    if let Some(mut released) = fixture.released() {
        compare(&out, &released.args(["fix", "--help"]).output().unwrap());
    }
    let modes: &[&[&str]] = if cfg!(target_os = "macos") {
        &[&[]]
    } else {
        &[&[], &["--bind"], &["--abort"]]
    };
    for &mode in modes {
        let out = fixture
            .native()
            .env("OPEN_AGENT_HARNESS_PYTHON", "invalid")
            .args(["fix", "--task", TASK, "--json"])
            .args(mode)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(69));
        assert!(String::from_utf8_lossy(&out.stderr).contains("OAH_SOURCE_PYTHON_INVALID"));
    }
    let before = fixture.snapshot();
    let out = fixture
        .native()
        .env("OPEN_AGENT_HARNESS_PYTHON", "invalid")
        .args([
            "fix", "--task", TASK, "--manual", "--engine", "codex", "--json",
        ])
        .output()
        .unwrap();
    refusal(&out, "OAH_USAGE", 2);
    assert_eq!(fixture.snapshot(), before);
    let head = fixture.commit(CLAUDE);
    let out = fixture
        .native()
        .env("OPEN_AGENT_HARNESS_PYTHON", "invalid")
        .args(["fix", "--task", TASK, "--manual", "--engine", "claude"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(out.stderr.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        format!(
            "OAH_FIX_RECORDED: the manual correction is recorded and bound; run oah review --task <task> for the next round.\nOAH_FIX_RECORDED: 1 commit(s), head {head}; run oah review next.\n"
        )
    );
}
