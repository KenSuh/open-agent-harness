use std::path::Path;
use std::process::{Command, Stdio};

use oah_core::land::report::{
    Assessment, Check, Deferred, check_lines, ci_note, deferred_text, listed, ready_message,
    where_text,
};
use serde_json::{Value, json};

fn cases() -> Vec<Value> {
    let full = || {
        json!({
            "task": "private/task",
            "head": "abcdef0123456789",
            "remote": "private/repository",
            "branch": "main",
            "fetched": "123456789012345678",
            "base": "fedcba9876543210",
            "changed": ["src/private.py"],
            "commits": 1,
            "checks": [
                {"name":"lease","state":"passed","message":"lease ok"},
                {"name":"intent","state":"passed","message":"intent ok"},
                {"name":"design","state":"passed","message":"design ok"},
                {"name":"review","state":"passed","message":"review ok"},
                {"name":"gates","state":"passed","message":"gates ok"},
                {"name":"impact","state":"passed","message":"impact ok"},
                {"name":"required-checks","state":"passed","message":"required ok"},
                {"name":"fast-forward","state":"passed","message":"fast-forward ok"},
                {"name":"scan","state":"passed","message":"scan ok"},
                {"name":"ci","state":"passed","message":"ci ok"}
            ]
        })
    };
    let mut absent = full();
    absent["name"] = json!("absent impact and policy");

    let mut empty = full();
    empty["name"] = json!("empty impact and policy plus transport");
    empty["impact"] = json!({});
    empty["land_policy"] = json!({});
    empty["transport"] = json!("synthetic transport digest");

    let mut refusal = full();
    refusal["name"] = json!("mixed checks and push refusal");
    refusal["checks"][1]["state"] = json!("skipped");
    refusal["checks"][1]["message"] = json!("not checked: lease failed");
    refusal["checks"][2]["state"] = json!("failed");
    refusal["checks"][2]["code"] = json!("OAH_LAND_DESIGN_REQUIRED");
    refusal["checks"][2]["message"] = json!("design evidence is missing");
    refusal["push_refusal"] = json!({"name":"push","state":"failed","code":"OAH_LAND_DESTINATION_CHANGED","message":"destination changed"});
    refusal["impact"] = json!({"changed": []});
    refusal["land_policy"] = json!({"changed": true, "ci_unverified":"block"});
    refusal["required"] = json!([{"gate":"unsafe gate/label","binding":"exec","definition":"sha256:definition","state":"pending","targets":["target/one","target two"]}]);
    refusal["deferred"] = json!([
        {"gate":"unsafe deferred/name","ledger":2,"names":["private check A"],"label":"unsafe"},
        {"gate":"safe-gate","ledger":3,"names":["private check B","private check C"],"label":"safe"},
        {"gate":"a".repeat(80),"ledger":3,"names":["unicode 🧪 and \"quotes\""],"label":""},
        {"gate":"a".repeat(81),"ledger":4,"names":["edge run"],"label":""},
        {"gate":"é","ledger":4,"names":["edge run"],"label":""}
    ]);
    refusal["listed"] = json!(["one", "two", "three"]);

    let mut exception = full();
    exception["name"] = json!("head-bound ci exception");
    exception["checks"][9]["state"] = json!("unverified");
    exception["checks"][9]["code"] = json!("OAH_LAND_CI_UNVERIFIED");
    exception["checks"][9]["message"] = json!("CI could not be verified");
    exception["ci_exception"] = json!({"source":"flag","head":"abcdef0123456789","reason":"private authorization","repository":"private metadata"});
    exception["land_policy"] = json!({"changed":false});
    exception["deferred"] = json!([
        {"gate":"","ledger":1,"names":["secret run name"],"label":""}
    ]);
    exception["listed"] = json!(["", "unsafe/path"]);

    let mut codeless = full();
    codeless["name"] = json!("failed check without code and empty CI exception");
    codeless["checks"][2]["state"] = json!("failed");
    codeless["ci_exception"] = json!({});

    vec![absent, empty, refusal, exception, codeless]
}

