#[path = "../src/impact_rows.rs"]
mod impact_rows;

use impact_rows::{FoundIn, RerunEntry, Row, cap, merge_maps, rank, rerun_plan};
use num_bigint::BigInt;
use oah_core::project_tools::runner::QueryBinding::{self, Exec, Link, Mention, Pin};
use oah_core::project_tools::runner::QueryLayer::{
    self, Cochange, Db, Gates, Graph, Lexical, Wiki,
};
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

fn row(
    binding: QueryBinding,
    layer: QueryLayer,
    source: &str,
    line: Option<i64>,
    target: &str,
    score: i64,
) -> Row {
    Row {
        binding,
        layer,
        kind: "workflow".into(),
        source: source.into(),
        line: line.map(BigInt::from),
        target: target.into(),
        detail: "reference".into(),
        score: score.into(),
    }
}

fn ordinary_rows() -> Vec<Row> {
    vec![
        row(Mention, Cochange, "docs/first.md", None, "a.py", 100),
        row(Exec, Lexical, "ci.yml", Some(9), "b.py", 2),
        row(Link, Wiki, "docs/wiki.md", None, "a.py", 5),
        row(Pin, Gates, "GATES.md#G1", None, "a.py", 0),
        row(Exec, Gates, "GATES.md#G2", None, "a.py", 0),
        row(Pin, Lexical, "workflow.yml", Some(3), "c.py", 200),
        row(Link, Lexical, "docs/lexical.md", Some(2), "a.py", 1),
        row(Link, Db, "db/schema.sql", Some(1), "a.py", 999),
        row(Mention, Graph, "docs/graph.md", None, "a.py", 6),
        row(Exec, Lexical, "build.yml", Some(2), "a.py", -1),
    ]
}

fn overlapping_maps() -> (Vec<Row>, Vec<Row>) {
    let shared = row(Exec, Lexical, "ci.yml", Some(2), "a.py", 1);
    let branch_only = row(Exec, Lexical, "release.yml", Some(2), "a.py", 1);
    let worktree = vec![
        shared.clone(),
        Row {
            kind: "test".into(),
            ..shared.clone()
        },
        shared.clone(),
        Row {
            detail: "another reference".into(),
            ..shared.clone()
        },
        row(Pin, Lexical, "ci.yml", Some(2), "a.py", 1),
        row(Exec, Lexical, "ci.yml", Some(2), "b.py", 9),
        row(Exec, Lexical, "ci.yml", Some(4), "a.py", 1),
        row(Link, Gates, "ci.yml", Some(2), "ignored.py", 0),
    ];
    let branch = vec![
        Row {
            score: 99.into(),
            ..shared.clone()
        },
        branch_only.clone(),
        Row {
            score: 100.into(),
            ..branch_only.clone()
        },
        row(Mention, Lexical, "ci.yml", Some(2), "a.py", 1_000),
        Row {
            layer: Gates,
            ..shared
        },
        row(Exec, Lexical, "release.yml", Some(2), "c.py", 1),
        branch_only,
    ];
    (worktree, branch)
}

#[test]
fn ranks_by_binding_layer_score_and_source() {
    let rows = ordinary_rows();
    assert_eq!(
        rank(&rows),
        [3, 5, 4, 1, 9, 6, 7, 2, 8, 0].map(|i| &rows[i])
    );
}

#[test]
fn caps_weak_rows_in_input_order_and_keeps_all_strong_rows() {
    let rows = ordinary_rows();
    let strong = [1, 3, 4, 5, 9].map(|i| &rows[i]);
    assert_eq!(cap(&rows, &1.into(), true), (strong.to_vec(), 5, 0));

    let ranked_strong = [3, 5, 4, 1, 9].map(|i| &rows[i]);
    let (shown, total, overflow) = cap(&rows, &1.into(), false);
    assert_eq!(shown, [3, 5, 4, 1, 9, 0].map(|i| &rows[i]));
    assert_eq!((total, overflow), (10, 4));
    for limit in -2..=12 {
        let (shown, total, overflow) = cap(&rows, &limit.into(), false);
        let weak_count = limit.clamp(0, 5) as usize;
        assert_eq!(&shown[..strong.len()], &ranked_strong, "limit {limit}");
        assert_eq!(
            (shown.len(), total, overflow),
            (5 + weak_count, 10, 5 - weak_count)
        );
    }
}

