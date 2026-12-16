use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeDelta, Utc};
use oah_core::design_sources::{
    CheckClock, CheckOneOptions, CheckOptions, Observation, ObservationError, ObservationKind,
    RegistrationInput, ScheduledCheckOptions, SourceReader, SourceSpec, register,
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
    interrupt: Option<PathBuf>,
}

impl Clock {
    fn new(hour: i64) -> Self {
        Self {
            base: Instant::now(),
            tick: Cell::new(0),
            step: Cell::new(0),
            hour,
            interrupt: None,
        }
    }
}

impl CheckClock for Clock {
    fn now(&self) -> DateTime<Utc> {
        wall(self.hour)
    }

    fn monotonic(&self) -> Instant {
        if let Some(path) = &self.interrupt {
            let schedule: Value =
                serde_json::from_slice(&fs::read(path).unwrap_or(b"null".to_vec())).unwrap();
            let scan = &schedule["scan"];
            if scan["reservation"]["run"].is_string()
                && scan["reservation"]["source"].is_null()
                && scan["cycle"]["done"]
                    .as_array()
                    .is_some_and(|done| !done.is_empty())
            {
                panic!("synthetic interruption");
            }
        }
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
fn closing_after_a_takeover_keeps_the_successors_in_flight_turn() {
    struct TakeoverClock<'a> {
        base: Instant,
        reader: &'a SourceReader,
        takeover: Cell<bool>,
    }

    impl CheckClock for TakeoverClock<'_> {
        fn now(&self) -> DateTime<Utc> {
            wall(0)
        }

        fn monotonic(&self) -> Instant {
            let state = self.reader.schedule_state().unwrap();
            let scan = &state["scan"];
            if scan["reservation"]["run"].is_string()
                && scan["reservation"]["source"].is_null()
                && scan["cycle"]["done"]
                    .as_array()
                    .is_some_and(|done| done.len() == 1)
                && !self.takeover.replace(true)
            {
                let result = self.reader.scheduled(
                    ScheduledCheckOptions::default(),
                    &mut |_: &SourceSpec, _: Option<&Value>, _: Instant| {
                        Err(ObservationError::Refused(REFUSAL.into()))
                    },
                    &Clock::new(1),
                );
                assert!(result.unwrap_err().is_refusal());
            }
            self.base + Duration::from_secs(if self.takeover.get() { 5 } else { 0 })
        }
    }

    let root = tempfile::tempdir().unwrap();
    let env = repository(root.path());
    let reader = SourceReader::open(&env).unwrap();
    assert_eq!(reader.schedule_state().unwrap()["scan"]["generation"], 0);
    assert!(!root.path().join("isolated-state").exists());
    for id in ["a", "b"] {
        register(
            &env,
            RegistrationInput {
                url: &format!("https://example.com/{id}"),
                id: Some(id),
                ..RegistrationInput::default()
            },
        )
        .unwrap();
    }
    let report = reader
        .scheduled(
            ScheduledCheckOptions {
                budget: Duration::from_secs(5),
                scheduled: true,
            },
            &mut |_: &SourceSpec, _: Option<&Value>, _: Instant| Ok(failure("network")),
            &TakeoverClock {
                base: Instant::now(),
                reader: &reader,
                takeover: Cell::new(false),
            },
        )
        .unwrap();
    assert_eq!(report.outcome, "partial(interrupted)");
    assert_eq!(report.results[0].source, "a");
    let state = reader.schedule_state().unwrap();
    assert_eq!(state["scan"]["reservation"]["source"]["id"], "b");
    assert_eq!(
        state["scan"]["reservation"]["started_at"],
        wall(1).to_rfc3339()
    );
    assert_eq!(state["scan"]["generation"], 5);
    assert!(state["scan"]["last_complete_scan_at"].is_null());
    assert_eq!(
        state["source_command_run"]["outcome"],
        "partial(interrupted)"
    );
}

#[test]
fn a_schedule_at_its_counter_limit_is_preserved() {
    let root = tempfile::tempdir().unwrap();
    let env = repository(root.path());
    let reader = SourceReader::open(&env).unwrap();
    let path = root.path().join("isolated-state/sources/schedule.json");
    let mut schedule = reader.schedule_state().unwrap();
    schedule["scan"]["generation"] = json!(999_999_999_999u64);
    let bytes = serde_json::to_vec(&schedule).unwrap();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, &bytes).unwrap();
    let error = reader
        .scheduled(
            ScheduledCheckOptions::default(),
            &mut |_: &SourceSpec, _: Option<&Value>, _: Instant| panic!("no reserved turn"),
            &Clock::new(0),
        )
        .unwrap_err();
    assert!(error.to_string().starts_with("OAH_SOURCES_LIMIT:"));
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
#[ignore = "requires Python and the pinned v1.7.14 Git object"]
fn replay_source_turns_against_pinned_python() {
    assert_eq!(run_oracle(&[]), (6, 36));
}

#[test]
#[ignore = "requires Python and the pinned v1.7.14 Git object"]
fn replay_scheduled_source_checks_against_pinned_python() {
    assert_eq!(run_oracle(&["scheduled"]), (7, 25));
}

