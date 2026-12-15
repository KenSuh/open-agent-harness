use std::process::Command;

use serde::Deserialize;
use serde_json::{Value, json};

#[path = "../src/project_tools/wiki_active_generation.rs"]
mod wiki_active_generation;
#[path = "../src/project_tools/wiki_gbrain_results.rs"]
mod wiki_gbrain_results;
#[path = "../src/project_tools/wiki_manifest.rs"]
mod wiki_manifest;

use wiki_active_generation::select_records;
use wiki_gbrain_results::CheckedManifest;
use wiki_manifest::{Limits, ManifestError, validate_manifest};

const ROOT: &str = "/fixture";
const WIKI: &str = "docs/wiki";
const EXACT: Limits = Limits {
    max_files: 2,
    max_path_bytes: "docs/wiki/é.MD".len(),
    max_file_bytes: 6,
    max_total_bytes: 9,
};

#[derive(Deserialize)]
struct Fixture {
    active: Value,
    manifest: Value,
}

fn fixed(format: &str) -> Fixture {
    let (digest, first, second) = match format {
        "sha1" => (
            "7f5efe5d1275b44ecc27e9a37bce8901b613454a2a8fca38dafd1ee8399f39e1",
            "f2ba8f84ab5c1bce84a7b441cb1959cfc7093b7f",
            "ce013625030ba8dba906f756967f9e9ca394464a",
        ),
        "sha256" => (
            "9d86216d4ec06af34dcc77ae98ad3d28613c093e313095be09ca1e722aed7141",
            "c1cf6e465077930e88dc5136641d402f72a229ddd996f627d60e9639eaba35a6",
            "2cf8d83d9ee29543b34a87727421fdecb7e3f3a183d337639025de576db9ebb4",
        ),
        _ => unreachable!(),
    };
    let commit = "a".repeat(first.len());
    let exclude = ["drafts/**", "**/old?.md"];
    Fixture {
        active: json!({
            "schema": 1, "rule": 1, "generation": "g-fixture", "model": {},
            "worktree": ROOT, "wiki_dir": WIKI, "commit": commit, "exclude": exclude,
            "manifest_digest": digest, "files": 2, "bytes": 9,
        }),
        manifest: json!({
            "schema": 1, "rule": 1, "digest": digest, "salt": "0123456789abcdef",
            "mirror_commit": "b".repeat(40),
            "source": {"worktree": ROOT, "wiki_dir": WIKI, "commit": commit,
                       "exclude": exclude, "object_format": format},
            "entries": [
                {"path": "docs/wiki/A.md", "oid": first, "size": 3, "id": "wee65c40e93178d19c625f9c8"},
                {"path": "docs/wiki/é.MD", "oid": second, "size": 6, "id": "w764220fd6bb02c75adfecc86"},
            ],
        }),
    }
}

impl Fixture {
    fn check(&self, limits: Limits) -> Result<CheckedManifest<'_>, ManifestError> {
        let selected = select_records(Some(&self.active), None, |_| true);
        validate_manifest(&selected, &self.manifest, ROOT, WIKI, limits)
    }

    fn refuses(&self, error: ManifestError) {
        assert_eq!(self.check(EXACT).err(), Some(error));
    }

    fn resolve_all(&self, wiki: &str, limits: Limits) {
        let selected = select_records(Some(&self.active), None, |_| true);
        let checked = validate_manifest(&selected, &self.manifest, ROOT, wiki, limits).unwrap();
        let entries = self.manifest["entries"].as_array().unwrap();
        let hits: Vec<_> = entries.iter().map(|e| json!({"slug": e["id"]})).collect();
        let response = serde_json::to_string(&hits).unwrap();
        let resolved = checked
            .resolve(&response, "", wiki, |_| false)
            .unwrap_or_else(|e| panic!("{}", e.code()));
        assert_eq!(
            resolved.object_format,
            self.manifest["source"]["object_format"].as_str()
        );
        assert_eq!(resolved.rows.len(), entries.len());
        for (row, entry) in resolved.rows.iter().zip(entries) {
            assert_eq!(entry["id"], row.id);
            assert_eq!(entry["path"], row.path);
            assert_eq!(entry["oid"].as_str(), row.oid);
        }
    }
}

