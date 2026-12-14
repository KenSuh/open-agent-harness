use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use crate::Coded;
use crate::lease_document::{DOCUMENT_LIMIT, JOURNAL_LIMIT, read_lease_snapshot};

use super::{
    LeaseSnapshotError, SnapshotErrorKind, read_bounded_with, read_snapshot_with, retry_permission,
};

mod status;

const LEASES: &str = "leases.json";
const JOURNAL: &str = "transaction.json";
const DOCUMENT: &[u8] = b" \r\n{\t\"leases\" : [ ], \"extra\" : \"\\u00e9\", \"version\" : 1 }\r\n";
const DOCUMENT_WITH_LEASE: &[u8] = br#"{"leases":[{"id":"id","task":"test","agent":"codex","scope":["src"],"note":"\u00e9","worktree":"/fixture/wt","created_at":"2026-01-01T10:00:00Z","expires_at":"2026-01-01T11:00:00Z","design":null}],"version":1}"#;
const TRANSACTION: &[u8] = br#"{"version":1,"transaction_id":"tx","event":{"transaction_id":"tx"},"state":{"leases":[{}]}}"#;
const BAD_JSON: &[u8] = b"{";
const PENDING: &str = "OAH_STATE_PENDING";
const CORRUPT: &str = "OAH_STATE_CORRUPT";
const IO: &str = "OAH_STATE_IO";

#[test]
fn read_order_and_failure_precedence() {
    type Reply = Result<Option<&'static [u8]>, io::ErrorKind>;
    let journal = |reply: Reply| (JOURNAL, JOURNAL_LIMIT, reply);
    let leases = |reply: Reply| (LEASES, DOCUMENT_LIMIT, reply);
    let absent = Ok(None);
    let document = Ok(Some(DOCUMENT));
    let pending = Ok(Some(TRANSACTION));
    let corrupt = Ok(Some(BAD_JSON));
    let denied = Err(io::ErrorKind::PermissionDenied);

    let dir = Path::new("fixture-state");
    for (name, steps, expected) in [
        (
            "pending first",
            vec![journal(pending)],
            Err((PENDING, JOURNAL)),
        ),
        (
            "corrupt first",
            vec![journal(corrupt)],
            Err((CORRUPT, JOURNAL)),
        ),
        ("I/O first", vec![journal(denied)], Err((IO, JOURNAL))),
        (
            "corrupt document",
            vec![journal(absent), leases(corrupt)],
            Err((CORRUPT, LEASES)),
        ),
        (
            "document I/O",
            vec![journal(absent), leases(denied)],
            Err((IO, LEASES)),
        ),
        (
            "pending last",
            vec![journal(absent), leases(document), journal(pending)],
            Err((PENDING, JOURNAL)),
        ),
        (
            "corrupt last",
            vec![journal(absent), leases(document), journal(corrupt)],
            Err((CORRUPT, JOURNAL)),
        ),
        (
            "I/O last",
            vec![journal(absent), leases(document), journal(denied)],
            Err((IO, JOURNAL)),
        ),
        (
            "missing document with late pending",
            vec![journal(absent), leases(absent), journal(pending)],
            Err((PENDING, JOURNAL)),
        ),
        (
            "absent",
            vec![journal(absent), leases(absent), journal(absent)],
            Ok(None),
        ),
        (
            "captured",
            vec![journal(absent), leases(document), journal(absent)],
            Ok(Some(DOCUMENT)),
        ),
    ] {
        let mut steps = steps.into_iter();
        let result = read_snapshot_with(dir, |path, limit| {
            let (file, expected_limit, reply) = steps.next().expect("unexpected extra read");
            assert_eq!(path, dir.join(file), "{name}");
            assert_eq!(limit, expected_limit, "{name}");
            reply
                .map(|raw| raw.map(<[u8]>::to_vec))
                .map_err(|kind| LeaseSnapshotError::at(path, SnapshotErrorKind::Io(kind.into())))
        });
        assert!(steps.next().is_none(), "{name}: skipped a read");
        let observation = result
            .as_ref()
            .map(|snapshot| snapshot.raw())
            .map_err(|error| {
                let file = error.path().file_name().unwrap().to_str().unwrap();
                assert_eq!(error.path(), dir.join(file), "{name}");
                (error.code(), file)
            });
        assert_eq!(observation, expected, "{name}");
    }
}

