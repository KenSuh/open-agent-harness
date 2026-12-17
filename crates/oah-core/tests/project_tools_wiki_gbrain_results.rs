use std::{
    cell::RefCell,
    io::Write,
    process::{Command, Stdio},
};

use serde::Serialize;
use serde_json::{Value, json};

#[path = "../src/project_tools/wiki_gbrain_results.rs"]
mod wiki_gbrain_results;
use wiki_gbrain_results::{CheckedManifest, GbrainResultError};

const DIGEST: &str = "3a0d97578153f29a68d8ace42f4096c45fef95044bd49950651fd2d483a7f36e";
const STATE: &str = "OAH_WIKI_INDEX_STATE";
const TOOL_FAILED: &str = "OAH_WIKI_INDEX_TOOL_FAILED";

#[derive(Serialize)]
struct Fixture {
    label: &'static str,
    manifest: Value,
    active_digest: &'static str,
    wiki_dir: &'static str,
    excluded: &'static [&'static str],
    stdout: String,
    stderr: String,
}

fn manifest(mut entries: Value) -> Value {
    if let Some(entries) = entries.as_array_mut() {
        for entry in entries.iter_mut().filter_map(Value::as_object_mut) {
            entry.insert(
                "oid".into(),
                json!("ee8c1ee49b4799bbd170233915a897c19e3b55e1"),
            );
        }
    }
    json!({"entries": entries, "digest": DIGEST, "source": {"object_format": "sha1"}})
}

impl Fixture {
    fn new(label: &'static str, stdout: impl Into<String>) -> Self {
        Self {
            label,
            manifest: manifest(json!([])),
            active_digest: DIGEST,
            wiki_dir: "docs/wiki",
            excluded: &[],
            stdout: stdout.into(),
            stderr: String::new(),
        }
    }
}

fn observe(fixture: &Fixture) -> Value {
    let checked = match CheckedManifest::check(&fixture.manifest, fixture.active_digest) {
        Ok(checked) => checked,
        Err(error) => return refusal(error.code(), false),
    };
    let exclusion_checks = RefCell::new(Vec::new());
    match checked.resolve(&fixture.stdout, &fixture.stderr, fixture.wiki_dir, |path| {
        exclusion_checks.borrow_mut().push(path.to_owned());
        fixture.excluded.contains(&path)
    }) {
        Ok(result) => accepted(
            json!(
                result
                    .rows
                    .iter()
                    .map(|r| (r.row_index, r.id, r.path))
                    .collect::<Vec<_>>()
            ),
            result.dropped,
            json!(result.degraded),
            json!(exclusion_checks.into_inner()),
        ),
        Err(error) => {
            assert!(exclusion_checks.into_inner().is_empty());
            refusal(error.code(), true)
        }
    }
}

fn accepted(rows: Value, dropped: usize, degraded: Value, exclusion_checks: Value) -> Value {
    json!({"queried": true, "rows": rows, "dropped": dropped,
        "degraded": degraded, "exclusion_checks": exclusion_checks})
}

fn refusal(code: &str, queried: bool) -> Value {
    json!({"code": code, "queried": queried})
}

