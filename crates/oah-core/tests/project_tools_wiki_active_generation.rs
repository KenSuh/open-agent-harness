use std::{
    io::Write,
    process::{Command, Stdio},
};

use serde::Serialize;
use serde_json::{Value, json};

#[path = "../src/project_tools/wiki_active_generation.rs"]
mod wiki_active_generation;

use wiki_active_generation::select_records;

const ACTIVE: &str = "g-Current_1";
const PENDING: &str = "g-current_1";

#[derive(Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
enum Input {
    Absent,
    Corrupt,
    Unreadable,
    Decoded(Value),
}

use Input::{Absent, Corrupt, Decoded, Unreadable};

impl Input {
    fn decoded(&self) -> Option<&Value> {
        match self {
            Self::Decoded(value) => Some(value),
            Self::Absent | Self::Corrupt | Self::Unreadable => None,
        }
    }
}

#[derive(Serialize)]
struct Fixture {
    label: String,
    current: Input,
    pending: Input,
    manifest_present: bool,
}

fn fixture(
    label: impl Into<String>,
    current: Input,
    pending: Input,
    manifest_present: bool,
) -> Fixture {
    Fixture {
        label: label.into(),
        current,
        pending,
        manifest_present,
    }
}

fn current(generation: &str) -> Value {
    json!({"schema": 1, "generation": generation, "model": {}, "manifest_digest": ""})
}

fn pending(generation: &str) -> Value {
    json!({"schema": 1, "generation": generation, "fingerprint": ""})
}

fn observe(fixture: &Fixture) -> Value {
    let mut calls = Vec::new();
    let selected = select_records(
        fixture.current.decoded(),
        fixture.pending.decoded(),
        |generation| {
            calls.push(generation.to_owned());
            fixture.manifest_present
        },
    );
    json!({"active": selected.active_view(), "pending": selected.pending_view(), "calls": calls})
}

fn minimal_views(active: Option<&str>, pending: Option<&str>, call: Option<&str>) -> Value {
    let active = active.map(|generation| {
        json!({"generation": generation, "commit": null, "wiki_dir": null, "exclude": [],
               "manifest_digest": "", "files": null, "bytes": null, "pages": null,
               "chunks": null, "unindexed": null, "model": {}, "ollama_url": null,
               "tool": null, "built_at": null})
    });
    let pending = pending.map(|generation| {
        json!({"generation": generation, "commit": null, "wiki_dir": null, "exclude": [],
               "manifest_digest": null, "files": null, "phase": null, "done": null,
               "started_at": null, "updated_at": null, "attempts": null, "error": null})
    });
    let calls: Vec<_> = call.into_iter().collect();
    json!({"active": active, "pending": pending, "calls": calls})
}

fn availability_cases() -> impl Iterator<Item = (Fixture, Value)> {
    let a = || Decoded(current(ACTIVE));
    let p = || Decoded(pending(PENDING));
    let same = || Decoded(pending(ACTIVE));
    [
        (
            fixture("missing records", Absent, Absent, false),
            None,
            None,
            None,
        ),
        (
            fixture("active only", a(), Absent, true),
            Some(ACTIVE),
            None,
            Some(ACTIVE),
        ),
        (
            fixture("pending only", Absent, p(), true),
            None,
            Some(PENDING),
            None,
        ),
        (
            fixture("corrupt current", Corrupt, same(), true),
            None,
            Some(ACTIVE),
            None,
        ),
        (
            fixture("corrupt pending", a(), Corrupt, true),
            Some(ACTIVE),
            None,
            Some(ACTIVE),
        ),
        (
            fixture("unreadable records", Unreadable, Unreadable, true),
            None,
            None,
            None,
        ),
        (
            fixture("stale same generation pending", a(), same(), true),
            Some(ACTIVE),
            None,
            Some(ACTIVE),
        ),
        (
            fixture("case distinct generations", a(), p(), true),
            Some(ACTIVE),
            Some(PENDING),
            Some(ACTIVE),
        ),
        (
            fixture("missing active manifest", a(), same(), false),
            None,
            Some(ACTIVE),
            Some(ACTIVE),
        ),
    ]
    .into_iter()
    .map(|(case, active, pending, call)| (case, minimal_views(active, pending, call)))
}

