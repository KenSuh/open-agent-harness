use std::process::Command;

use serde::Deserialize;
use serde_json::{Value, json};

#[path = "../src/project_tools/wiki_active_generation.rs"]
mod wiki_active_generation;
#[path = "../src/project_tools/wiki_gbrain_results.rs"]
mod wiki_gbrain_results;
#[path = "../src/project_tools/wiki_manifest.rs"]
mod wiki_manifest;
#[path = "../src/project_tools/wiki_source_rules.rs"]
mod wiki_source_rules;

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

#[derive(Deserialize)]
struct OracleCases {
    fresh: Vec<Fixture>,
    resumed: Vec<(String, Fixture)>,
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

fn resumed_vector(format: &str) -> Fixture {
    let mut fixture = fixed(format);
    let width = fixture.active["commit"].as_str().unwrap().len();
    fixture.active["commit"] = json!("d".repeat(width));
    fixture.active["exclude"] = json!(["**/old?.md", "drafts/**", "unused/**"]);
    fixture
}

impl Fixture {
    fn check(&self, limits: Limits) -> Result<CheckedManifest<'_>, ManifestError> {
        let selected = select_records(Some(&self.active), None, |_| true);
        validate_manifest(&selected, &self.manifest, ROOT, WIKI, limits)
    }

    fn refuses(&self, error: ManifestError) {
        assert_eq!(self.check(EXACT).err(), Some(error));
    }

    fn resolve_all(&self, wiki: &str, limits: Limits) -> Result<(), ManifestError> {
        let selected = select_records(Some(&self.active), None, |_| true);
        let checked = validate_manifest(&selected, &self.manifest, ROOT, wiki, limits)?;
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
        Ok(())
    }
}

#[test]
fn writer_vectors_resolve_at_inclusive_limits_with_an_independent_mirror_format() {
    for format in ["sha1", "sha256"] {
        let mut fixture = fixed(format);
        fixture.resolve_all(WIKI, EXACT).unwrap();
        fixture.manifest["mirror_commit"] = json!("c".repeat(64));
        fixture.resolve_all(WIKI, EXACT).unwrap();
    }
}

