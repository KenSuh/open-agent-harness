use std::cell::RefCell;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{fs, io};

use serde_json::{Value, json};

use super::super::{read_status_snapshot_with, read_status_with};
use super::{
    BAD_JSON, CORRUPT, DOCUMENT, DOCUMENT_LIMIT, FixtureFile, IO, JOURNAL, JOURNAL_LIMIT, LEASES,
    LeaseSnapshotError, PENDING, SnapshotErrorKind, TRANSACTION, contents,
};
use crate::Coded;
use crate::lease_document::{
    LeaseDocumentError, LeaseExpiryError, LeaseJournalError, LeaseStatusSnapshot,
    LeaseStatusSnapshotError, read_lease_status_snapshot,
};

const NOW: &str = "2026-01-01T10:00:00Z";
const MIXED: &[u8] = br#" {
    "version": 1,
    "leases": [
        {"task":"z\u002dactive","id":"id-z","agent":"codex","scope":["src"],"note":"\u00e9","worktree":"/fixture","created_at":"2025-12-31T00:00:00Z","expires_at":"2026-01-01T11:00:00.000001+01:00","extension":{"amount":0.500}},
        {"task":"m-equal","id":"id-m","agent":"codex","scope":["src"],"note":"","worktree":"/fixture","created_at":"2025-12-31T00:00:00Z","expires_at":"2026-01-01T05:00:00-05:00","design":null},
        {"task":"a-stale","id":"id-a","agent":"codex","scope":["src"],"note":"","worktree":"/fixture","created_at":"2025-12-31T00:00:00Z","expires_at":"2026-01-01T09:59:59.999999Z"}
    ]
}
"#;
const STATE: &str = "fixture/state";
const CALLS: [&str; 4] = [JOURNAL, "clock", LEASES, JOURNAL];

type Reply<'a> = Result<Option<&'a [u8]>, io::ErrorKind>;

fn scripted(
    replies: [Reply<'_>; 3],
    now: &str,
    expected: &[&str],
) -> Result<LeaseStatusSnapshot, LeaseStatusSnapshotError> {
    let dir = Path::new(STATE);
    let calls = RefCell::new(Vec::new());
    let mut reads = [
        (JOURNAL, JOURNAL_LIMIT),
        (LEASES, DOCUMENT_LIMIT),
        (JOURNAL, JOURNAL_LIMIT),
    ]
    .into_iter()
    .zip(replies);
    let result = read_status_snapshot_with(
        dir,
        || {
            calls.borrow_mut().push("clock");
            now
        },
        |path, limit| {
            let ((file, expected_limit), reply) = reads.next().expect("unexpected extra read");
            assert_eq!((path, limit), (dir.join(file).as_path(), expected_limit));
            calls.borrow_mut().push(file);
            reply
                .map(|raw| raw.map(<[u8]>::to_vec))
                .map_err(|kind| LeaseSnapshotError::at(path, SnapshotErrorKind::Io(kind.into())))
        },
    );
    assert_eq!(calls.into_inner(), expected);
    result
}

fn storage_error(
    result: Result<LeaseStatusSnapshot, LeaseStatusSnapshotError>,
    code: &str,
    file: &str,
) -> LeaseSnapshotError {
    let LeaseStatusSnapshotError::Storage(error) = result.unwrap_err() else {
        panic!("expected a storage error for {file}");
    };
    assert_eq!(error.code(), code);
    assert_eq!(error.path(), Path::new(STATE).join(file));
    error
}

#[test]
fn captures_the_clock_once_even_when_the_document_is_absent() {
    let missing = scripted([Ok(None); 3], "invalid-clock", &CALLS).unwrap();
    assert!(missing.raw().is_none());
    assert!(missing.entries().is_empty());

    let snapshot = scripted([Ok(None), Ok(Some(MIXED)), Ok(None)], NOW, &CALLS).unwrap();
    assert_eq!(snapshot.raw(), Some(MIXED));
    assert_eq!(snapshot.entries().len(), 3);
}

#[test]
fn journal_errors_stop_at_either_check() {
    let absent = Ok(None);
    let denied = Err(io::ErrorKind::PermissionDenied);
    for (reply, code) in [
        (Ok(Some(TRANSACTION)), PENDING),
        (Ok(Some(BAD_JSON)), CORRUPT),
        (denied, IO),
    ] {
        let first = scripted(
            [reply, Ok(Some(BAD_JSON)), reply],
            "invalid-clock",
            &CALLS[..1],
        );
        let last = scripted([absent, Ok(Some(MIXED)), reply], NOW, &CALLS);
        for result in [first, last] {
            let error = storage_error(result, code, JOURNAL);
            match error.kind {
                SnapshotErrorKind::Pending => assert_eq!(code, PENDING),
                SnapshotErrorKind::Journal(error) => assert_eq!(error, LeaseJournalError::Envelope),
                SnapshotErrorKind::Io(error) => {
                    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied)
                }
                kind => panic!("unexpected journal error: {kind:?}"),
            }
        }
    }
}