fn schema_cases() -> impl Iterator<Item = (Fixture, Value)> {
    [
        ("integer one", json!(1), true),
        ("float one", json!(1.0), true),
        ("boolean true", json!(true), true),
        ("boolean false", json!(false), false),
        ("integer zero", json!(0), false),
        ("integer minus one", json!(-1), false),
        ("wide integer", json!(u64::MAX), false),
        (
            "float below one",
            json!(f64::from_bits(1_f64.to_bits() - 1)),
            false,
        ),
        (
            "float above one",
            json!(f64::from_bits(1_f64.to_bits() + 1)),
            false,
        ),
        ("string one", json!("1"), false),
        ("array with one", json!([1]), false),
        ("object with one", json!({"value": 1}), false),
        ("null schema", Value::Null, false),
    ]
    .into_iter()
    .map(|(label, schema, valid)| {
        let mut current = current(ACTIVE);
        let mut pending = pending(PENDING);
        current["schema"] = schema.clone();
        pending["schema"] = schema;
        (
            fixture(label, Decoded(current), Decoded(pending), true),
            minimal_views(
                valid.then_some(ACTIVE),
                valid.then_some(PENDING),
                valid.then_some(ACTIVE),
            ),
        )
    })
}

fn invalid_shape_cases() -> impl Iterator<Item = (Fixture, Value)> {
    [
        ("non-object", json!([current(ACTIVE)]), Value::Null),
        (
            "missing schema",
            json!({"generation": ACTIVE, "model": {}, "manifest_digest": ""}),
            json!({"generation": PENDING, "fingerprint": ""}),
        ),
        (
            "missing generation",
            json!({"schema": 1, "model": {}, "manifest_digest": ""}),
            json!({"schema": 1, "fingerprint": ""}),
        ),
        (
            "non-string generation",
            json!({"schema": 1, "generation": [ACTIVE], "model": {}, "manifest_digest": ""}),
            json!({"schema": 1, "generation": [PENDING], "fingerprint": ""}),
        ),
        (
            "missing required field",
            json!({"schema": 1, "generation": ACTIVE, "manifest_digest": ""}),
            json!({"schema": 1, "generation": PENDING}),
        ),
        (
            "wrong required type",
            json!({"schema": 1, "generation": ACTIVE, "model": [], "manifest_digest": ""}),
            json!({"schema": 1, "generation": PENDING, "fingerprint": 42}),
        ),
    ]
    .into_iter()
    .flat_map(|(label, active_record, pending_record)| {
        [
            (
                fixture(
                    format!("current: {label}"),
                    Decoded(active_record),
                    Decoded(pending(ACTIVE)),
                    true,
                ),
                minimal_views(None, Some(ACTIVE), None),
            ),
            (
                fixture(
                    format!("pending: {label}"),
                    Decoded(current(ACTIVE)),
                    Decoded(pending_record),
                    true,
                ),
                minimal_views(Some(ACTIVE), None, Some(ACTIVE)),
            ),
        ]
    })
    .chain([None, Some(Value::Null), Some(json!(123))].map(|digest| {
        let mut record = current(ACTIVE);
        record.as_object_mut().unwrap().remove("manifest_digest");
        if let Some(digest) = digest {
            record["manifest_digest"] = digest;
        }
        (
            fixture(
                format!("invalid digest: {record}"),
                Decoded(record),
                Absent,
                true,
            ),
            minimal_views(None, None, None),
        )
    }))
}

fn generation_cases() -> impl Iterator<Item = (Fixture, Value)> {
    [
        ("underscore minimum", "g-_".into(), true),
        ("mixed ASCII", "g-Az_09".into(), true),
        ("40 character suffix", format!("g-{}", "A".repeat(40)), true),
        ("empty suffix", "g-".into(), false),
        (
            "41 character suffix",
            format!("g-{}", "A".repeat(41)),
            false,
        ),
        ("wrong prefix", "G-z9".into(), false),
        ("embedded prefix", "xxg-A".into(), false),
        ("dot", "g-A.md".into(), false),
        ("slash", "g-A/B".into(), false),
        ("backslash", "g-A\\B".into(), false),
        ("trailing newline", "g-A\n".into(), false),
        ("nul", "g-A\0".into(), false),
        ("hyphen", "g-A-B".into(), false),
        ("accented Latin", "g-é".into(), false),
        ("fullwidth ASCII lookalike", "g-Ａ".into(), false),
        ("Unicode line separator", "g-A\u{2028}".into(), false),
        ("astral scalar", "g-📘".into(), false),
    ]
    .into_iter()
    .map(|(label, generation, valid): (_, String, _)| {
        let case = fixture(
            label,
            Decoded(current(&generation)),
            Decoded(pending(&generation)),
            false,
        );
        let accepted = valid.then_some(generation.as_str());
        (case, minimal_views(None, accepted, accepted))
    })
}

