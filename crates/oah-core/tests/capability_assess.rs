use chrono::{DateTime, Utc};
use oah_core::capabilities::assess::{
    Assessment, CapabilityClass, CapabilityId, ClassNeed, Counter, DependencyRules, DesignIdentity,
    Digest, Need, RelayResult, Stage, TaskIdentity, assess,
};
use oah_core::capabilities::select::AdviceRequest;
use oah_core::capabilities::{Engine, Settings, child, parse_parent};
use oah_core::paths::Env;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;
use std::time::SystemTime;

#[test]
fn rejects_invalid_plan_inputs() {
    assert!(serde_json::from_value::<CapabilityId>(json!("mcp:invalid")).is_err());
    assert!(serde_json::from_value::<DependencyRules>(json!({"shell:command": []})).is_err());
    assert!(
        serde_json::from_value::<DependencyRules>(json!({"mcp:docs/lookup": ["mcp:docs/"]}))
            .is_err()
    );
    assert!(serde_json::from_value::<Digest>(json!(format!("sha256:{}", "A".repeat(64)))).is_err());
    assert!(serde_json::from_value::<CapabilityClass>(json!("unrecognized")).is_err());
    assert!(serde_json::from_value::<Stage>(json!("unknown")).is_err());
    for invalid in ["1.0", "-1", "1e0", "true", "\"1\""] {
        assert!(
            serde_json::from_str::<Counter>(invalid).is_err(),
            "{invalid}"
        );
    }
}

#[derive(Deserialize)]
struct Case {
    name: String,
    task: TaskIdentity,
    design: Option<DesignIdentity>,
    engine: String,
    stage: Stage,
    needs: Vec<Need>,
    child: Value,
    parent: Option<Value>,
    results: Vec<RelayResult>,
    requires: DependencyRules,
    now: String,
    classes: Vec<ClassNeed>,
    class_status: Option<String>,
    reply: Option<Value>,
    missing: Vec<String>,
    frozen_prep: Option<Digest>,
    expected: Value,
    prep: Option<Digest>,
    advice_calls: Value,
    evidence_calls: Value,
    records: Vec<String>,
    plugin_tie: Option<DependencyRules>,
}

#[derive(Deserialize)]
struct Fixture {
    cases: Vec<Case>,
    fields: Value,
}

#[test]
#[ignore = "requires pinned v1.7.14 Git objects and OAH_CAPABILITY_ORACLE_PYTHON"]
fn pinned_python_capability_assessment() {
    let python = std::env::var_os("OAH_CAPABILITY_ORACLE_PYTHON")
        .expect("set OAH_CAPABILITY_ORACLE_PYTHON to Python with tarfile extraction filters");
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo = crate_root.ancestors().nth(2).expect("Cargo workspace root");
    let fixtures = tempfile::Builder::new()
        .prefix("oah-assess-fixtures-")
        .tempdir_in(repo)
        .unwrap();
    let output = Command::new(python)
        .current_dir(repo)
        .args(["-I", "-B", "-S", "-X", "utf8"])
        .arg(crate_root.join("tests/capability_assess_oracle.py"))
        .arg(fixtures.path())
        .output()
        .expect("run the pinned capability assessment oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let fixture: Fixture = serde_json::from_slice(&output.stdout).unwrap();
    let project = fixtures.path().join("project");
    let home = fixtures.path().join("home");
    let env = Env::new(&project).unwrap();
    for case in fixture.cases {
        let now: DateTime<Utc> = case.now.parse().unwrap();
        let engine = match case.engine.as_str() {
            "claude" => Engine::Claude,
            "codex" => Engine::Codex,
            engine => panic!("unexpected fixture engine {engine}"),
        };
        let read_child = || {
            child(
                engine,
                &project,
                &env,
                &home,
                SystemTime::from(now),
                &Settings::default(),
            )
        };
        let child = read_child();
        assert_eq!(json!(child), case.child, "{} child fixture", case.name);
        let parent = case
            .parent
            .map(|parent| parse_parent(&serde_json::to_vec(&parent).unwrap(), now).unwrap());
        let input = Assessment {
            task: &case.task,
            design: case.design.as_ref(),
            engine,
            stage: case.stage,
            needs: &case.needs,
            child: &child,
            parent: parent.as_ref(),
            results: &case.results,
            requires: &case.requires,
            now,
            class_needs: &case.classes,
            class_status: case.class_status.as_deref(),
            frozen_prep: case.frozen_prep.as_ref(),
        };
        assert_eq!(input.prep_id().ok(), case.prep, "{} prep_id", case.name);
        let mut advice_calls = Vec::new();
        let mut advise = |need: &ClassNeed, request: &AdviceRequest<'_>| {
            advice_calls.push(json!([need.id, request]));
            serde_json::from_value(case.reply.clone().unwrap()).unwrap()
        };
        let mut evidence_calls = Vec::new();
        let result = assess(
            &input,
            |capability| {
                evidence_calls.push(capability.to_owned());
                if case.missing.iter().any(|missing| missing == capability) {
                    return None;
                }
                serde_json::from_value(fixture.fields[capability].clone()).unwrap()
            },
            case.reply.is_some().then_some(&mut advise),
        );
        let (actual, records) = match &result {
            Ok(plan) => (json!({"plan": plan}), vec![plan.get()]),
            Err(refusal) => (
                json!({"refusal": refusal, "display": refusal.to_string(), "exit_code": refusal.exit_code()}),
                refusal
                    .requests
                    .iter()
                    .map(|request| request.get())
                    .collect(),
            ),
        };
        assert_eq!(actual, case.expected, "{}", case.name);
        assert_eq!(records, case.records, "{} canonical records", case.name);
        assert_eq!(
            json!(advice_calls),
            case.advice_calls,
            "{} advice",
            case.name
        );
        assert_eq!(
            json!(evidence_calls),
            case.evidence_calls,
            "{} evidence",
            case.name
        );
        eprintln!("PASS {}", case.name);
        if let Some(requires) = &case.plugin_tie {
            let original = assess(&Assessment { requires, ..input }, |_| None, None).unwrap();
            let mut reordered = read_child();
            reordered.entries.reverse();
            let reversed = assess(
                &Assessment {
                    child: &reordered,
                    requires,
                    ..input
                },
                |_| None,
                None,
            )
            .unwrap();
            assert_eq!(original.get(), reversed.get());
            let plan: Value = serde_json::from_str(original.get()).unwrap();
            let shared = plan["selected"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == "mcp:shared/lookup")
                .expect("both plugins introduce the shared dependency");
            assert_eq!(shared["by"], json!(["plugin:good"]));
            eprintln!("PASS lexical attribution for a shared implicit plugin dependency");
        }
    }
}