#[test]
fn a_late_pending_journal_prevents_the_report() {
    let mut reads = [None, Some(MIXED), Some(TRANSACTION)].into_iter();
    let result: Result<(_, ()), _> = read_status_with(
        Path::new(STATE),
        || NOW,
        |_, _| Ok(reads.next().unwrap().map(<[u8]>::to_vec)),
        |_, _| panic!("must not report a pending snapshot"),
    );
    let LeaseStatusSnapshotError::Storage(error) = result.unwrap_err() else {
        panic!("late journal must refuse status");
    };
    assert_eq!(error.code(), PENDING);
}

#[test]
fn document_errors_precede_comparison_and_a_late_transaction() {
    let pending = Ok(Some(TRANSACTION));
    let corrupt = scripted(
        [Ok(None), Ok(Some(BAD_JSON)), pending],
        "invalid-clock",
        &CALLS[..3],
    );
    let error = storage_error(corrupt, CORRUPT, LEASES);
    assert_eq!(
        error.source().unwrap().downcast_ref(),
        Some(&LeaseDocumentError::Envelope)
    );

    let denied = Err(io::ErrorKind::PermissionDenied);
    let unreadable = scripted([Ok(None), denied, pending], NOW, &CALLS[..3]);
    let error = storage_error(unreadable, IO, LEASES);
    assert_eq!(
        error
            .source()
            .unwrap()
            .downcast_ref::<io::Error>()
            .unwrap()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
}

#[cfg(windows)]
#[test]
fn windows_status_io_reports_crt_permission_by_stage() {
    use super::super::IoStage;
    use crate::intent::io_description;
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_INVALID_HANDLE, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
    };

    let path = Path::new(r"owner's café state\leases.json");
    let diagnostic = |stage, code| {
        let error = io::Error::from_raw_os_error(code as i32);
        let mut snapshot = LeaseSnapshotError::at(path, SnapshotErrorKind::Io(error));
        snapshot.io_stage = stage;
        snapshot.status_diagnostic(None)
    };
    let message = |detail: &str| {
        format!(
            "OAH_STATE_IO: cannot access {}: {detail}. Check permissions and free disk space, then retry.",
            path.display()
        )
    };
    let permission = "[Errno 13] Permission denied";
    let open = message(&format!(
        r#"{permission}: "owner's café state\\leases.json""#
    ));
    for code in [
        ERROR_ACCESS_DENIED,
        ERROR_SHARING_VIOLATION,
        ERROR_LOCK_VIOLATION,
    ] {
        assert_eq!(diagnostic(IoStage::Open, code), open, "open {code}");
        let error = io::Error::from_raw_os_error(code as i32);
        assert_eq!(
            diagnostic(IoStage::Metadata, code),
            message(&io_description(&error, Some(path))),
            "stat {code}"
        );
    }
    for code in [ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION] {
        assert_eq!(
            diagnostic(IoStage::Read, code),
            message(permission),
            "read {code}"
        );
    }
    for code in [ERROR_ACCESS_DENIED, ERROR_INVALID_HANDLE] {
        let error = io::Error::from_raw_os_error(code as i32);
        assert_eq!(
            diagnostic(IoStage::Read, code),
            message(&io_description(&error, None))
        );
    }
}

#[test]
fn comparison_errors_precede_a_late_transaction() {
    let valid_document_with_unsupported_expiry = std::str::from_utf8(MIXED)
        .unwrap()
        .replace("09:59:59.999999Z", r"09:59:59.999999\uD800Z");
    for (raw, now, expected) in [
        (
            valid_document_with_unsupported_expiry.as_bytes(),
            NOW,
            LeaseExpiryError::ExpiryTimestamp,
        ),
        (
            MIXED,
            "invalid-clock",
            LeaseExpiryError::ComparisonTimestamp,
        ),
    ] {
        let result = scripted(
            [Ok(None), Ok(Some(raw)), Ok(Some(TRANSACTION))],
            now,
            &CALLS[..3],
        );
        assert!(
            matches!(result, Err(LeaseStatusSnapshotError::Comparison(error)) if error == expected)
        );
    }
}

fn observation(dir: &Path) -> Value {
    let before = contents(dir);
    let mut clock_calls = 0;
    let result = read_lease_status_snapshot(dir, || {
        clock_calls += 1;
        NOW
    });
    assert_eq!(contents(dir), before, "state changed in {dir:?}");
    match result {
        Ok(snapshot) => {
            assert_eq!(clock_calls, 1);
            let rows: Vec<_> = snapshot
                .entries()
                .iter()
                .map(|entry| {
                    let record: Value =
                        serde_json::from_slice(&snapshot.raw().unwrap()[entry.record_span.clone()])
                            .unwrap();
                    json!([record["task"], record["id"], entry.stale])
                })
                .collect();
            json!({"raw": snapshot.raw(), "rows": rows})
        }
        Err(LeaseStatusSnapshotError::Storage(error)) => {
            let file = if error.path() == dir.join(LEASES) {
                LEASES
            } else {
                JOURNAL
            };
            assert_eq!(error.path(), dir.join(file));
            assert_eq!(clock_calls, usize::from(file == LEASES));
            json!({"code": error.code(), "file": file})
        }
        Err(error) => panic!("{dir:?}: {error}"),
    }
}

