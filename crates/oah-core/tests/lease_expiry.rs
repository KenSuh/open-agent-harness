use std::process::Command;

use oah_core::lease_document::{LeaseExpiryError, lease_expired, read_lease_document};

const EQUIVALENT: &[(&[u8], &[u8])] = &[
    (b"2026-01-01T10:00:00Z", b"2026-01-01T10:00:00+00:00"),
    (b"2026-01-01T00:15:00+01:30", b"2025-12-31T22:45:00Z"),
    (b"2025-12-31T22:45:00-02", b"2026-01-01T00:45:00Z"),
    (
        b"2026-01-01 10:20:30,1+00:99:01.123",
        b"2026-01-01T08:41:28.977Z",
    ),
    (
        b"2026-01-01T10:45:00-0130001234567",
        b"2026-01-01T12:15:00.123456Z",
    ),
    (b"2026-01-01T10:00:00-00:00:00.5", b"2026-01-01T10:00:00Z"),
    ("20260101🙂1045-0130".as_bytes(), b"2026-01-01T12:15Z"),
    (b"2026-01-01\xed\xbf\xbf10Z", b"2026-01-01T10:00Z"),
    (b"2020-W01T10Z", b"2019-12-30T10:00Z"),
    (b"2020-W01-10:00Z", b"2019-12-30T10:00Z"),
    (b"2020W017T2300-0200", b"2020-01-06T01:00Z"),
    (b"2020-W01-7T24:00:00.0000009Z", b"2020-01-06T00Z"),
    (b"2000-02-29T24:00Z", b"2000-03-01T00Z"),
    (b"0000-12-31T24Z", b"0001-01-01T00Z"),
    (b"2026-12-31T24:00+0130", b"2026-12-31T22:30Z"),
    (b"0001-01-01T00+02:00", b"0001-01-01T01+03:00"),
    (b"9999-12-31T23-02:00", b"9999-12-31T22-03:00"),
];

const ORDERED: &[(&[u8], &[u8])] = &[
    (b"2026-01-01T08:00:00Z", b"2026-01-01T09:00:00Z"),
    (b"2026-01-01T00:30:00+02:00", b"2025-12-31T23:00:00-02:00"),
    (b"20260101T1045001234567Z", b"2026-01-01T10:45:00.123457Z"),
    (b"1900-02-28T23:59:59.999999Z", b"1900-03-01T00:00:00Z"),
    (
        b"0001-01-01T00:00:00+23:59:59.999999",
        b"0001-01-01T00:00:00.000001+23:59:59.999999",
    ),
    (
        b"9999-12-31T23:59:59.999998-02",
        b"9999-12-31T23:59:59.999999-02",
    ),
];

fn cases() -> impl Iterator<Item = (&'static [u8], &'static [u8], bool)> {
    EQUIVALENT
        .iter()
        .flat_map(|&(left, right)| [(left, right, true), (right, left, true)])
        .chain(
            ORDERED
                .iter()
                .flat_map(|&(earlier, later)| [(earlier, later, true), (later, earlier, false)]),
        )
}

#[test]
fn expiry_uses_aware_instants_and_includes_equality() {
    for (expiry, now, expected) in cases() {
        assert_eq!(
            lease_expired(expiry, now),
            Ok(expected),
            "{:?} at {:?}",
            String::from_utf8_lossy(expiry),
            String::from_utf8_lossy(now),
        );
    }
}

#[test]
fn invalid_or_unsupported_timestamps_return_errors_for_either_input() {
    let now = b"2026-01-01T10:00:00Z";
    let invalid: &[&[u8]] = &[
        b"2026-01-01T10:00:00",
        b"2026-02-29T00:00Z",
        b"2021-W53T00Z",
        b"0000-01-01T00Z",
        b"9999-12-31T24:00Z",
        b"2026-01-01T24:00:00.000001Z",
        b"2026-01-01T10:00+23:59:60",
        b"2026-01-01T12:00:01xZ",
        b"2026-01-01T12:00:01.123456xZ",
        b"2026-01-01T12:00:01+00:00:01.123456\0ignored",
        b"2026-01-01\xed\x00\x0010Z",
    ];
    for stamp in invalid {
        assert_eq!(
            lease_expired(stamp, now),
            Err(LeaseExpiryError::ExpiryTimestamp),
            "{:?}",
            String::from_utf8_lossy(stamp),
        );
        assert_eq!(
            lease_expired(now, stamp),
            Err(LeaseExpiryError::ComparisonTimestamp),
            "{:?}",
            String::from_utf8_lossy(stamp),
        );
    }
}

#[test]
fn document_validation_keeps_its_legacy_suffix_compatibility() {
    let document = br#"{"version":1,"leases":[{"id":"fixture","task":"test","agent":"codex","scope":["src"],"note":"","worktree":"/fixture","created_at":"2026-01-01T10:00:00Z","expires_at":"2026-01-01T12:00:01xZ"}]}"#;
    let document = read_lease_document(Some(document)).unwrap();
    assert_eq!(document.records.len(), 1);
}

#[test]
#[ignore = "requires CPython 3.14 and OAH_LEASE_EXPIRY_ORACLE pointing to the pinned Python worktree"]
fn pinned_python_expiry_comparisons() {
    let root = std::env::var_os("OAH_LEASE_EXPIRY_ORACLE").expect("set the pinned Python worktree");
    let output = Command::new("python3")
        .args(["-I", "-S", "-B", "-c", PYTHON_ORACLE])
        .arg(root)
        .args(["a02ace8a61a86562eced2d32a093739584f47150"])
        .args(cases().flat_map(|(expiry, now, _)| {
            [expiry, now].map(|stamp| {
                stamp
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>()
            })
        }))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "Python oracle failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let python: Vec<bool> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(python.len(), cases().count());
    for ((expiry, now, expected), python) in cases().zip(python) {
        assert_eq!(
            python,
            expected,
            "Python fixture {:?} at {:?}",
            String::from_utf8_lossy(expiry),
            String::from_utf8_lossy(now),
        );
        assert_eq!(lease_expired(expiry, now), Ok(python));
    }
    println!(
        "{} expiry comparisons matched pinned Python",
        cases().count()
    );
}

const PYTHON_ORACLE: &str = r#"
import json, pathlib, subprocess, sys

assert sys.implementation.name == 'cpython' and sys.version_info[:2] == (3, 14), sys.version
root = pathlib.Path(sys.argv[1]).resolve()
git = ['git', '-C', str(root)]
assert subprocess.check_output(git + ['rev-parse', 'HEAD'], text=True).strip() == sys.argv[2]
assert not subprocess.check_output(git + ['status', '--porcelain', '--untracked-files=all', '--', 'src'])
sys.path.insert(0, str(root / 'src'))
from oah.lease import Lease, _parse

def text(stamp):
    return bytes.fromhex(stamp).decode('utf-8', 'surrogatepass')

def expired(expiry, now):
    lease = Lease(id='fixture', task='test', agent='codex', scope=['src'], note='', worktree='/fixture',
                  branch=None, head_at_start=None, created_at='2026-01-01T00:00:00Z', expires_at=text(expiry))
    return lease.expired(_parse(text(now)))

print(json.dumps([expired(expiry, now) for expiry, now in zip(sys.argv[3::2], sys.argv[4::2], strict=True)]))
"#;
