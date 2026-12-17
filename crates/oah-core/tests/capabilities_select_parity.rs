use chrono::{DateTime, Utc};
use oah_core::capabilities::select::{Advice, AdviceRequest, ClassNeed, candidates, select};
use oah_core::capabilities::{Entry, qualified};
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;

#[test]
#[ignore = "requires pinned v1.7.14 Git objects and OAH_CAPABILITY_ORACLE_PYTHON"]
fn pinned_python_capability_selection() {
    let python = std::env::var_os("OAH_CAPABILITY_ORACLE_PYTHON")
        .expect("set OAH_CAPABILITY_ORACLE_PYTHON to Python 3.11+ with tarfile extraction filters");
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new(python)
        .current_dir(crate_root.join("../.."))
        .args(["-I", "-B", "-S", "-X", "utf8"])
        .arg(crate_root.join("tests/capabilities_select_oracle.py"))
        .output()
        .expect("start the local Python capability selection oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let fixture: Value = serde_json::from_slice(&output.stdout).unwrap();
    let now: DateTime<Utc> = fixture["now"].as_str().unwrap().parse().unwrap();
    for row in fixture["qualification"].as_array().unwrap() {
        let entry: Entry = serde_json::from_value(row[0].clone()).unwrap();
        assert_eq!(
            qualified(&entry, now).unwrap(),
            row[1].as_bool().unwrap(),
            "{}",
            entry.id
        );
    }
    for case in fixture["cases"].as_array().unwrap() {
        let child: Vec<Entry> = serde_json::from_value(case["child"].clone()).unwrap();
        let parent: Option<Vec<Entry>> = serde_json::from_value(case["parent"].clone()).unwrap();
        let class = fixture["need"]["class"].as_str().unwrap();
        let found = candidates(class, &child, parent.as_deref(), now).unwrap();
        let mut requests = Vec::new();
        let mut advise = |request: &AdviceRequest<'_>| {
            requests.push(serde_json::to_value(request).unwrap());
            serde_json::from_value::<Advice>(case["answer"].clone()).unwrap()
        };
        let mut evidence_calls = Vec::new();
        let result = select(
            ClassNeed {
                id: fixture["need"]["id"].as_str().unwrap(),
                class,
            },
            &found,
            fixture["prep"].as_str().unwrap(),
            fixture["inventory_digest"].as_str().unwrap(),
            |capability| {
                evidence_calls.push(capability.to_owned());
                serde_json::from_value(case["evidence"][capability].clone()).unwrap()
            },
            (!case["answer"].is_null()).then_some(&mut advise),
        );
        assert_eq!(
            json!({
                "candidates": found,
                "choice": result.choice,
                "record": result.record,
                "deferred": result.deferred,
                "evidence_calls": evidence_calls,
                "requests": requests,
            }),
            case["expected"],
            "{}",
            case["name"]
        );
        eprintln!("PASS {}", case["name"].as_str().unwrap());
    }
}
