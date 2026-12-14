use std::{
    io::Write,
    process::{Command, Stdio},
};

use serde_json::{Map, Value, json};

#[path = "../src/project_tools/wiki_active_generation.rs"]
mod wiki_active_generation;
#[path = "../src/project_tools/wiki_state_decode.rs"]
mod wiki_state_decode;

use wiki_active_generation::select_records;
use wiki_state_decode::{DecodeError, MAX_DECIMAL_BYTES, MAX_STATE_NESTING, decode_state_record};

const GENERATION: &str = "g-Current_1";
const ONE: u64 = 1.0_f64.to_bits();
const R1_SCHEMAS: [(&str, u64); 3] = [
    ("0.9999999999999999", ONE - 1),
    ("0.99999999999999994", ONE - 1),
    ("1.00000000000000011", ONE),
];
const NESTED: &str = r#"{"sample":[-0,-0.0,-1e-99999,1e-99999,0e+9999999999,-0e+9999999999,
    -9223372036854775808,9223372036854775807,9223372036854775808,18446744073709551615,9007199254740993,
    {"below":0.9999999999999999,"rounds_to_one":1.00000000000000011}],
    "edges":[1.7976931348623157e308,1.7976931348623158e308,-1.7976931348623157e308,
    2.2250738585072011e-308,2.2250738585072012e-308,5e-324,2.4703282292062327e-324,
    2.4703282292062328e-324,-2.4703282292062327e-324]}"#;

fn current(schema: &str) -> String {
    format!(
        r#"{{"schema":{schema},"generation":"{GENERATION}","model":{{}},"manifest_digest":""}}"#
    )
}

