use std::collections::{BTreeMap, BTreeSet};

use oah_core::impact_order::{CANDIDATE_LIMIT, apply_scores, candidate_labels};
use oah_core::project_tools::impact_map_manifest::query_rows::Row;
use oah_core::project_tools::runner::{
    QueryBinding::{self, Exec, Link, Mention, Pin},
    QueryLayer::{self, Cochange, Db, Gates, Graph, Lexical, Wiki},
};

fn row(binding: QueryBinding, layer: QueryLayer, source: &str, line: Option<i64>) -> Row {
    Row {
        binding,
        layer,
        kind: "CANARY-KIND".into(),
        source: source.into(),
        line: line.map(Into::into),
        target: "CANARY-TARGET/example.py".into(),
        detail: "CANARY-DETAIL".into(),
        score: 1.into(),
    }
}

fn scores(values: &[(&str, f64)]) -> BTreeMap<String, f64> {
    values
        .iter()
        .map(|&(name, score)| (name.into(), score))
        .collect()
}

fn assert_order(actual: &[&Row], original: &[&Row], expected: &[usize]) {
    assert_eq!(actual.len(), original.len());
    assert_eq!(actual.len(), expected.len());
    for (slot, (&actual, &index)) in actual.iter().zip(expected).enumerate() {
        assert!(std::ptr::eq(actual, original[index]), "slot {slot}");
        assert_eq!(actual.binding, original[slot].binding);
    }
}

#[test]
fn v1_7_14_impact_order_fixture() {
    let rows = [
        row(Pin, Gates, "ci gate", None),
        row(Exec, Lexical, "Makefile", Some(3)),
        row(Link, Lexical, "docs/a.md", Some(4)),
        row(Link, Db, "db/001.sql", Some(9)),
        row(Link, Lexical, "src/b.py", Some(7)),
        row(Link, Wiki, "docs/wiki/c.md", None),
        row(Mention, Graph, "src/d.py", None),
        row(Mention, Db, "db/002.sql", Some(2)),
        row(Mention, Cochange, "tests/test_e.py", None),
        row(Mention, Lexical, "src/f.py", Some(1)),
    ];
    let refs: Vec<_> = rows.iter().collect();
    let files: BTreeSet<_> = rows.iter().map(|row| row.source.as_str()).collect();
    let known = |path: &str| files.contains(path);
    assert_eq!(
        candidate_labels(&refs, known, 50),
        [
            "docs/a.md:4",
            "src/b.py:7",
            "docs/wiki/c.md",
            "src/d.py",
            "tests/test_e.py",
            "src/f.py:1"
        ]
    );
    let order = apply_scores(
        &refs,
        known,
        50,
        &scores(&[
            ("docs/a.md:4", 0.1),
            ("src/b.py:7", 0.9),
            ("docs/wiki/c.md", 0.5),
            ("src/d.py", 0.2),
            ("tests/test_e.py", 0.3),
            ("src/f.py:1", 0.8),
            ("ci gate", 9.0),
            ("Makefile:3", 9.0),
            ("db/001.sql:9", 9.0),
            ("db/002.sql:2", 9.0),
        ]),
    );
    assert_order(&order, &refs, &[0, 1, 4, 3, 5, 2, 9, 7, 8, 6]);
}

#[test]
fn keeps_duplicate_missing_and_over_limit_slots_and_stable_ties() {
    let rows = [
        row(Link, Lexical, "docs/z.md", None),
        row(Mention, Graph, "source/first.rs", None),
        row(Link, Gates, "ci/gate.yml", None),
        row(Link, Wiki, "docs/z.md", None),
        row(Link, Wiki, "docs/missing-score.md", None),
        row(Mention, Cochange, "source/second.rs", None),
        row(Link, Graph, "docs/a.md", None),
        row(Mention, Cochange, "source/top.rs", None),
        row(Link, Db, "db/schema.sql", None),
        row(Link, Wiki, "docs/top.md", None),
        row(Mention, Lexical, "docs/z.md", None),
        row(Link, Wiki, "docs/overflow.md", None),
    ];
    let refs: Vec<_> = rows.iter().collect();
    assert_eq!(
        candidate_labels(&refs, |_| true, 7),
        [
            "docs/z.md",
            "source/first.rs",
            "docs/missing-score.md",
            "source/second.rs",
            "docs/a.md",
            "source/top.rs",
            "docs/top.md",
        ]
    );
    let order = apply_scores(
        &refs,
        |_| true,
        7,
        &scores(&[
            ("docs/z.md", -0.0),
            ("docs/a.md", 0.0),
            ("docs/top.md", 1.0),
            ("source/first.rs", -0.25),
            ("source/second.rs", -0.25),
            ("source/top.rs", 95.0),
            ("docs/overflow.md", 99.0),
            ("ci/gate.yml", 99.0),
            ("db/schema.sql", 99.0),
        ]),
    );
    assert_order(&order, &refs, &[9, 7, 2, 3, 4, 1, 0, 5, 8, 6, 10, 11]);
}

