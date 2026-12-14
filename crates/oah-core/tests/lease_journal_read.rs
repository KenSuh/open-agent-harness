use std::io::Write;
use std::process::{Command, Stdio};

use oah_core::Coded;
use oah_core::lease_document::{
    DOCUMENT_LIMIT, JOURNAL_LIMIT, LeaseDocumentError, LeaseJournalError as Error,
    read_lease_document, read_lease_journal,
};
use serde_json::{Value, json};

const LEASES: &str = r#"{"version":1, "leases":[]}"#;
const INVALID_LEASES: &str = r#"{"version":1,"leases":[{}]}"#;
const OPAQUE: &str = r#"{ "x" : [1 2], "x" : "\q" }"#;

struct Case {
    name: &'static str,
    raw: Option<Vec<u8>>,
    expected: Result<Option<&'static str>, Error>,
}

fn case(
    name: &'static str,
    raw: impl Into<Vec<u8>>,
    expected: Result<&'static str, Error>,
) -> Case {
    Case {
        name,
        raw: Some(raw.into()),
        expected: expected.map(Some),
    }
}

fn journal(version: &str, state: &str, event_fields: &str) -> String {
    format!(
        r#"{{"version":{version},"transaction_id":"tx","event":{{"transaction_id":"tx"{event_fields}}},"state": {state} }}"#
    )
}

