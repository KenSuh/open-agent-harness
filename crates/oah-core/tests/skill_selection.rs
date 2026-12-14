use oah_core::config::{SourceTable, SourceValue, Value};
use oah_core::skills::selection::{file_kinds, matches, parse_rule};

fn raw<const N: usize>(fields: [(&str, SourceValue); N]) -> SourceValue {
    let mut table = SourceTable::new();
    for (key, value) in fields {
        table.insert(key, value);
    }
    table.into()
}

fn string(text: &str) -> SourceValue {
    Value::from(text).into()
}

fn list(items: &[&str]) -> SourceValue {
    Value::Array(items.iter().copied().map(Value::from).collect()).into()
}

fn tuple(items: &[&str]) -> SourceValue {
    SourceValue::Tuple(items.iter().copied().map(Value::from).collect())
}

#[test]
fn file_kinds_keep_python_suffix_and_folder_rules() {
    let table = [
        (".py", "python"),
        (".pyi", "python"),
        (".tsx", "react"),
        (".md", "markdown"),
    ];
    assert_eq!(
        file_kinds(
            &[
                "a.py",
                r"b\c.TSX",
                "d.md",
                "src",
                "repo",
                "x.unknown",
                "a.pyi"
            ],
            &table,
        ),
        (vec!["markdown", "python", "react"], vec!["src", "repo"])
    );

    let scope = [
        r"C:\src\Report.PY\.",
        "/p/.env",
        "second\\folder\\",
        "/p/..env",
        "dir.name/./",
        "/p/archive.TAR.gz",
        "/p/never.unknown",
        "quarter.",
        ".config.yml",
        "",
        "A/.//",
        "/",
        "\\",
        "repo/",
        ".",
        "/p/..",
        "second\\folder\\",
        "file.ΟΣ",
        "primary.Z",
        "empty.es",
    ];
    let table = [
        (".py", "earlier"),
        (".PY", "Python"),
        (".env", "double-dot"),
        (".tar.gz", "compound"),
        (".GZ", "gzip"),
        (".", "trailing-dot"),
        (".yml", "config"),
        (".ος", "sigma"),
        (".z", "Keep Case"),
        (".es", ""),
    ];
    assert_eq!(
        file_kinds(&scope, &table),
        (
            vec![
                "",
                "Keep Case",
                "Python",
                "config",
                "double-dot",
                "gzip",
                "sigma"
            ],
            vec![
                "/p/.env",
                "second\\folder\\",
                "quarter.",
                "",
                "A/.//",
                "/",
                "\\",
                "repo/",
                ".",
                "/p/..",
                "second\\folder\\",
            ],
        )
    );
    assert_eq!(file_kinds(&[], &table), (vec![], vec![]));
    assert_eq!(file_kinds(&["x.py", "src"], &[]), (vec![], vec!["src"]));
}

#[test]
fn parsing_preserves_names_and_normalizes_only_predicates_and_reason() {
    let single = parse_rule(&raw([("skill", string("Helper:Mixed Case"))])).unwrap();
    assert_eq!(single.skills, ["Helper:Mixed Case"]);
    assert!(single.kinds.is_empty());
    assert!(single.stages.is_empty());
    assert!(single.risks.is_empty());
    assert!(single.file_kinds.is_empty());
    assert_eq!(single.reason, "selected by a rule");

    let names = ["Fallback", "plugin:Primary", "Fallback", " "];
    for skill in [list(&names), tuple(&names)] {
        let parsed = parse_rule(&raw([
            ("skill", skill),
            ("kinds", tuple(&["DOCS", "İ", "ΟΣ", " DOCS ", ""])),
            ("stages", list(&["INITIAL", "Review", "INITIAL"])),
            ("risks", tuple(&[])),
            ("file_kinds", list(&["WeB", "React"])),
            (
                "reason",
                string("\u{1c}\u{3000}Mixed\n  reason\u{1f}\u{a0}"),
            ),
        ]))
        .unwrap();
        assert_eq!(parsed.skills, names);
        assert_eq!(parsed.kinds, ["docs", "i\u{307}", "ος", " docs ", ""]);
        assert_eq!(parsed.stages, ["initial", "review", "initial"]);
        assert!(parsed.risks.is_empty());
        assert_eq!(parsed.file_kinds, ["web", "react"]);
        assert_eq!(parsed.reason, "Mixed\n  reason");
    }
    for reason in ["", "\u{1c}\u{3000}\u{1f}"] {
        let parsed =
            parse_rule(&raw([("skill", string(" ")), ("reason", string(reason))])).unwrap();
        assert_eq!(parsed.skills, [" "]);
        assert_eq!(parsed.reason, "selected by a rule");
    }
}

