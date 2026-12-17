use std::os::unix::fs::PermissionsExt;

use super::*;

const RUN: &str = "r20260102T030405Z-01122334";
const MISSING: &str = "r20260102T030405Z-01122335";
const STOPPED: &str = "r20260102T030405Z-01122336";
const CODEX: &str = "correction\n\nAgent-Engine: codex";

fn invoke(fixture: &Fixture, released: bool, args: &[&str]) -> Output {
    let mut cmd = if released {
        fixture.released().unwrap()
    } else {
        let mut cmd = fixture.native();
        cmd.env("OPEN_AGENT_HARNESS_PYTHON", "invalid");
        cmd
    };
    cmd.args(["fix", "--task", TASK])
        .args(args)
        .output()
        .unwrap()
}

fn replay(fixture: &Fixture, peer: &Fixture, args: &[&str], code: &str, status: i32) {
    let before = fixture.snapshot();
    let out = invoke(fixture, false, args);
    refusal(&out, code, status);
    if peer.released().is_some() {
        compare(&out, &invoke(peer, true, args));
    }
    assert_eq!(fixture.snapshot(), before);
}

fn save_run(fixture: &Fixture, id: &str, name: &str, data: &Value) -> PathBuf {
    let path = fixture.state.join("runs").join(TASK).join(id).join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, json_bytes(data)).unwrap();
    chmod(&path, 0o600);
    path
}

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn result(id: &str, task: &str, status: &str) -> Value {
    json!({"task": task, "run_id": id, "engine": "codex", "stage": "correction", "status": status,
        "created_at": AT, "launcher": digest(b"local fixture launcher"), "tier": "high"})
}

fn prepare_bind(fixture: &Fixture) {
    fixture.start(Some(RUN));
    fixture.end("applied");
    save_run(
        fixture,
        RUN,
        "correction.json",
        &json!({
            "attempt_id": "A1", "before_head": fixture.reviewed, "outcome": "applied",
            "changes_sha256": digest(b"fixture changes"), "changed": ["[file 1]"],
            "new_files": ["[file 2]"], "user_files": [], "commands": ["OAH_FIX_COMMIT_COMMAND"],
            "out_of_scope": [], "new_file_digests": [Fingerprint::of(b"generated.txt").to_hex()],
        }),
    );
}

fn published(fixture: &Fixture, out: &Output, names: &[&str]) -> Value {
    assert!(out.status.success(), "{out:?}");
    assert!(out.stderr.is_empty());
    let mut report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let records = report["records"].as_array_mut().unwrap();
    assert_eq!(records.len(), names.len());
    let index = fs::read_to_string(fixture.records.join("index.jsonl")).unwrap();
    let mut lines = index.lines().rev().take(names.len()).collect::<Vec<_>>();
    lines.reverse();
    for ((name, record), line) in names.iter().zip(records).zip(lines) {
        let line: Value = serde_json::from_str(line).unwrap();
        let bytes = fs::read(fixture.records.join(name)).unwrap();
        assert_eq!(line["name"], *name);
        assert_eq!(line["kind"], record["kind"]);
        let expected_hash = digest(&bytes);
        assert_eq!(line["digest"], expected_hash);
        assert_eq!(
            record.as_object_mut().unwrap().remove("digest").unwrap(),
            expected_hash
        );
        assert_eq!(bytes, json_bytes(&fixture.read(name)));
        assert_eq!(line["outcome"], fixture.read(name)["outcome"]);
    }
    assert!(
        oah_core::review_records::load(&fixture.state, TASK)
            .unwrap()
            .problems()
            .is_empty()
    );
    report
}