fn selection_cases() -> impl Iterator<Item = (Fixture, Value)> {
    availability_cases()
        .chain(schema_cases())
        .chain(invalid_shape_cases())
        .chain(generation_cases())
}

fn projection_cases() -> impl Iterator<Item = (Fixture, Value)> {
    let active_view = json!({
        "generation": ACTIVE, "commit": "fixture-commit", "wiki_dir": "notes/테스트",
        "exclude": ["drafts/**", "", "drafts/**", "보관/**"], "manifest_digest": "opaque digest",
        "files": 3, "bytes": u64::MAX, "pages": 2, "chunks": 5, "unindexed": ["fragments"],
        "model": {"resolved": null, "dimensions": false, "extra": -0.0},
        "ollama_url": "fixture-url", "tool": {"command": ["fixture-tool"]}, "built_at": "fixture-time"
    });
    let pending_view = json!({
        "generation": PENDING, "commit": "pending-commit", "wiki_dir": "notes/테스트",
        "exclude": vec!["α".repeat(513); 101], "manifest_digest": ["stored", null], "files": 4,
        "phase": "embed", "done": ["mirror", "brain"], "started_at": "earlier", "updated_at": "later",
        "attempts": 2.0, "error": {"code": "fixture", "detail": [false, i64::MIN]}
    });
    let mut active_record = active_view.clone();
    active_record["schema"] = json!(true);
    active_record["fingerprint"] = json!("private");
    active_record["rule"] = json!("private");
    active_record["exclude"] = json!([
        "drafts/**",
        null,
        {},
        "",
        3,
        "drafts/**",
        ["nested"],
        "보관/**",
        false
    ]);
    let mut pending_record = pending_view.clone();
    pending_record["schema"] = json!(1.0);
    pending_record["fingerprint"] = json!("fixture");
    pending_record["model"] = json!({"private": true});

    std::iter::once((
        fixture(
            "full projections",
            Decoded(active_record),
            Decoded(pending_record),
            true,
        ),
        json!({"active": active_view, "pending": pending_view, "calls": [ACTIVE]}),
    ))
    .chain(
        [
            Value::Null,
            json!("drafts/**"),
            json!({"glob": "drafts/**"}),
            json!(true),
            json!([]),
        ]
        .map(|exclude| {
            let mut current = current(ACTIVE);
            let mut pending = pending(PENDING);
            let label = format!("empty exclusion view: {exclude}");
            current["exclude"] = exclude.clone();
            current["built_at"] = Value::Null;
            pending["exclude"] = exclude;
            pending["error"] = Value::Null;
            (
                fixture(label, Decoded(current), Decoded(pending), true),
                minimal_views(Some(ACTIVE), Some(PENDING), Some(ACTIVE)),
            )
        }),
    )
}

#[test]
fn selects_records_and_traces_manifest_calls() {
    for (case, expected) in selection_cases() {
        assert_eq!(observe(&case), expected, "{}", case.label);
    }
}

#[test]
fn projects_status_fields_and_exclusion_lists() {
    for (case, expected) in projection_cases() {
        assert_eq!(observe(&case), expected, "{}", case.label);
    }
}

#[test]
fn exposes_the_selected_records_for_later_verification() {
    let mut current = current(ACTIVE);
    current["manifest_digest"] = json!("opaque digest");
    current["rule"] = json!("fixture rule");
    let mut pending = pending(PENDING);
    pending["fingerprint"] = json!("fixture fingerprint");
    let selection = select_records(Some(&current), Some(&pending), |_| true);
    assert_eq!(selection.active, current.as_object());
    assert_eq!(selection.pending, pending.as_object());
}