#[test]
fn preflight_checks_size_and_only_the_read_decides_absence() {
    use io::ErrorKind::{NotFound, PermissionDenied};

    let path = Path::new(LEASES);
    let unopened = || -> io::Result<Cursor<&[u8]>> { panic!("preflight should stop the read") };
    let too_large = read_bounded_with(path, 3, || Ok(4), unopened).unwrap_err();
    assert_eq!((too_large.code(), too_large.path()), (CORRUPT, path));
    assert!(matches!(
        too_large.kind,
        SnapshotErrorKind::TooLarge { limit: 3 }
    ));
    let denied = read_bounded_with(path, 3, || Err(PermissionDenied.into()), unopened).unwrap_err();
    assert_eq!((denied.code(), denied.path()), (IO, path));

    let appeared =
        read_bounded_with(path, 3, || Err(NotFound.into()), || Ok(Cursor::new(b"abc"))).unwrap();
    assert_eq!(appeared.as_deref(), Some(&b"abc"[..]));
    let vanished = read_bounded_with(
        path,
        3,
        || Ok(3),
        || -> io::Result<Cursor<&[u8]>> { Err(NotFound.into()) },
    )
    .unwrap();
    assert_eq!(vanished, None);
}

#[test]
fn growing_file_is_read_through_only_one_byte_past_the_limit() {
    let mut growth = Cursor::new(b"abcdefghij");
    let mut source = Some(&mut growth);
    let error = read_bounded_with(
        Path::new(LEASES),
        3,
        || Ok(3),
        || Ok(source.take().unwrap()),
    )
    .unwrap_err();
    assert!(matches!(
        error.kind,
        SnapshotErrorKind::TooLarge { limit: 3 }
    ));
    assert_eq!(growth.position(), 4);
}

#[test]
fn permission_failure_reopens_the_file_and_discards_partial_bytes() {
    struct Denied;
    impl Read for Denied {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::PermissionDenied.into())
        }
    }

    let attempts: [io::Result<Box<dyn Read>>; 3] = [
        Err(io::ErrorKind::PermissionDenied.into()),
        Ok(Box::new(Cursor::new(b"old").chain(Denied))),
        Ok(Box::new(Cursor::new(b"new"))),
    ];
    let mut attempts = attempts.into_iter();
    let raw =
        read_bounded_with(Path::new(LEASES), 3, || Ok(3), || attempts.next().unwrap()).unwrap();
    assert_eq!(raw.as_deref(), Some(&b"new"[..]));
    assert!(attempts.next().is_none());

    let mut calls = 0;
    let error = retry_permission::<()>(Duration::ZERO, || {
        calls += 1;
        Err(io::ErrorKind::PermissionDenied.into())
    })
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(calls, 1);
}

enum FixtureFile {
    Absent,
    Contents(&'static [u8]),
    Oversize,
    Directory,
}

impl FixtureFile {
    fn create(self, path: &Path, limit: usize) {
        match self {
            Self::Absent => {}
            Self::Contents(bytes) => fs::write(path, bytes).unwrap(),
            Self::Oversize => fs::File::create(path)
                .unwrap()
                .set_len(limit as u64 + 1)
                .unwrap(),
            Self::Directory => fs::create_dir(path).unwrap(),
        }
    }
}

fn fixtures(root: &Path) -> Vec<(PathBuf, Value)> {
    use FixtureFile::{Absent, Contents, Directory, Oversize};

    let mut cases = vec![(root.join("missing-dir"), json!({"raw": null}))];
    let error = |code, file| json!({"code": code, "file": file});
    for (name, leases, journal, expected) in [
        ("empty-dir", Absent, Absent, json!({"raw": null})),
        (
            "exact-bytes",
            Contents(DOCUMENT),
            Absent,
            json!({"raw": DOCUMENT}),
        ),
        (
            "lease-with-invalid-design",
            Contents(DOCUMENT_WITH_LEASE),
            Absent,
            json!({"raw": DOCUMENT_WITH_LEASE}),
        ),
        (
            "empty-leases",
            Contents(b""),
            Absent,
            error(CORRUPT, LEASES),
        ),
        ("oversize-leases", Oversize, Absent, error(CORRUPT, LEASES)),
        ("leases-is-a-dir", Directory, Absent, error(IO, LEASES)),
        (
            "pending-before-corrupt-leases",
            Contents(BAD_JSON),
            Contents(TRANSACTION),
            error(PENDING, JOURNAL),
        ),
        (
            "pending-before-unreadable-leases",
            Directory,
            Contents(TRANSACTION),
            error(PENDING, JOURNAL),
        ),
        (
            "corrupt-journal",
            Absent,
            Contents(BAD_JSON),
            error(CORRUPT, JOURNAL),
        ),
        (
            "oversize-journal",
            Contents(DOCUMENT),
            Oversize,
            error(CORRUPT, JOURNAL),
        ),
        (
            "journal-is-a-dir",
            Contents(DOCUMENT),
            Directory,
            error(IO, JOURNAL),
        ),
    ] {
        let dir = root.join(name);
        fs::create_dir(&dir).unwrap();
        leases.create(&dir.join(LEASES), DOCUMENT_LIMIT);
        journal.create(&dir.join(JOURNAL), JOURNAL_LIMIT);
        cases.push((dir, expected));
    }
    let valid = root.join("exact-bytes");
    fs::write(valid.join(".lock"), b"fixture lock").unwrap();
    fs::write(valid.join("events.jsonl"), b"ignored event data").unwrap();
    cases
}

type DirectoryContents = Option<BTreeMap<OsString, (Option<Vec<u8>>, SystemTime)>>;

fn contents(dir: &Path) -> DirectoryContents {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => panic!("{dir:?}: {error}"),
    };
    Some(
        entries
            .map(|entry| {
                let entry = entry.unwrap();
                let metadata = entry.metadata().unwrap();
                let bytes = metadata.is_file().then(|| fs::read(entry.path()).unwrap());
                (entry.file_name(), (bytes, metadata.modified().unwrap()))
            })
            .collect(),
    )
}