#[test]
fn writer_vectors_resolve_at_inclusive_limits_with_an_independent_mirror_format() {
    for format in ["sha1", "sha256"] {
        let mut fixture = fixed(format);
        fixture.resolve_all(WIKI, EXACT);
        fixture.manifest["mirror_commit"] = json!("c".repeat(64));
        fixture.resolve_all(WIKI, EXACT);
    }
}

#[test]
fn requires_the_selected_raw_record_and_integer_schema_and_rule() {
    let mut f = fixed("sha1");
    let pending = json!({"schema": 1, "generation": "g-next", "fingerprint": "pending"});
    let selection = select_records(Some(&f.active), Some(&pending), |_| false);
    assert!(selection.active_view().is_none());
    assert!(selection.pending_view().is_some());
    assert_eq!(
        validate_manifest(&selection, &f.manifest, ROOT, WIKI, EXACT).err(),
        Some(ManifestError::NoActiveRecord)
    );
    for field in ["schema", "rule"] {
        for bad in [json!(true), json!(1.0), json!(2), json!("1"), Value::Null] {
            f.manifest[field] = bad.clone();
            f.refuses(ManifestError::SchemaOrRule);
            f.manifest[field] = json!(1);
            f.active[field] = bad;
            assert!(f.check(EXACT).is_err());
            f.active[field] = json!(1);
        }
    }
}

#[test]
fn checks_both_records_against_the_caller_and_the_selected_commit() {
    for (key, bad) in [
        ("worktree", "/elsewhere"),
        ("wiki_dir", "docs/other"),
        ("commit", &"d".repeat(40)),
    ] {
        let mut f = fixed("sha1");
        f.active[key] = json!(bad);
        f.refuses(ManifestError::Source);
        if key != "commit" {
            f.manifest["source"][key] = json!(bad);
            f.refuses(ManifestError::Source);
        }
        let mut f = fixed("sha1");
        f.manifest["source"][key] = json!(bad);
        f.refuses(ManifestError::Source);
    }
    for commit in [
        "A".repeat(40),
        "f".repeat(41),
        "g".repeat(64),
        "a".repeat(64),
    ] {
        let mut f = fixed("sha1");
        f.active["commit"] = json!(commit);
        f.manifest["source"]["commit"] = json!(commit);
        f.refuses(ManifestError::Source);
    }
    for bad in [json!("sha1"), json!("SHA256"), json!(false), Value::Null] {
        let mut f = fixed("sha256");
        f.manifest["source"]["object_format"] = bad;
        f.refuses(ManifestError::Source);
    }
}

#[test]
fn requires_canonical_matching_exclusion_lists_even_for_legacy_records() {
    let mut f = fixed("sha1");
    f.active["exclude"] = json!(["**/old?.md", "drafts/**"]);
    f.refuses(ManifestError::Source);
    f.active.as_object_mut().unwrap().remove("exclude");
    f.refuses(ManifestError::Source);
    f.manifest["source"]
        .as_object_mut()
        .unwrap()
        .remove("exclude");
    f.refuses(ManifestError::Source);
    for bad in [
        json!("drafts"),
        json!(["x", null]),
        json!(["x", "x"]),
        json!([""]),
        json!(["../drafts"]),
        json!(["drafts/"]),
        json!(["a".repeat(513)]),
        json!((0..101).map(|i| i.to_string()).collect::<Vec<_>>()),
    ] {
        f.active["exclude"] = bad.clone();
        f.manifest["source"]["exclude"] = bad;
        f.refuses(ManifestError::Source);
    }
    f.active["exclude"] = json!([]);
    f.manifest["source"]["exclude"] = json!([]);
    f.check(EXACT).unwrap();
}

#[test]
fn both_claims_must_match_the_recomputed_snapshot() {
    let mut f = fixed("sha1");
    f.manifest["entries"][0]["oid"] = json!("1".repeat(40));
    f.refuses(ManifestError::Digest);
    for claim in [
        json!("0".repeat(64)),
        json!("A".repeat(64)),
        json!(""),
        Value::Null,
    ] {
        let mut f = fixed("sha1");
        f.manifest["digest"] = claim.clone();
        f.refuses(ManifestError::Digest);
        f.active["manifest_digest"] = claim.clone();
        assert!(f.check(EXACT).is_err());
        let mut f = fixed("sha1");
        f.active["manifest_digest"] = claim;
        assert!(f.check(EXACT).is_err());
    }
}

