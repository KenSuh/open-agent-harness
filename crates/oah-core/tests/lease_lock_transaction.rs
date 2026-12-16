#[path = "../src/lease_document/transaction.rs"]
mod transaction;

use std::ffi::OsStr;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use oah_core::Coded;
use oah_core::fsx::LockOptions;
use oah_core::lease_document::{DOCUMENT_LIMIT, JOURNAL_LIMIT, read_lease_snapshot};
use oah_core::paths::{Env, Project, ProjectKind};
use serde_json::{Map, Value, json};
use tempfile::TempDir;
use transaction::{Boundary, Error, Publication};

enum Operation<'a> {
    CheckPending,
    Recover,
    Commit {
        expected: Option<&'a [u8]>,
        state: &'a [u8],
        event: &'a Map<String, Value>,
    },
}

fn transact(
    project: &Project,
    env: &Env,
    options: LockOptions,
    operation: Operation<'_>,
) -> Result<(), Error> {
    transact_with(project, env, options, operation, |_| Ok(()))
}

fn transact_with(
    project: &Project,
    env: &Env,
    options: LockOptions,
    operation: Operation<'_>,
    boundary: impl FnMut(Boundary) -> io::Result<()>,
) -> Result<(), Error> {
    match operation {
        Operation::CheckPending => transaction::check_pending(transaction::lease_root(project)?),
        Operation::Recover => transaction::transact_with(
            project,
            env,
            options,
            false,
            None,
            |_| Ok(None::<Publication>),
            boundary,
        ),
        Operation::Commit {
            expected,
            state,
            event,
        } => transaction::transact_with(
            project,
            env,
            options,
            false,
            Some(expected),
            |_| {
                Ok(Some(Publication {
                    state: state.to_vec(),
                    event: event.clone(),
                }))
            },
            boundary,
        ),
    }
}

const RELEASE: &str = "a02ace8a61a86562eced2d32a093739584f47150";
const ID: &str = "0123456789abcdef0123456789abcdef";
const OLD: &[u8] = b"{\"version\":1, \"leases\":[]}\n";
const STATE: &str = r#"{
  "leases": [
    {"id":"i","task":"one","agent":"a","note":"보존 \u00e9","worktree":"/wt","scope":["src"],
     "created_at":"2026-01-01T00:00:00Z","expires_at":"2026-01-01T01:00:00Z",
     "design": { "opaque": [1 2], "opaque": "\q" }, "other": 1.0000e2 }
  ],
  "version": 1
}
"#;
const NOW: LockOptions = LockOptions {
    wait: Duration::ZERO,
    poll: Duration::ZERO,
};

#[test]
fn finish_transport_screen_matches_decoded_event_names_across_tasks() {
    let state = tempfile::tempdir().unwrap();
    let log = state.path().join("events.jsonl");
    assert!(!transaction::has_finish_transport(state.path()).unwrap());
    fs::write(
        &log,
        b"{\"event\":\"note\",\"transport\":\"design_transport_origin\"}\n",
    )
    .unwrap();
    assert!(!transaction::has_finish_transport(state.path()).unwrap());
    fs::write(
        &log,
        br#"{"task":"other","event":"design_transport_\u006fbservation"}
"#,
    )
    .unwrap();
    assert!(transaction::has_finish_transport(state.path()).unwrap());
    fs::write(&log, br#"{"event":"design_transport_origin"}"#).unwrap();
    assert!(matches!(
        transaction::has_finish_transport(state.path()),
        Err(Error::Event)
    ));
}
const STAGES: [Boundary; 8] = [
    Boundary::BeforeJournal,
    Boundary::JournalDurable,
    Boundary::StateDurable,
    Boundary::EventWritten,
    Boundary::EventSynced,
    Boundary::EventDurable,
    Boundary::JournalRemoved,
    Boundary::CleanupDurable,
];

fn event() -> Map<String, Value> {
    let record = json!({
        "transaction_id": ID, "task": "one", "event": "lease_started",
        "nested": {"z": "한글 😃\t\"\\\n", "a": [null, true, 1.0, -0.0, 1e-7, 1e16]},
    });
    record.as_object().unwrap().clone()
}

fn journal(state: &str) -> String {
    format!(
        r#"{{"version":1,"state": {state}, "transaction_id":"tx","event":{{"transaction_id":"tx","n":1}}}}"#
    )
}

struct Fixture {
    temp: TempDir,
    project: Project,
    env: Env,
    dir: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let fixture = Self::unprovisioned();
        fs::create_dir_all(&fixture.dir).unwrap();
        fixture
    }

    fn unprovisioned() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let common_dir = root.join("common");
        let dir = common_dir.join("oah");
        let env = Env::new(&root).unwrap();
        let project = Project {
            root,
            kind: ProjectKind::Git { common_dir },
            state_dir: dir.join("v1"),
        };
        Self {
            temp,
            project,
            env,
            dir,
        }
    }

    fn run(&self, op: Operation<'_>) -> Result<(), Error> {
        transact(&self.project, &self.env, NOW, op)
    }

    fn inject(&self, op: Operation<'_>, fail: Boundary) {
        let error = transact_with(&self.project, &self.env, NOW, op, |stage| {
            assert!(
                matches!(self.run(Operation::Recover), Err(Error::Timeout)),
                "{stage:?}"
            );
            if stage == fail {
                return Err(io::Error::other("injected failure"));
            }
            Ok(())
        })
        .unwrap_err();
        assert_eq!(error.code(), "OAH_STATE_IO");
        assert_eq!(error.message(), "injected failure");
    }

    fn put(&self, name: &str, bytes: impl AsRef<[u8]>) {
        fs::write(self.dir.join(name), bytes).unwrap();
    }

    fn get(&self, name: &str) -> Vec<u8> {
        fs::read(self.dir.join(name)).unwrap()
    }

    fn pending(&self) -> bool {
        self.dir.join("transaction.json").exists()
    }
}

