use super::*;
use crate::lease_document::{project_lease_status, read_lease_document};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

const NOW: &str = "2026-01-01T00:00:00+00:00";
const UID: &str = "0123456789abcdef0123456789abcdef";

// Git records ordinary Windows paths. CPython's tarfile also needs that spelling
// when joining archive member names containing forward slashes.
fn fixture_root(dir: &tempfile::TempDir) -> std::path::PathBuf {
    let root = canonical_folder(dir.path()).unwrap();
    assert_eq!(
        root.canonicalize().unwrap(),
        dir.path().canonicalize().unwrap()
    );
    root
}

fn env(root: &Path) -> Env {
    let mut env = Env::new(root).unwrap();
    for name in ["PATH", "SystemRoot", "PATHEXT", "HOME", "USERPROFILE"] {
        if let Some(value) = std::env::var_os(name) {
            env.set(name, value);
        }
    }
    env
}

fn lease(root: &Path) -> Value {
    json!({"id":"L", "task":"t1", "agent":"a", "worktree":root, "scope":["src"], "note":"",
        "created_at":NOW, "expires_at":"2099-01-01T00:00:00+00:00"})
}

fn evaluate(root: &Path, state: &Path, lease: &Value) -> Judgment {
    let bytes = serde_json::to_vec(&json!({"version":1, "leases":[lease]})).unwrap();
    let doc = read_lease_document(Some(&bytes)).unwrap();
    let entries = project_lease_status(&doc, NOW.as_bytes()).unwrap();
    entries[0].design_judgment(&env(root), &root.join(".git"), state, &doc)
}

fn task() -> Value {
    json!({"version":2, "task_identity":{"repo_common_identity":digest(b"repo"),"task_id":"t1","task_instance_id":UID},
        "basis":digest(b"basis"),"binding":{"project":"demo","design":"page","uid":UID,"revision":1,"digest":digest(b"design")},
        "draft_ack":null, "carried":[]})
}

#[test]
fn log_failure_precedes_local_invalidity_and_expiry() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut row = lease(root);
    row["expires_at"] = NOW.into();
    fs::write(root.join("leases.json"), b"must not be consulted").unwrap();
    let events = root.join("events.jsonl");
    let check = |row: &Value| evaluate(root, root, row);
    assert_eq!(check(&row).0, "unbound");
    row["design"] = task();
    assert!(check(&row).1.contains("expired"));
    fs::write(&events, b"{\"event\":\"design_origin\",\"task\":\"t1\"}\n").unwrap();
    assert!(check(&row).1.contains("event 1 (design_origin)"));
    row["design"] = Value::Null;
    assert_eq!(check(&row).0, "invalid");
    fs::write(&events, b"{}\n{}").unwrap();
    assert!(check(&row).1.ends_with("(StateCorrupt)"));
    fs::remove_file(&events).unwrap();
    fs::create_dir(&events).unwrap();
    assert!(check(&row).1.ends_with("(StorageError)"));
    fs::remove_dir(&events).unwrap();
    fs::File::create(&events)
        .unwrap()
        .set_len(64 * 1024 * 1024 + 1)
        .unwrap();
    assert_eq!(check(&row).0, "unknown");
    assert_eq!(
        fs::read(root.join("leases.json")).unwrap(),
        b"must not be consulted"
    );
}

#[test]
fn scoped_origin_and_carry_replay() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let row = lease(root);
    let start = json!({"task":"t1","event":"lease_started","design_schema":2,"lease_id":"L","design":task()});
    let other = json!({"task":"t2","event":"design_origin"});
    let unknown = json!({"task":"t1","event":"design_transport","design":false});
    let check = |events: &[Value]| {
        fs::write(
            root.join("events.jsonl"),
            events.iter().map(|e| format!("{e}\n")).collect::<String>(),
        )
        .unwrap();
        evaluate(root, root, &row)
    };
    assert_eq!(check(&[other, unknown]).0, "unbound");
    let carry = json!({"task":"t1","event":"design_carried","design_schema":2,"design":task(),
        "target":{"lease_id":"L","expected_design_record_digest":canonical_digest(task())}});
    let judgment = check(&[start.clone(), carry.clone()]);
    assert!(
        judgment.1.contains("(lease_started, design_carried)"),
        "{judgment:?}"
    );
    assert!(check(&[carry]).1.contains("does not target"));
    let renewal = json!({"task":"t1","event":"lease_renewed","lease_id":"L"});
    assert!(
        check(&[start, renewal])
            .1
            .contains("event 2 (lease_renewed)")
    );
}

