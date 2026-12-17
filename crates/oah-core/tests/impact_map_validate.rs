#[path = "../src/review/json.rs"]
mod canonical_json;
#[path = "../src/project_tools/impact_map_validate.rs"]
mod impact_map_validate;
#[path = "../src/project_tools/wiki_state_decode.rs"]
mod wiki_state_decode;

use impact_map_validate::{Decision, ExpectedManifest, ManifestKind, MapRead, validate};
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

const ROOT: &str = r#"{"config":null,"dirty":{"src/app.py":"dirty-a"},"excluded_paths":["link"],"head":"0123456789abcdef0123456789abcdef01234567","index":"index-a","ledgers":["GATES.md"],"tool":"tool-a","untracked":["draft.md","notes.md"],"worktree":"worktree-a"}"#;
const ROOT_DIGEST: &str = "455332076c38f201c9dab81c85c9b9605e2a2c15941e33c402baaac748e947d8";
const DATA: &str = r#"{"db":null,"db_hits":{},"excluded_paths":["link"],"files":{"GATES.md":"gate","src/app.py":"source"},"history":[["0123456789abcdef0123456789abcdef01234567",["src/app.py"]]],"hits":{"app":[["GATES.md",7,"pin"]]}}"#;
const DATA_DIGEST: &str = "91789d21346abf29b3ddc60f42bf0b7d74cf672c4fb4ed93debf01409eafeebe";
const BRANCH: &str = r#"{"head":"0123456789abcdef0123456789abcdef01234567","ref":"refs/remotes/origin/main","remote":"origin","tool":"tool-a","worktree":"worktree-a"}"#;
const BRANCH_DIGEST: &str = "70afa171021ceade7239b1345f0ac97e61af58bec16ebefca5b682387057092e";
const UNICODE: &str = concat!(
    r#"{"a":"\u0000\b\t\n\f\r\"\\/"#,
    "\u{7f}\u{2028}\u{2029}",
    r#"😀","é":"é","é":[-9223372036854775808,18446744073709551615,true,null],"Ａ":"한글","𐀀":"é"}"#,
);
const UNICODE_DIGEST: &str = "7913b162e035bd4f4a0ee02c79657f7593a9133d2161aaa4e472baa9206cce37";
const TIMESTAMP: &str = "2026-12-15T04:00:00+00:00";

