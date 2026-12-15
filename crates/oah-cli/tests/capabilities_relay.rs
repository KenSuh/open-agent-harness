use oah_core::capabilities::assess::{Assessment, Need, Stage, TaskIdentity, assess};
use oah_core::capabilities::relay::{self, Error};
use oah_core::capabilities::{Engine, Settings, child};
use oah_core::paths::Env;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::time::SystemTime;

#[test]
#[ignore = "requires the pinned Git objects and OAH_CAPABILITY_ORACLE_PYTHON"]
fn native_relay_matches_pinned_cli_storage_and_pure_load() {
    let python = std::env::var_os("OAH_CAPABILITY_ORACLE_PYTHON").expect("set the oracle Python");
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo = crate_root.ancestors().nth(2).expect("Cargo workspace");
    let fixture = tempfile::Builder::new()
        .prefix("oah-relay-fixtures-")
        .tempdir_in(repo)
        .unwrap();
    let mut oracle = Command::new(python);
    oracle
        .env_clear()
        .args(["-I", "-B", "-S", "-X", "utf8"])
        .arg(crate_root.join("tests/capabilities_relay_oracle.py"))
        .arg(repo)
        .arg(env!("CARGO_BIN_EXE_oah"))
        .arg(fixture.path());
    for key in ["PATH", "SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT"] {
        if let Some(value) = std::env::var_os(key) {
            oracle.env(key, value);
        }
    }
    let result = oracle.output().expect("run the pinned relay oracle");
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr),
    );
    let expected: Value =
        serde_json::from_slice(&std::fs::read(fixture.path().join("expected.json")).unwrap())
            .unwrap();
    let loads = expected["loads"].as_array().unwrap();
    assert!(expected["comparisons"].as_array().unwrap().len() >= 30);
    for case in loads {
        let name = case["name"].as_str().unwrap();
        let state = fixture.path().join(case["state"].as_str().unwrap());
        let id = case["id"].as_str().unwrap();
        let now = case["at"].as_str().unwrap().parse().unwrap();
        match relay::load(&state, id, now) {
            Ok(loaded) => {
                assert_eq!(loaded.record(), &case["record"], "{name}");
                assert_eq!(loaded.text(), case["text"].as_str().unwrap(), "{name}");
                let projection = loaded.assessment().unwrap();
                assert_eq!(projection.id.as_str(), id, "{name}");

                let task: TaskIdentity = serde_json::from_value(expected["task"].clone()).unwrap();
                let need: Need = serde_json::from_value(expected["need"].clone()).unwrap();
                let env = Env::new(fixture.path()).unwrap();
                let inventory = child(
                    Engine::Claude,
                    fixture.path(),
                    &env,
                    &fixture.path().join("home é"),
                    SystemTime::from(now),
                    &Settings::default(),
                );
                let preparation = projection.prep_id.clone();
                let mut assessment = Assessment {
                    task: &task,
                    design: None,
                    engine: Engine::Claude,
                    stage: Stage::Initial,
                    needs: &[need],
                    child: &inventory,
                    parent: None,
                    results: &[projection],
                    requires: &BTreeMap::new(),
                    now,
                    class_needs: &[],
                    class_status: None,
                    frozen_prep: Some(&preparation),
                };
                let report: Value =
                    serde_json::from_str(assess(&assessment, |_| None, None).unwrap().get())
                        .unwrap();
                assert_eq!(report["selected"][0]["relay"], id);
                assessment.frozen_prep = None;
                assert_eq!(
                    assess(&assessment, |_| None, None).unwrap_err().reason,
                    "stale"
                );
            }
            Err(Error::Recorded(message)) => assert_eq!(case["recorded"], message, "{name}"),
            Err(error) => assert_eq!(case["refused"], error.to_string(), "{name}"),
        }
        if name == "missing result" {
            assert!(!state.exists());
        }
    }
    println!(
        "{} CLI comparisons, {} pure load comparisons and 4 concurrent ingests",
        expected["comparisons"].as_array().unwrap().len(),
        loads.len()
    );
}