#[test]
fn merges_overlaps_with_the_released_duplicate_rules() {
    let (worktree, branch) = overlapping_maps();
    let merged = merge_maps(&worktree, &branch);
    use FoundIn::{Both, DefaultBranch, Worktree};
    assert_eq!(
        merged.found,
        [
            (&worktree[0], Both),
            (&worktree[1], Both),
            (&worktree[3], Both),
            (&worktree[4], Worktree),
            (&worktree[5], Worktree),
            (&worktree[6], Worktree),
            (&worktree[7], Worktree),
            (&branch[1], DefaultBranch),
            (&branch[3], DefaultBranch),
            (&branch[4], DefaultBranch),
            (&branch[5], DefaultBranch),
        ]
    );
    assert_eq!(
        merged.ranked,
        [
            &worktree[4],
            &branch[4],
            &worktree[5],
            &worktree[3],
            &worktree[0],
            &worktree[1],
            &worktree[6],
            &branch[1],
            &branch[5],
            &worktree[7],
            &branch[3],
        ]
    );
    assert!(std::ptr::eq(merged.ranked[4], &worktree[0]));
}

#[test]
fn groups_reruns_by_location_using_the_first_ranked_binding() {
    let (worktree, branch) = overlapping_maps();
    let rows = [worktree, branch].concat();
    assert_eq!(
        rerun_plan(&rows),
        [
            RerunEntry {
                source: "ci.yml",
                line: Some(&2.into()),
                binding: Pin,
                targets: vec!["a.py", "b.py"],
            },
            RerunEntry {
                source: "release.yml",
                line: Some(&2.into()),
                binding: Exec,
                targets: vec!["a.py", "c.py"],
            },
            RerunEntry {
                source: "ci.yml",
                line: Some(&4.into()),
                binding: Exec,
                targets: vec!["a.py"],
            },
        ]
    );
}

fn wide() -> BigInt {
    BigInt::from(1) << 160
}

fn boundary_maps() -> (Vec<Row>, Vec<Row>) {
    let absent = row(Exec, Lexical, "check.yml", None, "src/\u{1f680}.py", 0);
    let zero = Row {
        line: Some(BigInt::ZERO),
        ..absent.clone()
    };
    let rows = vec![
        zero,
        absent.clone(),
        Row {
            line: Some(wide()),
            ..absent.clone()
        },
        Row {
            line: Some(-wide()),
            ..absent.clone()
        },
        Row {
            score: -wide(),
            ..absent.clone()
        },
        Row {
            score: wide(),
            ..absent.clone()
        },
        Row {
            source: "\u{1f680}.yml".into(),
            ..absent.clone()
        },
        Row {
            source: "\u{e000}.yml".into(),
            ..absent.clone()
        },
        Row {
            target: "src/\u{e9}.py".into(),
            ..absent.clone()
        },
        Row {
            target: "src/e\u{301}.py".into(),
            ..absent.clone()
        },
        Row {
            detail: "z\0".into(),
            ..absent.clone()
        },
        Row {
            detail: "\0z".into(),
            ..absent.clone()
        },
    ];
    (rows, vec![absent])
}

const RELEASED: &str = "a02ace8a61a86562eced2d32a093739584f47150";
const ORACLE: &str = r#"
from hashlib import sha256
import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

assert sys.version_info[:2] == (3, 14)
src = Path(sys.argv[1]).resolve() / 'src'
query_path = src / 'oah' / 'impact' / 'query.py'
assert sha256(query_path.read_bytes()).hexdigest() == 'e7d72446f73bcf0a972f9bb43a8f1b599773c6213f5bf64d5eea4a823df522b8'
sys.path.insert(0, str(src))
with TemporaryDirectory() as pycache:
    sys.pycache_prefix = pycache
    from oah.impact import query
assert Path(query.__file__).resolve() == query_path

def decode(row):
    row['score'] = int(row['score'])
    if row['line'] is not None:
        row['line'] = int(row['line'])
    return query.Row(**row)

def encode_line(item):
    return dict(item, line=None if item['line'] is None else str(item['line']))

def encode_row(row):
    return dict(encode_line(row.to_json()), score=str(row.score))

for worktree_raw, branch_raw, limits in json.load(sys.stdin):
    worktree = list(map(decode, worktree_raw))
    branch = list(map(decode, branch_raw))
    merged, found = query.merge_maps(worktree, branch)
    capped = []
    for limit in limits:
        for strong_only in (False, True):
            shown, total, overflow = query.cap(worktree, limit=int(limit), strong_only=strong_only)
            capped.append([list(map(encode_row, shown)), total, overflow])
    print(json.dumps(dict(rank=list(map(encode_row, query.rank(worktree))), cap=capped,
                          merge=list(map(encode_row, merged)),
                          found=[[encode_row(row), provenance] for row, provenance in found.items()],
                          rerun=list(map(encode_line, query.rerun_plan(worktree + branch))))))
