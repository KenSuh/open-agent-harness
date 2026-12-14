use std::{
    collections::{BTreeMap, HashMap},
    io::{self, Write},
    process::{Command, Stdio},
    rc::Rc,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[path = "../src/project_tools/wiki_gbrain_results.rs"]
mod wiki_gbrain_results;
#[path = "../src/project_tools/wiki_mirror_content.rs"]
mod wiki_mirror_content;
use wiki_gbrain_results::CheckedManifest;
use wiki_mirror_content::verify_notes;

const RAW: &[u8] = b"# Mirror\r\ncaf\xe9 | prefix \xe2\x82tail | emoji \xf0\x9f\x92\xa9\0\xff | clipped \xf0\x9f\x92";
const TEXT: &str = "# Mirror\r\ncaf� | prefix �tail | emoji 💩\0� | clipped �";
const STATE: &str = "OAH_WIKI_INDEX_STATE";
const OIDS: &[(&str, &str, &str)] = &[
    (
        "sha1",
        "109025b01b38db5147d57033da4d965dbda9ee72",
        "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391",
    ),
    (
        "sha256",
        "8e0e96cf672eb0bb40a4ea7a007a8276e7e4e099146f9fbdcd3b45d4af3c6a47",
        "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813",
    ),
];

#[derive(Clone, Deserialize, Serialize)]
struct Fixture {
    label: String,
    manifest: Value,
    slugs: Vec<String>,
    contents: BTreeMap<String, Option<Vec<u8>>>,
}

fn observe(fixture: &Fixture) -> Value {
    let rows: Vec<_> = fixture
        .slugs
        .iter()
        .enumerate()
        .map(|(i, slug)| json!({"slug": slug, "chunk_text": i.to_string()}))
        .collect();
    let stdout = json!(rows).to_string();
    let resolved = CheckedManifest::check(&fixture.manifest, "fixture")
        .unwrap()
        .resolve(&stdout, "", "docs/wiki", |path| path.starts_with("skip/"))
        .unwrap();
    let mut reads = Vec::new();
    let projection = verify_notes(&resolved, |id| {
        reads.push(id.to_owned());
        match fixture.contents.get(id) {
            Some(Some(bytes)) => Ok(bytes.clone()),
            Some(None) => Err(io::ErrorKind::PermissionDenied.into()),
            None => Err(io::ErrorKind::NotFound.into()),
        }
    });
    match projection {
        Ok(verified) => {
            let mut by_path = HashMap::new();
            let rows: Vec<_> = verified
                .iter()
                .map(|verified| {
                    let first = by_path.entry(verified.row.path).or_insert(&verified.text);
                    assert!(Rc::ptr_eq(first, &verified.text));
                    (verified.row.row_index, verified.text.as_ref())
                })
                .collect();
            json!({"reads": reads, "rows": rows})
        }
        Err(error) => json!({"reads": reads, "code": error.code()}),
    }
}

fn fixture(format: &str, raw_oid: &str, empty_oid: &str) -> Fixture {
    Fixture {
        label: format!("ordered {format} matches"),
        manifest: json!({
            "digest": "fixture",
            "source": {"object_format": format},
            "entries": [
                {"id": "alias", "path": "docs/wiki/a.md", "oid": empty_oid},
                {"id": "empty", "path": "docs/wiki/empty.md", "oid": empty_oid},
                {"id": "selected", "path": "docs/wiki/a.md", "oid": empty_oid},
                {"id": "outside", "path": "docs/wiki-old/outside.md", "oid": empty_oid},
                {"id": "skipped", "path": "docs/wiki/skip/excluded.md", "oid": empty_oid},
                {"id": "selected", "path": "docs/wiki/a.md", "oid": raw_oid},
                {"id": "missing", "path": "docs/wiki/missing.md", "oid": empty_oid},
                {"id": "denied", "path": "docs/wiki/denied.md", "oid": empty_oid},
            ],
        }),
        slugs: [
            "unknown",
            "empty",
            "outside",
            "group/selected",
            "skipped",
            "alias",
            "selected",
            "missing",
            "denied",
            "empty",
        ]
        .map(str::to_owned)
        .to_vec(),
        contents: BTreeMap::from([
            ("empty".into(), Some(Vec::new())),
            ("selected".into(), Some(RAW.to_vec())),
            ("denied".into(), None),
        ]),
    }
}

fn fixed_cases() -> Vec<(Fixture, Value)> {
    let mut cases = Vec::new();
    for &(format, raw_oid, empty_oid) in OIDS {
        let fixture = fixture(format, raw_oid, empty_oid);
        cases.push((
            fixture.clone(),
            json!({"reads": ["empty", "selected", "missing", "denied"],
                   "rows": [[1, ""], [3, TEXT], [5, TEXT], [6, TEXT], [7, ""], [8, ""], [9, ""]]}),
        ));

        let mut tampered = fixture.clone();
        tampered.label = format!("{format} tampered bytes with unchanged decoded text");
        let mut bytes = RAW.to_vec();
        *bytes.iter_mut().find(|byte| **byte == 0xe9).unwrap() = 0xe8;
        assert_eq!(String::from_utf8_lossy(&bytes), TEXT);
        tampered.contents.insert("selected".into(), Some(bytes));
        cases.push((
            tampered,
            json!({"reads": ["empty", "selected"], "code": STATE}),
        ));

        for id in ["missing", "denied"] {
            let mut unreadable = fixture.clone();
            unreadable.label = format!("{format} {id} with a nonempty expected blob");
            unreadable.slugs = vec![id.into(), "selected".into()];
            let entry = unreadable.manifest["entries"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|entry| entry["id"] == id)
                .unwrap();
            entry["oid"] = json!(raw_oid);
            cases.push((unreadable, json!({"reads": [id], "code": STATE})));
        }
    }
    let (format, raw_oid, empty_oid) = OIDS[0];
    let fixture = fixture(format, raw_oid, empty_oid);
    for object_format in [
        json!("SHA1"),
        json!("sha-1"),
        json!("md5"),
        json!("sha1 "),
        Value::Null,
    ] {
        let mut bad = fixture.clone();
        bad.label = format!("invalid object format {object_format}");
        bad.manifest["source"]["object_format"] = object_format;
        cases.push((bad, json!({"reads": ["empty"], "code": STATE})));
    }
    let mut dropped = fixture;
    dropped.label = "all rows dropped with no object format".into();
    dropped.manifest.as_object_mut().unwrap().remove("source");
    dropped.slugs = ["unknown", "outside", "skipped"]
        .map(str::to_owned)
        .to_vec();
    cases.push((dropped, json!({"reads": [], "rows": []})));
    cases
}

#[test]
fn verifies_git_blobs_in_hit_order_and_reuses_by_path() {
    for (fixture, expected) in fixed_cases() {
        assert_eq!(observe(&fixture), expected, "{}", fixture.label);
    }
}

#[test]
#[ignore = "requires CPython 3.14 and the pinned OAH_WIKI_MIRROR_ORACLE checkout"]
fn fixed_and_generated_fixtures_match_pinned_python() {
    let checkout = std::env::var_os("OAH_WIKI_MIRROR_ORACLE").expect("set the oracle checkout");
    let fixed: Vec<_> = fixed_cases()
        .into_iter()
        .map(|(fixture, _)| fixture)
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
        .stdout(Stdio::piped())
        .spawn()
        .expect("start the pinned Python replay");
    let input = python
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&fixed).unwrap());
    let output = python.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "mirror replay exited with {}",
        output.status
    );
    input.unwrap();
    let cases: Vec<(Fixture, Value)> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(cases.len(), fixed.len() + 96);
    for (fixture, expected) in &cases {
        assert_eq!(observe(fixture), *expected, "{}", fixture.label);
    }
    println!(
        "mirror content replay matched {}/{} fixtures",
        cases.len(),
        cases.len()
    );
}