#[test]
fn resolves_a_reused_mirror_with_distinct_publication_provenance() {
    for format in ["sha1", "sha256"] {
        resumed_vector(format).resolve_all(WIKI, EXACT).unwrap();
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
fn requires_both_worktree_and_wiki_directory_claims_to_match_the_caller() {
    for (key, bad) in [("worktree", "/elsewhere"), ("wiki_dir", "docs/other")] {
        let mut f = resumed_vector("sha1");
        f.active[key] = json!(bad);
        f.refuses(ManifestError::Source);
        f.manifest["source"][key] = json!(bad);
        f.refuses(ManifestError::Source);
        let mut f = resumed_vector("sha1");
        f.manifest["source"][key] = json!(bad);
        f.refuses(ManifestError::Source);
    }
}

#[test]
fn requires_independently_valid_commits_in_the_declared_source_format() {
    for bad in [
        json!("A".repeat(40)),
        json!("f".repeat(41)),
        json!("g".repeat(64)),
        json!("a".repeat(64)),
        Value::Null,
    ] {
        let mut f = resumed_vector("sha1");
        f.active["commit"] = bad.clone();
        f.refuses(ManifestError::Source);
        let mut f = resumed_vector("sha1");
        f.manifest["source"]["commit"] = bad;
        f.refuses(ManifestError::Source);
    }
    for bad in [json!("sha1"), json!("SHA256"), json!(false), Value::Null] {
        let mut f = resumed_vector("sha256");
        f.manifest["source"]["object_format"] = bad;
        f.refuses(ManifestError::Source);
    }
}

#[test]
fn requires_each_exclusion_list_to_be_present_and_canonical() {
    let mut f = resumed_vector("sha1");
    f.active.as_object_mut().unwrap().remove("exclude");
    f.refuses(ManifestError::Source);
    let mut f = resumed_vector("sha1");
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
        let mut f = resumed_vector("sha1");
        f.active["exclude"] = bad.clone();
        f.refuses(ManifestError::Source);
        let mut f = resumed_vector("sha1");
        f.manifest["source"]["exclude"] = bad;
        f.refuses(ManifestError::Source);
    }
    let mut f = resumed_vector("sha1");
    f.active["exclude"] = json!([]);
    f.manifest["source"]["exclude"] = json!([]);
    f.check(EXACT).unwrap();
}

#[test]
fn both_claims_must_match_the_recomputed_snapshot() {
    let mut f = resumed_vector("sha1");
    f.manifest["entries"][0]["oid"] = json!("1".repeat(40));
    f.refuses(ManifestError::Digest);
    let mut f = resumed_vector("sha1");
    f.manifest["entries"][0]["path"] = json!("docs/wiki/B.md");
    f.manifest["entries"][0]["id"] = json!("w4ea7a4c549bae0c8cabaf379");
    f.refuses(ManifestError::Digest);

    let reverse_order_digest = "fd12c13b8c299627e929175e4d3810dc40680176e566aaf81019b35a1f3aba61";
    for claim in [
        json!(reverse_order_digest),
        json!("A".repeat(64)),
        json!(""),
        Value::Null,
    ] {
        let mut f = resumed_vector("sha1");
        f.manifest["digest"] = claim.clone();
        f.refuses(ManifestError::Digest);
        f.active["manifest_digest"] = claim.clone();
        assert!(f.check(EXACT).is_err());
        let mut f = resumed_vector("sha1");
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
    let OracleCases { fresh, resumed } = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(fresh.len(), 66);
    for (case, format) in fresh.iter().zip(["sha1", "sha256"]) {
        assert_eq!(case.manifest, fixed(format).manifest);
    }
    let limits = Limits {
        max_files: 2000,
        max_path_bytes: 512,
        max_file_bytes: 1_048_576,
        max_total_bytes: 67_108_864,
    };
    for case in &fresh {
        case.resolve_all(case.active["wiki_dir"].as_str().unwrap(), limits)
            .unwrap();
    }
    println!(
        "{} snapshots matched the pinned writer and resolved every ID",
        fresh.len()
    );
    assert_eq!(resumed.len(), 6);
    let refused: Vec<_> = resumed
        .iter()
        .filter_map(|(name, case)| {
            case.resolve_all(WIKI, EXACT)
                .err()
                .map(|error| (name, error))
        })
        .collect();
    assert!(
        refused.is_empty(),
        "pinned writer resumes refused: {refused:?}"
    );
    println!("{} published resumes resolved every ID", resumed.len());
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
    def mkdir(self, **kwargs) -> None:
        directories.add(self)

    def is_dir(self) -> bool:
        return self in directories

    def is_file(self) -> bool:
        return self in files

    def write_bytes(self, data: bytes) -> None:
        files[self] = data

def make_generation(prefix: str, root: MemoryPath) -> MemoryPath:
    path = root / (prefix + 'fixture')
    path.mkdir()
    return path

def noop(*args):
    pass

w._remove_tree = w._write_git_config = w._private = w._discard = w._prune = noop
w._phase_brain = w._phase_sync = w._phase_embed = noop
w._phase_verify = lambda run, manifest: (len(manifest['entries']), 1, None)
w._version = lambda run: 'fixture'
w._now = lambda: '2026-01-01T00:00:00Z'
w.scratch.make = make_generation
w.write_json_atomic = lambda path, value: path.write_bytes(json.dumps(value).encode())
w.read_json = lambda path, default: json.loads(files[path]) if path.is_file() else default
w.unlink_durable = lambda path: files.pop(path, None)
place = SimpleNamespace(root=MemoryPath('/fixture'))
index = MemoryPath('/synthetic-index')
generations = index / 'generations'
model = w._Model('fixture', 'fixture', 'digest', 8)
files: dict[MemoryPath, bytes] = {}
directories: set[MemoryPath] = set()
exclusions = ('drafts/**', '**/old?.md')
timeouts = w.Timeouts()

def run_build(snapshot: w._Snapshot) -> tuple[bool, bool]:
    return w._build_locked(place, index, generations, snapshot, model,
                           w._fingerprint(snapshot, model), ('fixture',), 'fixture', timeouts, None, False)

def stop_after_mirror(run: w._Run, model: w._Model) -> None:
    raise w.Refusal(w.CODE_TOOL_FAILED, 'fixture interruption after mirroring')

def resume_build(before: w._Snapshot, after: w._Snapshot) -> None:
    w._phase_brain = stop_after_mirror
    try:
        run_build(before)
    except w.Refusal as error:
        assert error.code == w.CODE_TOOL_FAILED
    else:
        raise AssertionError('the first build must stop before publication')
    finally:
        w._phase_brain = noop

    assert not (index / 'current.json').is_file()
    _, pending = w._load_state(index)
    assert pending['done'] == ['mirror'] and pending['error']['code'] == w.CODE_TOOL_FAILED
    original_path = generations / pending['generation'] / 'manifest.json'
    original_bytes = files[original_path]
    source = json.loads(original_bytes)['source']
    assert (source['commit'], source['exclude']) == (before.commit, list(before.exclude))

    # A second mirror build would write different bytes even for the control.
    w.secrets.token_hex = lambda n: 'ffffffffffffffff'
    assert before.digest == after.digest
    assert run_build(after) == (True, True)
    active, pending = w._load_state(index)
    assert pending is None and not (index / 'pending.json').is_file()
    assert generations / active['generation'] / 'manifest.json' == original_path
    assert files[original_path] == original_bytes
    assert (active['commit'], active['exclude']) == (after.commit, list(after.exclude))
    assert active['manifest_digest'] == json.loads(original_bytes)['digest'] == after.digest
    assert run_build(after) == (False, False)

def build(algorithm, notes, salt, wiki='docs/wiki', mirror_width=40, resume=None):
    files.clear()
    directories.clear()
    commit = 'a' * (40 if algorithm == 'sha1' else 64)
    blobs = {f'{wiki}/{name}': data for name, data in notes}
    tree = b''.join(
        f'100644 blob {w._blob_oid(data, algorithm)} {len(data)}\t{path}\0'.encode()
        for path, data in blobs.items()
    )
    w._git = lambda *a, **kw: SimpleNamespace(timed_out=False, returncode=0, stdout=tree.decode('latin1'))
    def snapshot_at(commit: str, exclude: tuple[str, ...]) -> w._Snapshot:
        selection = w._selection(place, {'wiki_dir': wiki, 'exclude': list(exclude)})
        return w._snapshot(place, commit, selection, w.Limits(), timeouts)

    snapshot = snapshot_at(commit, exclusions)
    assert len(snapshot.entries) == len(notes)
    w._read_blobs = lambda place, snap, timeouts: ((e, blobs[e.path]) for e in snap.entries)
    w._mirror_git = lambda *a: SimpleNamespace(stdout='b' * mirror_width + '\n')
    w.secrets.token_hex = lambda n: salt if n == 8 else None
    if resume is None:
        assert run_build(snapshot) == (True, False)
    else:
        resume_build(snapshot, snapshot_at(*resume))
    active, _ = w._load_state(index)
    generation = generations / active['generation']
    manifest = w.read_json(generation / 'manifest.json', None)
    assert {path.name: data for path, data in files.items() if path.parent == generation / 'mirror'} == {
        e['id'] + '.md': blobs[e['path']] for e in manifest['entries']}
    return {'active': active, 'manifest': manifest}

formats = ('sha1', 'sha256')
fixed_notes = [('é.MD', b'hello\n'), ('A.md', b'abc')]
fresh = [build(fmt, fixed_notes, '0123456789abcdef') for fmt in formats]
names = ['A.md', 'a.md', 'e\u0301.md', 'é.md', 'CON.md', 'a:b?.md', 'sub/index.md',
         'sub/Log.MD', 'x /space here.md', '한글/제목.MD', 'β/\U0001f4d6.md', 'a\u0085b.md']
for fmt in formats:
    for i in range(32):
        notes = [(name, bytes([j, i]) * (i + 1)) for j, name in enumerate(names[:1 + i % len(names)])]
        fresh.append(build(fmt, notes[::-1], f'{0xabc0000000000000 + i:016x}',
                           f'글/Volume {i % 4}', 64 if i % 2 else 40))

resumed = []
for fmt, width in zip(formats, (40, 64)):
    for label, commit, exclude in (
        ('same-input control', 'a' * width, exclusions),
        ('later commit', 'c' * width, exclusions),
        ('changed exclusions', 'a' * width, (*exclusions, 'unused/**')),
    ):
        resumed.append((f'{fmt} {label}', build(fmt, fixed_notes, '0123456789abcdef', resume=(commit, exclude))))
json.dump({'fresh': fresh, 'resumed': resumed}, sys.stdout)
"#;
