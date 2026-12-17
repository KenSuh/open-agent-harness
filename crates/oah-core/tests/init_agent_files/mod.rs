use oah_core::config::SourceConfig;
use oah_core::init::{Classification, agent_files, agent_text, classify, tier_agents};
use oah_core::stored_models::{SelectionSettings, StoredModels, Tier};
use serde_json::{Value, json};
use std::fs;
use tempfile::tempdir;

fn settings(config: &str) -> SelectionSettings {
    let config = SourceConfig::parse(config.as_bytes().to_vec(), None, None).unwrap();
    SelectionSettings::from_config(&config).unwrap()
}

pub fn run_case(op: &str, case: &Value) -> Value {
    match op {
        "agent_text" => {
            let tier: Tier = serde_json::from_value(case["tier"].clone()).unwrap();
            json!(agent_text(
                tier,
                case["model"].as_str().unwrap(),
                case["effort"].as_str().unwrap()
            ))
        }
        "agent_classify" => {
            let tier: Tier = serde_json::from_value(case["tier"].clone()).unwrap();
            let data: Vec<u8> = serde_json::from_value(case["data"].clone()).unwrap();
            let expected: Vec<u8> = serde_json::from_value(case["expected"].clone()).unwrap();
            match classify(tier, &data, &expected) {
                Classification::Current => json!(["current", null, null]),
                Classification::Stale {
                    model,
                    effort,
                    replacement,
                } => json!(["stale", replacement, [model, effort]]),
                Classification::Edited => json!(["edited", null, null]),
            }
        }
        "tier_agents" => {
            let state = tempdir().unwrap();
            let models = state.path().join("models");
            let store = case["store"].as_object().map(|files| {
                fs::create_dir(&models).unwrap();
                for (name, text) in files {
                    fs::write(models.join(name), text.as_str().unwrap()).unwrap();
                }
                StoredModels::read(state.path())
            });
            let settings = settings(case["config"].as_str().unwrap());
            let plan = tier_agents(&settings, store.as_ref());
            assert_eq!(plan.files, agent_files(&settings, store.as_ref()));
            if let Some(files) = case["store"].as_object() {
                assert_eq!(fs::read_dir(state.path()).unwrap().count(), 1);
                assert_eq!(fs::read_dir(&models).unwrap().count(), files.len());
                for (name, text) in files {
                    assert_eq!(
                        fs::read(models.join(name)).unwrap(),
                        text.as_str().unwrap().as_bytes()
                    );
                }
            }
            let files = plan.files.map(|file| (file.path, file.bytes));
            json!({"files": files, "scores": plan.scores})
        }
        other => panic!("unknown init test operation: {other}"),
    }
}

fn plan_case(config: &str, store: Value) -> Value {
    json!({"op": "tier_agents", "config": config, "store": store})
}

fn catalog(models: &[(&str, bool)]) -> String {
    json!({"claude": {
        "cli_version": "fixture", "source": "fixture", "checked_at": "2026-01-02T14:03:00Z",
        "models": models.iter().map(|&(name, listed)| {
            json!({"name": name, "listed": listed, "efforts": ["high"]})
        }).collect::<Vec<_>>()
    }})
    .to_string()
}

fn aa(scores: Value) -> String {
    json!({
        "schema": 1, "source": "Artificial Analysis", "url": "https://artificialanalysis.ai/",
        "date": "2026-01-02", "credit": "Artificial Analysis, https://artificialanalysis.ai/",
        "min_tasks": 1, "fetched_at": "2026-01-02T14:03:00Z",
        "source_url": "https://artificialanalysis.ai/api/v2/data/llms/models", "scores": scores,
    })
    .to_string()
}

fn epoch() -> String {
    let tasks =
        |value| json!({"Chess Puzzles": value, "EBR-bench": value, "Mystery Game Puzzles": value});
    json!({
        "schema": 1, "source": "Epoch AI", "license": "CC BY 4.0",
        "date": "2026-02-03", "fetched_at": "2026-02-03T04:05:06Z",
        "url": "https://epoch.ai/benchmarks/use-this-data",
        "source_url": "https://epoch.ai/data/benchmarks.csv",
        "credit": "Epoch AI, 'Capabilities & benchmarking'. Published online at epoch.ai. Retrieved from 'https://epoch.ai/benchmarks/use-this-data'. Accessed 3 Feb 2026.",
        "scores": {"claude-haiku-5": tasks(0.7), "claude-sonnet-5": tasks(0.5), "claude-opus-5": tasks(0.2)},
    })
    .to_string()
}