fn rust_output(row: &Value) -> Value {
    let mut assessment =
        Assessment::new(row["task"].as_str().unwrap(), row["head"].as_str().unwrap());
    assessment.remote = row["remote"].as_str().map(str::to_owned);
    assessment.branch = row["branch"].as_str().map(str::to_owned);
    assessment.fetched = row["fetched"].as_str().map(str::to_owned);
    assessment.base = row["base"].as_str().map(str::to_owned);
    assessment.changed = row["changed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    assessment.commits = row["commits"].as_u64().unwrap() as usize;
    assessment.impact = row.get("impact").cloned();
    assessment.git_context = row["transport"].as_str().map(str::to_owned);
    assessment.required = row["required"].as_array().cloned().unwrap_or_default();
    assessment.warnings = row
        .get("warnings")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    assessment.ci_exception = row.get("ci_exception").cloned();
    assessment.checks = row["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| Check {
            name: value["name"].as_str().unwrap().to_owned(),
            state: value["state"].as_str().unwrap().to_owned(),
            code: value.get("code").and_then(Value::as_str).map(str::to_owned),
            message: value["message"].as_str().unwrap().to_owned(),
            detail: value.get("detail").cloned(),
        })
        .collect();
    assessment.land_policy = row.get("land_policy").cloned();
    assessment.push_refusal = row.get("push_refusal").map(|value| Check {
        name: value["name"].as_str().unwrap().to_owned(),
        state: value["state"].as_str().unwrap().to_owned(),
        code: value.get("code").and_then(Value::as_str).map(str::to_owned),
        message: value["message"].as_str().unwrap().to_owned(),
        detail: value.get("detail").cloned(),
    });
    let deferred = row["deferred"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|value| {
            Deferred::new(
                value["gate"].as_str().unwrap().to_owned(),
                value["ledger"].as_u64().unwrap() as usize,
                value["names"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|name| name.as_str().unwrap().to_owned())
                    .collect(),
                value["label"].as_str().unwrap().to_owned(),
            )
        })
        .collect::<Vec<_>>();
    let entries = deferred
        .iter()
        .enumerate()
        .map(|(index, value)| value.entry(index + 1))
        .collect::<Vec<_>>();
    let deferred_lines = entries
        .iter()
        .map(|entry| deferred_text(entry, entries.len() > 1))
        .collect::<Vec<_>>();
    json!({
        "assessment": assessment.to_json(),
        "check_lines": check_lines(&assessment),
        "where": where_text(&assessment),
        "ci_note": ci_note(&assessment),
        "ready_message": ready_message(&assessment),
        "listed": listed(&row["listed"].as_array().cloned().unwrap_or_default().iter().map(|v| v.as_str().unwrap().to_owned()).collect::<Vec<_>>()),
        "deferred_entries": entries,
        "deferred": deferred_lines,
    })
}

#[test]
#[ignore = "requires Python and the pinned v1.7.14 Git object"]
fn native_report_matches_pinned_python_outputs() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let oracle = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/land_report_oracle.py");
    let python = std::env::var_os("OAH_DESIGN_PYTHON").unwrap_or_else(|| {
        if cfg!(windows) {
            "python".into()
        } else {
            "python3.14".into()
        }
    });
    let mut child = Command::new(python)
        .args(["-X", "utf8", "-I", "-S", "-B"])
        .arg(oracle)
        .arg(repo)
        .env("GIT_NO_LAZY_FETCH", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start pinned land report oracle");
    serde_json::to_writer(child.stdin.as_mut().unwrap(), &cases()).unwrap();
    drop(child.stdin.take());
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let actual: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    let expected = cases().iter().map(rust_output).collect::<Vec<_>>();
    assert_eq!(expected.len(), actual.len());
    for (index, (expected, actual)) in expected.iter().zip(&actual).enumerate() {
        assert_eq!(
            expected,
            actual,
            "report mismatch in {}",
            cases()[index]["name"]
        );
    }
    let report = serde_json::to_string(&expected).unwrap();
    for private in [
        "private/task",
        "private/repository",
        "private check A",
        "private check B",
        "secret run name",
        "private authorization",
        "private metadata",
    ] {
        assert!(!report.contains(private), "private value leaked: {private}");
    }
}