#[test]
fn bind_uses_committed_author_and_exact_released_refusals() {
    let native = Fixture::new();
    let oracle = Fixture::new();
    for fixture in [&native, &oracle] {
        prepare_bind(fixture);
    }
    let args = ["--bind", "--json"];
    replay(&native, &oracle, &args, "OAH_FIX_NOT_COMMITTED", 1);
    for fixture in [&native, &oracle] {
        fixture.write("code.txt", "corrected\n");
        fixture.commit(HUMAN);
        fixture.write("generated.txt", "correction file still outside the index\n");
    }
    replay(&native, &oracle, &args, "OAH_FIX_DIRTY_TREE", 1);
    for fixture in [&native, &oracle] {
        fs::remove_file(fixture.root.join("generated.txt")).unwrap();
        fixture.write("unrelated.txt", "unrelated work\n");
    }
    replay(&native, &oracle, &args, "OAH_FIX_ENGINE_MISMATCH", 1);
    let args = ["--bind", "--engine", "human", "--json"];
    let out = invoke(&native, false, &args);
    let report = published(&native, &out, &["A1-head.json"]);
    assert_eq!(report["code"], "OAH_FIX_BOUND");
    assert_eq!(report["outcome"], "applied");
    let mut head = native.read("A1-head.json");
    assert_eq!(head["after_head"], native.git(&["rev-parse", "HEAD"]));
    assert_eq!(head["engine"], "human");
    if oracle.released().is_some() {
        assert_eq!(
            report,
            published(&oracle, &invoke(&oracle, true, &args), &["A1-head.json"])
        );
        let mut expected = oracle.read("A1-head.json");
        for record in [&mut head, &mut expected] {
            record.as_object_mut().unwrap().remove("bound_at").unwrap();
        }
        assert_eq!(head, expected);
    }
    replay(
        &native,
        &oracle,
        &["--bind", "--json"],
        "OAH_FIX_NOTHING_TO_BIND",
        1,
    );
}