pub fn cases() -> Vec<Value> {
    let stored = catalog(&[
        ("haiku", true),
        ("sonnet", true),
        ("opus", true),
        ("hidden", false),
    ]);
    let aa_scores = aa(json!({
        "claude-haiku-5": {"Coding Index": 0.4},
        "claude-sonnet-5": {"Coding Index": 0.9},
        "claude-opus-5": {"Coding Index": 0.6},
    }));
    let partial_aa = aa(json!({"claude-haiku-5": {"Coding Index": 0.4}}));
    let epoch_scores = epoch();
    let both = json!({
        "catalog.json": stored, "benchmarks-aa.json": aa_scores, "benchmarks-epoch.json": epoch_scores,
    });
    let pin = "[engines.claude.tiers.high]\nmodel='모델: {{TIER}}'\neffort='알 수 없음'";
    let mut cases = vec![
        plan_case("", Value::Null),
        plan_case("[models]\nprofile='performance'", Value::Null),
        plan_case("[models]\nprofile='efficient'", Value::Null),
        plan_case("[models]\nprofile='unrecognized'", Value::Null),
        plan_case(
            "[engines.claude]\nquality_order=['opus','sonnet','haiku']",
            Value::Null,
        ),
        plan_case(
            "[engines.claude]\nquality_order=['opus','sonnet']",
            Value::Null,
        ),
        plan_case(
            "[engines.claude]\nallowed_models=['unrecognized']",
            Value::Null,
        ),
        plan_case(pin, Value::Null),
        plan_case("", json!({})),
        plan_case("", json!({"catalog.json": catalog(&[("sonnet", true)])})),
        plan_case(
            "",
            json!({"catalog.json": catalog(&[("unknown-model", true)])}),
        ),
        plan_case(
            "",
            json!({"catalog.json": catalog(&[("sonnet", false)]), "benchmarks-aa.json": aa_scores}),
        ),
        plan_case(
            pin,
            json!({"catalog.json": "{broken", "benchmarks-aa.json": aa_scores}),
        ),
        plan_case(
            "",
            json!({"catalog.json": catalog(&[("sonnet", true)]),
            "benchmarks-aa.json": "{broken", "benchmarks-epoch.json": "[]"}),
        ),
        plan_case("", both.clone()),
        plan_case("[models]\nfetch_scores=false\nprofile='performance'", both),
        plan_case(
            "",
            json!({
                "catalog.json": stored, "benchmarks-aa.json": partial_aa, "benchmarks-epoch.json": epoch_scores,
            }),
        ),
        plan_case(
            "[engines.claude]\nallowed_models=['fixture-model']\n[engines.claude.tier_pools]\nlow=['hidden','fixture-model']\nmedium=['hidden']",
            json!({"catalog.json": catalog(&[("fixture-model", true), ("hidden", false)])}),
        ),
    ];
    for (tier, model, effort) in [
        ("low", "claude-haiku-4-5", "low"),
        ("medium", "한국어: {{TIER}} \"quoted\" \\", "알 수 없음"),
        ("high", "line\n\u{1b}", ""),
        ("max", "inherit", "max"),
    ] {
        cases.push(json!({"op": "agent_text", "tier": tier, "model": model, "effort": effort}));
    }
    cases.extend(classify_cases());
    cases
}

fn classify_cases() -> Vec<Value> {
    let before = tier_agents(&settings(""), None);
    let after = tier_agents(
        &settings("[engines.claude.tiers.high]\nmodel='새 모델'\neffort='medium'"),
        None,
    );
    let data = std::str::from_utf8(&before.files[2].bytes).unwrap();
    let expected = std::str::from_utf8(&after.files[2].bytes).unwrap();
    let older: String = data
        .split_inclusive('\n')
        .filter(|line| !line.starts_with("- A brief that starts with the native subagent line"))
        .collect();
    let case = |data: &[u8], expected: &[u8]| json!({"op": "agent_classify", "tier": "high", "data": data, "expected": expected});
    vec![
        case(expected.as_bytes(), expected.as_bytes()),
        case(
            expected.replace('\n', "\r\n").as_bytes(),
            expected.as_bytes(),
        ),
        case(data.as_bytes(), expected.as_bytes()),
        case(data.replace('\n', "\r\n").as_bytes(), expected.as_bytes()),
        case(older.as_bytes(), data.as_bytes()),
        case(older.replace('\n', "\r\n").as_bytes(), expected.as_bytes()),
        case(expected.as_bytes(), data.as_bytes()),
        case(format!("{data}User edit\n").as_bytes(), expected.as_bytes()),
        case(
            data.replacen('\n', "\r\n", 1).as_bytes(),
            expected.as_bytes(),
        ),
        case(&before.files[0].bytes, expected.as_bytes()),
        case(
            b"---\nmodel: \"unterminated\neffort: high\n---\n",
            expected.as_bytes(),
        ),
        case(b"\xff", expected.as_bytes()),
    ]
}

#[test]
fn tier_file_plan_refreshes_only_generated_bytes() {
    let before = tier_agents(&settings(""), None);
    assert_eq!(before.scores, "Epoch AI 2026-11-02");
    assert_eq!(
        before.files.each_ref().map(|file| file.path.as_str()),
        [
            ".claude/agents/oah-low.md",
            ".claude/agents/oah-medium.md",
            ".claude/agents/oah-high.md",
            ".claude/agents/oah-max.md",
        ]
    );
    let old = &before.files[2].bytes;
    let planned = tier_agents(
        &settings("[engines.claude.tiers.high]\nmodel='new-model'"),
        None,
    );
    let current = &planned.files[2].bytes;
    let dos = |data: &[u8]| std::str::from_utf8(data).unwrap().replace('\n', "\r\n");
    let Classification::Stale {
        model,
        effort,
        replacement,
    } = classify(Tier::High, dos(old).as_bytes(), current)
    else {
        panic!("the old file should be refreshed");
    };
    assert_eq!((model.as_str(), effort.as_str()), ("sonnet", "high"));
    assert_eq!(replacement, dos(current).as_bytes());
    assert_eq!(
        classify(Tier::High, &replacement, current),
        Classification::Current
    );
    assert_eq!(
        classify(Tier::High, b"edited\r\n", current),
        Classification::Edited
    );
}