fn corpus() -> Vec<Case> {
    let mut cases = vec![Case {
        name: "missing",
        raw: None,
        expected: Ok(None),
    }];
    cases.extend([
        case("writer shape", journal("1", LEASES, ""), Ok(LEASES)),
        case("invalid lease record", journal("1", INVALID_LEASES, ""), Ok(INVALID_LEASES)),
        case("opaque state", journal("1", OPAQUE, ""), Ok(OPAQUE)),
        case("lexical Unicode digit", journal("1", "٣²", ""), Ok("٣²")),
        case("float overflow in metadata", journal("1", "false", r#", "extra": [1e400]"#), Ok("false")),
        case(
            "escaped state and equivalent decoded IDs",
            "\r\n {\"한\": [true], \"\\u0073tate\" : \t[ \"é\", \"😀\" ], \"event\": {\"transaction_id\": \"\\ud83d\\ude00\"}, \"transaction_id\": \"😀\", \"version\": 1}\n",
            Ok(r#"[ "é", "😀" ]"#),
        ),
        case(
            "lone surrogate in IDs",
            r#"{"version":1,"state":0,"transaction_id":"\ud800","event":{"transaction_id":"\uD800"}}"#,
            Ok("0"),
        ),
        case("invalid UTF-8", &b"\xff"[..], Err(Error::InvalidUtf8)),
    ]);
    for (version, accepted) in [
        ("true", true),
        ("1.0", true),
        ("1e0", true),
        ("1.0000000000000001", true),
        ("false", false),
        ("2", false),
        ("1.1", false),
        ("1e400", false),
        (r#""1""#, false),
    ] {
        let expected = accepted.then_some("null").ok_or(Error::Envelope);
        cases.push(case(version, journal(version, "null", ""), expected));
    }
    cases.extend(
        [
            ("empty", ""),
            ("non-object envelope", "[]"),
            (
                "BOM before an otherwise readable journal",
                concat!(
                    "\u{feff}",
                    r#"{"version":1,"state":null,"transaction_id":"tx","event":{"transaction_id":"tx"}}"#,
                ),
            ),
            ("missing state", r#"{"version":1,"transaction_id":"tx","event":{"transaction_id":"tx"}}"#),
            ("missing version", r#"{"state":null,"transaction_id":"tx","event":{"transaction_id":"tx"}}"#),
            ("missing event", r#"{"version":1,"state":null,"transaction_id":"tx"}"#),
            ("missing ID", r#"{"version":1,"state":null,"event":{"transaction_id":"tx"}}"#),
            ("empty ID", r#"{"version":1,"state":null,"transaction_id":"","event":{"transaction_id":""}}"#),
            ("non-string IDs", r#"{"version":1,"state":null,"transaction_id":7,"event":{"transaction_id":7}}"#),
            ("event must be an object", r#"{"version":1,"state":null,"transaction_id":"tx","event":["tx"]}"#),
            ("missing event ID", r#"{"version":1,"state":null,"transaction_id":"tx","event":{}}"#),
            ("unequal IDs", r#"{"version":1,"state":null,"transaction_id":"tx","event":{"transaction_id":"private-envelope-content"}}"#),
            ("IDs without normalization", r#"{"version":1,"state":null,"transaction_id":"é","event":{"transaction_id":"e\u0301"}}"#),
            ("state duplicate via escape", r#"{"version":1,"state":null,"st\u0061te":0,"transaction_id":"tx","event":{"transaction_id":"tx"}}"#),
            ("outer extension duplicate", r#"{"version":1,"state":null,"transaction_id":"tx","event":{"transaction_id":"tx"},"x":0,"\u0078":0}"#),
            ("trailing data", r#"{"version":1,"transaction_id":"tx","event":{"transaction_id":"tx"},"state":null}{}"#),
        ]
        .map(|(name, raw)| case(name, raw, Err(Error::Envelope))),
    );
    cases.extend(
        [
            ("unbalanced state", "[null}", ""),
            ("unreadable state token", "NaN", ""),
            (
                "duplicate event ID",
                "null",
                r#", "\u0074ransaction_id":"tx""#,
            ),
            (
                "duplicate nested metadata",
                "null",
                r#", "extra":[{"x":0,"\u0078":1}]"#,
            ),
            ("malformed metadata syntax", "null", r#", "extra":[1 2]"#),
            ("malformed metadata escape", "null", r#", "extra":"\q""#),
            ("named nonfinite metadata", "null", r#", "extra":Infinity"#),
        ]
        .map(|(name, state, event)| case(name, journal("1", state, event), Err(Error::Envelope))),
    );
    for (name, digits, expected) in [
        ("default integer digit limit", 4300, Ok("null")),
        (
            "over default integer digit limit",
            4301,
            Err(Error::Envelope),
        ),
    ] {
        let event = format!(r#", "extra": [-{}]"#, "9".repeat(digits));
        cases.push(case(name, journal("1", "null", &event), expected));
    }
    cases
}

#[test]
fn bounded_envelopes() {
    for Case {
        name,
        raw,
        expected,
    } in corpus()
    {
        let actual = read_lease_journal(raw.as_deref());
        match (expected, actual) {
            (Ok(None), Ok(None)) => {}
            (Ok(Some(state)), Ok(Some(found))) => {
                assert_eq!(Some(found.raw), raw.as_deref(), "{name}");
                assert_eq!(&found.raw[found.state_span], state.as_bytes(), "{name}");
            }
            (Err(expected), Err(error)) => {
                assert_eq!(expected, error, "{name}");
                assert_eq!(error.code(), "OAH_STATE_CORRUPT", "{name}");
                assert!(!error.to_string().contains("private-envelope-content"));
            }
            (expected, actual) => panic!("{name}: expected {expected:?}, got {actual:?}"),
        }
    }
}

#[test]
fn state_range_is_absolute_and_unvalidated() {
    let prefix = "\r\n{\"é\":true, \"\\u0073tate\" : \t";
    let suffix = r#" , "event":{"transaction_id":"tx"}, "transaction_id":"tx", "version":1 }"#;
    let raw = format!("{prefix}{INVALID_LEASES}{suffix}");
    let found = read_lease_journal(Some(raw.as_bytes())).unwrap().unwrap();
    assert_eq!(
        found.state_span,
        prefix.len()..prefix.len() + INVALID_LEASES.len()
    );
    let state = &found.raw[found.state_span];
    assert_eq!(state, INVALID_LEASES.as_bytes());
    assert_eq!(
        read_lease_document(Some(state)).unwrap_err(),
        LeaseDocumentError::Record { index: 0 }
    );
}

#[test]
fn journal_byte_limit() {
    assert_eq!(JOURNAL_LIMIT, 9_437_184);
    let padding = JOURNAL_LIMIT - journal("1", r#""é""#, "").len();
    let state = format!("\"é{}\"", " ".repeat(padding));
    assert!(state.len() > DOCUMENT_LIMIT);
    let mut raw = journal("1", &state, "").into_bytes();
    assert_eq!(raw.len(), JOURNAL_LIMIT);
    let found = read_lease_journal(Some(&raw)).unwrap().unwrap();
    assert_eq!(&found.raw[found.state_span], state.as_bytes());

    raw.push(0xff);
    let error = read_lease_journal(Some(&raw)).unwrap_err();
    assert_eq!(error, Error::TooLarge { bytes: 9_437_185 });
    assert_eq!(error.code(), "OAH_STATE_CORRUPT");
}

fn observation(raw: Option<&[u8]>) -> Value {
    match read_lease_journal(raw) {
        Ok(None) => json!({"status": "missing"}),
        Ok(Some(found)) => {
            assert_eq!(Some(found.raw), raw);
            let span = found.state_span;
            json!({"status": "OAH_STATE_PENDING", "span": [span.start, span.end], "state": &found.raw[span]})
        }
        Err(error) => json!({"status": error.code()}),
    }
}

#[test]
#[ignore = "requires CPython 3.14 and OAH_LEASE_JOURNAL_ORACLE pointing to the pinned Python worktree"]
fn released_python_oracle() {
    let source =
        std::env::var_os("OAH_LEASE_JOURNAL_ORACLE").expect("set the pinned Python worktree");
    let cases = corpus();
    let inputs: Vec<_> = cases.iter().map(|case| case.raw.as_deref()).collect();
    let mut child = Command::new("python3")
        .args(["-I", "-S", "-B", "-c", PYTHON_ORACLE])
        .arg(std::fs::canonicalize(source).expect("resolve the pinned Python worktree"))
        .env_clear()
        .env(
            "PATH",
            std::env::var_os("PATH").expect("find CPython 3.14 on PATH"),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&inputs).unwrap())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "Python oracle failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let python: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(python.len(), cases.len());
    for (case, expected) in cases.iter().zip(python) {
        assert_eq!(observation(case.raw.as_deref()), expected, "{}", case.name);
    }
    println!(
        "{} ordered lease journal fixtures matched released Python",
        cases.len()
    );
}

const PYTHON_ORACLE: &str = r#"
import json, pathlib, sys, tempfile, unicodedata

assert sys.implementation.name == 'cpython' and sys.version_info[:2] == (3, 14), sys.version
assert (sys.get_int_max_str_digits(), sys.getrecursionlimit(), unicodedata.unidata_version) == (4300, 1000, '16.0.0')
sys.path.insert(0, str(pathlib.Path(sys.argv[1]) / 'src'))
from oah.atomic import StateCorrupt
from oah.journal import PendingTransaction
from oah.lease import LeaseJournal, _members

def observation(journal, payload):
    raw = None if payload is None else bytes(payload)
    if raw is None:
        journal.path.unlink(missing_ok=True)
    else:
        journal.path.write_bytes(raw)
    try:
        found = journal._read()
    except StateCorrupt as error:
        return {'status': error.code}
    if found is None:
        return {'status': 'missing'}
    stored, state, _ = found
    assert stored == raw
    text = stored.decode('utf-8')
    members, _ = _members(text, 0)
    [(_, _, start, end, _, _)] = [item for item in members if item[0] == 'state']
    span = [len(text[:offset].encode('utf-8')) for offset in (start, end)]
    return {'status': PendingTransaction.code, 'span': span, 'state': list(state.encode('utf-8'))}

with tempfile.TemporaryDirectory(prefix='oah-lease-journal-') as directory:
    journal = LeaseJournal(pathlib.Path(directory))
    print(json.dumps([observation(journal, payload) for payload in json.load(sys.stdin)]))
"#;