#[test]
fn current_requires_verified_parts_and_an_unchanged_basis() {
    let dir = tempfile::tempdir().unwrap();
    let root = fixture_root(&dir);
    assert!(
        Command::new("git")
            .current_dir(&root)
            .args(["init", "-q", "-b", "main"])
            .status()
            .unwrap()
            .success()
    );
    let state = root.join(".git/oah");
    let project = root.join(".oah/designs/demo");
    let design = project.join("page");
    let revision = design.join("revisions/r1");
    fs::create_dir_all(&revision).unwrap();
    fs::create_dir_all(design.join("acceptances")).unwrap();
    let write = |path, v: &Value| fs::write(path, v.to_string()).unwrap();
    write(
        project.join("project.json"),
        &json!({"authority":"refs/heads/main","created_at":NOW,"event":"p","former_titles":[],
        "id":"demo","kind":"oah-design-project","title":"Demo","title_revision":1,"uid":UID,"version":1}),
    );
    let parts = json!({"design":digest(b"content\n")});
    let hash = canonical_digest(
        json!({"design":"page","uid":UID,"project":"demo","title":"Page","parts":parts}),
    );
    let manifest = json!({"at":NOW,"design":"page","digest":hash,"event":"r","kind":"oah-design-revision","origin":"new",
        "parent":null,"parts":parts,"project":"demo","reason":"Created","revision":1,"title":"Page","uid":UID,"version":1});
    let accepted = json!({"at":NOW,"design":"page","digest":hash,"event":"a","kind":"oah-design-acceptance","manifest":canonical_digest(manifest.clone()),
        "previous":null,"project":"demo","reason":"ok","revision":1,"sequence":1,"uid":UID,"version":1});
    write(revision.join("revision.json"), &manifest);
    write(design.join("acceptances/a1.json"), &accepted);
    write(
        design.join("design.json"),
        &json!({"accepted":{"digest":hash,"record":canonical_digest(accepted),"revision":1,"sequence":1},
        "created_at":NOW,"current":{"digest":hash,"manifest":canonical_digest(manifest),"revision":1},
        "id":"page","kind":"oah-design","project":"demo","uid":UID,"version":1}),
    );
    fs::write(revision.join("design.md"), b"content\r\n").unwrap();
    let intent = "<!-- OAH_INTENT:BEGIN -->\n## Intent\nIntent-ID: t1\nRevision: 1\nStatus: accepted\n### Problem\nA\n### Desired outcome\nB\n### Success conditions\n- AC1: Works\n### Constraints\n### Non-goals\n### Open questions\n<!-- OAH_INTENT:END -->\n";
    fs::write(root.join("task.md"), intent).unwrap();
    let mut row = lease(&root);
    row["intent"] = json!({"id":"t1","revision":1,"digest":digest(intent.as_bytes()),"acs":["AC1"],"source":"task.md"});
    row["design"] = task();
    row["design"]["binding"]["digest"] = hash.into();
    row["design"]["task_identity"]["repo_common_identity"] =
        repo_identity(&root.join(".git")).unwrap().into();
    row["design"]["basis"] = canonical_digest(
        json!({"version":2,"task_identity":row["design"]["task_identity"],"project_uid":UID,
        "design_id":"page","intent":row["intent"],"scope":["src"],"gates":[]}),
    )
    .into();
    let check = |row: &Value, state_name| {
        let got = evaluate(&root, &state, row);
        assert_eq!(got.0, state_name, "{got:?}");
    };
    check(&row, "current");
    let gate_keys = |lease: Option<&Value>| {
        let bytes = serde_json::to_vec(
            &json!({"version":1, "leases":lease.into_iter().collect::<Vec<_>>() }),
        )
        .unwrap();
        let doc = read_lease_document(Some(&bytes)).unwrap();
        let entries = project_lease_status(&doc, NOW.as_bytes()).unwrap();
        gate_design_keys(
            &env(&root),
            &root.join(".git"),
            &root,
            &state,
            &doc,
            "t1",
            entries.first(),
        )
    };
    let mut with_carry = row.clone();
    let carry = |basis: Value, revision: u32| {
        json!({
            "kind":"carry", "basis":basis, "from":{"revision":revision,"digest":digest(b"earlier")},
            "to":{"revision":1,"digest":row["design"]["binding"]["digest"]},
            "viewed":{"accepted":null,"working":{"revision":1,"digest":row["design"]["binding"]["digest"]}},
            "reason":"applies", "actor":"a", "at":NOW, "decision_id":"0123456789abcdef", "authority":null,
        })
    };
    with_carry["design"]["carried"] = json!([
        carry(row["design"]["basis"].clone(), 2),
        carry(json!(digest(b"other basis")), 3),
    ]);
    let mut expected = evidence_keys(&row["design"]);
    let mut carried = row["design"].clone();
    carried["binding"]["revision"] = json!(2);
    carried["binding"]["digest"] = json!(digest(b"earlier"));
    expected.extend(evidence_keys(&carried));
    assert_eq!(gate_keys(Some(&with_carry)), Some(expected.clone()));
    assert_eq!(gate_keys(None), None);

    fs::create_dir_all(&state).unwrap();
    let events = state.join("events.jsonl");
    let start = json!({
        "task":"t1", "event":"lease_started", "lease_id":"L", "design_schema":2,
        "design":with_carry["design"],
    });
    let finish = json!({
        "task":"t1", "event":"lease_finished", "lease_id":"L", "transaction_id":"txn", "design_schema":2,
        "design":with_carry["design"], "worktree":root, "bound_intent":row["intent"],
        "scope":row["scope"], "declared_gates":[],
    });
    fs::write(&events, format!("{start}\n{finish}\n")).unwrap();
    assert_eq!(gate_keys(None), Some(expected));
    let history = design_events::read(&state, b"t1").unwrap();
    assert_eq!(history.ended, Some(("finished", json!("txn"))));

    let expiry =
        json!({"task":"t1", "event":"lease_expired", "lease_id":"L", "transaction_id":"expiry"});
    fs::write(&events, format!("{start}\n{expiry}\n")).unwrap();
    let history = design_events::read(&state, b"t1").unwrap();
    assert_eq!(history.ended, Some(("expired", json!("expiry"))));
    assert_eq!(history.current_record.as_ref(), Some(&with_carry["design"]));
    assert_eq!(gate_keys(None), Some(BTreeSet::new()));

    let release = json!({"task":"t1","event":"lease_released","lease_id":"L"});
    fs::write(&events, format!("{start}\n{finish}\n{release}\n")).unwrap();
    assert_eq!(gate_keys(None), Some(BTreeSet::new()));
    fs::write(&events, b"broken\n").unwrap();
    assert_eq!(gate_keys(Some(&with_carry)), Some(BTreeSet::new()));
    fs::remove_file(&events).unwrap();
    #[cfg(windows)]
    {
        let verbatim = dir.path().canonicalize().unwrap();
        let common = root.join(".git");
        assert_eq!(verify_lease_worktree(&env(&root), &root, &common), Ok(()));
        assert_eq!(
            verify_lease_worktree(&env(&root), &verbatim, &common),
            Err(crate::paths::LeaseWorktreeError::RootMismatch)
        );
        let mut unregistered = row.clone();
        unregistered["worktree"] = json!(verbatim);
        check(&unregistered, "unknown");
    }
    let mut foreign = row.clone();
    foreign["design"]["task_identity"]["repo_common_identity"] = digest(b"elsewhere").into();
    check(&foreign, "unknown");
    foreign = row.clone();
    foreign["worktree"] = json!(project);
    check(&foreign, "unknown");
    foreign = row.clone();
    foreign["intent"]["source"] = json!("../outside.md");
    check(&foreign, "unknown");
    let config = root.join(".oah/config.toml");
    fs::write(&config, "[wiki]\ndir = '../outside'\n").unwrap();
    check(&row, "unknown");
    fs::remove_file(config).unwrap();
    row["scope"] = json!(["SRC", "src"]);
    check(&row, "current");
    row["gates"] = json!(["review"]);
    check(&row, "stale");
    fs::create_dir_all(state.join("wiki")).unwrap();
    fs::write(state.join("wiki/design-journal.json"), b"broken").unwrap();
    check(&row, "unknown");
    fs::write(revision.join("design.md"), b"changed").unwrap();
    check(&row, "invalid");
    fs::remove_file(root.join("task.md")).unwrap();
    check(&row, "stale");
}

#[test]
#[ignore = "explicit replay against the pinned Python release"]
fn release_replay() {
    let temp = tempfile::tempdir().unwrap();
    let base = fixture_root(&temp);
    let root = base.join("repo");
    let state = base.join("state");
    let mut child = Command::new("python3")
        .args([
            "-B",
            "src/lease_document/design_status/lease_design_replay.py",
        ])
        .arg(&base)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut seen = 0;
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let case: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let raw = fs::read(state.join("leases.json")).unwrap();
        let doc = read_lease_document(Some(&raw)).unwrap();
        let entries = project_lease_status(&doc, NOW.as_bytes()).unwrap();
        let actual = entries[0].design_judgment(&env(&root), &root.join(".git"), &state, &doc);
        eprintln!("{} => {}: {}", case["name"], actual.0, actual.1);
        assert_eq!(json!(actual), case["expected"], "{}", case["name"]);
        writeln!(input, "checked").unwrap();
        seen += 1;
    }
    assert!(child.wait().unwrap().success());
    assert!(seen >= 30);
}