fn pending(schema: &str, generation: &str) -> String {
    format!(r#"{{"schema":{schema},"generation":"{generation}","fingerprint":""}}"#)
}

fn observe(current: Option<&Value>, pending: Option<&Value>, manifest: bool) -> Value {
    let mut calls = Vec::new();
    let selected = select_records(current, pending, |generation| {
        calls.push(generation.to_owned());
        manifest
    });
    json!({"active": selected.active_view(), "pending": selected.pending_view(), "calls": calls})
}

fn decode(bytes: &[u8]) -> Result<Value, DecodeError> {
    decode_state_record(bytes, bytes.len())
}

fn float_bits(value: &Value) -> u64 {
    assert!(value.is_f64(), "expected a float, got {value}");
    value.as_f64().unwrap().to_bits()
}

#[test]
fn raw_fractional_schema_controls_views_and_manifest_calls() {
    let active = json!({
        "generation": GENERATION, "commit": null, "wiki_dir": null, "exclude": [],
        "manifest_digest": "", "files": null, "bytes": null, "pages": null,
        "chunks": null, "unindexed": null, "model": {}, "ollama_url": null,
        "tool": null, "built_at": null
    });
    let pending_view = json!({
        "generation": GENERATION, "commit": null, "wiki_dir": null, "exclude": [],
        "manifest_digest": null, "files": null, "phase": null, "done": null,
        "started_at": null, "updated_at": null, "attempts": null, "error": null
    });
    let valid_current = decode(current("1").as_bytes()).unwrap();
    let valid_pending = decode(pending("1", GENERATION).as_bytes()).unwrap();

    for (schema, expected_bits) in R1_SCHEMAS {
        let current = decode(current(schema).as_bytes()).unwrap();
        let pending = decode(pending(schema, GENERATION).as_bytes()).unwrap();
        let admitted = expected_bits == ONE;
        assert_eq!(
            observe(Some(&current), Some(&valid_pending), true),
            if admitted {
                json!({"active": active, "pending": null, "calls": [GENERATION]})
            } else {
                json!({"active": null, "pending": pending_view, "calls": []})
            },
            "current schema {schema}"
        );
        assert_eq!(
            observe(Some(&valid_current), Some(&pending), false),
            if admitted {
                json!({"active": null, "pending": pending_view, "calls": [GENERATION]})
            } else {
                json!({"active": null, "pending": null, "calls": [GENERATION]})
            },
            "pending schema {schema}"
        );
        assert_eq!(float_bits(&current["schema"]), expected_bits);
        assert_eq!(float_bits(&pending["schema"]), expected_bits);
    }
}

#[test]
fn preserves_nested_numbers_without_losing_type_or_bits() {
    let value = decode(NESTED.as_bytes()).unwrap();
    let sample = value["sample"].as_array().unwrap();
    assert_eq!(sample[0].as_i64(), Some(0));
    let signs: Vec<_> = sample[1..6].iter().map(float_bits).collect();
    assert_eq!(signs, [1 << 63, 1 << 63, 0, 0, 1 << 63]);
    assert_eq!(sample[6].as_i64(), Some(i64::MIN));
    assert_eq!(sample[7].as_i64(), Some(i64::MAX));
    assert_eq!(sample[8].as_u64(), Some(1 << 63));
    assert_eq!(sample[9].as_u64(), Some(u64::MAX));
    assert_eq!(sample[10].as_u64(), Some((1 << 53) + 1));
    assert_eq!(float_bits(&sample[11]["below"]), ONE - 1);
    assert_eq!(float_bits(&sample[11]["rounds_to_one"]), ONE);
    let edges: Vec<_> = value["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(float_bits)
        .collect();
    assert_eq!(
        edges,
        [
            f64::MAX.to_bits(),
            f64::MAX.to_bits(),
            (-f64::MAX).to_bits(),
            f64::MIN_POSITIVE.to_bits() - 1,
            f64::MIN_POSITIVE.to_bits(),
            1,
            0,
            1,
            1 << 63,
        ]
    );
}

const DUPLICATES: &str =
    r#"{"a":0,"\u0061":{"x":false,"x":"\ud83d\udcd8"},"📘":1,"\ud83d\udcd8":2,"text":"\\ud800[{"}"#;
const UTF8: &[u8] = " \r\n{\"é\":\"雪\"}\t".as_bytes();

#[test]
fn admits_complete_values_and_uses_last_decoded_key() {
    assert_eq!(
        decode(DUPLICATES.as_bytes()),
        Ok(json!({"a": {"x": "📘"}, "📘": 2, "text": r"\ud800[{"}))
    );
    assert_eq!(decode(b" \r\nnull\t"), Ok(Value::Null));
    assert_eq!(
        decode_state_record(UTF8, UTF8.len()),
        Ok(json!({"é": "雪"}))
    );
    assert_eq!(decode_state_record(UTF8, UTF8.len() + 1), decode(UTF8));
    assert!(decode(&nested(MAX_STATE_NESTING)).is_ok());
    assert_eq!(
        float_bits(&decode(&long_decimal(MAX_DECIMAL_BYTES)).unwrap()),
        ONE
    );
}

fn nested(depth: usize) -> Vec<u8> {
    (0..depth)
        .fold("0".to_owned(), |value, level| {
            if level % 2 == 0 {
                format!("[{value}]")
            } else {
                format!(r#"{{"child":{value}}}"#)
            }
        })
        .into_bytes()
}

fn long_decimal(len: usize) -> Vec<u8> {
    let zeros = len - "0.1e+00000".len();
    format!("0.{}1e+{:05}", "0".repeat(zeros), zeros + 1).into_bytes()
}

struct Refusal {
    bytes: Vec<u8>,
    max_bytes: usize,
    error: DecodeError,
    python_accepts: bool,
}

fn refusals() -> Vec<Refusal> {
    use DecodeError::*;

    let mut cases: Vec<_> = [
        (b"" as &[u8], MalformedJson, false),
        (b" \t\r\n", MalformedJson, false),
        (b"null null", MalformedJson, false),
        (b"[1,]", MalformedJson, false),
        (b"01", MalformedJson, false),
        (b"1.", MalformedJson, false),
        (b"1e+", MalformedJson, false),
        (br#"{"x":1,"x":"\u00x0"}"#, MalformedJson, false),
        (br#"{"x":1,"x":"\x"}"#, MalformedJson, false),
        (br#"{"\ud800":[1,]}"#, MalformedJson, false),
        (b"{\"schema\":1", MalformedJson, false),
        (b"\"\n\"", MalformedJson, false),
        (b"\xef\xbb\xbf{}", MalformedJson, false),
        (b"{\"x\":\"\xff\"}", InvalidUtf8, false),
        (b"\"\xed\xa0\x80\"", InvalidUtf8, false),
        (br#"{"key":"\ud800"}"#, LoneSurrogate, true),
        (br#"{"\udc00":0}"#, LoneSurrogate, true),
        (br#"{"key":"\ud800\u0041","key":0}"#, LoneSurrogate, true),
        (b"-9223372036854775809", IntegerOutOfRange, true),
        (b"18446744073709551616", IntegerOutOfRange, true),
        (
            br#"{"overwritten":18446744073709551616,"overwritten":0}"#,
            IntegerOutOfRange,
            true,
        ),
        (b"1.7976931348623159e308", NonFiniteFloat, true),
        (b"-1e99999", NonFiniteFloat, true),
        (b"NaN", MalformedJson, true),
        (b"Infinity", MalformedJson, true),
        (b"-Infinity", MalformedJson, true),
    ]
    .into_iter()
    .map(|(bytes, error, python_accepts)| Refusal {
        bytes: bytes.to_vec(),
        max_bytes: bytes.len(),
        error,
        python_accepts,
    })
    .collect();
    cases.extend([
        Refusal {
            bytes: UTF8.to_vec(),
            max_bytes: UTF8.len() - 1,
            error: TooLarge,
            python_accepts: true,
        },
        Refusal {
            bytes: nested(MAX_STATE_NESTING + 1),
            max_bytes: 1024,
            error: NestingLimit,
            python_accepts: true,
        },
        Refusal {
            bytes: [
                br#"{"x":"#.as_slice(),
                &nested(MAX_STATE_NESTING),
                br#","x":0}"#,
            ]
            .concat(),
            max_bytes: 1024,
            error: NestingLimit,
            python_accepts: true,
        },
        Refusal {
            bytes: long_decimal(MAX_DECIMAL_BYTES + 1),
            max_bytes: MAX_DECIMAL_BYTES + 1,
            error: DecimalTooLong,
            python_accepts: true,
        },
    ]);
    cases
}

#[test]
fn refuses_invalid_bytes_and_unsupported_values() {
    for (index, case) in refusals().into_iter().enumerate() {
        assert_eq!(
            decode_state_record(&case.bytes, case.max_bytes),
            Err(case.error),
            "refusal case {index}"
        );
    }
    assert_eq!(decode_state_record(b"\xff", 0), Err(DecodeError::TooLarge));
}

fn exact(value: Value) -> Value {
    match value {
        Value::Number(number) if number.is_f64() => {
            json!(["float", number.as_f64().unwrap().to_bits()])
        }
        Value::Array(items) => json!(["array", items.into_iter().map(exact).collect::<Vec<_>>()]),
        Value::Object(fields) => {
            let fields: Map<_, _> = fields
                .into_iter()
                .map(|(key, value)| (key, exact(value)))
                .collect();
            json!(["object", fields])
        }
        other => other,
    }
}

fn selection_case(current: &[u8], pending: &[u8], manifest: bool) -> Value {
    let read = |bytes| match decode(bytes) {
        Ok(value) => Some(value),
        Err(DecodeError::MalformedJson | DecodeError::InvalidUtf8) => None,
        Err(error) => panic!("fixture falls outside the released selection comparison: {error:?}"),
    };
    let active = read(current);
    let building = read(pending);
    let selection = observe(active.as_ref(), building.as_ref(), manifest);
    json!({
        "current": current, "pending": pending, "manifest": manifest,
        "decoded": [active.map(exact), building.map(exact)], "selection": exact(selection)
    })
}

#[test]
#[ignore = "requires CPython 3.14.4 and the pinned OAH_WIKI_ACTIVE_GENERATION_ORACLE checkout"]
fn raw_bytes_match_pinned_python() {
    let checkout =
        std::env::var_os("OAH_WIKI_ACTIVE_GENERATION_ORACLE").expect("set the oracle checkout");
    let decoded: Vec<_> = [
        NESTED.as_bytes().to_vec(),
        DUPLICATES.as_bytes().to_vec(),
        UTF8.to_vec(),
        nested(MAX_STATE_NESTING - 1),
        nested(MAX_STATE_NESTING),
        long_decimal(MAX_DECIMAL_BYTES),
        b" \ttrue\r\n".to_vec(),
        b"null".to_vec(),
    ]
    .into_iter()
    .map(|bytes| json!({"bytes": bytes, "decoded": exact(decode(&bytes).unwrap())}))
    .collect();
    let refused: Vec<_> = refusals()
        .into_iter()
        .map(|case| {
            let error = decode_state_record(&case.bytes, case.max_bytes).unwrap_err();
            assert_eq!(error, case.error);
            json!({
                "bytes": case.bytes, "error": format!("{error:?}"), "python_accepts": case.python_accepts,
            })
        })
        .collect();

    let around_one = R1_SCHEMAS
        .map(|(schema, _)| schema)
        .into_iter()
        .chain([
            "1",
            "true",
            "1e0",
            "1.00000000000000000001",
            "0.99999999999999999",
            "0.999999999999999944488848768742172978818416595458984374",
            "0.999999999999999944488848768742172978818416595458984375",
            "0.999999999999999944488848768742172978818416595458984376",
            "1.00000000000000011102230246251565404236316680908203124",
            "1.00000000000000011102230246251565404236316680908203125",
            "1.00000000000000011102230246251565404236316680908203126",
        ])
        .map(str::to_owned)
        .chain((0..=200).flat_map(|offset| {
            [
                format!("0.999999999999999{:03}", 999 - offset),
                format!("1.000000000000000{offset:03}"),
            ]
        }));
    let mut selections: Vec<_> = around_one
        .map(|schema| {
            selection_case(
                current(&schema).as_bytes(),
                pending(&schema, "g-Build").as_bytes(),
                true,
            )
        })
        .collect();
    selections.extend([
        selection_case(
            format!(r#"{{"schema":0,"\u0073chema":1.00000000000000011,"generation":"{GENERATION}","model":{NESTED},"manifest_digest":""}}"#).as_bytes(),
            format!(r#"{{"schema":1,"generation":"g-Build","fingerprint":"","error":{NESTED}}}"#).as_bytes(),
            true,
        ),
        selection_case(current("1").as_bytes(), pending("1.0", GENERATION).as_bytes(), true),
        selection_case(current("1").as_bytes(), pending("1.0", GENERATION).as_bytes(), false),
        selection_case(b"{\"schema\":", pending("1", GENERATION).as_bytes(), true),
        selection_case(current("1").as_bytes(), b"\"\xff\"", true),
    ]);

    let mut python = Command::new("python3.14")
        .args(["-I", "-S", "-B", "-c", ORACLE])
        .arg(checkout)
        .env_clear()
        .env(
            "PATH",
            std::env::var_os("PATH").expect("python3.14 on PATH"),
        )
        .stdin(Stdio::piped())
        .spawn()
        .expect("start the pinned Python replay");
    let input = json!({"decoded": decoded, "refused": refused, "selections": selections});
    let written = python
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&input).unwrap());
    let status = python.wait().unwrap();
    assert!(
        status.success(),
        "wiki state decode replay exited with {status}"
    );
    written.unwrap();
}

const ORACLE: &str = r#"
from __future__ import annotations

import ast
import json
import re
import struct
import subprocess
import sys
from types import SimpleNamespace

release = 'a02ace8a61a86562eced2d32a093739584f47150'

def git(*args):
    return subprocess.check_output(
        ['git', '--no-replace-objects', '--no-optional-locks', '-C', sys.argv[1], *args]
    )

def definition(node):
    if isinstance(node, (ast.FunctionDef, ast.ClassDef)):
        return node.name
    if isinstance(node, ast.Assign) and len(node.targets) == 1 and isinstance(node.targets[0], ast.Name):
        return node.targets[0].id

def released(path, names, namespace):
    tree = ast.parse(git('show', f'{release}:{path}'), path)
    nodes = [node for node in tree.body if definition(node) in names]
    assert {definition(node) for node in nodes} == names
    exec(compile(ast.Module(body=nodes, type_ignores=[]), path, 'exec'), namespace)
    return namespace

assert (sys.implementation.name, sys.version_info[:3]) == ('cpython', (3, 14, 4))
assert git('rev-parse', 'HEAD').decode().strip() == release
atomic = released(
    'src/oah/atomic.py', {'read_json', 'StateCorrupt', 'StorageError', 'RETRY_SECONDS'},
    {'json': json, 'pathlib': SimpleNamespace(Path=lambda path: path),
     '_retry_permission': lambda read, timeout: read()},
)
state = released(
    'src/oah/project_tools_wiki_index.py',
    {'SCHEMA', '_GENERATION', '_load_state', '_record', '_generation_name', '_view',
     '_stored_exclude', '_ACTIVE_KEYS', '_PENDING_KEYS'},
    {'re': re, 'read_json': atomic['read_json'], 'StateCorrupt': atomic['StateCorrupt']},
)

def forbid_state_io(event, _):
    if event in ('open', 'subprocess.Popen', 'os.system') or event.startswith('socket.'):
        raise AssertionError(f'unexpected I/O during replay: {event}')

sys.addaudithook(forbid_state_io)

class FixturePath:
    def __init__(self, files, manifest=False, calls=None, parts=()):
        self.files, self.manifest, self.calls, self.parts = files, manifest, calls, parts

    def __truediv__(self, part):
        return FixturePath(self.files, self.manifest, self.calls, (*self.parts, part))

    def read_bytes(self):
        [name] = self.parts
        return bytes(self.files[name])

    def is_file(self):
        parent, generation, leaf = self.parts
        assert (parent, leaf) == ('generations', 'manifest.json')
        self.calls.append(generation)
        return self.manifest

def read(bytes_):
    return atomic['read_json'](FixturePath({'current.json': bytes_}) / 'current.json', None)

def exact(value):
    if type(value) is float:
        return ['float', int.from_bytes(struct.pack('>d', value), 'big')]
    if isinstance(value, list):
        return ['array', [exact(item) for item in value]]
    if isinstance(value, dict):
        return ['object', {key: exact(item) for key, item in value.items()}]
    return value

def compare(rust, python, area, index):
    assert json.dumps(rust, sort_keys=True) == json.dumps(exact(python), sort_keys=True), (
        area, index, rust, exact(python)
    )

suite = json.load(sys.stdin)
for index, case in enumerate(suite['decoded']):
    compare(case['decoded'], read(case['bytes']), 'decoded', index)
for index, case in enumerate(suite['refused']):
    try:
        read(case['bytes'])
    except atomic['StateCorrupt'] as error:
        kind = 'InvalidUtf8' if isinstance(error.__context__, UnicodeDecodeError) else 'MalformedJson'
        assert not case['python_accepts'] and case['error'] == kind, (index, kind, case['error'])
    else:
        assert case['python_accepts'], (index, case['error'])
for index, case in enumerate(suite['selections']):
    calls = []
    root = FixturePath({'current.json': case['current'], 'pending.json': case['pending']},
                       case['manifest'], calls)
    for offset, name in enumerate(('current.json', 'pending.json')):
        compare(case['decoded'][offset], state['_record'](root / name), name, index)
    active, pending = state['_load_state'](root)
    view = state['_view']
    compare(case['selection'], {'active': view(active, state['_ACTIVE_KEYS']),
                                'pending': view(pending, state['_PENDING_KEYS']),
                                'calls': calls}, 'selection', index)
print(f"{len(suite['decoded'])} decoded values, {len(suite['refused'])} refusals, "
      f"and {len(suite['selections'])} selections matched their CPython expectations")
"#;
