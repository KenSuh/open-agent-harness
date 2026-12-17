use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use oah_core::{Coded, design_coverage as coverage};
use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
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

#[test]
fn edit_rolls_back_after_a_valid_operation() {
    let digest = format!("sha256:{}", "a".repeat(64));
    let reference = coverage::CoverageEditRef {
        project: "synthetic",
        design: "demo",
        revision: &1u32.into(),
        digest: &digest,
    };
    let record = coverage::empty("en").unwrap();
    let mut envelope = json!({
        "version": 1, "expected": {"project": "synthetic", "design": "demo", "revision": 1, "digest": digest},
        "ops": [
            {"op": "set-tech", "label": "ui", "value": "cli", "decision": null, "note": null},
            {"op": "set-applicability", "stage": "purpose", "value": "not-applicable", "reason": "Local"},
        ],
    });
    let apply = |edit: &Value| {
        coverage::apply(
            &record,
            edit,
            &BTreeMap::new(),
            &reference,
            &coverage::Evidence::default(),
            "2026-01-02T03:04:05.123456Z".parse().unwrap(),
        )
    };
    assert!(coverage::check_envelope(&envelope).is_ok());
    assert_eq!(apply(&envelope).unwrap_err().code(), coverage::INVALID_CODE);
    assert_eq!(record, coverage::empty("en").unwrap());
    envelope["ops"].as_array_mut().unwrap().pop();
    let edited = apply(&envelope).unwrap();
    let value: Value = serde_json::from_str(&coverage::canonical_json(&edited)).unwrap();
    assert_eq!(value["tech"]["ui"]["value"], "cli");
    assert_eq!(coverage::summary(&envelope), "Coverage: set-tech ui");
    envelope["ops"][0]["label"] = Value::Null;
    assert_eq!(apply(&envelope).unwrap_err().code(), coverage::INVALID_CODE);
}

fn project(record: &coverage::CoverageRecord) -> Value {
    json!({"canonical": coverage::canonical_json(record), "render": coverage::render(record)})
}

fn wire_keys(json: &str) -> Vec<String> {
    struct Keys;
    impl<'de> Visitor<'de> for Keys {
        type Value = Vec<String>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a JSON object")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut keys = Vec::new();
            while let Some((key, _)) = map.next_entry::<String, IgnoredAny>()? {
                keys.push(key);
            }
            Ok(keys)
        }
    }
    serde_json::Deserializer::from_str(json)
        .deserialize_map(Keys)
        .unwrap()
}

fn replay_evaluation(input: &Value, expected: &Value, name: &str) {
    let record = coverage::parse(input["record"].as_str().unwrap()).unwrap();
    let texts = serde_json::from_value(input["texts"].clone()).unwrap();
    let evidence = coverage::Evidence {
        reviews: serde_json::from_value(input["reviews"].clone()).unwrap(),
        sources: serde_json::from_value(input["sources"].clone()).unwrap(),
    };
    let report = coverage::evaluate(&record, &texts, &evidence);
    let report_json = serde_json::to_string(&report).unwrap();
    let report_value: Value = serde_json::from_str(&report_json).unwrap();
    for key in [
        "catalog", "complete", "blocking", "frontier", "digests", "wanted",
    ] {
        assert_eq!(
            report_value[key], expected["report"][key],
            "{name}: report {key}"
        );
    }
    assert_eq!(
        report.stages.len(),
        expected["report"]["stages"].as_array().unwrap().len()
    );
    for (actual, expected) in report_value["stages"]
        .as_array()
        .unwrap()
        .iter()
        .zip(expected["report"]["stages"].as_array().unwrap())
    {
        assert_eq!(actual, expected, "{name}: stage {}", expected["id"]);
    }
    let links = coverage::links(&record, &evidence);
    let nested_order = json!({
        "skills": report.stages.iter().flat_map(|row| &row.skills)
            .map(|item| wire_keys(&serde_json::to_string(item).unwrap())).collect::<Vec<_>>(),
        "needs": report.stages.iter().flat_map(|row| &row.needs)
            .map(|item| wire_keys(&serde_json::to_string(item).unwrap())).collect::<Vec<_>>(),
        "confirmation": report.stages.iter().filter_map(|row| row.confirmation.as_ref())
            .map(|item| wire_keys(&serde_json::to_string(item).unwrap())).collect::<Vec<_>>(),
        "links": links.iter().map(|item| wire_keys(&serde_json::to_string(item).unwrap())).collect::<Vec<_>>(),
    });
    assert_eq!(
        nested_order, expected["nested_order"],
        "{name}: nested field order"
    );
    if input["record"]
        .as_str()
        .unwrap()
        .contains("99999999999999999999")
    {
        assert!(
            report_json.contains("\"revision\":99999999999999999999"),
            "{name}: wide confirmation revision"
        );
    }
    let fresh = coverage::digests(&record, &texts, &evidence);
    let projection = coverage::materials_projection(&texts);
    if name.ends_with("/legacy projection") {
        let wire = projection.as_ref().unwrap().get();
        assert!(
            wire.contains("\"count\":99999999999999999999"),
            "{name}: wide projected integer"
        );
        assert_eq!(
            wire_keys(wire),
            ["state", "decision_inputs", "decisions", "materials"]
        );
    }
    let fallback = coverage::choose_stage(&report, None);
    let mut picks = vec![serde_json::to_value(&fallback).unwrap()];
    let mut offered = Vec::new();
    for mock in input["advice"].as_array().unwrap() {
        let mut advise = |options: &BTreeMap<String, &'static str>| {
            offered.push(
                options
                    .iter()
                    .map(|(key, value)| json!([key, value]))
                    .collect::<Vec<_>>(),
            );
            coverage::StageAdvice {
                status: mock["status"].as_str().unwrap().into(),
                applied: mock["applied"].as_bool().unwrap(),
                choice: mock["choice"].as_str().map(str::to_owned),
                reason: mock["reason"].as_str().map(str::to_owned),
            }
        };
        let pick = coverage::choose_stage(&report, Some(&mut advise));
        picks.push(serde_json::to_value(&pick).unwrap());
    }
    for (key, actual) in [
        ("report_order", json!(wire_keys(&report_json))),
        (
            "stage_order",
            json!(wire_keys(
                &serde_json::to_string(&report.stages[0]).unwrap()
            )),
        ),
        (
            "choice_order",
            json!(wire_keys(&serde_json::to_string(&fallback).unwrap())),
        ),
        (
            "digests_order",
            json!(wire_keys(&serde_json::to_string(&fresh).unwrap())),
        ),
        ("picks", json!(picks)),
        ("offered", json!(offered)),
        ("digests", serde_json::to_value(&fresh).unwrap()),
        ("projection", json!(projection)),
        ("needs", json!(coverage::needs(&record, &evidence))),
        ("links", json!(links)),
        (
            "refs",
            json!(
                input["refs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|reference| coverage::resolve_ref(&texts, reference))
                    .collect::<Vec<_>>()
            ),
        ),
    ] {
        assert_eq!(actual, expected[key], "{name}: {key}");
    }
    for view in &report.stages {
        assert_eq!(
            json!(coverage::basis(view.id, &fresh).unwrap()),
            expected["basis"][view.id],
            "{name}: basis {}",
            view.id
        );
        assert_eq!(
            json!(coverage::required_checks(&record, view.id).unwrap()),
            expected["required"][view.id],
            "{name}: required {}",
            view.id
        );
    }
}

