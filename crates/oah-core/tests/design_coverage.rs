use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use oah_core::{Coded, design_coverage as coverage};
use serde_json::{Value, json};

#[test]
fn empty_snapshot_and_edited_part() {
    for (lang, title) in [("en", "# Coverage"), ("ko", "# 설계 범위 점검")] {
        let record = coverage::empty(lang).unwrap();
        let rendered = coverage::render(&record);
        let json: Value = serde_json::from_str(&coverage::canonical_json(&record)).unwrap();
        assert_eq!(coverage::validate(json).unwrap(), record);
        assert_eq!(coverage::read(&BTreeMap::new(), lang).unwrap(), record);
        assert!(rendered.starts_with(title));
        assert_eq!(coverage::parse(&rendered).unwrap(), record);
        let crlf = format!("\u{feff}{}\r\n\r\n", rendered.replace('\n', "\r\n"));
        let texts = BTreeMap::from([("coverage".to_owned(), crlf)]);
        assert_eq!(
            coverage::read(&texts, "ignored-with-stored-record").unwrap(),
            record
        );
        let edited = rendered.replacen(title, "# Changed", 1);
        assert_eq!(
            coverage::parse(&edited).unwrap_err().code(),
            coverage::EDITED_CODE
        );
        let malformed = rendered.replace("\"version\":1", "\"version\":1,\"version\":1");
        assert_eq!(
            coverage::parse(&malformed).unwrap_err().code(),
            coverage::INVALID_CODE
        );
    }
}

#[test]
fn malformed_members_are_refused_without_panicking() {
    let record = coverage::empty("en").unwrap();
    let mut value: Value = serde_json::from_str(&coverage::canonical_json(&record)).unwrap();
    value["lang"] = json!([]);
    assert_eq!(
        coverage::validate(value).unwrap_err().code(),
        coverage::INVALID_CODE
    );

    let rendered = coverage::render(&record);
    let (head, _) = rendered.split_once("```oah-coverage\n").unwrap();
    for block in [
        "NaN\n```\n",
        "{}\n```\nextra",
        "{}\nunfinished",
        "{}\n{}\n```\n",
    ] {
        let raw = format!("{head}```oah-coverage\n{block}");
        assert_eq!(
            coverage::parse(&raw).unwrap_err().code(),
            coverage::INVALID_CODE
        );
    }
    let envelope = json!({
        "version": 1,
        "expected": {"project": "synthetic", "design": "demo", "digest": format!("sha256:{}", "a".repeat(64)), "revision": 1},
        "ops": [{"op": "clear-recheck", "stage": "purpose"}],
    });
    assert_eq!(
        coverage::check_envelope(&envelope).unwrap_err().code(),
        coverage::INVALID_CODE
    );
}

fn project(record: &coverage::CoverageRecord) -> Value {
    json!({"canonical": coverage::canonical_json(record), "render": coverage::render(record)})
}

#[test]
#[ignore = "requires CPython 3.14 and OAH_DESIGN_REFERENCE pointing at the pinned v1.7.14 archive"]
fn replay_coverage_against_pinned_python() {
    let oracle = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/design_coverage_oracle.py");
    let python = std::env::var_os("OAH_DESIGN_PYTHON").unwrap_or_else(|| "python3.14".into());
    let output = Command::new(python)
        .args(["-I", "-S", "-B"])
        .arg(oracle)
        .arg(std::env::var_os("OAH_DESIGN_REFERENCE").expect("pinned v1.7.14 archive"))
        .output()
        .expect("run pinned coverage oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut count = 0;
    for line in std::str::from_utf8(&output.stdout).unwrap().lines() {
        let case: Value = serde_json::from_str(line).unwrap();
        let input = &case["input"];
        let lang = case["lang"].as_str().unwrap();
        let actual = match case["operation"].as_str().unwrap() {
            "empty" => coverage::empty(lang).map(|record| project(&record)),
            "validate" => coverage::validate(input.clone()).map(|record| project(&record)),
            "parse" => coverage::parse(input.as_str().unwrap()).map(|record| project(&record)),
            "read" => coverage::read(&serde_json::from_value(input.clone()).unwrap(), lang)
                .map(|record| project(&record)),
            "ids" => Ok(json!([
                coverage::need_id(&input[0]),
                coverage::gap_id(input[1].as_object().unwrap())
            ])),
            "envelope" => coverage::check_envelope(input).map(|_| Value::Bool(true)),
            operation => panic!("unknown oracle operation {operation}"),
        }
        .unwrap_or_else(|error| json!({"code": error.code()}));
        let expected = &case["expected"];
        assert_eq!(
            actual, *expected,
            "coverage oracle case {lang}/{}",
            case["name"]
        );
        count += 1;
    }
    assert!(count >= 100, "only {count} oracle cases");
    println!("compared {count} synthetic cases with the pinned Python oracle");
}
