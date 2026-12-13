// 릴리스 설정 사례를 임시 프로젝트에서 읽어 값·진단과 파일 불변성을 확인한다.
#[path = "support/config_observer.rs"]
mod observer;

use serde_json::Value as Json;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

fn snapshot(root: &Path) -> Vec<(PathBuf, SystemTime, Vec<u8>)> {
    let mut paths = vec![root.to_owned()];
    let mut result = Vec::new();
    while let Some(path) = paths.pop() {
        let meta = path.symlink_metadata().unwrap();
        let bytes = if meta.is_dir() {
            paths.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
            Vec::new()
        } else {
            assert!(meta.is_file());
            fs::read(&path).unwrap()
        };
        result.push((path, meta.modified().unwrap(), bytes));
    }
    result.sort();
    result
}

#[test]
fn source_1713_config_reads_match_the_isolated_oracle_without_touching_the_project() {
    let inputs: Json = serde_json::from_str(include_str!(
        "../../../conformance/v1.7.13/config/cases.json"
    ))
    .unwrap();
    let contract: Json = serde_json::from_str(include_str!(
        "../../../conformance/v1.7.13/config/contract.json"
    ))
    .unwrap();
    assert_eq!(contract["base"], "df7302196630eeb2b2798af5c25956505d221f6a");
    let answers = contract["answers"].as_object().unwrap();
    assert_eq!(answers.len(), 59);
    assert_eq!(inputs.as_object().unwrap().len(), answers.len());
    for (name, input) in inputs.as_object().unwrap() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let path = root.join(".oah").join("config.toml");
        let mut request = input.clone();
        let fields = request.as_object_mut().unwrap();
        let text = fields.remove("text").unwrap();
        let text = text.as_str().map(|s| s.replace("\\\\", "\\"));
        let parse = fields.remove("parse").is_some()
            || fields.contains_key("label")
            || fields.contains_key("invalid");
        let mut expected = answers[name].clone();
        if !parse && let Some(text) = &text {
            fs::create_dir(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
        }
        if let Some(message) = expected["message"].as_str() {
            let message = message.replace("\\\\", "\\");
            expected["message"] = Json::String(if !parse && text.is_some() {
                let detail = message.strip_prefix(".oah/config.toml").unwrap();
                format!("{}{detail}", path.display())
            } else {
                message
            });
        }
        let before = snapshot(root);
        let actual =
            observer::app::observe(root, if parse { text.as_deref() } else { None }, &request)
                .unwrap();
        assert_eq!(snapshot(root), before, "wrote during {name}");
        assert_eq!(actual, expected, "{name}");
    }
}

#[test]
fn malformed_requests_are_refused_before_loading_or_merging() {
    for request in [
        r#""""#,
        "0",
        "[]",
        "null",
        r#"{"parse":"bad"}"#,
        r#"{"section":false}"#,
        r#"{"section":"x"}"#,
        r#"{"defaults":"bad","section":"x"}"#,
        r#"{"defaults":"","section":"x","tuple":"absent"}"#,
        r#"{"defaults":"a=1","section":"x","tuple":"a"}"#,
        r#"{"tools":true,"section":"s","defaults":""}"#,
        r#"{"tools":1}"#,
        r#"{"impact":true}"#,
        r#"{"section":"x","defaults":"","impact":true}"#,
        r#"{"tools":true,"impact":true,"section":"impact","defaults":""}"#,
    ] {
        assert_eq!(
            observer::app::observe(
                Path::new("."),
                Some("[broken"),
                &serde_json::from_str(request).unwrap()
            ),
            Err("ValueError: invalid config request"),
            "{request}"
        );
    }
}

#[test]
fn wide_integer_observations_are_distinct_from_string_and_table_lookalikes() {
    let digits = "f".repeat(3600);
    let text = format!("[s]\nx=[0x{digits}, '{digits}', {{integer_hex='{digits}'}}]");
    let request = serde_json::json!({"section": "s", "defaults": "x=[]"});
    let observed = observer::parse(&text, &request).unwrap();
    assert_eq!(
        observed["ok"]["table"][0][1]["array"],
        serde_json::json!([{"integer_hex": digits}, digits, {"table": [["integer_hex", digits]]}])
    );
}

#[test]
fn overflowing_floats_report_the_same_line_trailer() {
    let request = serde_json::json!({"section": "s", "defaults": "x=0.0"});
    let statement = "expected newline, `#`";
    for (text, location, reason) in [
        ("x=1e400 y", "line 1, column 9", statement),
        ("x=1e400\ty", "line 1, column 9", statement),
        ("x=+1e400 y", "line 1, column 10", statement),
        ("x=-1e400 y", "line 1, column 10", statement),
        (
            "x=[1e400 1]",
            "line 1, column 10",
            "invalid array\nexpected `]`",
        ),
        (
            "[other]\nx=1e400 y\n[s]\nx=1.0",
            "line 2, column 9",
            statement,
        ),
    ] {
        let actual = observer::parse(text, &request).unwrap();
        let message = format!(
            ".oah/config.toml is not valid TOML ({location}: {reason}); fix the syntax or remove the file to use the defaults"
        );
        assert_eq!(
            actual,
            serde_json::json!({"code": "OAH_CONFIG_INVALID", "message": message}),
            "{text:?}"
        );
    }
}

#[test]
fn decimal_limit_and_float_overflow_are_exceptions_only_when_reached() {
    let digits = "9".repeat(4300);
    let request = serde_json::json!({"section": "s", "defaults": "x=0.0"});
    for (text, kind) in [
        (format!("[s]\nx={digits}"), "OverflowError"),
        (format!("[s]\nx=-{digits}_1\nbad="), "ValueError"),
        (format!("[s]\nx={digits}1_"), "ValueError"),
        (format!("[s]\nx={digits}1e+"), "ValueError"),
        (format!("[s]\nx={digits}1 2"), "ValueError"),
    ] {
        assert_eq!(
            observer::parse(&text, &request).unwrap(),
            serde_json::json!({"exception":kind})
        );
    }
    for text in [
        format!("[s]\nx={digits}\nbad="),
        format!("bad=\nx={digits}1"),
        format!("d=0000-01-01\nx={digits}1"),
        format!("[s]\nx={digits}1.0_"),
        format!("[s]\nx={digits}1e-4301x"),
    ] {
        let answer = observer::parse(&text, &request).unwrap();
        assert_eq!(answer["code"], "OAH_CONFIG_INVALID");
    }
}