const ORACLE: &str = r#"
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
note_lines = sidecar._note_lines

def observe(fixture):
    reads, projected, texts = [], [], {}

    class Mirror:
        def __truediv__(self, name):
            def read_bytes():
                assert name.endswith('.md'), name
                note_id = name.removesuffix('.md')
                reads.append(note_id)
                if note_id not in fixture['contents']:
                    raise FileNotFoundError(note_id)
                data = fixture['contents'][note_id]
                if data is None:
                    raise PermissionError(note_id)
                return bytes(data)
            return SimpleNamespace(read_bytes=read_bytes)

    def capture_text(text):
        lines = note_lines(text)
        texts[id(lines)] = text
        return lines

    def capture_row(lines, passage):
        projected.append([int(passage), texts[id(lines)]])

    rows = [{'slug': slug, 'chunk_text': str(i)} for i, slug in enumerate(fixture['slugs'])]
    sidecar._record = lambda _: fixture['manifest']
    sidecar._tool_json = lambda *_: (rows, '')
    sidecar._note_lines = capture_text
    sidecar._find_passage = capture_row
    sidecar._outline = lambda _: (0, [])
    sidecar._title = lambda *_: ''
    sidecar._same_in_worktree = lambda *_: False
    gen = SimpleNamespace(manifest=object(), mirror=Mirror())
    run = SimpleNamespace(gen=gen, timeouts=sidecar.Timeouts())
    selection = sidecar.Selection('docs/wiki', ('skip',))
    try:
        sidecar._answer(None, run, {'manifest_digest': 'fixture'}, selection, 'fixture', 1, sidecar.Limits())
    except sidecar.Refusal as error:
        return {'reads': reads, 'code': error.code}
    return {'reads': reads, 'rows': projected}

def generated():
    for algorithm in ('sha1', 'sha256'):
        for length in (0, 1, 9, 10, 47, 48, 55, 56, 99, 100, 999, 1000):
            raw = bytes((index * 37 + length) % 256 for index in range(length))
            oid = sidecar._blob_oid(raw, algorithm)
            empty_oid = sidecar._blob_oid(b'', algorithm)
            for variant in ('exact', 'uppercase', 'tampered', 'no oid'):
                entry = {'id': 'raw', 'path': 'docs/wiki/raw.md'}
                if variant != 'no oid':
                    entry['oid'] = oid.upper() if variant == 'uppercase' else oid
                yield {
                    'label': f'{algorithm}, {length} bytes, {variant}',
                    'manifest': {'digest': 'fixture', 'source': {'object_format': algorithm}, 'entries': [
                        entry,
                        {'id': 'alias', 'path': 'docs/wiki/raw.md', 'oid': False},
                        {'id': 'empty', 'path': 'docs/wiki/empty.md', 'oid': empty_oid},
                        {'id': 'later', 'path': 'docs/wiki/later.md', 'oid': empty_oid},
                    ]},
                    'slugs': ['unknown', 'empty', 'prefix/raw', 'empty', 'alias', 'later', 'raw'],
                    'contents': {'raw': list(raw + b'!' if variant == 'tampered' else raw), 'empty': [], 'later': []},
                }

fixtures = json.load(sys.stdin) + list(generated())
json.dump([(fixture, observe(fixture)) for fixture in fixtures], sys.stdout)
"#;