#[test]
fn bind_default_author_prints_confirmation_and_keeps_the_existing_index_prefix() {
    let native = Fixture::new();
    let oracle = Fixture::new();
    for fixture in [&native, &oracle] {
        prepare_bind(fixture);
        fixture.write("code.txt", "corrected\n");
        fixture.commit(CODEX);
    }
    let before = native.snapshot();
    let out = invoke(&native, false, &["--bind"]);
    let head = native.git(&["rev-parse", "HEAD"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!(
            "OAH_FIX_BOUND: the committed correction is bound; run oah review --task <task> for the next round.\nOAH_FIX_BOUND: 1 commit(s), head {head}; run oah review next.\n"
        )
    );
    if oracle.released().is_some() {
        compare(&out, &invoke(&oracle, true, &["--bind"]));
    }
    assert!(native.snapshot()["index.jsonl"].starts_with(&before["index.jsonl"]));
    assert_eq!(native.read("A1-head.json")["engine"], "codex");
}

fn add_attempt(fixture: &Fixture, attempt: &str, run: &str) {
    let mut record = fixture.read("A1-start.json");
    record["attempt_id"] = json!(attempt);
    record["run_id"] = json!(run);
    fixture.save(&format!("{attempt}-start.json"), record);
}

#[test]
fn abort_reconciles_missing_running_and_terminal_runs_without_touching_git() {
    let native = Fixture::new();
    let oracle = Fixture::new();
    let task_digest = digest(TASK.as_bytes());
    let running = result(RUN, &task_digest, "running");
    let terminal = result(STOPPED, &task_digest, "failed");
    for fixture in [&native, &oracle] {
        fixture.start(Some(MISSING));
        add_attempt(fixture, "A2", RUN);
        add_attempt(fixture, "A3", STOPPED);
        save_run(fixture, RUN, "result.json", &running);
        save_run(fixture, STOPPED, "result.json", &terminal);
        fixture.write(
            "code.txt",
            "uncommitted work left by the synthetic attempt\n",
        );
        fixture.write("untracked.txt", "also retained\n");
    }
    let before = native.snapshot();
    let files = || {
        ["code.txt", "untracked.txt", ".git/HEAD", ".git/index"]
            .map(|name| fs::read(native.root.join(name)).unwrap())
    };
    let git_before = files();
    let args = ["--abort", "--json"];
    let names = ["A1-outcome.json", "A2-outcome.json", "A3-outcome.json"];
    let report = published(&native, &invoke(&native, false, &args), &names);
    assert_eq!(report["code"], "OAH_FIX_ABORTED");
    assert_eq!(report["attempt_id"], "A3");
    assert_eq!(report["next_command"], Value::Null);
    let path = |fixture: &Fixture, id: &str| {
        fixture
            .state
            .join("runs")
            .join(TASK)
            .join(id)
            .join("result.json")
    };
    let lost = fs::read(path(&native, RUN)).unwrap();
    assert_eq!(
        fs::metadata(path(&native, RUN))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let data: Value = serde_json::from_slice(&lost).unwrap();
    assert_eq!(data["status"], "lost");
    assert_eq!(data["error"], "OAH_RUN_LOST");
    assert_eq!(data["launcher"], running["launcher"]);
    assert_eq!(data["task"], task_digest);
    assert_eq!(
        fs::read(path(&native, STOPPED)).unwrap(),
        json_bytes(&terminal)
    );
    assert!(!path(&native, MISSING).exists());
    if oracle.released().is_some() {
        assert_eq!(
            report,
            published(&oracle, &invoke(&oracle, true, &args), &names)
        );
        assert_eq!(lost, fs::read(path(&oracle, RUN)).unwrap());
        for name in names {
            let without_time = |fixture: &Fixture| {
                let mut record = fixture.read(name);
                record
                    .as_object_mut()
                    .unwrap()
                    .remove("finished_at")
                    .unwrap();
                record
            };
            assert_eq!(without_time(&native), without_time(&oracle));
        }
    }
    replay(&native, &oracle, &args, "OAH_FIX_NOTHING_TO_ABORT", 1);
    assert_eq!(files(), git_before);
    assert!(native.snapshot()["index.jsonl"].starts_with(&before["index.jsonl"]));
}

#[test]
fn abort_refuses_foreign_run_identity_and_preserves_outcome_when_run_replacement_fails() {
    let native = Fixture::new();
    let oracle = Fixture::new();
    for fixture in [&native, &oracle] {
        fixture.start(Some(RUN));
        save_run(
            fixture,
            RUN,
            "result.json",
            &result(RUN, "foreign-task", "running"),
        );
    }
    let args = ["--abort", "--json"];
    replay(&native, &oracle, &args, "OAH_FIX_HISTORY_INVALID", 1);
    let running = result(RUN, &digest(TASK.as_bytes()), "running");
    for fixture in [&native, &oracle] {
        let path = save_run(fixture, RUN, "result.json", &running);
        let folder = path.parent().unwrap();
        chmod(folder, 0o500);
        let released = std::ptr::eq(fixture, &oracle);
        let out = if !released || fixture.released().is_some() {
            Some(invoke(fixture, released, &args))
        } else {
            None
        };
        chmod(folder, 0o700);
        if let Some(out) = out {
            refusal(&out, "OAH_STATE_IO", 69);
            assert_eq!(fixture.read("A1-outcome.json")["outcome"], "aborted");
            assert_eq!(fs::read(path).unwrap(), json_bytes(&running));
        }
    }
    replay(&native, &oracle, &args, "OAH_FIX_NOTHING_TO_ABORT", 1);
}

#[test]
fn legacy_run_payload_uses_source_compatibility_before_writing() {
    let fixture = Fixture::new();
    fixture.start(Some(RUN));
    let mut data = result(RUN, TASK, "running");
    data["cwd"] = json!("legacy fixture value");
    let path = save_run(&fixture, RUN, "result.json", &data);
    let before = fixture.snapshot();
    let blocked = invoke(&fixture, false, &["--abort", "--json"]);
    assert_eq!(blocked.status.code(), Some(69));
    assert!(blocked.stderr.starts_with(b"OAH_SOURCE_PYTHON_INVALID:"));
    assert_eq!(fixture.snapshot(), before);
    assert_eq!(fs::read(&path).unwrap(), json_bytes(&data));
    if let Some(python) = std::env::var_os("OAH_FIX_COMPAT_PYTHON") {
        let out = fixture
            .native()
            .env("OPEN_AGENT_HARNESS_PYTHON", python)
            .args(["fix", "--task", TASK, "--abort", "--json"])
            .output()
            .unwrap();
        assert_eq!(
            published(&fixture, &out, &["A1-outcome.json"])["code"],
            "OAH_FIX_ABORTED"
        );
        let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(saved["cwd"], digest(b"legacy fixture value"));
        assert_eq!(saved["status"], "lost");
    }
}