#[test]
fn malformed_rules_are_rejected() {
    for input in [
        SourceValue::None,
        string("tdd"),
        list(&["tdd"]),
        tuple(&["tdd"]),
        raw([]),
    ] {
        assert_eq!(parse_rule(&input), None, "{input:?}");
    }
    for skill in [
        SourceValue::None,
        Value::from(3_i64).into(),
        string(""),
        list(&[]),
        tuple(&[]),
        list(&["ok", ""]),
        Value::Array(vec![Value::from("ok"), Value::from(3_i64)]).into(),
        SourceValue::Tuple(vec![Value::from("ok"), Value::from(true)]),
    ] {
        let input = raw([("skill", skill)]);
        assert_eq!(parse_rule(&input), None, "{input:?}");
    }
    for field in ["kinds", "stages", "risks", "file_kinds"] {
        for value in [
            string("docs"),
            SourceValue::None,
            raw([]),
            Value::Array(vec![Value::from("ok"), Value::from(true)]).into(),
            SourceValue::Tuple(vec![Value::from(3_i64)]),
        ] {
            let input = raw([("skill", string("ok")), (field, value)]);
            assert_eq!(parse_rule(&input), None, "{input:?}");
        }
    }
    for (field, value) in [
        ("reason", SourceValue::None),
        ("reason", list(&["text"])),
        ("reason", Value::from(3_i64).into()),
        ("Kinds", list(&[])),
        ("unknown", string("ignored?")),
    ] {
        let input = raw([("skill", string("ok")), (field, value)]);
        assert_eq!(parse_rule(&input), None, "{input:?}");
    }
}

#[test]
fn matching_compares_actual_labels_verbatim_and_orders_criteria() {
    let rule = parse_rule(&raw([
        ("file_kinds", list(&["WEB", "react", "WEB", "config"])),
        ("risks", list(&["HIGH"])),
        ("stages", tuple(&["INITIAL"])),
        ("kinds", list(&["DOCS"])),
        ("reason", string("prefer the relevant skill")),
        ("skill", string("helper")),
    ]))
    .unwrap();
    let kinds = ["web", "REACT", "react", "web", "other"];
    assert_eq!(
        matches(&rule, "docs", "initial", "high", &kinds).as_deref(),
        Some("kind docs, stage initial, risk high, file kinds react, web")
    );
    assert_eq!(
        matches(&rule, "docs", "initial", "high", &["web"]).as_deref(),
        Some("kind docs, stage initial, risk high, file kinds web")
    );
    for (kind, stage, risk, kinds) in [
        ("DOCS", "initial", "high", kinds.as_slice()),
        ("docs", "review", "high", kinds.as_slice()),
        ("docs", "initial", "low", kinds.as_slice()),
        ("docs", "initial", "high", ["REACT", "other"].as_slice()),
        ("docs", "initial", "high", [].as_slice()),
    ] {
        assert_eq!(matches(&rule, kind, stage, risk, kinds), None);
    }

    let any = parse_rule(&raw([("skill", string("helper")), ("kinds", list(&[]))])).unwrap();
    assert_eq!(matches(&any, "", "", "", &[]).as_deref(), Some("always"));

    let empty = parse_rule(&raw([("skill", string("helper")), ("kinds", list(&[""]))])).unwrap();
    assert_eq!(matches(&empty, "", "", "", &[]).as_deref(), Some("kind "));
    assert_eq!(matches(&empty, "docs", "", "", &[]), None);
}