#[test]
fn refuses_malformed_entries_and_noncanonical_oids() {
    for entries in [Value::Null, json!({}), json!([]), json!([null, {}])] {
        let mut f = fixed("sha1");
        f.manifest["entries"] = entries;
        assert!(f.check(EXACT).is_err());
    }
    for key in ["path", "oid", "id", "size"] {
        let mut f = fixed("sha1");
        f.manifest["entries"][0]
            .as_object_mut()
            .unwrap()
            .remove(key);
        assert!(f.check(EXACT).is_err());
    }
    for oid in [
        json!("F".repeat(40)),
        json!("g".repeat(40)),
        json!("f".repeat(39)),
        json!("a".repeat(64)),
        json!(123),
    ] {
        let mut f = fixed("sha1");
        f.manifest["entries"][0]["oid"] = oid;
        f.refuses(ManifestError::Entry);
    }
    for size in [json!(0), json!(-1), json!(3.0), json!(true), json!("3")] {
        let mut f = fixed("sha1");
        f.manifest["entries"][0]["size"] = size;
        f.refuses(ManifestError::Entry);
    }
}

#[test]
fn validates_posix_names_and_wiki_scope_before_hashing() {
    for bad in [
        "",
        " ",
        "/wiki",
        "C:/wiki",
        "-wiki",
        ":wiki",
        "\\wiki",
        "docs\\wiki",
        "docs//wiki",
        "wiki/",
        "docs/../wiki",
        "docs/./wiki",
        ".hidden/wiki",
        "raw/wiki",
        "docs/\nwiki",
    ] {
        let mut f = fixed("sha1");
        f.active["wiki_dir"] = json!(bad);
        f.manifest["source"]["wiki_dir"] = json!(bad);
        let selected = select_records(Some(&f.active), None, |_| true);
        assert_eq!(
            validate_manifest(&selected, &f.manifest, ROOT, bad, EXACT).err(),
            Some(ManifestError::Source),
            "{bad:?}"
        );
    }
    for bad in [
        "",
        "/docs/wiki/A.md",
        "docs/wikis/A.md",
        "docs/Wiki/A.md",
        "docs/wiki",
        "docs/wiki/",
        "docs/wiki//A.md",
        "docs/wiki/A.md/",
        "docs/wiki/./A.md",
        "docs/wiki/../A.md",
        "docs/wiki/dir\\A.md",
        "docs/wiki/A\0.md",
        "docs/wiki/A\n.md",
        "docs/wiki/A\u{7f}.md",
        "docs/wiki/.hidden.md",
        "docs/wiki/.d/A.md",
        "docs/wiki/A.txt",
        "docs/wiki/RAW/A.md",
        "docs/wiki/Templates/A.md",
        "docs/wiki/Archive/A.md",
        "docs/wiki/archives/A.md",
        "docs/wiki/Log.MD",
        "docs/wiki/INDEX.md",
        "docs/wiki/sub/index_archive_1.md",
        "docs/wiki/LOG_ARCHIVE_1.md",
    ] {
        let mut f = fixed("sha1");
        f.manifest["entries"][0]["path"] = json!(bad);
        assert_eq!(
            f.check(Limits {
                max_path_bytes: 512,
                ..EXACT
            })
            .err(),
            Some(ManifestError::Path),
            "{bad:?}"
        );
    }
}

#[test]
fn refuses_duplicate_and_unordered_paths_and_duplicate_ids() {
    let mut f = fixed("sha1");
    f.manifest["entries"].as_array_mut().unwrap().reverse();
    f.refuses(ManifestError::PathOrder);
    f.manifest["entries"][1] = f.manifest["entries"][0].clone();
    f.refuses(ManifestError::PathOrder);
    let mut f = fixed("sha1");
    f.manifest["entries"][1]["id"] = f.manifest["entries"][0]["id"].clone();
    f.refuses(ManifestError::DuplicateId);
}