#[test]
fn candidate_membership_line_bounds_and_path_screening() {
    let mut rejected = vec![
        "",
        "/abs/x.py",
        "~/x.py",
        "../x.py",
        "a/../x.py",
        "./x.py",
        "a/./x.py",
        "a//x.py",
        "a/x.py/",
        r"a\x.py",
        "C:/x.py",
        "C:x.py",
        "a/x.py:1",
        "a\nb.py",
        "a\x00b.py",
        "a\x7fb.py",
        "docs/security\u{a0}find-generic-password",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect::<Vec<_>>();
    rejected.extend([
        ["a-", "Users", "sample", "x.py"].join("/"),
        ["a-", "home", "\u{e9}", "x.py"].join("/"),
        ["docs/APP_TOKEN", "abcdefghijkl"].join("="),
        ["docs/APP_PASSWORD", "'alpha beta 12'"].join("="),
        format!("docs/{}.md", "\u{e9}".repeat(193)),
        format!("docs/sk-{}.md", "a".repeat(24)),
        format!("docs/ghp_{}.md", "a".repeat(36)),
        format!("docs/github_pat_{}.md", "a".repeat(22)),
        format!("docs/xoxb-{}.md", "a".repeat(10)),
        format!("docs/AKIA{}.md", "A".repeat(16)),
        ["docs/-----BEGIN", "PRIVATE KEY-----"].join(" "),
    ]);
    let boundary = format!("docs/{}.md", "\u{e9}".repeat(192));
    let mut rows: Vec<_> = rejected
        .iter()
        .map(|path| row(Mention, Cochange, path, None))
        .collect();
    rows.extend([
        row(Mention, Graph, "unknown/x.py", None),
        row(Mention, Graph, "OK.py", None),
        row(Mention, Cochange, "ok.py", Some(0)),
        row(Mention, Cochange, "ok.py", Some(-1)),
        row(Mention, Cochange, "ok.py", Some(10_000_001)),
        row(Mention, Cochange, "ok.py", Some(i64::MAX)),
        row(Mention, Gates, "ok.py", None),
        row(Link, Db, "ok.py", None),
        row(Pin, Lexical, "ok.py", None),
        row(Exec, Lexical, "ok.py", None),
        row(Mention, Cochange, "ok.py", None),
        row(Mention, Graph, "ok.py", None),
        row(Link, Lexical, "ok.py", Some(12)),
        row(Mention, Lexical, "ok.py", Some(12)),
        row(Link, Lexical, "ok.py", Some(10_000_000)),
        row(Link, Wiki, &boundary, None),
        row(Link, Wiki, "docs/home/sample.md", None),
        row(Link, Lexical, "docs/TOKEN=${SAMPLE_VALUE}", None),
    ]);
    let files: BTreeSet<_> = rows
        .iter()
        .map(|row| row.source.as_str())
        .filter(|path| !matches!(*path, "unknown/x.py" | "OK.py"))
        .collect();
    let refs: Vec<_> = rows.iter().collect();
    assert_eq!(
        candidate_labels(&refs, |path| files.contains(path), 50),
        [
            "ok.py",
            "ok.py:12",
            "ok.py:10000000",
            &boundary,
            "docs/home/sample.md",
            "docs/TOKEN=${SAMPLE_VALUE}",
        ]
    );
}

#[test]
fn candidate_limit_counts_eligible_unique_labels() {
    let rows: Vec<_> = (0..80)
        .map(|i| row(Mention, Cochange, &format!("src/m{i:03}.py"), None))
        .collect();
    let refs: Vec<_> = rows.iter().collect();
    assert!(candidate_labels(&refs, |_| true, 0).is_empty());
    for (limit, count) in [(3, 3), (50, 50), (500, CANDIDATE_LIMIT)] {
        assert_eq!(
            candidate_labels(&refs, |_| true, limit),
            rows[..count]
                .iter()
                .map(|row| row.source.as_str())
                .collect::<Vec<_>>()
        );
    }
    let order = apply_scores(
        &refs,
        |_| true,
        3,
        &scores(&[
            ("src/m000.py", 1.0),
            ("src/m002.py", 2.0),
            ("src/m003.py", 9.0),
        ]),
    );
    let expected: Vec<_> = [2, 1, 0].into_iter().chain(3..80).collect();
    assert_order(&order, &refs, &expected);
}

#[test]
fn rejects_non_finite_selected_scores_and_ignores_unknown_scores() {
    let rows = [
        row(Link, Lexical, "src/a.rs", None),
        row(Link, Lexical, "src/b.rs", None),
        row(Link, Lexical, "src/c.rs", None),
    ];
    let refs: Vec<_> = rows.iter().collect();
    for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let order = apply_scores(
            &refs,
            |_| true,
            3,
            &scores(&[("src/a.rs", 0.0), ("src/b.rs", 1.0), ("src/c.rs", invalid)]),
        );
        assert_order(&order, &refs, &[0, 1, 2]);
    }
    let order = apply_scores(
        &refs,
        |path| path != "src/c.rs",
        3,
        &scores(&[("src/a.rs", 0.0), ("src/b.rs", 1.0), ("src/c.rs", f64::NAN)]),
    );
    assert_order(&order, &refs, &[1, 0, 2]);
}