fn replay_edit(input: &Value, expected: &Value, name: &str) {
    let record = coverage::parse(input["record"].as_str().unwrap()).unwrap();
    let texts = serde_json::from_value(input["texts"].clone()).unwrap();
    let evidence = coverage::Evidence {
        reviews: serde_json::from_value(input["reviews"].clone()).unwrap(),
        sources: serde_json::from_value(input["sources"].clone()).unwrap(),
    };
    let reference = &input["ref"];
    let revision = reference["revision"].as_str().unwrap().parse().unwrap();
    let reference = coverage::CoverageEditRef {
        project: reference["project"].as_str().unwrap(),
        design: reference["design"].as_str().unwrap(),
        revision: &revision,
        digest: reference["digest"].as_str().unwrap(),
    };
    let now = input["at"].as_str().unwrap().parse().unwrap();
    let wire = input["envelope"].as_str().unwrap();
    let project_result =
        |result: Result<coverage::CoverageRecord, coverage::CoverageError>| match result {
            Ok(record) => {
                let rendered = coverage::render(&record);
                let parsed = coverage::parse(&rendered);
                if let Some(code) = expected["read_error"].as_str() {
                    assert_eq!(parsed.unwrap_err().code(), code, "{name}: read limit");
                } else {
                    assert_eq!(parsed.unwrap(), record, "{name}: round trip");
                }
                project(&record)
            }
            Err(error) if expected["result"].get("error").is_some() => {
                json!({"code": error.code(), "error": error.to_string()})
            }
            Err(error) => json!({"code": error.code()}),
        };
    let edit = coverage::CoverageEditV1::parse(wire);
    assert_eq!(
        edit.is_ok(),
        expected.get("summary").is_some(),
        "{name}: shape"
    );
    let actual = edit.and_then(|edit| {
        assert_eq!(edit.summary(), expected["summary"], "{name}: summary");
        edit.apply(&record, &texts, &reference, &evidence, now)
    });
    assert_eq!(project_result(actual), expected["result"], "{name}: wire");
    if input["wide"] != true {
        let value = serde_json::from_str::<Value>(wire).unwrap();
        assert_eq!(
            coverage::check_envelope(&value).is_ok(),
            expected.get("summary").is_some(),
            "{name}: value shape",
        );
        let actual = coverage::apply(&record, &value, &texts, &reference, &evidence, now);
        assert_eq!(project_result(actual), expected["result"], "{name}: value");
    }
    assert_eq!(coverage::render(&record), input["record"], "{name}: atomic");
}

#[test]
#[ignore = "requires CPython 3.14 and the pinned v1.7.14 Git object"]
fn replay_coverage_against_pinned_python() {
    let oracle = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/design_coverage_oracle.py");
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
        .expect("run pinned coverage oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut count = 0;
    let mut evaluations = 0;
    let mut edits = 0;
    for line in std::str::from_utf8(&output.stdout).unwrap().lines() {
        let case: Value = serde_json::from_str(line).unwrap();
        let input = &case["input"];
        let lang = case["lang"].as_str().unwrap();
        let operation = case["operation"].as_str().unwrap();
        if operation == "evaluate" {
            let name = format!("{lang}/{}", case["name"].as_str().unwrap());
            replay_evaluation(input, &case["expected"], &name);
            evaluations += 1;
            continue;
        }
        if operation == "edit" {
            let name = format!("{lang}/{}", case["name"].as_str().unwrap());
            replay_edit(input, &case["expected"], &name);
            edits += 1;
            continue;
        }
        let actual = match operation {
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
    assert!(evaluations >= 40, "only {evaluations} evaluation cases");
    assert!(edits >= 90, "only {edits} edit cases");
    println!(
        "compared {count} record cases, {evaluations} evaluation cases, and {edits} edit cases with the pinned Python oracle"
    );
}
