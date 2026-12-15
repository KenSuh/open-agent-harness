use std::process::Command;

use oah_core::lease_document::{
    LeaseDocumentError, LeaseExpiryError, lease_expired, project_lease_status, read_lease_document,
};

const NOW: &[u8] = b"2026-01-01T10:00:00Z";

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
    (
        b"0001-W01-1T00+23:59:59.999999",
        b"0001-01-01T00:00:00+235959999999",
    ),
    (
        b"9999W525T235959,999999-23:59:59.999999",
        b"9999-12-31T23:59:59.999999-235959.999999",
    ),
    (b"2026-01-01T12xZ", b"2026-01-01T12:00Z"),
    (b"2026-01-01T12:00xZ", b"2026-01-01T12:00Z"),
    (b"2026-01-01T12:00:01xZ", b"2026-01-01T12:00:01Z"),
    (
        b"2026-01-01T12:00:01.123456xZ",
        b"2026-01-01T12:00:01.123456Z",
    ),
    (
        "2026-01-01T12:00:01.1234567🙂Z".as_bytes(),
        b"2026-01-01T12:00:01.123456Z",
    ),
    (
        b"2026-01-01T12:00:01.123456\0ignoredZ",
        b"2026-01-01T12:00:01.123456Z",
    ),
    (b"2020W017T23x-02\0", b"2020-01-06T01:00Z"),
    (b"2020-W01-7T24:00:00xZ", b"2020-01-06T00:00Z"),
    (
        b"2026-01-01T10:00:01+00:00:01.123456\0ignored",
        b"2026-01-01T09:59:59.876544Z",
    ),
    (
        b"2026-01-01T10:00:01-00:00:01,1234567\0ignored-Z",
        b"2026-01-01T10:00:02.123456Z",
    ),
    (
        b"20260101T120001123456x+0000011234567\0junk",
        b"2026-01-01T12:00:00Z",
    ),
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
    (
        b"2026-01-01T10:00:01+00:00:01.123456\0ignored",
        b"2026-01-01T09:59:59.876545Z",
    ),
];

const RELEASE_REJECTED: &[&[u8]] = &[
    b"2026-01-01T10:00:00",
    b"2026-02-29T00:00Z",
    b"2021-W53T00Z",
    b"0000-01-01T00Z",
    b"9999-12-31T24:00Z",
    b"2026-01-01T24:00:00.000001Z",
    b"2026-01-01T10:00+23:59:60",
    b"2026-01-01T12:00:01.12345xZ",
    b"2026-01-01T12:00:01+01x",
    b"2026-01-01T12:00:01+00:00:01.123456x\0ignored",
    b"2026-01-01T12:00:01+00:00:01.12345\0ignored",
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
    let unsupported_encoding: &[&[u8]] = &[
        b"2026-01-01\xed\x00\x0010Z",
        b"2026-01-01T12:00:01.123456\xffZ",
        b"2026-01-01T12:00:01.123456\xed\xbf\xbfZ",
        b"2026-01-01T12:00:01+00:00:01.123456\0\xed\xbf\xbf",
    ];
    for &stamp in RELEASE_REJECTED.iter().chain(unsupported_encoding) {
        assert_eq!(
            lease_expired(stamp, NOW),
            Err(LeaseExpiryError::ExpiryTimestamp),
            "{:?}",
            String::from_utf8_lossy(stamp),
        );
        assert_eq!(
            lease_expired(NOW, stamp),
            Err(LeaseExpiryError::ComparisonTimestamp),
            "{:?}",
            String::from_utf8_lossy(stamp),
        );
    }
}

#[test]
fn surrogate_in_a_clock_suffix_remains_unsupported_for_comparison() {
    let document = br#"{"version":1,"leases":[{"id":"fixture","task":"test","agent":"codex","scope":["src"],"note":"","worktree":"/fixture","created_at":"2026-01-01T10:00:00Z","expires_at":"2026-01-01T12:00:01.123456\uDFFFZ"}]}"#;
    let document = read_lease_document(Some(document)).unwrap();
    assert_eq!(
        project_lease_status(&document, NOW).unwrap_err(),
        LeaseExpiryError::ExpiryTimestamp
    );
}

#[test]
#[ignore = "requires CPython 3.14.4 and OAH_LEASE_EXPIRY_ORACLE pointing to the pinned Python worktree"]
fn pinned_python_expiry_comparisons() {
    let root = std::env::var_os("OAH_LEASE_EXPIRY_ORACLE").expect("set the pinned Python worktree");
    let interpreter =
        std::env::var_os("OAH_LEASE_ORACLE_PYTHON").unwrap_or_else(|| "python3".into());
    let fixtures: Vec<_> = cases()
        .map(|(expiry, now, expected)| (expiry, now, Some(expected)))
        .chain(RELEASE_REJECTED.iter().map(|&expiry| (expiry, NOW, None)))
        .collect();
    let output = Command::new(interpreter)
        .args(["-I", "-S", "-B", "-c", PYTHON_ORACLE])
        .arg(root)
        .args(["a02ace8a61a86562eced2d32a093739584f47150"])
        .args(fixtures.iter().flat_map(|&(expiry, now, _)| {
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
    let python: Vec<(String, Option<bool>)> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(python.len(), fixtures.len());
    for ((expiry, now, expected), (raw, python)) in fixtures.into_iter().zip(python) {
        let label = String::from_utf8_lossy(expiry);
        let comparison = String::from_utf8_lossy(now);
        let rust = match read_lease_document(Some(raw.as_bytes())) {
            Ok(document) => {
                let entries = project_lease_status(&document, now)
                    .unwrap_or_else(|error| panic!("Rust projection for {label:?}: {error}"));
                Some(entries[0].stale)
            }
            Err(LeaseDocumentError::Record { index: 0 }) => None,
            Err(error) => panic!("Rust reader for {label:?}: {error}"),
        };
        assert_eq!(
            python, expected,
            "Python fixture {label:?} at {comparison:?}"
        );
        assert_eq!(rust, python, "Rust fixture {label:?} at {comparison:?}");
    }
    println!(
        "{} expiry comparisons and {} rejected timestamps matched pinned Python",
        cases().count(),
        RELEASE_REJECTED.len()
    );
}

const PYTHON_ORACLE: &str = r#"
import json, pathlib, subprocess, sys

assert sys.implementation.name == 'cpython' and sys.version_info == (3, 14, 4, 'final', 0), sys.version
root = pathlib.Path(sys.argv[1]).resolve()
git = ['git', '-C', str(root)]
assert subprocess.check_output(git + ['rev-parse', 'HEAD'], text=True).strip() == sys.argv[2]
assert not subprocess.check_output(git + ['status', '--porcelain', '--untracked-files=all', '--', 'src'])
sys.path.insert(0, str(root / 'src'))
from oah.atomic import StateCorrupt
from oah.lease import _parse, read_lease_document

def text(stamp):
    return bytes.fromhex(stamp).decode('utf-8', 'surrogatepass')

def observe(expiry, now):
    record = dict(id='fixture', task='test', agent='codex', scope=['src'], note='', worktree='/fixture',
                  created_at='2026-01-01T00:00:00Z', expires_at=text(expiry))
    raw = json.dumps(dict(version=1, leases=[record]))
    try:
        document = read_lease_document(raw.encode('ascii'), root / 'leases.json')
    except StateCorrupt:
        return raw, None
    return raw, document.records[0].lease.expired(_parse(text(now)))

print(json.dumps([observe(expiry, now) for expiry, now in zip(sys.argv[3::2], sys.argv[4::2], strict=True)]))
"#;
