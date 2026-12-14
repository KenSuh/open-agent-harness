use std::process::Command;

use oah_core::lease_document::{
    DesignField, LeaseDocumentError, LeaseExpiryError, project_lease_status, read_lease_document,
};

const NOW: &str = "2026-01-01T10:00:00.123456+00:00";
const EMPTY: &str = r#"{"version":1,"leases":[]}"#;
const MIXED: &[(&str, &str)] = &[
    (
        "z-active",
        r#""extension":{"expires_at":"2000-01-01T00:00:00Z"},"expires_at":"2026-01-01T05:00:00.123457-05:00""#,
    ),
    (
        "m-expired",
        r#""design":null,"expires_at":"2026-01-01T19:00:00.123455+09:00""#,
    ),
    (
        "a-equal",
        r#""\u0065xpires_at":"2026-01-01\uDFFF05:00:00.1234569-05:00""#,
    ),
];

fn fixture(records: &[(&str, &str)]) -> String {
    let records: Vec<_> = records
        .iter()
        .map(|(task, members)| {
            format!(
                r#"{{"id":"lease-{task}","task":"{task}","agent":"codex","scope":["src"],
                     "note":"","worktree":"/fixture","created_at":"2025-12-31T00:00:00Z",{members}}}"#
            )
        })
        .collect();
    format!(r#"{{"version":1,"leases":[{}]}}"#, records.join(","))
}

#[test]
fn missing_and_empty_documents_have_no_entries() {
    for raw in [None, Some(EMPTY.as_bytes())] {
        let document = read_lease_document(raw).unwrap();
        let entries = project_lease_status(&document, NOW.as_bytes()).unwrap();
        assert!(entries.is_empty());
    }
    assert_eq!(
        read_lease_document(Some(b"")).unwrap_err(),
        LeaseDocumentError::Envelope
    );
}

#[test]
fn projects_the_stored_expiry_and_preserves_each_record() {
    let raw = fixture(MIXED);
    let document = read_lease_document(Some(raw.as_bytes())).unwrap();
    let entries = project_lease_status(&document, NOW.as_bytes()).unwrap();
    let expected = [("z-active", false), ("m-expired", true), ("a-equal", true)];
    assert_eq!(entries.len(), expected.len());
    for ((entry, record), (task, stale)) in entries.iter().zip(&document.records).zip(expected) {
        assert!(std::ptr::eq(entry.record, record));
        assert_eq!(entry.record.task.as_ref(), task.as_bytes());
        assert_eq!(entry.stale, stale);
    }
    assert!(matches!(&entries[1].record.design, DesignField::Invalid(_)));
    assert_eq!(
        project_lease_status(&document, b"invalid-now").unwrap_err(),
        LeaseExpiryError::ComparisonTimestamp
    );
}

#[test]
fn legacy_expiries_remain_valid_but_cannot_be_projected() {
    for legacy in [
        r#""expires_at":"2026-01-01T12:00:01xZ""#,
        r#""expires_at":"2026-01-01T10:00:01+00:00:01.123456\u0000ignored""#,
    ] {
        let raw = fixture(&[MIXED[0], ("legacy", legacy), MIXED[1]]);
        let document = read_lease_document(Some(raw.as_bytes())).unwrap();
        assert_eq!(document.records.len(), 3);
        assert_eq!(
            project_lease_status(&document, NOW.as_bytes()).unwrap_err(),
            LeaseExpiryError::ExpiryTimestamp
        );
    }
}

#[test]
#[ignore = "requires CPython 3.14 and OAH_LEASE_STATUS_ORACLE pointing to the pinned Python worktree"]
fn pinned_python_status_snapshots() {
    let root = std::env::var_os("OAH_LEASE_STATUS_ORACLE").expect("set the pinned Python worktree");
    let mixed = fixture(MIXED);
    let across_dates = fixture(&[
        (
            "p-equal",
            r#""expires_at":"2026-01-02T00:00:00.123456+14:00""#,
        ),
        ("n-active", r#""expires_at":"2026-01-01T10:00:00.123457Z""#),
        ("q-expired", r#""expires_at":"20251231T230000.123455-1100""#),
    ]);
    let fixtures = [None, Some(EMPTY), Some(&mixed), Some(&across_dates)];
    let output = Command::new("python3")
        .args(["-I", "-S", "-B", "-c", PYTHON_ORACLE])
        .arg(root)
        .args(["a02ace8a61a86562eced2d32a093739584f47150", NOW])
        .args(fixtures.iter().copied().flatten())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "Python oracle failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let python: Vec<Vec<(String, bool)>> = serde_json::from_slice(&output.stdout).unwrap();
    let rust = fixtures.map(|raw| {
        let document = read_lease_document(raw.map(str::as_bytes)).unwrap();
        project_lease_status(&document, NOW.as_bytes())
            .unwrap()
            .into_iter()
            .map(|entry| {
                let task = std::str::from_utf8(&entry.record.task).unwrap().to_owned();
                (task, entry.stale)
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(python, rust);
    println!("{} status fixtures matched pinned Python", rust.len());
}

const PYTHON_ORACLE: &str = r#"
import datetime, json, pathlib, subprocess, sys, tempfile

assert sys.implementation.name == 'cpython' and sys.version_info[:2] == (3, 14), sys.version
root = pathlib.Path(sys.argv[1]).resolve()
git = ['git', '-C', str(root)]
assert subprocess.check_output(git + ['rev-parse', 'HEAD'], text=True).strip() == sys.argv[2]
assert not subprocess.check_output(git + ['status', '--porcelain', '--untracked-files=all', '--', 'src'])
sys.path.insert(0, str(root / 'src'))
from oah.lease import Store

now = datetime.datetime.fromisoformat(sys.argv[3])

def snapshot(raw):
    calls = []

    def clock():
        calls.append(now)
        return now

    with tempfile.TemporaryDirectory() as directory:
        state = pathlib.Path(directory)
        if raw is not None:
            (state / 'leases.json').write_bytes(raw.encode('utf-8'))
        entries = Store(state, now=clock).snapshot()
    assert calls == [now]
    return [(lease.task, stale) for lease, stale in entries]

print(json.dumps([snapshot(raw) for raw in [None, *sys.argv[4:]]]))
"#;