fn commit(event: &Map<String, Value>) -> Operation<'_> {
    Operation::Commit {
        expected: None,
        state: STATE.as_bytes(),
        event,
    }
}

#[test]
fn writers_require_an_existing_lease_root_before_first_publication() {
    let f = Fixture::unprovisioned();
    let parent = f.dir.parent().unwrap();
    for existing_parent in [false, true] {
        if existing_parent {
            fs::create_dir(parent).unwrap();
        }
        for op in [Operation::Recover, commit(&event())] {
            let error = f.run(op).unwrap_err();
            assert_eq!(error.code(), "OAH_STATE_IO");
            assert!(matches!(error, Error::StateRoot(_)));
            assert_eq!(parent.exists(), existing_parent);
            assert!(!f.dir.exists());
        }
    }

    fs::create_dir(&f.dir).unwrap();
    f.run(commit(&event())).unwrap();
    assert_eq!(f.get("leases.json"), STATE.as_bytes());
    let log = f.get("events.jsonl");
    assert!(log.ends_with(b"\n"));
    assert_eq!(
        serde_json::from_slice::<Value>(&log).unwrap(),
        Value::Object(event())
    );
    assert!(!f.pending());
}

#[test]
fn new_commit_uses_legacy_root_keeps_lock_and_appends_one_complete_record() {
    let f = Fixture::new();
    f.put(".lock", b"unchanged");
    let initial = b"{\"before\": 1}\n";
    f.put("events.jsonl", initial);
    let guard = transaction::StateLock::acquire_existing(&f.dir, OsStr::new(".lock"), NOW).unwrap();
    assert!(matches!(f.run(commit(&event())), Err(Error::Timeout)));
    drop(guard);
    f.run(commit(&event())).unwrap();
    assert_eq!(f.get("leases.json"), STATE.as_bytes());
    let lines = f.get("events.jsonl");
    assert_eq!(lines.iter().filter(|&&c| c == b'\n').count(), 2);
    assert_eq!(
        serde_json::from_slice::<Value>(lines.strip_prefix(initial).unwrap()).unwrap(),
        Value::Object(event())
    );
    assert_eq!(f.get(".lock"), b"unchanged");
    assert!(!f.project.state_dir.exists());
    assert!(!f.pending());
    f.run(Operation::Recover).unwrap();
    assert_eq!(f.get("events.jsonl"), lines);
}

#[test]
fn interrupted_commit_and_recovery_converge_at_every_persistence_boundary() {
    for recovering in [false, true] {
        for stage in STAGES {
            let f = Fixture::new();
            let record = event();
            if recovering {
                f.inject(commit(&record), Boundary::JournalDurable);
            }
            let op = if recovering {
                Operation::Recover
            } else {
                commit(&record)
            };
            f.inject(op, stage);
            let published = recovering || stage != Boundary::BeforeJournal;
            let pending =
                published && !matches!(stage, Boundary::JournalRemoved | Boundary::CleanupDurable);
            assert_eq!(f.pending(), pending, "{stage:?}");
            if pending {
                assert_eq!(
                    read_lease_snapshot(&f.dir).unwrap_err().code(),
                    "OAH_STATE_PENDING"
                );
                assert_eq!(
                    f.run(Operation::CheckPending).unwrap_err().code(),
                    "OAH_STATE_PENDING"
                );
            }
            if matches!(stage, Boundary::BeforeJournal | Boundary::JournalDurable) {
                assert!(!f.dir.join("leases.json").exists());
            } else {
                assert_eq!(f.get("leases.json"), STATE.as_bytes());
            }
            if stage == Boundary::StateDurable {
                assert!(!f.dir.join("events.jsonl").exists());
            }
            f.run(Operation::Recover).unwrap();
            f.run(Operation::Recover).unwrap();
            assert!(!f.pending());
            if published {
                assert_eq!(f.get("leases.json"), STATE.as_bytes());
                let lines = f.get("events.jsonl");
                assert_eq!(lines.iter().filter(|&&c| c == b'\n').count(), 1);
                assert_eq!(
                    serde_json::from_slice::<Value>(&lines).unwrap(),
                    Value::Object(record)
                );
            } else {
                assert!(!f.dir.join("leases.json").exists());
                assert!(!f.dir.join("events.jsonl").exists());
            }
        }
    }
}