"#;

fn encode_row(row: &Row) -> Value {
    json!({
        "binding": row.binding, "layer": row.layer, "kind": row.kind, "source": row.source,
        "line": row.line.as_ref().map(ToString::to_string), "target": row.target,
        "detail": row.detail, "score": row.score.to_string(),
    })
}

fn encode_rows<'a>(rows: impl IntoIterator<Item = &'a Row>) -> Vec<Value> {
    rows.into_iter().map(encode_row).collect()
}

fn observe(worktree: &[Row], branch: &[Row], limits: &[BigInt]) -> Value {
    let mut capped = Vec::new();
    for limit in limits {
        for strong_only in [false, true] {
            let (shown, total, overflow) = cap(worktree, limit, strong_only);
            capped.push(json!([encode_rows(shown), total, overflow]));
        }
    }
    let merged = merge_maps(worktree, branch);
    let found: Vec<_> = merged
        .found
        .into_iter()
        .map(|(row, provenance)| {
            let provenance = match provenance {
                FoundIn::Both => "both",
                FoundIn::Worktree => "worktree",
                FoundIn::DefaultBranch => "default-branch",
            };
            json!([encode_row(row), provenance])
        })
        .collect();
    let combined = [worktree, branch].concat();
    let rerun: Vec<_> = rerun_plan(&combined)
        .iter()
        .map(|entry| {
            json!({
                "source": entry.source, "line": entry.line.map(ToString::to_string),
                "binding": entry.binding, "targets": entry.targets,
            })
        })
        .collect();
    json!({
        "rank": encode_rows(rank(worktree)), "cap": capped, "merge": encode_rows(merged.ranked),
        "found": found, "rerun": rerun,
    })
}

#[test]
#[ignore = "requires CPython 3.14 and the released checkout via OAH_IMPACT_ORACLE"]
fn matches_the_released_python_row_operations() {
    let oracle =
        std::env::var_os("OAH_IMPACT_ORACLE").expect("path to the released Python checkout");
    let head = Command::new("git")
        .arg("-C")
        .arg(&oracle)
        .args(["rev-parse", "HEAD"])
        .output()
        .expect("read the Python checkout head");
    assert!(
        head.status.success(),
        "{}",
        String::from_utf8_lossy(&head.stderr)
    );
    assert_eq!(std::str::from_utf8(&head.stdout).unwrap().trim(), RELEASED);

    let (worktree, branch) = overlapping_maps();
    let (boundary, boundary_branch) = boundary_maps();
    let cases = [
        ("empty", vec![], vec![]),
        ("unsorted", ordinary_rows(), vec![]),
        ("branch only", vec![], branch.clone()),
        ("overlapping maps", worktree, branch),
        ("numeric and text boundaries", boundary, boundary_branch),
    ];
    let limits = [
        -wide(),
        (-1).into(),
        0.into(),
        1.into(),
        2.into(),
        8.into(),
        wide(),
    ];
    let limit_text: Vec<_> = limits.iter().map(ToString::to_string).collect();
    let input: Vec<_> = cases
        .iter()
        .map(|(_, worktree, branch)| {
            json!([encode_rows(worktree), encode_rows(branch), limit_text])
        })
        .collect();
    let mut child = Command::new("python3.14")
        .args(["-I", "-S", "-B", "-c", ORACLE])
        .arg(oracle)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run the released Python row oracle");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&input).unwrap())
        .unwrap();
    let output = child
        .wait_with_output()
        .expect("read the Python oracle output");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = std::str::from_utf8(&output.stdout).expect("UTF-8 oracle output");
    assert_eq!(output.lines().count(), cases.len());
    for ((name, worktree, branch), line) in cases.iter().zip(output.lines()) {
        let expected: Value = serde_json::from_str(line).expect("Python observation");
        let actual = observe(worktree, branch, &limits);
        for operation in ["rank", "cap", "merge", "found", "rerun"] {
            assert_eq!(
                actual[operation], expected[operation],
                "{name}: {operation}"
            );
        }
    }
    println!(
        "impact rows matched {}/{} fixtures at {RELEASED}",
        cases.len(),
        cases.len()
    );
}