fn observation(dir: &Path) -> Value {
    let before = contents(dir);
    let result = read_lease_snapshot(dir);
    assert_eq!(contents(dir), before, "state changed in {dir:?}");
    match result {
        Ok(snapshot) => json!({"raw": snapshot.raw()}),
        Err(error) => {
            let file = error.path().file_name().unwrap().to_str().unwrap();
            assert_eq!(error.path(), dir.join(file));
            let message = error.to_string();
            assert!(message.starts_with(error.code()));
            assert!(message.contains(&error.path().display().to_string()));
            json!({"code": error.code(), "file": file})
        }
    }
}

#[test]
fn ordinary_files_are_read_without_changes() {
    let root = tempfile::tempdir().unwrap();
    for (dir, expected) in fixtures(root.path()) {
        assert_eq!(observation(&dir), expected, "{dir:?}");
    }
}

#[test]
#[ignore = "requires CPython 3.14 and OAH_LEASE_SNAPSHOT_ORACLE pointing to released Python at a02ace8a61a86562eced2d32a093739584f47150"]
fn released_python_oracle() {
    let source =
        std::env::var_os("OAH_LEASE_SNAPSHOT_ORACLE").expect("set the pinned Python worktree");
    let root = tempfile::tempdir().unwrap();
    let cases = fixtures(root.path());
    let before: Vec<_> = cases.iter().map(|(dir, _)| contents(dir)).collect();
    let output = Command::new("python3")
        .args(["-I", "-S", "-B", "-c", PYTHON_ORACLE])
        .arg(fs::canonicalize(source).unwrap())
        .args(cases.iter().map(|(dir, _)| dir))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "Python oracle failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let python: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(cases.len(), python.len());
    for (((dir, expected), python), before) in cases.iter().zip(python).zip(before) {
        assert_eq!(contents(dir), before, "Python changed {dir:?}");
        assert_eq!(&python, expected, "Python fixture {dir:?}");
        assert_eq!(observation(dir), python, "Rust/Python parity for {dir:?}");
    }
    println!(
        "{} ordinary lease snapshot fixtures matched released Python",
        cases.len()
    );
}

const PYTHON_ORACLE: &str = r#"
import json, pathlib, sys, unicodedata

assert sys.implementation.name == 'cpython' and sys.version_info[:2] == (3, 14), sys.version
assert (sys.get_int_max_str_digits(), sys.getrecursionlimit(), unicodedata.unidata_version) == (4300, 1000, '16.0.0')
sys.path.insert(0, str(pathlib.Path(sys.argv[1]) / 'src'))
from oah.atomic import StateCorrupt, StorageError
from oah.journal import PendingTransaction
from oah.lease import Store

def observation(directory):
    store = Store(pathlib.Path(directory))
    try:
        store.snapshot()
    except (PendingTransaction, StateCorrupt, StorageError) as error:
        [path] = [p for p in (store.leases_path, store.journal.path) if str(p) in str(error)]
        if isinstance(error, StorageError):
            assert path == error.path
        return {'code': error.code, 'file': path.name}
    raw = store._document.raw
    return {'raw': None if raw is None else list(raw)}

print(json.dumps([observation(directory) for directory in sys.argv[2:]]))
"#;