#[test]
fn replay_resyncs_exact_journal_and_an_existing_equivalent_event() {
    let f = Fixture::new();
    let raw = format!(" \t{}\r\n", journal(STATE));
    let log = b"{\"n\":1.0,\"transaction_id\":\"t\\u0078\"}\r\n";
    f.put("transaction.json", &raw);
    f.put("events.jsonl", log);
    f.inject(Operation::Recover, Boundary::EventWritten);
    assert_eq!(f.get("transaction.json"), raw.as_bytes());
    assert_eq!(f.get("events.jsonl"), log);
    f.inject(Operation::Recover, Boundary::EventSynced);
    assert!(f.pending());
    f.run(Operation::Recover).unwrap();
    assert_eq!(f.get("leases.json"), STATE.as_bytes());
    assert_eq!(f.get("events.jsonl"), log);
    assert!(!f.pending());
}

#[test]
fn pending_replay_requires_utf8_keys_and_values() {
    for (pending, prior, expected) in [
        (
            r#"[{"text":"\ud800"}]"#,
            r#"[{"text":"\uD800"}]"#,
            Err(Error::Event),
        ),
        (
            r#"[{"\udfff":1}]"#,
            r#"[{"\uDFFF":1.0}]"#,
            Err(Error::Event),
        ),
        (
            r#"[{"\ud83d\ude03":"\ud83d\ude03","n":1e309,"literal":"\\ud800"}]"#,
            r#"[{"literal":"\\ud800","n":Infinity,"😃":"😃"}]"#,
            Ok(()),
        ),
        (r#"[{"text":"\ud800"}]"#, "1", Err(Error::Conflict)),
    ] {
        let f = Fixture::new();
        let raw = journal(STATE).replace("\"n\":1", &format!("\"n\":{pending}"));
        let log = format!("{{\"n\":{prior},\"transaction_id\":\"tx\"}}\r\n");
        f.put("leases.json", OLD);
        f.put("events.jsonl", &log);
        f.put("transaction.json", &raw);

        let accepted = expected.is_ok();
        let result = transact_with(&f.project, &f.env, NOW, Operation::Recover, |stage| {
            assert!(accepted, "pending {pending} reached {stage:?}");
            Ok(())
        });
        match (expected, result) {
            (Ok(()), Ok(()))
            | (Err(Error::Event), Err(Error::Event))
            | (Err(Error::Conflict), Err(Error::Conflict)) => {}
            (expected, result) => {
                panic!("pending {pending}: expected {expected:?}, got {result:?}")
            }
        }
        assert_eq!(f.get("events.jsonl"), log.as_bytes(), "pending {pending}");
        assert_eq!(
            f.get("leases.json"),
            if accepted { STATE.as_bytes() } else { OLD }
        );
        assert_eq!(f.pending(), !accepted, "pending {pending}");
        if !accepted {
            assert_eq!(
                f.get("transaction.json"),
                raw.as_bytes(),
                "pending {pending}"
            );
        }
    }
}

#[test]
fn next_writer_recovers_before_comparing_the_prepared_preimage() {
    let f = Fixture::new();
    f.put("leases.json", OLD);
    f.put("transaction.json", journal(STATE));
    let record = event();
    let stale = Operation::Commit {
        expected: Some(OLD),
        state: OLD,
        event: &record,
    };
    assert_eq!(f.run(stale).unwrap_err().code(), "OAH_LEASE_CHANGED");
    assert_eq!(f.get("leases.json"), STATE.as_bytes());
    assert!(!f.pending());
    f.run(Operation::Commit {
        expected: Some(STATE.as_bytes()),
        state: OLD,
        event: &record,
    })
    .unwrap();
    assert_eq!(f.get("leases.json"), OLD);
    assert_eq!(
        f.get("events.jsonl")
            .iter()
            .filter(|&&c| c == b'\n')
            .count(),
        2
    );
}

#[test]
fn readers_and_workers_never_create_or_replay() {
    let mut f = Fixture::unprovisioned();
    f.run(Operation::CheckPending).unwrap();
    f.env.set("OAH_WORKER", "1");
    assert_eq!(
        f.run(commit(&event())).unwrap_err().code(),
        "OAH_WORKER_LEASE_REFUSED"
    );
    assert!(!f.dir.exists());
    let raw = journal(STATE);
    fs::create_dir_all(&f.dir).unwrap();
    f.put("transaction.json", &raw);
    for operation in [
        Operation::CheckPending,
        Operation::Recover,
        commit(&event()),
    ] {
        assert!(matches!(f.run(operation), Err(Error::Pending)));
    }
    assert_eq!(f.get("transaction.json"), raw.as_bytes());
    assert_eq!(fs::read_dir(&f.dir).unwrap().count(), 1);
}

#[test]
fn malformed_and_conflicting_logs_refuse_before_publishing() {
    for log in [
        "{\"transaction_id\":\"tx\", \"n\":2}\n",
        "{\"transaction_id\":\"tx\",\"n\":1}\n{\"n\":1,\"transaction_id\":\"tx\"}\n",
    ] {
        assert_history(log.as_bytes(), Err(Error::Conflict));
    }
    for log in [
        b"{\"n\":1}".as_slice(),
        b"{}\n\n",
        b"[]\n",
        b"{}\n{bad}\n",
        b"{\"nested\":[\"\xff\"]}\n",
        b"{\"transaction_id\":\"tx\",\"n\":2}\n{bad}\n",
    ] {
        assert_history(log, Err(Error::Event));
    }
}

fn history_cases() -> [(String, bool); 7] {
    let limit = "7".repeat(4_300);
    let over = format!("{limit}7");
    let old = format!("{{\"transaction_id\":\"old\",\"n\":{over}}}\n");
    let nested = format!("{{\"nested\":[{{\"n\":-{over},\"n\":1}}]}}\n");
    let same_id = format!("{{\"transaction_id\":\"tx\",\"n\":{over}}}\n");
    let after_match = format!("{{\"transaction_id\":\"tx\",\"n\":1}}\n{{\"n\":{over}}}\n");
    let floats = format!("{{\"n\":0.{over},\"n\":{over}e-4301,\"s\":\"\\\"{over}\"}}\n");
    let deep = format!("{{\"prior\":{}0{}}}\n", "[".repeat(130), "]".repeat(130));
    [
        (format!("{{\"prior\":{limit},\"n\":[-{limit}]}}\r\n"), true),
        (floats, true),
        (deep, true),
        (old, false),
        (nested, false),
        (same_id, false),
        (after_match, false),
    ]
}

#[test]
fn historical_numbers_match_the_released_integer_limit() {
    for (log, valid) in history_cases() {
        assert_history(log.as_bytes(), valid.then_some(()).ok_or(Error::Event));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Replay {
    Append,
    Equivalent,
    Conflict,
    Invalid,
}

fn comparison_cases() -> Vec<(&'static str, String, Replay)> {
    use Replay::*;
    let mut cases = Vec::new();
    for (pending, prior, outcome) in [
        ("1", "1e309", Conflict),
        ("1", "-1e309", Conflict),
        ("1", "Infinity", Conflict),
        ("1", "-Infinity", Conflict),
        ("1", "NaN", Conflict),
        ("1e309", "Infinity", Equivalent),
        ("-1e309", "-1e1000", Equivalent),
        ("1e309", "-Infinity", Conflict),
        ("1e309", "NaN", Conflict),
        ("1", "true", Equivalent),
        ("false", "-0.0", Equivalent),
        ("0", "-1e-9999", Equivalent),
        ("-0", "false", Equivalent),
        ("1", "1.0000000000000001", Equivalent),
        ("1", "1.0000000000000002", Conflict),
        ("5e-324", "4.94e-324", Equivalent),
        ("9007199254740993", "9007199254740993.0", Conflict),
        ("9007199254740992", "9007199254740993.0", Equivalent),
        ("18446744073709551616", "1.8446744073709552e19", Equivalent),
        ("1", r#""1""#, Conflict),
        ("null", "false", Conflict),
        (
            r#"{"k":[false,"😃",1.5]}"#,
            r#"{"k":NaN,"\u006b":[0,"\ud83d\ude03",15e-1]}"#,
            Equivalent,
        ),
        ("1", r#"[{"v":[NaN,Infinity,-Infinity]}]"#, Conflict),
        ("1", r#""\ud800""#, Conflict),
        ("1", "nan", Invalid),
        ("1", "-NaN", Invalid),
        ("1", "+Infinity", Invalid),
        ("1", "Infinity0", Invalid),
        ("1", "1e+", Invalid),
        ("1", "-Infinitye-1", Invalid),
        ("1", "01", Invalid),
        ("1", "1.e3", Invalid),
        ("1", "[1,]", Invalid),
        ("1", "\"raw\tcontrol\"", Invalid),
    ] {
        cases.push((
            pending,
            format!("{{\"n\":{prior},\"transaction_id\":\"tx\"}}\n"),
            outcome,
        ));
        let other = if outcome == Invalid { Invalid } else { Append };
        cases.push((
            "1",
            format!("{{\"n\":[{prior}],\"transaction_id\":\"other\"}}\n"),
            other,
        ));
    }
    cases.extend([
        (
            "1",
            "{\"transaction_id\":NaN,\"transaction_id\":\"t\\u0078\",\"n\":1}\r\n".into(),
            Equivalent,
        ),
        (
            "1",
            "{\"transaction_id\":\"tx\",\"transaction_id\":Infinity}\n".into(),
            Append,
        ),
        (
            "1",
            "{\"transaction_id\":\"tx\",\"n\":2}\n{\"n\":-NaN}\n".into(),
            Invalid,
        ),
        (
            "1",
            "{\"transaction_id\":\"tx\",\"n\":true}\n{\"transaction_id\":\"tx\",\"n\":1}\n".into(),
            Conflict,
        ),
        (
            "1",
            format!(
                "{{\"transaction_id\":\"tx\",\"n\":{}0{}}}\n",
                "[".repeat(130),
                "]".repeat(130)
            ),
            Conflict,
        ),
        (
            "1",
            format!(
                "{{\"transaction_id\":\"tx\",\"n\":1{}e-1000000}}\n",
                "0".repeat(1_000_000)
            ),
            Equivalent,
        ),
    ]);
    cases
}

fn check_independent_replays(source: Option<&Path>) {
    for (index, (n, log, expected)) in comparison_cases().into_iter().enumerate() {
        let f = Fixture::new();
        let raw = journal(STATE).replace(r#""n":1"#, &format!(r#""n":{n}"#));
        f.put("leases.json", OLD);
        f.put("events.jsonl", &log);
        f.put("transaction.json", &raw);
        let accepted = matches!(expected, Replay::Append | Replay::Equivalent);
        let actual = if let Some(source) = source {
            run_python(source, &f, "history", b"")
        } else {
            match transact_with(&f.project, &f.env, NOW, Operation::Recover, |stage| {
                assert!(accepted, "case {index} reached {stage:?}");
                Ok(())
            }) {
                Ok(()) => "accepted",
                Err(Error::Conflict) => "conflict",
                Err(Error::Event) => "OAH_STATE_CORRUPT",
                other => panic!("case {index}: {other:?}"),
            }
            .to_owned()
        };
        let outcome = match expected {
            Replay::Append | Replay::Equivalent => "accepted",
            Replay::Conflict => "conflict",
            Replay::Invalid => "OAH_STATE_CORRUPT",
        };
        assert_eq!(actual, outcome, "case {index}, pending n={n}");
        let mut bytes = log.into_bytes();
        if expected == Replay::Append {
            bytes.extend_from_slice(b"{\"n\": 1, \"transaction_id\": \"tx\"}\n");
        }
        assert_eq!(f.get("events.jsonl"), bytes, "case {index}");
        assert_eq!(
            f.get("leases.json"),
            if accepted { STATE.as_bytes() } else { OLD }
        );
        assert_eq!(f.pending(), !accepted);
        if !accepted {
            assert_eq!(f.get("transaction.json"), raw.as_bytes());
        }
    }
}

#[test]
fn historical_values_use_python_equality_and_refusal_order() {
    assert_history(
        b"{\"transaction_id\":\"tx\",\"n\":1e309}\n",
        Err(Error::Conflict),
    );
    assert_history(
        b"{\"transaction_id\":\"old\",\"prior\": Infinity}\n",
        Ok(()),
    );
    check_independent_replays(None);
}

fn history_boundaries(extra: usize) -> [(String, usize); 2] {
    let depth = 256 + extra;
    let bytes = 36 * 1024 * 1024;
    let nested = format!("{}0{}\n", "{\"n\":".repeat(depth), "}".repeat(depth));
    let wide = format!("{{\"n\":\"{}\"}}\n", "x".repeat(bytes + extra - 9));
    [(nested, 256), (wide, bytes)]
}

#[test]
fn history_limits_are_distinct_from_corrupt_records() {
    let f = Fixture::new();
    for (row, _) in history_boundaries(0) {
        f.put("events.jsonl", &row);
        f.run(Operation::Recover).unwrap();
        assert!(f.get("events.jsonl") == row.as_bytes());
    }

    let raw = journal(STATE);
    f.put("leases.json", OLD);
    f.put("transaction.json", &raw);
    for (row, limit) in history_boundaries(1) {
        f.put("events.jsonl", &row);
        let err = transact_with(&f.project, &f.env, NOW, Operation::Recover, |stage| {
            panic!("unsupported history reached {stage:?}")
        })
        .unwrap_err();
        assert!(matches!(err, Error::HistoryLimit { limit: found, .. } if found == limit));
        assert_eq!(err.code(), "OAH_STATE_UNSUPPORTED");
        assert_eq!(f.get("transaction.json"), raw.as_bytes());
        assert_eq!(f.get("leases.json"), OLD);
        assert!(f.get("events.jsonl") == row.as_bytes());
    }
}

fn assert_history(log: &[u8], expected: Result<(), Error>) {
    let raw = journal(STATE);
    let record = json!({"transaction_id":"tx","n":1});
    for recovering in [false, true] {
        let f = Fixture::new();
        f.put("events.jsonl", log);
        f.put("leases.json", OLD);
        let op = if recovering {
            f.put("transaction.json", &raw);
            Operation::Recover
        } else {
            Operation::Commit {
                expected: Some(OLD),
                state: STATE.as_bytes(),
                event: record.as_object().unwrap(),
            }
        };
        let result = transact_with(&f.project, &f.env, NOW, op, |stage| {
            assert!(expected.is_ok(), "invalid history reached {stage:?}");
            Ok(())
        });
        match (&expected, result) {
            (Ok(()), Ok(())) => {
                let appended = [log, b"{\"n\": 1, \"transaction_id\": \"tx\"}\n"].concat();
                assert_eq!(f.get("leases.json"), STATE.as_bytes());
                assert_eq!(f.get("events.jsonl"), appended);
                assert!(!f.pending());
                f.put("transaction.json", &raw);
                f.run(Operation::Recover).unwrap();
                assert_eq!(f.get("events.jsonl"), appended);
                assert!(!f.pending());
            }
            (Err(Error::Event), Err(error @ Error::Event))
            | (Err(Error::Conflict), Err(error @ Error::Conflict)) => {
                assert_eq!(error.code(), "OAH_STATE_CORRUPT");
                assert_eq!(f.get("events.jsonl"), log);
                assert_eq!(f.get("leases.json"), OLD);
                assert_eq!(f.pending(), recovering);
                if recovering {
                    assert_eq!(f.get("transaction.json"), raw.as_bytes());
                }
            }
            (_, result) => panic!("recovering={recovering}: expected {expected:?}, got {result:?}"),
        }
    }
}

#[test]
fn corrupt_live_or_pending_documents_and_bad_transactions_are_never_reset() {
    let broken = r#"{"version":1,"leases":[{}]}"#;
    for (live, pending) in [
        (broken.as_bytes(), journal(STATE)),
        (OLD, journal(broken)),
        (
            OLD,
            journal(STATE).replace("\"tx\",\"n\"", "\"other\",\"n\""),
        ),
        (OLD, journal(STATE).replace("\"n\":1", "\"n\":Infinity")),
        (OLD, journal(STATE).replace("\"n\":1", "\"n\":1e309")),
        (OLD, journal(STATE).replace("\"n\":1", "\"n\":1,\"n\":1")),
        (OLD, "x".repeat(JOURNAL_LIMIT + 1)),
        (
            OLD,
            journal(&format!(
                "{{\"version\":1,\"leases\":[]{} }}",
                " ".repeat(DOCUMENT_LIMIT)
            )),
        ),
    ] {
        let f = Fixture::new();
        f.put("leases.json", live);
        f.put("transaction.json", &pending);
        assert_eq!(
            f.run(Operation::Recover).unwrap_err().code(),
            "OAH_STATE_CORRUPT"
        );
        assert_eq!(f.get("transaction.json"), pending.as_bytes());
        assert_eq!(f.get("leases.json"), live);
        assert!(!f.dir.join("events.jsonl").exists());
    }
}

#[test]
fn invalid_new_input_cannot_create_a_journal() {
    let f = Fixture::new();
    for bad in [
        json!({}),
        json!({"transaction_id": ""}),
        json!({"transaction_id": 3}),
    ] {
        assert!(matches!(
            f.run(commit(bad.as_object().unwrap())),
            Err(Error::Event)
        ));
    }
    for state in [
        b"broken".as_slice(),
        b"{\"version\":1,\"leases\":[{}]}",
        b"{\"version\":1,\"leases\":[],\"other\":NaN}",
        b"\xff",
    ] {
        assert!(matches!(
            f.run(Operation::Commit {
                expected: None,
                state,
                event: &event()
            }),
            Err(Error::Document(_))
        ));
    }
    assert!(matches!(
        f.run(commit(
            json!({"transaction_id":ID, "payload":"x".repeat(JOURNAL_LIMIT)})
                .as_object()
                .unwrap()
        )),
        Err(Error::Journal(_))
    ));
    assert!(!f.pending());
    assert!(!f.dir.join("leases.json").exists());
    assert!(!f.dir.join("events.jsonl").exists());
}

#[test]
fn storage_errors_are_distinct_from_lock_contention() {
    for name in [".lock", "leases.json", "transaction.json", "events.jsonl"] {
        let f = Fixture::new();
        fs::create_dir_all(f.dir.join(name)).unwrap();
        assert_eq!(f.run(commit(&event())).unwrap_err().code(), "OAH_STATE_IO");
        assert!(f.dir.join(name).is_dir());
    }
}

#[test]
fn append_rechecks_the_open_log_and_retains_the_journal_on_conflict() {
    for conflict in [false, true] {
        let f = Fixture::new();
        let mut late = event();
        if conflict {
            late.insert("task".into(), json!("different"));
        }
        let line = serde_json::to_string(&late).unwrap() + "\n";
        let result = transact_with(&f.project, &f.env, NOW, commit(&event()), |stage| {
            if stage == Boundary::StateDurable {
                f.put("events.jsonl", &line);
            }
            Ok(())
        });
        if conflict {
            assert!(matches!(result, Err(Error::Conflict)));
            assert!(matches!(f.run(Operation::Recover), Err(Error::Conflict)));
        } else {
            result.unwrap();
        }
        assert_eq!(f.pending(), conflict);
        assert_eq!(f.get("events.jsonl"), line.as_bytes());
    }
}

#[test]
fn atomic_replacement_failure_leaves_a_replayable_journal() {
    let f = Fixture::new();
    let state = f.dir.join("leases.json");
    let error = transact_with(&f.project, &f.env, NOW, commit(&event()), |stage| {
        if stage == Boundary::JournalDurable {
            fs::create_dir(&state)?;
        }
        Ok(())
    })
    .unwrap_err();
    assert!(matches!(error, Error::Atomic(_)));
    assert!(f.pending());
    assert!(!f.dir.join("events.jsonl").exists());
    fs::remove_dir(state).unwrap();
    f.run(Operation::Recover).unwrap();
    assert_eq!(f.get("leases.json"), STATE.as_bytes());
    assert!(!f.pending());
}

#[cfg(unix)]
#[test]
fn links_are_refused_and_the_same_private_lock_inode_survives() {
    use std::os::unix::fs::{MetadataExt, symlink};

    for name in [".lock", "transaction.json", "leases.json", "events.jsonl"] {
        for hard in [false, true] {
            let f = Fixture::new();
            fs::create_dir_all(&f.dir).unwrap();
            let outside = f.temp.path().join("outside");
            fs::write(&outside, b"").unwrap();
            if hard {
                fs::hard_link(&outside, f.dir.join(name)).unwrap();
            } else {
                symlink(&outside, f.dir.join(name)).unwrap();
            }
            assert_eq!(f.run(commit(&event())).unwrap_err().code(), "OAH_STATE_IO");
            assert_eq!(fs::read(outside).unwrap(), b"");
        }
    }

    let f = Fixture::new();
    f.run(Operation::Recover).unwrap();
    let lock = f.dir.join(".lock");
    let before = fs::metadata(&lock).unwrap();
    assert_eq!(before.mode() & 0o077, 0);
    f.run(commit(&event())).unwrap();
    assert_eq!(before.ino(), fs::metadata(&lock).unwrap().ino());
}

const ORACLE: &str = r#"
import json, os, pathlib, sys
from unittest import mock
assert sys.implementation.name == "cpython" and sys.version_info[:2] == (3, 14)
assert sys.get_int_max_str_digits() == 4300
sys.path.insert(0, sys.argv[1] + "/src")
from oah.atomic import StateCorrupt
from oah.lease import LeaseJournal
from oah.lockfile import LockTimeout, StateLock
directory = pathlib.Path(sys.argv[2])
action = sys.argv[3]
lock = directory / ".lock"
journal = LeaseJournal(directory)
if action == "contend":
    if os.name == "nt":
        import msvcrt
        with open(lock, "r+b") as adjacent:
            adjacent.seek(1)
            msvcrt.locking(adjacent.fileno(), msvcrt.LK_NBLCK, 1)
            msvcrt.locking(adjacent.fileno(), msvcrt.LK_UNLCK, 1)
    try:
        with StateLock(lock, timeout=0):
            raise AssertionError("Rust did not exclude Python")
    except LockTimeout as exc:
        print(exc.code)
else:
    with StateLock(lock, timeout=0):
        if action == "hold":
            print("locked", flush=True)
            sys.stdin.readline()
        elif action == "prepare":
            state, event = json.loads(sys.stdin.buffer.read())
            tx = event.pop("transaction_id")
            with mock.patch("oah.lease.secrets.token_hex", return_value=tx):
                with mock.patch.object(journal, "_publish", side_effect=InterruptedError):
                    try:
                        journal.commit(state, event)
                    except InterruptedError:
                        pass
            assert journal.path.exists() and not journal.state_path.exists()
        elif action == "recover":
            journal.recover()
            journal.recover()
        elif action == "legacy":
            with mock.patch("oah.lease.secrets.token_hex", return_value="old"):
                journal.commit(sys.stdin.buffer.read().decode(), {
                    "prior": float("inf"), "nested": [float("-inf"), float("nan")]})
            journal.recover()
        elif action == "history":
            try:
                journal.recover()
            except StateCorrupt as exc:
                if "conflicts with" in str(exc):
                    print("conflict")
                elif "is not valid UTF-8 JSONL" in str(exc):
                    print(exc.code)
                else:
                    raise
            else:
                print("accepted")
        else:
            raise AssertionError(action)
"#;

fn oracle(source: &Path, state: &Fixture, action: &str) -> Command {
    let mut cmd = Command::new("python3");
    cmd.args(["-I", "-S", "-B", "-c", ORACLE])
        .arg(source)
        .arg(&state.dir)
        .arg(action)
        .current_dir(state.temp.path())
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", state.temp.path())
        .env("TMPDIR", state.temp.path())
        .env("TEMP", state.temp.path())
        .env("TMP", state.temp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(root) = std::env::var_os("SystemRoot") {
        cmd.env("SystemRoot", root);
    }
    cmd
}

fn run_python(source: &Path, state: &Fixture, action: &str, input: &[u8]) -> String {
    let mut child = oracle(source, state, action).spawn().unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
#[ignore = "needs CPython 3.14 and the pinned release Git object"]
fn released_python_lock_and_publication_oracle() {
    let py = Fixture::new();
    let rust = Fixture::new();
    let source = py.temp.path().join("release.zip");
    let archive = Command::new("git")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .args(["archive", "--format=zip", "--output"])
        .arg(&source)
        .args([RELEASE, "src/oah"])
        .output()
        .unwrap();
    assert!(
        archive.status.success(),
        "{}",
        String::from_utf8_lossy(&archive.stderr)
    );

    let mut held = oracle(&source, &rust, "hold").spawn().unwrap();
    let mut signal = String::new();
    BufReader::new(held.stdout.take().unwrap())
        .read_line(&mut signal)
        .unwrap();
    let busy = transact(
        &rust.project,
        &rust.env,
        LockOptions {
            wait: Duration::from_millis(30),
            poll: Duration::from_millis(5),
        },
        commit(&event()),
    );
    drop(held.stdin.take());
    let released = held.wait_with_output().unwrap();
    assert!(
        released.status.success(),
        "{}",
        String::from_utf8_lossy(&released.stderr)
    );
    assert_eq!(signal.trim(), "locked");
    assert_eq!(busy.unwrap_err().code(), "OAH_STATE_LOCK_TIMEOUT");
    assert!(!rust.pending());

    let record = event();
    run_python(
        &source,
        &py,
        "prepare",
        &serde_json::to_vec(&(STATE, &record)).unwrap(),
    );
    let interrupted = transact_with(&rust.project, &rust.env, NOW, commit(&record), |stage| {
        if stage == Boundary::JournalDurable {
            assert_eq!(
                run_python(&source, &rust, "contend", b""),
                "OAH_STATE_LOCK_TIMEOUT"
            );
            return Err(io::Error::other("stop after journal sync"));
        }
        Ok(())
    });
    assert!(matches!(interrupted, Err(Error::Io(_))));
    assert_eq!(rust.get("transaction.json"), py.get("transaction.json"));
    py.run(Operation::Recover).unwrap();
    run_python(&source, &rust, "recover", b"");
    for name in ["leases.json", "events.jsonl"] {
        assert_eq!(rust.get(name), py.get(name), "{name}");
    }
    assert_eq!(rust.get("leases.json"), STATE.as_bytes());
    assert!(!py.pending() && !rust.pending());
    let legacy = Fixture::new();
    run_python(&source, &legacy, "legacy", OLD);
    let log = legacy.get("events.jsonl");
    assert_eq!(
        log,
        b"{\"nested\": [-Infinity, NaN], \"prior\": Infinity, \"transaction_id\": \"old\"}\n"
    );
    legacy.run(Operation::Recover).unwrap();
    assert_eq!(legacy.get("events.jsonl"), log);
    assert_history(&log, Ok(()));
    check_independent_replays(Some(&source));
    for (row, _) in history_boundaries(1) {
        let history = Fixture::new();
        history.put("events.jsonl", &row);
        assert_eq!(run_python(&source, &history, "history", b""), "accepted");
        assert!(history.get("events.jsonl") == row.as_bytes());
    }
    for (log, valid) in history_cases() {
        let history = Fixture::new();
        history.put("events.jsonl", &log);
        history.put("leases.json", OLD);
        let python = run_python(&source, &history, "history", b"");
        let expected = if valid {
            "accepted"
        } else {
            "OAH_STATE_CORRUPT"
        };
        assert_eq!(python, expected);
        let result = history.run(Operation::Recover);
        let actual = result.as_ref().err().map_or("accepted", Coded::code);
        assert_eq!(actual, python);
        assert_eq!(history.get("events.jsonl"), log.as_bytes());
        assert_eq!(history.get("leases.json"), OLD);
        assert!(!history.pending());
    }
    println!(
        "{RELEASE}: bidirectional contention, journal, cross-replay, state and event bytes matched"
    );
}

#[test]
fn skill_telemetry_appends_sorted_json_lines() {
    let state = tempfile::tempdir().unwrap();
    transaction::append_skill_telemetry(state.path(), &json!({"step": 1, "kind": "read"})).unwrap();
    transaction::append_skill_telemetry(state.path(), &json!({"step": 2, "kind": "check"}))
        .unwrap();

    let log = transaction::open_single_state_file(
        &state.path().join("skills-telemetry.jsonl"),
        fs::OpenOptions::new().read(true),
    )
    .unwrap();
    assert_eq!(
        io::read_to_string(log).unwrap(),
        "{\"kind\": \"read\", \"step\": 1}\n{\"kind\": \"check\", \"step\": 2}\n"
    );
}
