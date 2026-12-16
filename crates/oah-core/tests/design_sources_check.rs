use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeDelta, Utc};
use oah_core::design_sources::{
    CheckClock, CheckOneOptions, CheckOptions, Observation, ObservationError, ObservationKind,
    RegistrationInput, SourceReader, SourceSpec, register,
};
use oah_core::paths::Env;
use serde_json::{Value, json};

const START: &str = "2026-01-01T00:00:00+00:00";
const REFUSAL: &str = "transport refused synthetic observation";

struct Clock {
    base: Instant,
    tick: Cell<u64>,
    step: Cell<u64>,
    hour: i64,
}

impl Clock {
    fn new(hour: i64) -> Self {
        Self {
            base: Instant::now(),
            tick: Cell::new(0),
            step: Cell::new(0),
            hour,
        }
    }
}

impl CheckClock for Clock {
    fn now(&self) -> DateTime<Utc> {
        wall(self.hour)
    }

    fn monotonic(&self) -> Instant {
        let tick = self.tick.get();
        self.tick.set(tick + self.step.get());
        self.base + Duration::from_secs(tick)
    }
}

fn wall(hour: i64) -> DateTime<Utc> {
    START.parse::<DateTime<Utc>>().unwrap() + TimeDelta::hours(hour)
}