#[test]
fn rejects_an_id_forgery_that_the_released_search_lookup_accepts() {
    for id in [
        json!("w000000000000000000000000"),
        json!("WEE65C40E93178D19C625F9C8"),
        json!("wee65c40e93178d19c625f9c"),
        json!("wee65c40e93178d19c625f9c8x"),
        json!(false),
    ] {
        let mut f = fixed("sha1");
        f.manifest["entries"][0]["id"] = id;
        CheckedManifest::check(&f.manifest, f.active["manifest_digest"].as_str().unwrap()).unwrap();
        f.refuses(ManifestError::MirrorId);
    }
    let mut f = fixed("sha1");
    f.manifest["salt"] = json!("0000000000000000");
    f.refuses(ManifestError::MirrorId);
    for (field, bad) in [
        ("salt", json!("0123456789ABCDEF")),
        ("salt", json!("a".repeat(15))),
        ("salt", Value::Null),
        ("mirror_commit", json!("A".repeat(40))),
        ("mirror_commit", json!("a".repeat(63))),
        ("mirror_commit", Value::Null),
    ] {
        let mut f = fixed("sha1");
        f.manifest[field] = bad;
        f.refuses(ManifestError::Mirror);
    }
}

#[test]
fn enforces_count_full_utf8_path_and_size_limits_including_overflow() {
    let mut f = fixed("sha1");
    for limit in [
        Limits {
            max_files: 1,
            ..EXACT
        },
        Limits {
            max_path_bytes: EXACT.max_path_bytes - 1,
            ..EXACT
        },
        Limits {
            max_file_bytes: 5,
            ..EXACT
        },
        Limits {
            max_total_bytes: 8,
            ..EXACT
        },
    ] {
        assert_eq!(f.check(limit).err(), Some(ManifestError::Limit));
    }
    let maximum = Limits {
        max_file_bytes: u64::MAX,
        max_total_bytes: u64::MAX,
        ..EXACT
    };
    f.manifest["entries"][1]["size"] = json!(u64::MAX - 3);
    f.active["bytes"] = json!(u64::MAX);
    f.check(maximum).unwrap();
    f.manifest["entries"][1]["size"] = json!(u64::MAX - 2);
    assert_eq!(f.check(maximum).err(), Some(ManifestError::Limit));
}

#[test]
fn totals_are_separate_from_the_snapshot_digest() {
    for (key, bad) in [
        ("files", json!(1)),
        ("files", json!(2.0)),
        ("files", Value::Null),
        ("bytes", json!(8)),
        ("bytes", json!("9")),
        ("bytes", Value::Null),
    ] {
        let mut f = fixed("sha1");
        f.active[key] = bad;
        f.refuses(ManifestError::Totals);
    }
    let mut f = fixed("sha1");
    f.manifest["entries"][0]["size"] = json!(2);
    f.refuses(ManifestError::Totals);
    f.active["bytes"] = json!(8);
    f.check(EXACT).unwrap();
}

#[test]
#[ignore = "requires CPython 3.14.4 and the pinned OAH_WIKI_MANIFEST_ORACLE checkout"]
fn snapshots_and_mirror_ids_match_the_pinned_python_writers() {
    let checkout = std::env::var_os("OAH_WIKI_MANIFEST_ORACLE").expect("set the oracle checkout");
    let output = Command::new("python3.14")
        .args(["-I", "-S", "-B", "-c", ORACLE])
        .arg(checkout)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cases: Vec<Fixture> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(cases.len(), 66);
    for (case, format) in cases.iter().zip(["sha1", "sha256"]) {
        assert_eq!(case.manifest, fixed(format).manifest);
    }
    let limits = Limits {
        max_files: 2000,
        max_path_bytes: 512,
        max_file_bytes: 1_048_576,
        max_total_bytes: 67_108_864,
    };
    for case in &cases {
        case.resolve_all(case.active["wiki_dir"].as_str().unwrap(), limits);
    }
    println!(
        "{} snapshots matched the pinned writer and resolved every ID",
        cases.len()
    );
}

const ORACLE: &str = r#"
import json
from pathlib import Path, PurePosixPath
import subprocess
import sys
from types import SimpleNamespace

release = 'a02ace8a61a86562eced2d32a093739584f47150'
source = 'src/oah/project_tools_wiki_index.py'
checkout = Path(sys.argv[1]).resolve()

