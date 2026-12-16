use std::path::Path;
use std::process::Command;

use oah_core::{Coded, design_materials as materials};
use serde_json::{Value, json};

#[test]
fn renders_a_materials_part_without_evidence() {
    let record = json!({
        "version": 2, "lang": "ko", "narrative": "작업 🧪", "decision_inputs": {},
        "decisions": [], "materials": [], "stacks": [], "portable_evidence": [],
    });
    let text = materials::render(&record).unwrap();
    let canonical = r#"{"decision_inputs":{},"decisions":[],"lang":"ko","materials":[],"narrative":"\uc791\uc5c5 \ud83e\uddea","portable_evidence":[],"stacks":[],"version":2}"#;
    assert_eq!(materials::canonical_json(&record), canonical);
    assert!(text.starts_with("# 재료\n\n"));
    assert!(text.ends_with(&format!(
        "## 데이터\n\n```oah-materials\n{canonical}\n```\n"
    )));
    let projection = materials::projection(&text, &record);
    assert_eq!(projection["part_bytes"], text.len());
    assert_eq!(projection["semantic_bytes"], text.len());
    assert_eq!(projection["original_payload_bytes"], 0);
    assert_eq!(projection["envelopes"], json!([]));
    assert_eq!(projection["semantic_fits_inline"], true);
    assert_eq!(projection["limit"], 1_048_576);
    assert_eq!(
        materials::canonical_json(&json!({"\u{202e}": "\t\u{85}\u{7f}\n\\|"})),
        r#"{"\u202e":"\t\u0085\u007f\n\\|"}"#,
    );
}

#[test]
#[ignore = "requires Python and the pinned v1.7.14 Git object"]
fn replay_materials_against_pinned_python() {
    let oracle = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/design_materials_oracle.py");
    let default_python = if cfg!(windows) {
        "python"
    } else {
        "python3.14"
    };
    let python = std::env::var_os("OAH_DESIGN_PYTHON").unwrap_or_else(|| default_python.into());
    let output = Command::new(python)
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(["-X", "utf8", "-I", "-S", "-B"])
        .arg(oracle)
        .output()
        .expect("run pinned materials oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut names = Vec::new();
    let mut accepted = 0;
    let mut refused = 0;
    for line in std::str::from_utf8(&output.stdout).unwrap().lines() {
        let case: Value = serde_json::from_str(line).unwrap();
        let name = case["name"].as_str().unwrap();
        let record = &case["record"];
        let expected = &case["expected"];
        let canonical = materials::canonical_json(record);
        assert_bytes(
            name,
            "canonical JSON",
            &canonical,
            case["canonical"].as_str().unwrap(),
        );
        match materials::render(record) {
            Ok(text) => {
                assert_bytes(
                    name,
                    "Markdown",
                    &text,
                    expected["text"].as_str().expect(name),
                );
                assert_eq!(
                    materials::projection(&text, record),
                    expected["projection"],
                    "{name}: projection"
                );
                assert_eq!(
                    materials::size_report(record, text.len()),
                    expected["size"],
                    "{name}: size report"
                );
                if let Some(padding) = expected["padding"].as_u64() {
                    let padded = format!("{}{text}", "x".repeat(padding as usize));
                    assert_eq!(
                        materials::projection(&padded, record),
                        expected["padded_projection"],
                        "{name}: inline boundary"
                    );
                }
                accepted += 1;
            }
            Err(error) => {
                assert_eq!(
                    error.code(),
                    expected["code"].as_str().expect(name),
                    "{name}: code"
                );
                assert_eq!(
                    error.to_string(),
                    expected["message"].as_str().unwrap(),
                    "{name}: message"
                );
                assert_eq!(error.details, expected["size"], "{name}: reported size");
                refused += 1;
            }
        }
        names.push(name.to_owned());
    }
    assert_eq!(
        names,
        [
            "empty-en",
            "empty-ko",
            "authored-ko",
            "portable-en",
            "portable-ko",
            "carry-en",
            "part-limit-1",
            "part-limit+0",
            "part-limit+1",
        ]
    );
    assert_eq!((accepted, refused), (7, 2));
}

fn assert_bytes(name: &str, what: &str, actual: &str, expected: &str) {
    if actual != expected {
        let offset = actual
            .bytes()
            .zip(expected.bytes())
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| actual.len().min(expected.len()));
        let context = |text: &str| {
            let bytes = text.as_bytes();
            String::from_utf8_lossy(&bytes[offset.saturating_sub(24)..bytes.len().min(offset + 64)])
                .into_owned()
        };
        panic!(
            "{name}: {what} differs at byte {offset}\nRust {:?}\nPython {:?}",
            context(actual),
            context(expected)
        );
    }
}