fn value(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn fixture(kind: ManifestKind) -> Value {
    let (manifest, digest) = match kind {
        ManifestKind::Worktree => (ROOT, ROOT_DIGEST),
        ManifestKind::DefaultBranch => (BRANCH, BRANCH_DIGEST),
    };
    let manifest = value(manifest);
    json!({
        "schema": 2, "commit": manifest["head"], "tool": "tool-a", "manifest": manifest,
        "manifest_digest": digest, "inputs": {"src/app.py": "blob:one"},
        "result": DATA_DIGEST, "updated_at": TIMESTAMP, "data": value(DATA),
    })
}

fn seal(stored: &mut Value, field: &str, digest_field: &str) {
    stored[digest_field] = json!(canonical_json::sha256_hex(
        canonical_json::canonical(&stored[field]).as_bytes()
    ));
}

struct Case {
    name: &'static str,
    kind: ManifestKind,
    expected: Value,
    bytes: Option<Vec<u8>>,
    reason: &'static str,
    has_stored: bool,
    usable: bool,
}

fn case(name: &'static str, stored: &Value, expected: Value, reason: &'static str) -> Case {
    let kind = if expected.get("ref").is_some() {
        ManifestKind::DefaultBranch
    } else {
        ManifestKind::Worktree
    };
    let has_stored = !matches!(reason, "missing" | "unreadable" | "older map format");
    let usable = has_stored
        && !matches!(
            reason,
            "tool changed" | "result digest mismatch" | "worktree changed"
        );
    Case {
        name,
        kind,
        expected,
        reason,
        has_stored,
        usable,
        bytes: Some(serde_json::to_vec_pretty(stored).unwrap()),
    }
}

fn cases() -> Vec<Case> {
    let root = fixture(ManifestKind::Worktree);
    let branch = fixture(ManifestKind::DefaultBranch);
    let mut cases = vec![case("fresh", &root, value(ROOT), "")];
    cases.push(Case {
        bytes: None,
        ..case("missing", &root, value(ROOT), "missing")
    });
    for (name, bytes) in [
        ("invalid-utf8", b"{\"data\":\"\xff\"}".as_slice()),
        ("truncated", b"{\"data\":{"),
        ("trailing", b"{\"data\":{}}x"),
        ("wrong-data-type", br#"{"schema":1,"data":[]}"#),
        ("wrong-root-type", b"[]"),
    ] {
        cases.push(Case {
            bytes: Some(bytes.to_vec()),
            ..case(name, &root, value(ROOT), "unreadable")
        });
    }
    for (name, key, bad, reason) in [
        ("schema-before-tool", "schema", json!(1), "older map format"),
        (
            "inputs-before-tool",
            "inputs",
            json!([]),
            "older map format",
        ),
        (
            "manifest-before-tool",
            "manifest",
            Value::Null,
            "older map format",
        ),
        (
            "outer-tool-before-digest",
            "tool",
            json!("tool-forged"),
            "tool changed",
        ),
        (
            "data-before-worktree",
            "data",
            json!({}),
            "result digest mismatch",
        ),
        (
            "manifest-before-worktree",
            "manifest_digest",
            json!("bad"),
            "result digest mismatch",
        ),
    ] {
        let mut stored = root.clone();
        stored[key] = bad;
        let mut expected = value(ROOT);
        expected["worktree"] = json!("worktree-b");
        if reason == "older map format" {
            expected["tool"] = json!("tool-new");
        }
        if key == "tool" {
            stored["result"] = json!("bad");
        }
        cases.push(case(name, &stored, expected, reason));
    }
    let mut stored = root.clone();
    stored["manifest"]["tool"] = json!("tool-forged");
    cases.push(case(
        "inner-tool-before-digest",
        &stored,
        value(ROOT),
        "tool changed",
    ));

    let mut expected = value(ROOT);
    for (key, different, reason) in [
        ("excluded_paths", json!([]), "excluded inputs changed"),
        ("untracked", json!([]), "working tree changed"),
        ("dirty", json!({}), "working tree changed"),
        ("config", json!("config-b"), "config changed"),
        ("ledgers", json!([]), "ledgers changed"),
        ("index", json!("index-b"), "index changed"),
        (
            "head",
            json!("fedcba9876543210"),
            "HEAD moved (map 0123456789ab, HEAD fedcba987654)",
        ),
        ("worktree", json!("worktree-b"), "worktree changed"),
    ] {
        expected[key] = different;
        cases.push(case(key, &root, expected.clone(), reason));
    }
    let mut expected = value(BRANCH);
    for (key, different, reason) in [
        ("remote", json!("upstream"), ""),
        (
            "head",
            json!("fedcba9876543210"),
            "default branch moved (map 0123456789ab, fetched fedcba987654)",
        ),
        (
            "ref",
            json!("refs/remotes/origin/trunk"),
            "default branch changed",
        ),
        ("worktree", json!("worktree-b"), "worktree changed"),
    ] {
        expected[key] = different;
        cases.push(case(key, &branch, expected.clone(), reason));
    }

    let mut stored = root.clone();
    stored["manifest"].as_object_mut().unwrap().remove("config");
    stored["manifest_digest"] =
        json!("a1a70aefe8bda831274776918a65dcc482e7fe9550da97f2303a0427ede17b5f");
    cases.push(case("missing config equals null", &stored, value(ROOT), ""));

    let mut stored = root.clone();
    stored["data"] = value(UNICODE);
    stored["result"] = json!(UNICODE_DIGEST);
    stored["updated_at"] = json!(123);
    cases.push(case(
        "unicode and unavailable counts",
        &stored,
        value(ROOT),
        "",
    ));
    stored["schema"] = json!(2.0);
    let equivalent = serde_json::to_string(&stored)
        .unwrap()
        .replace('𐀀', r"\ud800\udc00")
        .replace("한글", r"\ud55c\uae00");
    cases.push(Case {
        bytes: Some(equivalent.into_bytes()),
        ..case(
            "escaped unicode and numeric schema",
            &stored,
            value(ROOT),
            "",
        )
    });

    let mut stored = root.clone();
    stored["data"]["excluded_paths"] = json!(
        (0..105)
            .rev()
            .map(|n| format!("링크{n:03}"))
            .chain(["링크000".into()])
            .collect::<Vec<_>>()
    );
    stored["data"]["db"] = json!({"unparsed": (1..=25).map(|line| json!({
        "file": "schema.sql", "line": line, "reason": if line == 1 { "🚀".repeat(500) } else { "review".into() }
    })).collect::<Vec<_>>()});
    seal(&mut stored, "data", "result");
    cases.push(case("bounded coverage", &stored, value(ROOT), ""));
    stored["commit"] = json!("different-outer-commit");
    cases.push(case("identity defaults", &stored, value(ROOT), ""));
    cases
}

fn compare(case: &Case) -> Value {
    let read = case
        .bytes
        .as_deref()
        .map_or(MapRead::Missing, MapRead::Bytes);
    let expected = ExpectedManifest::new(case.expected.as_object().unwrap(), case.kind).unwrap();
    let judgment = validate(read, expected, usize::MAX);
    let output_allowed =
        case.usable && (matches!(case.kind, ManifestKind::Worktree) || case.reason.is_empty());
    assert_eq!(judgment.decision().reason(), case.reason, "{}", case.name);
    assert_eq!(judgment.has_stored(), case.has_stored, "{}", case.name);
    assert_eq!(judgment.output().is_some(), output_allowed, "{}", case.name);
    assert_eq!(
        judgment.incremental().is_some(),
        case.usable,
        "{}",
        case.name
    );
    json!({
        "reason": judgment.decision().reason(), "has_stored": judgment.has_stored(),
        "output": judgment.output(), "incremental": judgment.incremental(),
        "summary": judgment.status_summary(),
    })
}

#[test]
fn matches_pinned_map_bytes_and_observations() {
    for (serialized, digest) in [
        (ROOT, ROOT_DIGEST),
        (DATA, DATA_DIGEST),
        (BRANCH, BRANCH_DIGEST),
        (UNICODE, UNICODE_DIGEST),
    ] {
        let decoded =
            wiki_state_decode::decode_state_record(serialized.as_bytes(), serialized.len())
                .unwrap();
        let bytes = canonical_json::canonical(&decoded);
        assert_eq!(bytes.as_bytes(), serialized.as_bytes());
        assert_eq!(canonical_json::digest(&decoded), format!("sha256:{digest}"));
    }
    for case in cases() {
        let actual = compare(&case);
        let summary = &actual["summary"];
        match case.name {
            "fresh" => assert_eq!(
                summary,
                &json!({
                    "commit": value(ROOT)["head"], "updated_at": TIMESTAMP, "files": 2, "manifest": ROOT_DIGEST,
                    "tool": "tool-a", "result": DATA_DIGEST, "dirty": 1, "untracked": 2,
                    "includes_uncommitted": true, "excluded_paths": ["link"], "excluded_total": 1, "sql_unparsed": 0,
                    "warnings": ["OAH_IMPACT_INCOMPLETE: incomplete coverage; excluded symlink inputs: link; replace these symlinks with regular repository files and run oah impact refresh"],
                })
            ),
            "unicode and unavailable counts" => {
                assert_eq!(summary["files"], Value::Null);
                assert_eq!(summary["updated_at"], Value::Null);
            }
            "bounded coverage" | "identity defaults" => {
                assert_eq!(summary["excluded_total"], 105);
                assert_eq!(summary["excluded_paths"].as_array().unwrap().len(), 100);
                assert_eq!(summary["excluded_paths"][0], "링크000");
                assert_eq!(summary["excluded_paths"][99], "링크099");
                assert_eq!(summary["sql_unparsed"], 25);
                let warnings = summary["warnings"].as_array().unwrap();
                assert_eq!(warnings.len(), 20);
                for warning in &warnings[..2] {
                    let warning = warning.as_str().unwrap();
                    assert_eq!(warning.chars().count(), 500);
                    assert!(warning.ends_with('…'));
                }
                assert!(
                    warnings[19]
                        .as_str()
                        .unwrap()
                        .contains("schema.sql:19: review")
                );
                if case.name == "identity defaults" {
                    assert_eq!(summary["commit"], value(ROOT)["head"]);
                    assert_eq!(summary["updated_at"], Value::Null);
                    assert_eq!(summary["files"], Value::Null);
                    assert_eq!(summary["dirty"], 0);
                    assert_eq!(summary["untracked"], 0);
                    assert_eq!(summary["includes_uncommitted"], false);
                }
            }
            _ if !case.has_stored => assert_eq!(summary, &Value::Null, "{}", case.name),
            _ => {}
        }
    }
}

#[test]
fn rejects_unsupported_wire_values_and_keeps_the_validated_snapshot() {
    let root = value(ROOT);
    let expected =
        || ExpectedManifest::new(root.as_object().unwrap(), ManifestKind::Worktree).unwrap();
    let mut stored = fixture(ManifestKind::Worktree);
    let mut bytes = serde_json::to_vec(&stored).unwrap();
    assert_eq!(
        validate(MapRead::Unreadable, expected(), bytes.len()).decision(),
        &Decision::Unreadable
    );
    assert_eq!(
        validate(MapRead::Bytes(&bytes), expected(), bytes.len() - 1).decision(),
        &Decision::Unreadable
    );
    let validated = validate(MapRead::Bytes(&bytes), expected(), bytes.len());
    assert_eq!(validated.decision(), &Decision::Fresh);
    stored["data"]["files"] = json!({});
    bytes = serde_json::to_vec(&stored).unwrap();
    assert_eq!(
        validate(MapRead::Bytes(&bytes), expected(), bytes.len()).decision(),
        &Decision::DigestMismatch
    );
    assert_eq!(
        serde_json::to_value(validated.status_summary()).unwrap()["files"],
        2
    );

    stored["data"]["extra"] = json!(1.25);
    seal(&mut stored, "data", "result");
    let floating = serde_json::to_string(&stored).unwrap();
    for unsupported in [
        floating.clone(),
        floating.replace("1.25", "18446744073709551616"),
        floating.replace("1.25", "-9223372036854775809"),
        floating.replace("1.25", "1e400"),
        floating.replace("1.25", "NaN"),
        floating.replace("1.25", r#""\ud800""#),
        floating.replace("1.25", &format!("{}0{}", "[".repeat(63), "]".repeat(63))),
    ] {
        let result = validate(
            MapRead::Bytes(unsupported.as_bytes()),
            expected(),
            unsupported.len(),
        );
        assert_eq!(result.decision(), &Decision::Unreadable, "{unsupported}");
        assert!(result.output().is_none());
        assert!(result.incremental().is_none());
    }
}

const RELEASE: &str = "a02ace8a61a86562eced2d32a093739584f47150";
const ORACLE: &str = r#"
from hashlib import sha256
import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

assert sys.version_info[:2] == (3, 14)
src = Path(sys.argv[1]).resolve() / 'src'
for name, expected in [
    ('oah/impact/mapstore.py', 'fa185e534d27dbe387e85046bec473ed40c95d7bfa99001489f30a2d04a3277f'),
    ('oah/project_tools_impact.py', '98d38ece65ad0d368bb05d05d9a4b0c30500c1e1d59f7d28a8e5f36a2ace16dc'),
]:
    assert sha256((src / name).read_bytes()).hexdigest() == expected
sys.path.insert(0, str(src))
from oah import __version__, project_tools_impact
from oah.impact import mapstore
assert __version__ == '1.7.14'
request = json.load(sys.stdin.buffer)
with TemporaryDirectory() as tmp:
    snapshots = []
    for i, (raw, current, branch) in enumerate(request['cases']):
        path = Path(tmp) / str(i)
        if raw is not None:
            path.write_bytes(bytes(raw))
        order = mapstore.REF_ORDER if branch else mapstore.MANIFEST_ORDER
        stored, reason, incremental = mapstore._judge(path, current, order)
        usable = stored is not None and (not reason if branch else reason not in project_tools_impact.UNUSABLE_REASONS)
        info = mapstore._info(stored, path, 'stale' if reason else 'fresh') if stored is not None else None
        snapshots.append(dict(reason=reason, has_stored=stored is not None, output=stored if usable else None,
                              incremental=[stored['data'], stored['inputs']] if incremental else None,
                              summary=project_tools_impact._map_summary(info, stored) if info is not None else None))
print(json.dumps(dict(snapshots=snapshots, canonical=[
    [mapstore.canonical(json.loads(text)), mapstore.digest(json.loads(text))] for text in request['canonical']
])))
"#;

#[test]
#[ignore = "requires CPython 3.14 and the released checkout via OAH_IMPACT_ORACLE"]
fn matches_the_released_mapstore_and_status_summary() {
    let checkout =
        std::env::var_os("OAH_IMPACT_ORACLE").expect("path to the released Python checkout");
    let head = Command::new("git")
        .arg("-C")
        .arg(&checkout)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert!(head.status.success());
    assert_eq!(std::str::from_utf8(&head.stdout).unwrap().trim(), RELEASE);
    let cases = cases();
    let request = json!({
        "canonical": [ROOT, DATA, BRANCH, UNICODE],
        "cases": cases.iter().map(|case| json!([
            case.bytes, case.expected, matches!(case.kind, ManifestKind::DefaultBranch)
        ])).collect::<Vec<_>>(),
    });
    let mut python = Command::new("python3.14")
        .args(["-I", "-S", "-B", "-c", ORACLE])
        .arg(checkout)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    python
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&request).unwrap())
        .unwrap();
    let result = python.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let released: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(
        released["canonical"],
        json!([
            [ROOT, ROOT_DIGEST],
            [DATA, DATA_DIGEST],
            [BRANCH, BRANCH_DIGEST],
            [UNICODE, UNICODE_DIGEST]
        ])
    );
    let snapshots = released["snapshots"].as_array().unwrap();
    assert_eq!(snapshots.len(), cases.len());
    for (case, snapshot) in cases.iter().zip(snapshots) {
        assert_eq!(&compare(case), snapshot, "{}", case.name);
    }
}