def git(*args):
    return subprocess.check_output(
        ['git', '--no-replace-objects', '--no-optional-locks', '-C', checkout, *args]
    )

assert (sys.implementation.name, sys.version_info[:3]) == ('cpython', (3, 14, 4))
assert git('rev-parse', 'HEAD').decode().strip() == release
assert not git('status', '--porcelain', '--untracked-files=all', '--ignored=matching', '--', 'src')
assert (checkout / source).read_bytes() == git('show', f'{release}:{source}')
sys.path.insert(0, str(checkout / 'src'))
from oah import project_tools_wiki_index as w
assert Path(w.__file__).resolve() == checkout / source

def forbid_io(event, _):
    if event in ('open', 'subprocess.Popen', 'os.system') or event.startswith('socket.'):
        raise AssertionError(f'unexpected I/O in writer replay: {event}')

sys.addaudithook(forbid_io)

class MemoryPath(PurePosixPath):
    def mkdir(self, **kwargs):
        pass

    def write_bytes(self, data):
        written[self.name] = data

def noop(*args):
    pass

w._remove_tree = w._write_git_config = w._private = w.unlink_durable = w._prune = noop
w._phase_brain = w._phase_sync = w._phase_embed = noop
w._phase_verify = lambda run, manifest: (len(manifest['entries']), 1, None)
w._version = lambda run: 'fixture'
w._now = lambda: '2026-01-01T00:00:00Z'
w._load_state = lambda path: (None, None)
w.scratch.make = lambda prefix, root: root / (prefix + 'fixture')
w.write_json_atomic = lambda path, value: records.update({path.name: value})
place = SimpleNamespace(root=MemoryPath('/fixture'))
index = MemoryPath('/synthetic-index')
model = w._Model('fixture', 'fixture', 'digest', 8)
records, written = {}, {}

def build(algorithm, notes, salt, wiki='docs/wiki', mirror_width=40):
    records.clear()
    written.clear()
    commit = 'a' * (40 if algorithm == 'sha1' else 64)
    selection = w._selection(place, {'wiki_dir': wiki, 'exclude': ['drafts/**', '**/old?.md']})
    blobs = {f'{wiki}/{name}': data for name, data in notes}
    tree = b''.join(
        f'100644 blob {w._blob_oid(data, algorithm)} {len(data)}\t{path}\0'.encode()
        for path, data in blobs.items()
    )
    w._git = lambda *a, **kw: SimpleNamespace(timed_out=False, returncode=0, stdout=tree.decode('latin1'))
    snapshot = w._snapshot(place, commit, selection, w.Limits(), w.Timeouts())
    assert len(snapshot.entries) == len(notes)
    w._read_blobs = lambda place, snap, timeouts: ((e, blobs[e.path]) for e in snap.entries)
    w._mirror_git = lambda *a: SimpleNamespace(stdout='b' * mirror_width + '\n')
    w.secrets.token_hex = lambda n: salt if n == 8 else None
    w._build_locked(place, index, index / 'generations', snapshot, model,
                    w._fingerprint(snapshot, model), ('fixture',), 'fixture', w.Timeouts(), None, False)
    manifest = records['manifest.json']
    assert written == {e['id'] + '.md': blobs[e['path']] for e in manifest['entries']}
    return {'active': records['current.json'], 'manifest': manifest}

formats = ('sha1', 'sha256')
cases = [build(fmt, [('é.MD', b'hello\n'), ('A.md', b'abc')], '0123456789abcdef') for fmt in formats]
names = ['A.md', 'a.md', 'e\u0301.md', 'é.md', 'CON.md', 'a:b?.md', 'sub/index.md',
         'sub/Log.MD', 'x /space here.md', '한글/제목.MD', 'β/\U0001f4d6.md', 'a\u0085b.md']
for fmt in formats:
    for i in range(32):
        notes = [(name, bytes([j, i]) * (i + 1)) for j, name in enumerate(names[:1 + i % len(names)])]
        cases.append(build(fmt, notes[::-1], f'{0xabc0000000000000 + i:016x}',
                           f'글/Volume {i % 4}', 64 if i % 2 else 40))
json.dump(cases, sys.stdout)
"#;
