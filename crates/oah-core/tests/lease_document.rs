use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use oah_core::Coded;
use oah_core::lease_document::{
    DOCUMENT_LIMIT, DesignField, LeaseDocumentError, read_lease_document,
};
use serde_json::{Value, json};

use LeaseDocumentError as Error;

struct Case {
    name: &'static str,
    input: Option<Vec<u8>>,
    expected: Result<Vec<&'static [u8]>, Error>,
}

fn case(
    name: &'static str,
    input: impl Into<Vec<u8>>,
    expected: Result<&[&'static [u8]], Error>,
) -> Case {
    Case {
        name,
        input: Some(input.into()),
        expected: expected.map(<[_]>::to_vec),
    }
}

fn lease(task: &str, fields: &str) -> String {
    format!(
        r#"{{"id":"id","task":"{task}","agent":"codex","scope":["src"],"note":"준비 [\"완료\"]","worktree":"/lab/wt","created_at":"2026-01-01T10:00:00.000000Z","expires_at":"2026-01-01T11:00:00+01:00"{fields}}}"#
    )
}

fn document(records: &str) -> String {
    format!("\r\n{{\"é-before\":{{\"extra\":true}},\"version\":1,\"leases\":[ {records} ]}}\n")
}

fn two_leases_with_design(value: &str) -> String {
    document(&format!(
        "{},\n{}",
        lease("first", &format!(r#", "design": {value}"#)),
        lease("second", "")
    ))
}

fn design_binding() -> Value {
    let digest = format!("sha256:{}", "a".repeat(64));
    let reference = json!({"revision": 2, "digest": digest});
    let mut carry = json!({
        "kind": "carry", "to": reference, "from": {"revision": 1, "digest": digest},
        "basis": digest, "viewed": {"accepted": null, "working": reference}, "reason": "reason",
        "actor": "_codex", "at": "2026-01-01T01:00:00.00Z", "decision_id": "a".repeat(16),
        "authority": {"lease_id": "id", "generation": 3, "expires_at": "text", "worktree": "/lab/wt", "task_instance_id": null},
    });
    let mut draft = carry.clone();
    draft["kind"] = json!("draft");
    draft["from"] = Value::Null;
    carry["to"] = Value::Null;
    json!({
        "version": 2.0, "basis": digest, "task_identity": {
            "repo_common_identity": digest, "task_id": "something-else", "task_instance_id": "b".repeat(32),
        },
        "binding": {"project": "academy-booking", "design": "booking", "uid": "c".repeat(32), "revision": 2, "digest": digest, "extra": [true]},
        "carried": [carry], "draft_ack": draft,
    })
}

fn corpus() -> Vec<Case> {
    let mut cases = vec![
        Case {
            name: "absent",
            input: None,
            expected: Ok(Vec::new()),
        },
        case("empty list", document(""), Ok(&[])),
        case(
            "boolean version as in Python",
            r#"{"version":true,"leases":[]}"#,
            Ok(&[]),
        ),
        case(
            "float version rounded to one",
            r#"{"version":1.00000000000000000000000001,"leases":[]}"#,
            Ok(&[]),
        ),
        case("present zero bytes", "", Err(Error::Envelope)),
        case("invalid UTF-8", b"{\xff}", Err(Error::InvalidUtf8)),
        case(
            "UTF-8 BOM",
            "\u{feff}{\"version\":1,\"leases\":[]}",
            Err(Error::Envelope),
        ),
        case("nonobject envelope", "[]", Err(Error::Envelope)),
        case(
            "trailing text",
            r#"{"version":1,"leases":[]}x"#,
            Err(Error::Envelope),
        ),
        case("missing leases", r#"{"version":1}"#, Err(Error::Envelope)),
        case("missing version", r#"{"leases":[]}"#, Err(Error::Version)),
        case(
            "bad version",
            r#"{"version":"1","leases":[]}"#,
            Err(Error::Version),
        ),
        case(
            "leases is an object",
            r#"{"version":1,"leases":{}}"#,
            Err(Error::Envelope),
        ),
        case(
            "escaped duplicate leases",
            r#"{"version":1,"leases":[],"leas\u0065s":[]}"#,
            Err(Error::Envelope),
        ),
        case(
            "duplicate outer key",
            r#"{"version":1,"x":1,"x":2,"leases":[]}"#,
            Err(Error::CoreJson),
        ),
        case(
            "malformed outer extension",
            r#"{"version":1,"leases":[],"extra":[1 2]}"#,
            Err(Error::CoreJson),
        ),
        case("nonobject record", document("[]"), Err(Error::Envelope)),
        case(
            "trailing array comma",
            document(&format!("{},", lease("first", ""))),
            Err(Error::Envelope),
        ),
        case(
            "legacy defaults",
            document(&lease("old", "")),
            Ok(&[b"absent"]),
        ),
        case(
            "core names stay permissive",
            document(&lease("!", "")),
            Ok(&[b"absent"]),
        ),
        case(
            "optional nulls",
            document(&lease(
                "first",
                r#", "branch":null,"head_at_start":null,"gates":null,"intent":null,"dirty_at_start":null"#,
            )),
            Ok(&[b"absent"]),
        ),
        case(
            "bad core",
            document(r#"{"task":3}"#),
            Err(Error::Record { index: 0 }),
        ),
        case(
            "scope must be nonempty",
            document(&lease("first", "").replace(r#"["src"]"#, "[]")),
            Err(Error::Record { index: 0 }),
        ),
        case(
            "bad optional gates",
            document(&lease("first", r#", "gates":"GATES.md""#)),
            Err(Error::Record { index: 0 }),
        ),
        case(
            "bad optional branch",
            document(&lease("first", r#", "branch":12"#)),
            Err(Error::Record { index: 0 }),
        ),
        case(
            "duplicate escaped core member",
            document(&lease("first", r#", "tas\u006b":"second""#)),
            Err(Error::CoreJson),
        ),
        case(
            "duplicate nested core member",
            document(&lease("first", r#", "":{"x":1,"\u0078":2}"#)),
            Err(Error::CoreJson),
        ),
        case(
            "duplicate task",
            document(&format!(
                "{},{}",
                lease("first", ""),
                lease(r#"fir\u0073t"#, "")
            )),
            Err(Error::DuplicateTask),
        ),
        case(
            "duplicate task literal and surrogate pair",
            document(&format!(
                "{},{}",
                lease("😀", ""),
                lease(r#"\uD83d\uDE00"#, "")
            )),
            Err(Error::DuplicateTask),
        ),
        case(
            "surrogate in core",
            document(&lease(
                r#"\uD800"#,
                r#", "\uDFFF":"\uD800","future":1e10000"#,
            )),
            Ok(&[b"absent"]),
        ),
        case(
            "surrogate duplicate nested key",
            document(&lease("first", r#", "ext":{"\ud800":1,"\uD800":2}"#)),
            Err(Error::CoreJson),
        ),
        case(
            "unknown fields and placeholder spelling",
            document(&lease(
                "first",
                r#", "design#0":{ "한글": [1,2]}, "design#0#":null, "design" :null"#,
            )),
            Ok(&[b"null"]),
        ),
        case(
            "duplicate design",
            document(&format!(
                "{},{}",
                lease(
                    "first",
                    r#", "design" : [1 2], "des\u0069gn": null, "design#0": {"x":1}"#
                ),
                lease("second", "")
            )),
            Ok(&[b"duplicate-design-keys", b"absent"]),
        ),
        case(
            "duplicate design and duplicate core",
            document(&lease(
                "first",
                r#", "design":null,"design":null,"task":"second""#,
            )),
            Err(Error::CoreJson),
        ),
        case(
            "bad design and bad core",
            document(&lease("first", r#", "design":null,"generation":false"#)),
            Err(Error::Record { index: 0 }),
        ),
    ];

    for (name, raw, codes) in [
        (
            "null design",
            "null",
            &[b"null".as_slice(), b"absent".as_slice()][..],
        ),
        (
            "object without binding",
            r#"{"text":"yes"}"#,
            &[b"not-a-task-binding".as_slice(), b"absent".as_slice()][..],
        ),
        (
            "bad design grammar",
            r#"{"value":[true false]}"#,
            &[b"malformed".as_slice(), b"absent".as_slice()][..],
        ),
        (
            "bad escape isolated",
            r#"{"value":"\q {}"}"#,
            &[b"malformed".as_slice(), b"absent".as_slice()][..],
        ),
        (
            "nested design duplicate",
            r#"{"value":{"x":1,"\u0078":2}}"#,
            &[b"malformed".as_slice(), b"absent".as_slice()][..],
        ),
        (
            "Unicode digit is lexical only",
            "[²]",
            &[b"malformed".as_slice(), b"absent".as_slice()][..],
        ),
        (
            "one plus 19 exponent digits",
            "1e0000000000000000001",
            &[b"not-a-task-binding".as_slice(), b"absent".as_slice()][..],
        ),
        (
            "one plus 20 exponent digits",
            "1e00000000000000000001",
            &[b"number-too-long".as_slice(), b"absent".as_slice()][..],
        ),
        (
            "preserved invalid envelope",
            r#"{"invalid":true,"version":true,"code":"saved","document_sha256":"previous","spans":null}"#,
            &[b"saved".as_slice(), b"absent".as_slice()][..],
        ),
        (
            "malformed invalid envelope",
            r#"{"invalid":true,"version":1,"code":"saved","document_sha256":"previous","extra":false}"#,
            &[b"malformed-envelope".as_slice(), b"absent".as_slice()][..],
        ),
    ] {
        cases.push(case(name, two_leases_with_design(raw), Ok(codes)));
    }

    for (name, raw) in [
        ("unbalanced design", "[}"),
        ("invalid design token", "NaN"),
        ("numeric but not a Python digit", "[½]"),
        ("unescaped design control", "\"\t\""),
    ] {
        cases.push(case(
            name,
            two_leases_with_design(raw),
            Err(Error::Envelope),
        ));
    }

    let valid = design_binding();
    let formatted = serde_json::to_string_pretty(&valid).unwrap();
    cases.push(case(
        "valid design alongside quarantined design",
        document(&format!(
            "{},\r\n{}",
            lease("first", r#", "design":null"#),
            lease("second", &format!(r#", "design" : {formatted}"#))
        )),
        Ok(&[b"null", b"valid"]),
    ));
    let mut bad_design = valid;
    bad_design["binding"]["project"] = json!("com1");
    cases.push(case(
        "design with invalid project id",
        two_leases_with_design(&bad_design.to_string()),
        Ok(&[b"not-a-task-binding", b"absent"]),
    ));

    let at_limit = format!("\"é{}\"", "x".repeat(64 * 1024 - 4));
    let over_limit = format!("\"é{}\"", "x".repeat(64 * 1024 - 3));
    cases.push(case(
        "design at byte limit",
        two_leases_with_design(&at_limit),
        Ok(&[b"not-a-task-binding", b"absent"]),
    ));
    cases.push(case(
        "design over byte limit",
        two_leases_with_design(&over_limit),
        Ok(&[b"too-large", b"absent"]),
    ));
    for (name, depth, expected) in [
        (
            "design at depth limit",
            32,
            &[b"not-a-task-binding".as_slice(), b"absent".as_slice()][..],
        ),
        (
            "design over depth limit",
            33,
            &[b"too-deep".as_slice(), b"absent".as_slice()][..],
        ),
        (
            "deep design with invalid number syntax",
            20_000,
            &[b"too-deep".as_slice(), b"absent".as_slice()][..],
        ),
    ] {
        let raw = format!(
            "{}{}{}",
            "[".repeat(depth),
            if depth == 20_000 { "1e" } else { "0" },
            "]".repeat(depth)
        );
        cases.push(case(name, two_leases_with_design(&raw), Ok(expected)));
    }
    let mut maximum = document("").into_bytes();
    maximum.resize(DOCUMENT_LIMIT, b' ');
    cases.push(case("document at byte limit", maximum.clone(), Ok(&[])));
    maximum.push(0xff);
    cases.push(case(
        "document over byte limit before UTF-8",
        maximum,
        Err(Error::TooLarge {
            bytes: DOCUMENT_LIMIT + 1,
        }),
    ));

    for (name, generation, expected) in [
        (
            "bool generation",
            "true".to_owned(),
            Err(Error::Record { index: 0 }),
        ),
        (
            "null generation",
            "null".to_owned(),
            Err(Error::Record { index: 0 }),
        ),
        (
            "float generation",
            "1.0".to_owned(),
            Err(Error::Record { index: 0 }),
        ),
        (
            "negative generation",
            "-1".to_owned(),
            Err(Error::Record { index: 0 }),
        ),
        (
            "negative zero generation",
            "-0".to_owned(),
            Ok(&[b"absent".as_slice()][..]),
        ),
        (
            "arbitrary precision generation",
            "9".repeat(4300),
            Ok(&[b"absent".as_slice()][..]),
        ),
        (
            "integer above Python's default digit limit",
            "9".repeat(4301),
            Err(Error::CoreJson),
        ),
    ] {
        cases.push(case(
            name,
            document(&lease("first", &format!(r#", "generation":{generation}"#))),
            expected,
        ));
    }

    let digest = "a".repeat(64);
    let mut intent = json!({"id":"phase-2", "source":"PACKET.md", "revision":2, "digest":format!("sha256:{digest}"), "acs":["AC2","AC1"], "extra":1});
    cases.push(case(
        "valid core intent and baseline",
        document(&lease(
            "first",
            &format!(
                r#", "intent":{intent},"dirty_at_start":{{"é.c":"{digest}"}},"gates":["GATES.md"]"#
            ),
        )),
        Ok(&[b"absent"]),
    ));
    intent["acs"] = json!(["AC1", "AC1"]);
    cases.push(case(
        "invalid core intent",
        document(&lease("first", &format!(r#", "intent":{intent}"#))),
        Err(Error::Record { index: 0 }),
    ));
    cases.push(case(
        "invalid dirty baseline digest",
        document(&lease(
            "first",
            r#", "dirty_at_start":{"x":"private-record-content"}"#,
        )),
        Err(Error::Record { index: 0 }),
    ));
    for (name, bytes, expected) in [
        (
            "dirty path at limit",
            256 * 1024,
            Ok(&[b"absent".as_slice()][..]),
        ),
        (
            "dirty path over limit",
            256 * 1024 + 1,
            Err(Error::Record { index: 0 }),
        ),
    ] {
        let path = "x".repeat(bytes);
        cases.push(case(
            name,
            document(&lease(
                "first",
                &format!(r#", "dirty_at_start":{{"{path}":"{digest}"}}"#),
            )),
            expected,
        ));
    }

    for (name, date, expected) in [
        (
            "timezone required",
            "2026-01-01T10:00:00",
            Err(Error::Record { index: 0 }),
        ),
        (
            "leap day valid",
            "2024-02-29T23:59:59.0Z",
            Ok(&[b"absent".as_slice()][..]),
        ),
        (
            "leap day invalid",
            "2026-02-29T23:59:59Z",
            Err(Error::Record { index: 0 }),
        ),
        (
            "offset seconds and minute overflow",
            "2026-01-01 10:20:30,1+00:99:01.123",
            Ok(&[b"absent".as_slice()][..]),
        ),
        (
            "elapsed offset of 24h",
            "2026-01-01T10:00:00+23:59:60",
            Err(Error::Record { index: 0 }),
        ),
        (
            "basic calendar date with Unicode separator",
            "20260101🙂1045-0130",
            Ok(&[b"absent".as_slice()][..]),
        ),
        (
            "basic clock fraction without a separator",
            "20260101T104500123Z",
            Ok(&[b"absent".as_slice()][..]),
        ),
        (
            "basic clock with a long fraction and an extended date",
            "2026-01-01T1045001234567Z",
            Ok(&[b"absent".as_slice()][..]),
        ),
        (
            "colon-delimited clock fraction without a separator",
            "2026-01-01T10:45:00123Z",
            Err(Error::Record { index: 0 }),
        ),
        (
            "negative basic offset with a long fraction",
            "2026-01-01T10:45:00-0130001234567",
            Ok(&[b"absent".as_slice()][..]),
        ),
        (
            "colon-delimited offset fraction without a separator",
            "2026-01-01T10:45:00+01:30:00123",
            Err(Error::Record { index: 0 }),
        ),
        (
            "surrogate timestamp separator",
            r#"2026-01-01\uDFFF10Z"#,
            Ok(&[b"absent".as_slice()][..]),
        ),
        (
            "extended week date",
            "2026-W01-1T10Z",
            Ok(&[b"absent".as_slice()][..]),
        ),
        (
            "basic week date",
            "2026W011T10Z",
            Ok(&[b"absent".as_slice()][..]),
        ),
        (
            "invalid week date",
            "2026-W55-1T10Z",
            Err(Error::Record { index: 0 }),
        ),
        (
            "offset-bearing midnight",
            "2026-01-01T24:00:00.0000001Z",
            Ok(&[b"absent".as_slice()][..]),
        ),
        (
            "midnight beyond supported year",
            "9999-12-31T24:00Z",
            Err(Error::Record { index: 0 }),
        ),
    ] {
        let record = lease("first", "").replace("2026-01-01T10:00:00.000000Z", date);
        cases.push(case(name, document(&record), expected));
    }
    cases.push(case(
        "basic offset fraction without a separator in expires_at",
        document(
            &lease("first", "").replace("2026-01-01T11:00:00+01:00", "20260101T104500+013000123"),
        ),
        Ok(&[b"absent"]),
    ));
    cases
}

#[test]
fn bounded_documents() {
    for case in corpus() {
        let raw = case.input.as_deref();
        match case.expected {
            Err(error) => {
                let actual = read_lease_document(raw).unwrap_err();
                assert_eq!(actual, error, "{}", case.name);
                assert!(!actual.to_string().contains("private-record-content"));
            }
            Ok(designs) => {
                let document = read_lease_document(raw)
                    .unwrap_or_else(|error| panic!("{}: {error}", case.name));
                assert_eq!(document.raw, raw, "{}", case.name);
                assert_eq!(document.records.len(), designs.len(), "{}", case.name);
                for (record, expected) in document.records.iter().zip(designs) {
                    let actual = match &record.design {
                        DesignField::Absent => b"absent".as_slice(),
                        DesignField::Valid { .. } => b"valid".as_slice(),
                        DesignField::Invalid(field) => field.code.as_ref(),
                    };
                    assert_eq!(actual, expected, "{}", case.name);
                }
            }
        }
    }
}

#[test]
fn original_bytes_and_absolute_spans() {
    let invalid_value = r#"[1 2]"#;
    let healthy_value = serde_json::to_string_pretty(&design_binding()).unwrap();
    let first = lease(
        "first",
        &format!(r#", "design":{invalid_value}, "\u00e9": {{ "other" : true }}"#),
    );
    let second = lease("second", &format!(r#", "design":{healthy_value}"#));
    let bytes = document(&format!("{first},\n{second}")).into_bytes();
    let document = read_lease_document(Some(&bytes)).unwrap();
    assert!(std::ptr::eq(document.raw.unwrap(), bytes.as_slice()));
    let first_record = &document.records[0];
    assert_eq!(&bytes[first_record.span.clone()], first.as_bytes());
    let unknown = first_record.core.last().unwrap();
    assert_eq!(unknown.name.as_ref(), "é".as_bytes());
    assert_eq!(&bytes[unknown.key_start..][..8], br#""\u00e9""#);
    assert_eq!(&bytes[unknown.value_span.clone()], br#"{ "other" : true }"#);
    let DesignField::Invalid(field) = &first_record.design else {
        panic!("expected invalid design")
    };
    assert_eq!(&bytes[field.spans[0].clone()], invalid_value.as_bytes());
    assert!(field.envelope.is_none() && field.preserved_document_sha256.is_none());
    let second_record = &document.records[1];
    assert_eq!(&bytes[second_record.span.clone()], second.as_bytes());
    let DesignField::Valid { span } = &second_record.design else {
        panic!("expected valid design")
    };
    assert_eq!(&bytes[span.clone()], healthy_value.as_bytes());
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn observation(raw: Option<&[u8]>) -> Value {
    let document = match read_lease_document(raw) {
        Ok(document) => document,
        Err(error) => return json!({"error": error.code()}),
    };
    let bytes = document.raw.unwrap_or_default();
    let records: Vec<_> = document.records.into_iter().map(|record| {
        let span = |range: &std::ops::Range<usize>| [range.start, range.len()];
        let design = match record.design {
            DesignField::Absent => json!({"kind":"absent"}),
            DesignField::Valid { span: range } => json!({"kind":"valid", "spans":[span(&range)], "raw":hex(&bytes[range])}),
            DesignField::Invalid(field) => json!({
                "kind":"invalid", "code":hex(&field.code), "spans":field.spans.iter().map(span).collect::<Vec<_>>(),
                "raw":field.envelope.map(|range| hex(&bytes[range])), "preserved":field.preserved_document_sha256.is_some(),
                "digest":field.preserved_document_sha256.as_ref().map_or_else(|| hex(document.sha256.as_ref().unwrap().as_bytes()), |digest| hex(digest)),
            }),
        };
        let core: Vec<_> = record.core.iter().map(|member| (hex(&member.name), member.key_start, span(&member.value_span))).collect();
        json!({"task":hex(&record.task), "raw":hex(&bytes[record.span.clone()]), "span":span(&record.span), "core":core, "design":design})
    }).collect();
    json!({"sha256":document.sha256,"records":records})
}

#[test]
#[ignore = "requires the pinned Python source and a python3 executable"]
fn pinned_python_oracle() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut child = Command::new("python3")
        .args(["-S", "-B", "-u", "-c", PYTHON_ORACLE])
        .env("PYTHONPATH", root.join("src"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let cases = corpus();
    let mut compare = |name: &str, raw: Option<&[u8]>| {
        let length = raw.map_or(-1, |bytes| bytes.len() as i64);
        writeln!(input, "{length}").unwrap();
        if let Some(raw) = raw {
            input.write_all(raw).unwrap();
        }
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        let python: Value =
            serde_json::from_str(&line).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(observation(raw), python, "{name}");
    };
    for case in &cases {
        compare(case.name, case.input.as_deref());
    }
    let mut timestamp_cases = 0;
    for date in [
        "2026-01-01T",
        "20260101🙂",
        "2026-W01-1T",
        "2026W011T",
        "2026-W01-",
        "0000-12-31T",
        "9999-W52-5T",
        "2024-02-29T",
        "2026-W53T",
    ] {
        for clock in [
            "10",
            "12:",
            "1230",
            "12:000",
            "12:00:01.",
            "12:00:01.1234567x",
            "12:00:01.12345x",
            "12:00:01x",
            "12:00:01🙂",
            "12:00:61",
            "24:00:00.0000001",
            "24:00:00.000001",
            "25:00",
        ] {
            for offset in [
                "Z",
                "+01",
                "-00:77:01,001",
                "+23:59:59.99999999",
                "+00:00:00.",
                "+00:00:00.000000x",
                "-24:00",
                "",
            ] {
                let stamp = format!("{date}{clock}{offset}");
                let record = lease("first", "").replace("2026-01-01T10:00:00.000000Z", &stamp);
                compare(&stamp, Some(document(&record).as_bytes()));
                timestamp_cases += 1;
            }
        }
    }
    drop(input);
    assert!(child.wait().unwrap().success());
    println!("{} lease document fixtures matched Python", cases.len());
    println!("{timestamp_cases} timestamp combinations matched Python");
}

const PYTHON_ORACLE: &str = r#"
import json, pathlib, sys
from oah.atomic import StateCorrupt
from oah.lease import read_lease_document, _members, _elements

def hex_text(text):
    return text.encode('utf-8', 'surrogatepass').hex()

def observation(raw):
    try:
        document = read_lease_document(raw, pathlib.Path('/lab/leases.json'))
    except StateCorrupt as error:
        return {'error': error.code}
    result = {'sha256': document.sha256, 'records': []}
    if document.raw is None:
        return result
    assert document.raw == raw
    text = document.raw.decode('utf-8')
    offset = lambda pos: len(text[:pos].encode('utf-8'))
    span = lambda start, end: [offset(start), offset(end) - offset(start)]
    outer, _ = _members(text, 0)
    lease_start = next(item[2] for item in outer if item[0] == 'leases')
    elements, _ = _elements(text, lease_start)
    for record, (start, end) in zip(document.records, elements, strict=True):
        members, _ = _members(text, start)
        core_spans = {name: (offset(key), span(vstart, vend)) for name, key, vstart, vend, _, _ in members if name != 'design'}
        design = {'kind': record.design.kind}
        if record.design.kind == 'valid':
            design['raw'] = hex_text(record.design.raw)
            design['spans'] = [span(vstart, vend) for name, _, vstart, vend, _, _ in members if name == 'design']
        elif record.design.kind == 'invalid':
            field = record.design
            design.update(code=hex_text(field.code), spans=field.spans, digest=hex_text(field.document_sha256),
                          raw=None if field.raw is None else hex_text(field.raw), preserved=field.preserved)
        assert text[start:end] == record.raw
        result['records'].append(dict(task=hex_text(record.task), raw=hex_text(record.raw), span=span(start, end),
                                      core=[(hex_text(key), *core_spans[key]) for key in record.core], design=design))
    return result

for header in iter(sys.stdin.buffer.readline, b''):
    length = int(header)
    raw = None if length == -1 else sys.stdin.buffer.read(length)
    print(json.dumps(observation(raw), separators=(',', ':')))
"#;