fn run_oracle(args: &[&str]) -> (usize, usize) {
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
        .args(args)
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
    (scenarios, turns)
}

fn replay(scenario: &Value) -> usize {
    let root = tempfile::tempdir().unwrap();
    let env = repository(root.path());
    let state = root.path().join("isolated-state/sources");
    let mut config = String::from("[sources]\n");
    for (key, value) in scenario["settings"].as_object().unwrap() {
        use std::fmt::Write;
        writeln!(config, "{key} = {value}").unwrap();
    }
    if config != "[sources]\n" {
        fs::create_dir(root.path().join(".oah")).unwrap();
        fs::write(root.path().join(".oah/config.toml"), config).unwrap();
    }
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
    let mut worktree_before = BTreeMap::new();
    inventory(root.path(), root.path(), &mut worktree_before);
    worktree_before.retain(|path, _| !path.starts_with("isolated-state/sources/"));
    let mut tokens = BTreeMap::new();
    let mut hour = 0;
    for (index, (operation, expected)) in operations.iter().zip(results).enumerate() {
        hour = operation["hour"].as_i64().unwrap_or(hour);
        let mut clock = Clock::new(hour);
        if operation["interrupt"] == "after-source" {
            clock.interrupt = Some(state.join("schedule.json"));
        }
        for (path, bytes) in operation["write"].as_object().into_iter().flatten() {
            fs::write(state.join(path), bytes.as_str().unwrap()).unwrap();
        }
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
                Some("scheduled-busy") => {
                    let before = fs::read(state.join("schedule.json")).unwrap();
                    let busy = reader
                        .scheduled(
                            ScheduledCheckOptions::default(),
                            &mut |_: &SourceSpec, _: Option<&Value>, _: Instant| {
                                panic!("busy observer")
                            },
                            &clock,
                        )
                        .unwrap();
                    assert_eq!(busy.outcome, "busy");
                    assert_eq!(fs::read(state.join("schedule.json")).unwrap(), before);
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
        let result = if let Some(scheduled) = operation["scheduled"].as_bool() {
            let run = || {
                reader
                    .scheduled(
                        ScheduledCheckOptions {
                            budget: budget.unwrap_or(ScheduledCheckOptions::default().budget),
                            scheduled,
                        },
                        &mut observer,
                        &clock,
                    )
                    .map(|report| json!(report))
            };
            if clock.interrupt.is_some() {
                let event = catch_unwind(AssertUnwindSafe(run)).unwrap_err();
                assert_eq!(
                    event.downcast_ref::<&str>(),
                    Some(&"synthetic interruption")
                );
                Ok(json!({"interrupted": "synthetic interruption"}))
            } else {
                let mut run = run;
                run()
            }
        } else if let Some(id) = operation["one"].as_str() {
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
            let expected = expected_files[&path].as_str().unwrap();
            let expected =
                if path == "schedule.json" && operation["write"]["schedule.json"] != expected {
                    normalize_schedule(expected, &bytes, root.path(), &mut tokens)
                } else {
                    expected.to_string()
                };
            assert_eq!(bytes, expected, "{name} step {index}: {path}");
        }
    }
    let mut worktree_after = BTreeMap::new();
    inventory(root.path(), root.path(), &mut worktree_after);
    worktree_after.retain(|path, _| !path.starts_with("isolated-state/sources/"));
    assert_eq!(
        worktree_before, worktree_after,
        "{name}: files outside source state"
    );
    operations.len()
}

fn normalize_schedule(
    expected: &str,
    native: &str,
    root: &Path,
    tokens: &mut BTreeMap<String, String>,
) -> String {
    let expected_value: Value = serde_json::from_str(expected).unwrap();
    let native_value: Value = serde_json::from_str(native).unwrap();
    let mut bytes = expected.to_owned();
    for path in ["/scan/cycle/id", "/scan/reservation/run"] {
        if let Some(reference) = expected_value.pointer(path).and_then(Value::as_str) {
            let actual = native_value.pointer(path).and_then(Value::as_str).unwrap();
            assert_eq!(actual.len(), 16);
            assert!(
                actual
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            );
            if let Some(previous) = tokens.get(reference) {
                assert_eq!(actual, previous);
            } else {
                assert!(!tokens.values().any(|token| token == actual));
                tokens.insert(reference.to_owned(), actual.to_owned());
            }
            bytes = bytes.replace(&json!(reference).to_string(), &json!(actual).to_string());
        }
    }
    if let Some(command) = expected_value["source_command_run"].as_object() {
        let actual = &native_value["source_command_run"];
        assert_eq!(
            actual["executable"],
            json!(std::env::current_exe().unwrap())
        );
        assert_eq!(
            fs::canonicalize(actual["root"].as_str().unwrap()).unwrap(),
            fs::canonicalize(root).unwrap()
        );
        assert_eq!(actual["version"], oah_core::VERSION);
        for field in ["executable", "root", "version"] {
            let old = format!("\"{field}\": {}", command[field]);
            let new = format!("\"{field}\": {}", actual[field]);
            bytes = bytes.replace(&old, &new);
        }
    }
    bytes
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