#[test]
fn ordinary_state_retains_exact_bytes_and_ordered_staleness() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join(LEASES), MIXED).unwrap();
    fs::write(root.path().join(".lock"), b"fixture lock").unwrap();
    fs::write(root.path().join("events.jsonl"), b"ignored event data").unwrap();
    assert_eq!(
        observation(root.path()),
        json!({"raw": MIXED, "rows": [
            ["z-active", "id-z", false], ["m-equal", "id-m", true], ["a-stale", "id-a", true],
        ]})
    );
}

fn fixtures(root: &Path) -> Vec<PathBuf> {
    use FixtureFile::{Absent, Contents, Oversize};

    let mut dirs = vec![root.join("missing-directory")];
    for (name, leases, journal) in [
        ("missing-document", Absent, Absent),
        ("empty-list", Contents(DOCUMENT), Absent),
        ("mixed-status", Contents(MIXED), Absent),
        ("corrupt-document", Contents(BAD_JSON), Absent),
        ("oversize-document", Oversize, Absent),
        (
            "pending-before-corrupt-document",
            Contents(BAD_JSON),
            Contents(TRANSACTION),
        ),
        ("corrupt-journal", Contents(MIXED), Contents(BAD_JSON)),
        ("oversize-journal", Contents(MIXED), Oversize),
    ] {
        let dir = root.join(name);
        fs::create_dir(&dir).unwrap();
        leases.create(&dir.join(LEASES), DOCUMENT_LIMIT);
        journal.create(&dir.join(JOURNAL), JOURNAL_LIMIT);
        dirs.push(dir);
    }
    dirs
}

#[test]
#[ignore = "requires CPython 3.14 and OAH_LEASE_STATUS_ACQUISITION_ORACLE pointing to released Python at a02ace8a61a86562eced2d32a093739584f47150"]
fn pinned_python_store_snapshot() {
    let source = std::env::var_os("OAH_LEASE_STATUS_ACQUISITION_ORACLE")
        .expect("set the pinned Python worktree");
    let python_root = tempfile::tempdir().unwrap();
    let python_dirs = fixtures(python_root.path());
    let before: Vec<_> = python_dirs.iter().map(|dir| contents(dir)).collect();
    let output = Command::new("python3")
        .args(["-I", "-S", "-B", "-c", PYTHON_ORACLE])
        .arg(source)
        .arg(NOW)
        .args(&python_dirs)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "Python oracle failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let python: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    let rust_root = tempfile::tempdir().unwrap();
    let rust_dirs = fixtures(rust_root.path());
    assert_eq!(rust_dirs.len(), python.len());
    for (((dir, expected), python_dir), before) in
        rust_dirs.iter().zip(python).zip(python_dirs).zip(before)
    {
        assert_eq!(
            contents(&python_dir),
            before,
            "Python changed {python_dir:?}"
        );
        assert_eq!(observation(dir), expected, "Rust/Python parity for {dir:?}");
    }
    println!(
        "{} ordinary lease status fixtures matched released Python",
        rust_dirs.len()
    );
}

const PYTHON_ORACLE: &str = r#"
import datetime, json, pathlib, subprocess, sys

assert sys.implementation.name == 'cpython' and sys.version_info[:2] == (3, 14), sys.version
root = pathlib.Path(sys.argv[1]).resolve()
git = ['git', '-C', str(root)]
assert subprocess.check_output(git + ['rev-parse', 'HEAD'], text=True).strip() == 'a02ace8a61a86562eced2d32a093739584f47150'
assert not subprocess.check_output(git + ['status', '--porcelain', '--untracked-files=all', '--', 'src'])
sys.path.insert(0, str(root / 'src'))
from oah.atomic import StateCorrupt, StorageError
from oah.journal import PendingTransaction
from oah.lease import Store

now = datetime.datetime.fromisoformat(sys.argv[2])

def observation(directory):
    calls = []

    def clock():
        calls.append(now)
        return now

    store = Store(pathlib.Path(directory), now=clock)
    try:
        entries = store.snapshot()
    except (PendingTransaction, StateCorrupt, StorageError) as error:
        [path] = [p for p in (store.leases_path, store.journal.path) if str(p) in str(error)]
        if isinstance(error, StorageError):
            assert path == error.path
        assert len(calls) == (path == store.leases_path)
        return {'code': error.code, 'file': path.name}

    assert calls == [now]
    raw = store._document.raw
    return {'raw': None if raw is None else list(raw),
            'rows': [(lease.task, lease.id, stale) for lease, stale in entries]}

print(json.dumps([observation(directory) for directory in sys.argv[3:]]))
"#;
