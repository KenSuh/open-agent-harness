use oah_core::scope::{outside, overlaps};
use serde_json::Value;

#[test]
fn phase0_overlap_corpus() {
    let cases: [(&[&str], &[&str]); 12] = [
        (&["src"], &["src/a.py"]),
        (&["src/a.py"], &["src"]),
        (&["src"], &["srcx"]),
        (&["SRC"], &["src/a.py"]),
        (&["repo"], &["docs"]),
        (&["docs"], &["repo"]),
        (&["Repo"], &["docs"]),
        (&["docs"], &["Repo"]),
        (&["Repo"], &["repo/src"]),
        (&["docs"], &["src"]),
        (&["docs", "tests"], &["src", "tests/unit"]),
        (&["src/a.py", "link/a.py"], &["link"]),
    ];
    let contract: Value =
        serde_json::from_str(include_str!("../../../conformance/v1.7.13/contract.json")).unwrap();
    let answers = contract["unit"]["answers"].as_array().unwrap();
    assert_eq!(cases.len(), answers.len());
    for (index, ((a, b), answer)) in cases.into_iter().zip(answers).enumerate() {
        assert_eq!(
            overlaps(a, b),
            answer.as_bool().unwrap(),
            "P0-{:02}",
            index + 1
        );
    }
}

#[test]
fn phase2_literal_paths_and_ordering() {
    assert!(overlaps(&["src/a.py"], &["src"]), "L07/L09");
    assert!(!overlaps(&["src/a.py"], &["srcx", "docs"]), "L12");
    assert!(overlaps(&["repo"], &["srcx", "docs"]), "L14");
    let aliases = ["src/a.py", "link/a.py"];
    assert!(overlaps(&aliases, &["src"]), "N01/N02");
    assert_eq!(
        outside(&aliases, [r"src\literal.py", "link/a.py", "src/a.py"]),
        [r"src\literal.py"],
        "N01/N03"
    );
    assert_eq!(
        outside(&["src/a.py"], ["link/a.py", "src/a.py"]),
        ["link/a.py"]
    );

    assert_eq!(
        outside(
            &["src"],
            [
                "SRC/a.py",
                "docs/older.md",
                "srcx/c.py",
                "src/a.py:zone",
                "docs/older.md"
            ]
        ),
        ["docs/older.md", "srcx/c.py", "docs/older.md"],
        "F06/F07 with reordered and repeated out-of-scope paths",
    );
    assert_eq!(outside(&["Repo"], ["repo/a", "docs/a"]), ["docs/a"]);
    assert!(
        outside(
            &["src", "repo"],
            std::iter::from_fn(|| panic!("repo read a Git path"))
        )
        .is_empty()
    );
}

#[test]
fn nfc_precedes_full_default_case_folding() {
    assert!(overlaps(&["문서/한글"], &["문서/한글/a.md"]));
    assert!(overlaps(&["Straße"], &["STRASSE"]));
    assert!(overlaps(&["ΟΣ"], &["ος"]));
    assert!(outside(&["Straße/ﬃ", "문서"], ["STRASSE/FFI", "문서/a.md"]).is_empty());
    assert_eq!(outside(&["a"], ["ａ"]), ["ａ"]);
    assert!(overlaps(&["α\u{345}\u{301}"], &["άι"]));
}

#[test]
fn empty_and_noncanonical_strings_are_literal() {
    assert!(!overlaps(&[], &[]));
    assert!(!overlaps(&["Repo"], &[]));
    assert!(overlaps(&[], &["repo"]));
    assert!(!overlaps(&[""], &["src"]));
    assert!(!overlaps(&["/src"], &["src"]));
    assert!(!overlaps(&["src/"], &["src/a.py"]));
    assert!(outside(&["src"], []).is_empty());
    assert_eq!(
        outside(&[], ["", "/src", "src/", "x\u{fffd}"]),
        ["", "/src", "src/", "x\u{fffd}"]
    );
    assert_eq!(
        outside(&["src"], ["", "/src", "src/", "src//a", "./src/a"]),
        ["", "/src", "./src/a"]
    );
    assert_eq!(
        outside(&["src/a"], ["src//a", "src/./a", "src/a/", r"src\a"]),
        ["src//a", "src/./a", r"src\a"]
    );
}