#[test]
#[ignore = "requires CPython 3.14.4 and the pinned OAH_WIKI_ACTIVE_GENERATION_ORACLE checkout"]
fn views_and_manifest_calls_match_pinned_python() {
    let checkout =
        std::env::var_os("OAH_WIKI_ACTIVE_GENERATION_ORACLE").expect("set the oracle checkout");
    let generated = (0..=127_u8)
        .map(|byte| format!("g-A{}_", char::from(byte)))
        .chain((0..=42).map(|len| format!("g-{}", "_".repeat(len))))
        .enumerate()
        .map(|(index, generation)| {
            fixture(
                format!("generated name {index}"),
                Decoded(current(&generation)),
                Decoded(pending(&generation)),
                false,
            )
        });
    let cases: Vec<_> = selection_cases()
        .chain(projection_cases())
        .map(|(case, _)| case)
        .chain(generated)
        .map(|case| {
            let observation = observe(&case);
            (case, observation)
        })
        .collect();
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
    let input = python
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&cases).unwrap());
    let status = python.wait().unwrap();
    assert!(status.success(), "wiki state replay exited with {status}");
    input.unwrap();
}

const ORACLE: &str = r#"
from __future__ import annotations

import ast
import json
import re
import subprocess
import sys

release = 'a02ace8a61a86562eced2d32a093739584f47150'
source = 'src/oah/project_tools_wiki_index.py'

def git(*args):
    return subprocess.check_output(
        ['git', '--no-replace-objects', '--no-optional-locks', '-C', sys.argv[1], *args]
    )

def definition(node):
    if isinstance(node, ast.FunctionDef):
        return node.name
    if isinstance(node, ast.Assign) and len(node.targets) == 1 and isinstance(node.targets[0], ast.Name):
        return node.targets[0].id

class StateCorrupt(Exception):
    pass

assert (sys.implementation.name, sys.version_info[:3]) == ('cpython', (3, 14, 4))
assert git('rev-parse', 'HEAD').decode().strip() == release
names = {'SCHEMA', '_GENERATION', '_load_state', '_record', '_generation_name', '_view',
         '_stored_exclude', '_ACTIVE_KEYS', '_PENDING_KEYS'}
tree = ast.parse(git('show', f'{release}:{source}'), source)
nodes = [node for node in tree.body if definition(node) in names]
assert {definition(node) for node in nodes} == names
released = {'re': re, 'StateCorrupt': StateCorrupt}
exec(compile(ast.Module(body=nodes, type_ignores=[]), source, 'exec'), released)

def forbid_state_io(event, _):
    if event in ('open', 'subprocess.Popen', 'os.system') or event.startswith('socket.'):
        raise AssertionError(f'unexpected I/O during replay: {event}')

sys.addaudithook(forbid_state_io)

def observe(case):
    calls = []

    class SyntheticPath:
        def __init__(self, parts=()):
            self.parts = parts

        def __truediv__(self, part):
            return SyntheticPath((*self.parts, part))

        def is_file(self):
            parent, generation, leaf = self.parts
            assert (parent, leaf) == ('generations', 'manifest.json')
            calls.append(generation)
            return case['manifest_present']

    def read_json(path, default):
        [filename] = path.parts
        entry = case[{'current.json': 'current', 'pending.json': 'pending'}[filename]]
        match entry['kind']:
            case 'absent':
                return default
            case 'corrupt':
                raise StateCorrupt('synthetic damage')
            case 'unreadable':
                raise OSError('synthetic read failure')
            case 'decoded':
                return entry['value']
        raise AssertionError(entry)

    released['read_json'] = read_json
    active, pending = released['_load_state'](SyntheticPath())
    view = released['_view']
    return {'active': view(active, released['_ACTIVE_KEYS']),
            'pending': view(pending, released['_PENDING_KEYS']), 'calls': calls}

def canonical(value):
    return json.dumps(value, sort_keys=True, allow_nan=False)

cases = json.load(sys.stdin)
for case, rust in cases:
    expected = observe(case)
    assert canonical(expected) == canonical(rust), (case['label'], expected, rust)
print(f'{len(cases)} wiki state fixtures matched both views and the manifest call trace')
"#;