fn repository(root: &Path) -> Env {
    let path = std::env::var_os("PATH").expect("git on PATH");
    assert!(
        Command::new("git")
            .args(["init", "-q", "--template="])
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
    Env::new(root)
        .unwrap()
        .with("PATH", path)
        .with("OAH_STATE_DIR", root.join("isolated-state"))
}

fn spec(reader: &SourceReader, id: &str) -> SourceSpec {
    reader
        .list()
        .unwrap()
        .sources
        .into_iter()
        .find(|status| status.source.id == id)
        .unwrap()
        .source
}

fn failure(code: &str) -> Observation {
    Observation {
        kind: ObservationKind::Failed {
            code: code.into(),
            retry_after: None,
        },
        http: None,
        seen: None,
        selection: None,
    }
}

#[test]
fn a_refusal_leaves_no_head_and_a_slower_failure_cannot_replace_a_concurrent_commit() {
    let root = tempfile::tempdir().unwrap();
    let env = repository(root.path());
    let reader = SourceReader::open(&env).unwrap();
    let source = register(
        &env,
        RegistrationInput {
            url: "https://example.com/docs",
            ..RegistrationInput::default()
        },
    )
    .unwrap()
    .source;
    let clock = Clock::new(0);
    let error = reader
        .check_one(
            &source,
            CheckOneOptions::default(),
            &mut |_: &SourceSpec, _: Option<&Value>, _: Instant| {
                Err(ObservationError::Refused(REFUSAL.into()))
            },
            &clock,
        )
        .unwrap_err();
    assert!(error.is_refusal());
    assert_eq!(error.to_string(), REFUSAL);
    assert!(reader.show(&source.id).unwrap().status.head.is_none());
    let result = reader
        .check_one(
            &source,
            CheckOneOptions::default(),
            &mut |spec: &SourceSpec, head: Option<&Value>, _: Instant| {
                assert!(head.is_none());
                reader
                    .check_one(
                        spec,
                        CheckOneOptions::default(),
                        &mut |_: &SourceSpec, _: Option<&Value>, _: Instant| Ok(failure("network")),
                        &clock,
                    )
                    .unwrap();
                Err(ObservationError::AttemptFailed)
            },
            &clock,
        )
        .unwrap();
    assert_eq!(result.result, "superseded");
    let head = reader.show(&source.id).unwrap().status.head.unwrap();
    assert_eq!(head["generation"], 1);
    assert_eq!(head["problems"], json!(["network"]));
}

#[test]
#[ignore = "requires Python and the pinned v1.7.14 Git object"]
fn replay_source_turns_against_pinned_python() {
    let oracle = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/design_sources_check_oracle.py");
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
        .expect("run pinned source check oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut scenarios = 0;
    let mut turns = 0;
    for line in std::str::from_utf8(&output.stdout).unwrap().lines() {
        let scenario: Value = serde_json::from_str(line).unwrap();
        turns += replay(&scenario);
        scenarios += 1;
    }
    assert_eq!((scenarios, turns), (6, 36));
}

fn replay(scenario: &Value) -> usize {
    let root = tempfile::tempdir().unwrap();
    let env = repository(root.path());
    let state = root.path().join("isolated-state/sources");
    for (name, bytes) in scenario["initial"].as_object().unwrap() {
        let path = state.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes.as_str().unwrap()).unwrap();
    }
    let reader = SourceReader::open(&env).unwrap();
    let name = scenario["name"].as_str().unwrap();
    let operations = scenario["operations"].as_array().unwrap();
    let results = scenario["results"].as_array().unwrap();
    assert_eq!(operations.len(), results.len(), "{name}");
    let snapshot = json!({"kind": "snapshot", "verified": true, "seen": "a".repeat(64)});
    let mut hour = 0;
    for (index, (operation, expected)) in operations.iter().zip(results).enumerate() {
        hour = operation["hour"].as_i64().unwrap_or(hour);
        let clock = Clock::new(hour);
        let ids: Option<Vec<_>> = operation["ids"]
            .as_array()
            .map(|ids| ids.iter().map(|id| id.as_str().unwrap()).collect());
        let budget = operation["budget"].as_u64().map(Duration::from_secs);
        let skip_fresh = operation["skip_fresh"].as_bool().unwrap_or(false);
        let plan = operation.get("observe").unwrap_or(&snapshot);
        let mut seen = Vec::new();
        let mut observer = |source: &SourceSpec, _: Option<&Value>, _: Instant| {
            seen.push(source.id.clone());
            match plan["effect"].as_str() {
                Some("nested") => {
                    let nested = spec(&reader, plan["inner"].as_str().unwrap());
                    reader
                        .check_one(
                            &nested,
                            CheckOneOptions::default(),
                            &mut |source: &SourceSpec, _: Option<&Value>, _: Instant| {
                                seen.push(source.id.clone());
                                observation(&snapshot, scenario)
                            },
                            &clock,
                        )
                        .unwrap();
                }
                Some("replace-registration") => {
                    let path = state.join("registry.json");
                    let before = fs::read_to_string(&path).unwrap();
                    let after = before.replace(&source.registration, &"f".repeat(32));
                    assert_ne!(before, after);
                    fs::write(path, after).unwrap();
                }
                Some("corrupt-registry") => {
                    fs::write(state.join("registry.json"), "{\n  \"version\": 2\n}\n").unwrap();
                }
                Some("corrupt-head") => {
                    fs::write(state.join(format!("heads/{}.json", source.id)), "{}\n").unwrap();
                }
                Some("block-observation-store") => {
                    fs::write(state.join("observations"), "occupied").unwrap();
                }
                None => {}
                effect => panic!("unknown fixture effect {effect:?}"),
            }
            if let Some(elapsed) = plan["elapsed"].as_u64() {
                clock.tick.set(clock.tick.get() + elapsed);
            }
            if let Some(step) = plan["clock_step"].as_u64() {
                clock.step.set(step);
            }
            observation(plan, scenario)
        };
        let result = if let Some(id) = operation["one"].as_str() {
            reader
                .check_one(
                    &spec(&reader, id),
                    CheckOneOptions {
                        deadline: budget.map(|budget| clock.base + budget),
                        skip_fresh,
                    },
                    &mut observer,
                    &clock,
                )
                .map(|result| json!(result))
        } else {
            reader
                .check(
                    ids.as_deref(),
                    CheckOptions {
                        deadline: budget,
                        max_sources: operation["max_sources"].as_u64().map(|max| max as usize),
                        skip_fresh,
                    },
                    &mut observer,
                    &clock,
                )
                .map(|result| json!(result))
        };
        let outcome = result.unwrap_or_else(
            |error| json!({"error": error.to_string(), "refused": error.is_refusal()}),
        );
        assert_eq!(outcome, expected["outcome"], "{name} step {index}");
        assert_eq!(json!(seen), expected["seen"], "{name} step {index}");
        let mut files = BTreeMap::new();
        inventory(&state, &state, &mut files);
        let expected_files = expected["files"].as_object().unwrap();
        assert_eq!(
            files.keys().collect::<Vec<_>>(),
            expected_files.keys().collect::<Vec<_>>(),
            "{name} step {index}: state paths",
        );
        for (path, bytes) in files {
            assert_eq!(
                bytes,
                expected_files[&path].as_str().unwrap(),
                "{name} step {index}: {path}"
            );
        }
    }
    operations.len()
}

fn observation(plan: &Value, scenario: &Value) -> Result<Observation, ObservationError> {
    let problems = || {
        plan["problems"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|problem| problem.as_str().unwrap().into())
            .collect()
    };
    let kind = match plan["kind"].as_str().unwrap() {
        "unchanged" => ObservationKind::Unchanged,
        "snapshot" => ObservationKind::Snapshot {
            digest: scenario[if plan["other"] == true {
                "other"
            } else {
                "baseline"
            }]
            .as_str()
            .unwrap()
            .into(),
            verified: plan["verified"] == true,
            problems: problems(),
        },
        "blocked" => ObservationKind::Blocked {
            problems: problems(),
        },
        "failed" => ObservationKind::Failed {
            code: plan["code"].as_str().unwrap().into(),
            retry_after: plan["retry"].as_i64().map(wall),
        },
        "exception" => return Err(ObservationError::AttemptFailed),
        "refused" => return Err(ObservationError::Refused(REFUSAL.into())),
        kind => panic!("unknown fixture observation {kind}"),
    };
    Ok(Observation {
        kind,
        http: plan["http"].as_i64(),
        seen: plan["seen"].as_str().map(str::to_owned),
        selection: (plan["select"] == true).then(|| scenario["selection"].as_str().unwrap().into()),
    })
}

fn inventory(root: &Path, dir: &Path, files: &mut BTreeMap<String, String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            inventory(root, &path, files);
        } else {
            let relative = path.strip_prefix(root).unwrap().to_str().unwrap();
            files.insert(
                relative.replace('\\', "/"),
                fs::read_to_string(path).unwrap(),
            );
        }
    }
}