fn refusal_cases() -> Vec<(Fixture, Value)> {
    let mut fixtures = Vec::new();
    for (label, record) in [
        ("missing record", Value::Null),
        ("array record", json!([DIGEST, []])),
        ("scalar record", json!(DIGEST)),
        ("missing entries", json!({"digest": DIGEST})),
        ("null entries", manifest(Value::Null)),
        (
            "object entries",
            manifest(json!({"note": "docs/wiki/note.md"})),
        ),
        ("missing digest", json!({"entries": []})),
        ("null digest", json!({"entries": [], "digest": null})),
        ("non-string digest", json!({"entries": [], "digest": 17})),
        ("wrong digest", json!({"entries": [], "digest": "other"})),
        (
            "digest case",
            json!({"entries": [], "digest": DIGEST.to_uppercase()}),
        ),
        (
            "digest prefix",
            json!({"entries": [], "digest": format!("sha256:{DIGEST}")}),
        ),
        (
            "digest spaces",
            json!({"entries": [], "digest": format!("{DIGEST} ")}),
        ),
    ] {
        let mut fixture = Fixture::new(label, "{bad json");
        fixture.manifest = record;
        fixtures.push((fixture, refusal(STATE, false)));
    }
    let mut fixture = Fixture::new("different active digest with valid response", "[]");
    fixture.active_digest = "f9e4366efdd3bbde8c82d6d84ea9501228abb86620a91695cf9e3f6006008e0c";
    fixtures.push((fixture, refusal(STATE, false)));

    for (label, stdout) in [
        ("invalid JSON", "{bad json"),
        ("no JSON", ""),
        ("null response", "null"),
        ("boolean response", "true"),
        ("string response", r#""results""#),
        ("number response", "7"),
        ("missing results", r#"{"degraded":["ignored"]}"#),
        ("null results", r#"{"results":null}"#),
        ("object results", r#"{"results":{"slug":"note"}}"#),
        ("string results", r#"{"results":"[]"}"#),
        ("boolean results", r#"{"results":false}"#),
    ] {
        let mut fixture = Fixture::new(label, stdout);
        fixture.stderr = "[gbrain degraded: transport warning]".into();
        fixtures.push((fixture, refusal(TOOL_FAILED, true)));
    }
    fixtures
}

fn identity_cases() -> Vec<(Fixture, Value)> {
    let mut fixtures = Vec::new();
    let record = manifest(json!([
        null,
        ["same", "not an entry"],
        {"id": "same", "path": "docs/wiki/old.md"},
        {"id": "stale", "path": "docs/wiki-old/note.md"},
        {"id": "excluded", "path": "docs/wiki/private/hold.md"},
        {"id": "other-id", "path": "docs/wiki/live.md"},
        {"id": "same", "path": "docs/wiki/live.md"},
        {"id": "same", "path": 6},
        {"id": true, "path": "docs/wiki/boolean.md"},
        {"path": "docs/wiki/no-id.md"},
        {"id": "nested/only", "path": "docs/wiki/literal-slash.md"},
        {"id": "é", "path": "docs/wiki/한글.md"},
        {"id": "folder", "path": "docs/wiki"},
        {"id": "case", "path": "docs/Wiki/case.md"},
        {"id": "different", "path": "new/wiki/selected.md"}
    ]));
    let rows = json!([
        false,
        {"slug": "root/group/same", "chunk_text": "one passage"},
        {"slug": "same/", "title": "docs/wiki/live.md"},
        {"slug": true, "snippet": "docs/wiki/live.md"},
        {"slug": "excluded"},
        {"slug": "stale"},
        {"title": "same", "chunk_text": "one passage"},
        {"slug": "same", "snippet": "another passage"},
        {"slug": "root/group/same", "chunk_text": "one passage"},
        {"slug": "unknown", "path": "docs/wiki/live.md", "content": "same"},
        {"slug": "/other-id"},
        {"slug": "nested/only"},
        {"slug": "é"},
        {"slug": "e\u{0301}"},
        {"slug": "folder"},
        {"slug": "case"},
        {"slug": "different"},
        {"slug": "excluded"},
        {"slug": null},
        [{"slug": "same"}]
    ]);
    let retained = json!([
        [1, "same", "docs/wiki/live.md"],
        [7, "same", "docs/wiki/live.md"],
        [8, "same", "docs/wiki/live.md"],
        [10, "other-id", "docs/wiki/live.md"],
        [12, "é", "docs/wiki/한글.md"]
    ]);
    let checks = json!([
        "live.md",
        "private/hold.md",
        "live.md",
        "live.md",
        "live.md",
        "한글.md",
        "private/hold.md"
    ]);
    for (label, body) in [
        ("bare rows", rows.clone()),
        ("wrapped rows", json!({"results": rows})),
    ] {
        let mut fixture = Fixture::new(label, body.to_string());
        fixture.manifest = record.clone();
        fixture.excluded = &["private/hold.md"];
        fixtures.push((
            fixture,
            accepted(retained.clone(), 15, json!([]), checks.clone()),
        ));
    }
    let mut fixture = Fixture::new("changed wiki directory", rows.to_string());
    fixture.manifest = record;
    fixture.wiki_dir = "new/wiki";
    fixtures.push((
        fixture,
        accepted(
            json!([[16, "different", "new/wiki/selected.md"]]),
            19,
            json!([]),
            json!(["selected.md"]),
        ),
    ));

    let mut fixture = Fixture::new(
        "empty strings keep release string semantics",
        r#"[{"slug":"folder/"},{"slug":""},{"slug":"spaced"}]"#,
    );
    fixture.manifest = manifest(json!([
        {"id": "", "path": "docs/wiki/"},
        {"id": "spaced", "path": "docs/wiki/ note .md"}
    ]));
    fixtures.push((
        fixture,
        accepted(
            json!([
                [0, "", "docs/wiki/"],
                [1, "", "docs/wiki/"],
                [2, "spaced", "docs/wiki/ note .md"]
            ]),
            0,
            json!([]),
            json!(["", "", " note .md"]),
        ),
    ));

    let mut fixture = Fixture::new(
        "duplicate result and slug keys use their final value",
        r#"{"results":null,"results":[{"slug":"bad","slug":"any/known"}]}"#,
    );
    fixture.manifest = manifest(json!([{"id": "known", "path": "docs/wiki/known.md"}]));
    fixtures.push((
        fixture,
        accepted(
            json!([[0, "known", "docs/wiki/known.md"]]),
            0,
            json!([]),
            json!(["known.md"]),
        ),
    ));
    fixtures
}

fn degraded_cases() -> Vec<(Fixture, Value)> {
    let mut fixtures = Vec::new();
    for (label, body) in [
        ("empty bare results", "[]"),
        ("empty wrapped results", r#"{"results":[]}"#),
        (
            "ignore string degraded",
            r#"{"results":[],"degraded":"no"}"#,
        ),
        (
            "ignore object degraded",
            r#"{"results":[],"degraded":{"no":true}}"#,
        ),
        ("ignore null degraded", r#"{"results":[],"degraded":null}"#),
    ] {
        let mut fixture = Fixture::new(label, body);
        fixture.stderr = "noise [gbrain degraded: stderr flag] tail".into();
        fixtures.push((
            fixture,
            accepted(json!([]), 0, json!(["stderr flag"]), json!([])),
        ));
    }

    let maximum = "한".repeat(120);
    let oversize = format!("{maximum}끝");
    let fixture = Fixture {
        stderr: "[gbrain degraded: wire][gbrain degraded: after the eighth]".into(),
        ..Fixture::new(
            "structured flags, char truncation, and JSON first",
            format!(
                r#"{{"results":[],"degraded":["wire","","{oversize}",true,null,["it's", "é\n", false],{{"z":1,"a":2,"z":3}}]}}"#
            ),
        )
    };
    fixtures.push((
        fixture,
        accepted(
            json!([]),
            0,
            json!([
                "wire",
                "",
                maximum,
                "True",
                "None",
                r#"["it's", 'é\n', False]"#,
                "{'z': 3, 'a': 2}",
                "wire"
            ]),
            json!([]),
        ),
    ));

    let fixture = Fixture {
        stderr: "[gbrain degraded: overflow]".into(),
        ..Fixture::new(
            "numeric flags and eight JSON entries before stderr",
            r#"{"results":[],"degraded":["ignored"],"degraded":[1e-5,1e16,-0,-0.0,18446744073709551617,1000000000000000.25,5e-324,0.0001,"ninth"]}"#,
        )
    };
    fixtures.push((
        fixture,
        accepted(
            json!([]),
            0,
            json!([
                "1e-05",
                "1e+16",
                "0",
                "-0.0",
                "18446744073709551617",
                "1000000000000000.2",
                "5e-324",
                "0.0001"
            ]),
            json!([]),
        ),
    ));

    let fixture = Fixture {
        stderr: format!(
            concat!(
                "[gbrain degraded: ] [Gbrain degraded: wrong case] ",
                "[gbrain degraded: line\nbreak] [gbrain degraded: carriage\rreturn] ",
                "[gbrain degraded: {}] [gbrain degraded: {}] ",
                "[gbrain degraded: outer [gbrain degraded: inner]] ",
                "[gbrain degraded: {}[gbrain degraded: recovered] ",
                "[gbrain degraded: repeat][gbrain degraded: repeat] [gbrain degraded: never closed"
            ),
            maximum, oversize, oversize
        ),
        ..Fixture::new("stderr capture limits and regex order", "[]")
    };
    fixtures.push((
        fixture,
        accepted(
            json!([]),
            0,
            json!([
                "carriage\rreturn",
                maximum,
                "outer [gbrain degraded: inner",
                "recovered",
                "repeat",
                "repeat"
            ]),
            json!([]),
        ),
    ));

    let fixture = Fixture {
        stderr: (1..=10)
            .map(|flag| format!("[gbrain degraded: {flag}]"))
            .collect(),
        ..Fixture::new("eight stderr flags", "[]")
    };
    fixtures.push((
        fixture,
        accepted(
            json!([]),
            0,
            json!(["1", "2", "3", "4", "5", "6", "7", "8"]),
            json!([]),
        ),
    ));
    fixtures
}

#[test]
fn fixed_cases_match_the_released_answer() {
    let mut replay = Vec::new();
    for (fixture, expected) in refusal_cases()
        .into_iter()
        .chain(identity_cases())
        .chain(degraded_cases())
    {
        let rust = observe(&fixture);
        assert_eq!(rust, expected, "{}", fixture.label);
        replay.push(json!({"fixture": fixture, "rust": rust}));
    }

    if let Some(checkout) = std::env::var_os("OAH_WIKI_GBRAIN_ORACLE") {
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
            .write_all(&serde_json::to_vec(&replay).unwrap());
        let status = python.wait().unwrap();
        assert!(status.success(), "gbrain replay exited with {status}");
        input.unwrap();
    }
}

#[test]
fn keeps_wire_rows_and_positions_without_reinterpreting_other_fields() {
    let rows = r#"[null, {"slug":"first", "slug": "last", "score": 1e-9, "text": "\u00e9"},
                   {"$serde_json::private::RawValue":"{\"slug\":\"last\"}"},
                   {"slug":"last","$serde_json::private::RawValue":"unrelated"}]"#;
    let manifest = manifest(json!([{"id":"last","path":"docs/wiki/note.md"}]));
    let manifest = CheckedManifest::check(&manifest, DIGEST).unwrap();
    let result = manifest.resolve(rows, "", "docs/wiki", |_| false).unwrap();
    assert_eq!(result.dropped, 2);
    assert_eq!(result.object_format, Some("sha1"));
    assert_eq!(result.rows.len(), 2);
    assert_eq!(result.rows[0].row_index, 1);
    assert_eq!(
        result.rows[0].oid,
        Some("ee8c1ee49b4799bbd170233915a897c19e3b55e1")
    );
    assert_eq!(
        result.rows[0].row_json,
        r#"{"slug":"first", "slug": "last", "score": 1e-9, "text": "\u00e9"}"#
    );
    assert_eq!(result.rows[1].row_index, 3);
    assert_eq!(
        result.rows[1].row_json,
        r#"{"slug":"last","$serde_json::private::RawValue":"unrelated"}"#
    );
}

#[test]
fn strict_response_profile_checks_even_unused_fields() {
    let manifest = manifest(json!([]));
    let manifest = CheckedManifest::check(&manifest, DIGEST).unwrap();
    let deep = format!("[{}0{}]", "[".repeat(140), "]".repeat(140));
    for stdout in [
        "banner\n[]",
        "[]\nlog",
        r#"{"results":[],"extra":NaN}"#,
        r#"{"results":[],"extra":1e999}"#,
        r#"{"results":[],"extra":"\ud800"}"#,
        r#"{"results":[],"extra":{"\ud800":false}}"#,
        r#"{"results":[],"extra":"\x80"}"#,
        &deep,
    ] {
        assert_eq!(
            manifest.resolve(stdout, "", "docs/wiki", |_| panic!("no rows")),
            Err(GbrainResultError::InvalidResponse),
            "{stdout}"
        );
    }
}

const ORACLE: &str = r#"
import inspect
import json
from pathlib import Path
import subprocess
import sys
from types import SimpleNamespace

release = 'a02ace8a61a86562eced2d32a093739584f47150'
source = 'src/oah/project_tools_wiki_index.py'
checkout = Path(sys.argv[1]).resolve()

def git(*args):
    return subprocess.check_output(['git', '--no-optional-locks', '-C', checkout, *args])

assert git('rev-parse', 'HEAD').decode().strip() == release, checkout
assert not git('status', '--porcelain', '--untracked-files=all', '--ignored=matching', '--', 'src')
assert (checkout / source).read_bytes() == git('show', f'{release}:{source}')
assert (sys.implementation.name, sys.version_info[:2]) == ('cpython', (3, 14))

def deny_external_operations(event, _):
    if event.startswith('socket.') or event in ('subprocess.Popen', 'os.system'):
        raise AssertionError(f'unexpected external operation: {event}')

sys.addaudithook(deny_external_operations)
sys.path.insert(0, str(checkout / 'src'))
from oah import project_tools_wiki_index as sidecar
assert Path(sidecar.__file__).resolve() == checkout / source

answer = sidecar._answer
lines, first_line = inspect.getsourcelines(answer)
row_line = next(i for i, line in enumerate(lines, first_line) if line.lstrip().startswith('slug = row.get('))
admitted_line = next(i for i, line in enumerate(lines, first_line) if line.strip() == 'if path not in notes:')

def observe(fixture):
    events, rows, checks, reads = [], [], [], []
    row_index = -1
    manifest_token = object()

    class Mirror:
        def __truediv__(self, name):
            reads.append(name)
            return self

        def read_bytes(self):
            return b'fixture\n'

    def record(path):
        assert path is manifest_token and not events, events
        events.append('record')
        return fixture['manifest']

    def tool_response(*_):
        assert events == ['record'], events
        events.append('query')
        return SimpleNamespace(stdout=fixture['stdout'], stderr=fixture['stderr'])

    def is_excluded(parts, excluded):
        relative = '/'.join(parts)
        checks.append(relative)
        return relative in excluded

    def trace(frame, event, _):
        nonlocal row_index
        if frame.f_code is not answer.__code__:
            return None
        if event == 'line' and frame.f_lineno == row_line:
            row_index += 1
        if event == 'line' and frame.f_lineno == admitted_line:
            local = frame.f_locals
            rows.append([row_index, local['entry']['id'], local['path']])
        return trace

    sidecar._record = record
    sidecar._tool_ok = tool_response
    sidecar._excluded = is_excluded
    sidecar._find_passage = lambda *_: (0, 1)
    sidecar._best_line = lambda *_: 0
    sidecar._title = lambda *_: ''
    sidecar._snippet = lambda *_: ''
    sidecar._same_in_worktree = lambda *_: False
    gen = SimpleNamespace(manifest=manifest_token, mirror=Mirror())
    run = SimpleNamespace(gen=gen, timeouts=sidecar.Timeouts())
    selection = sidecar.Selection(fixture['wiki_dir'], tuple(fixture['excluded']))
    sys.settrace(trace)
    try:
        result = answer(None, run, {'manifest_digest': fixture['active_digest']}, selection,
                        'fixture query', 1, sidecar.Limits())
    except sidecar.Refusal as error:
        assert events in (['record'], ['record', 'query']) and not checks and not rows and not reads
        return {'code': error.code, 'queried': 'query' in events}
    finally:
        sys.settrace(None)
    first_by_path = {}
    for _, note_id, path in rows:
        first_by_path.setdefault(path, note_id)
    assert reads == [f'{note_id}.md' for note_id in first_by_path.values()]
    assert events == ['record', 'query'] and all(not h['snippet'] for h in result['results'])
    return {'queried': True, 'rows': rows, 'dropped': result['dropped'],
            'degraded': result['degraded'], 'exclusion_checks': checks}

cases = json.load(sys.stdin)
for case in cases:
    fixture = case['fixture']
    expected = observe(fixture)
    assert case['rust'] == expected, (fixture['label'], case['rust'], expected)
print(f'gbrain results replay matched {len(cases)}/{len(cases)} with {release} ({sys.version.split()[0]})')
"#;
