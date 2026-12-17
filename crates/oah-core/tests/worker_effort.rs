#[path = "../src/worker_effort.rs"]
mod worker_effort;

use oah_core::Coded;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{env, process::Command};
use worker_effort::{
    AUTO_EFFORT_CAP, EffortResolution, Metadata, Runnable, cap_auto_effort, cap_auto_label,
    effective_auto_cap, highest, rank, resolve, runnable,
};

const RELEASED: &str = "a02ace8a61a86562eced2d32a093739584f47150";

#[test]
fn ranks_only_ordinary_levels_and_takes_the_highest_available() {
    for (order, label) in ["none", "minimal", "low", "medium", "high", "xhigh", "max"]
        .into_iter()
        .enumerate()
    {
        assert_eq!(rank(Some(label)), Some(order));
    }
    for label in [
        None,
        Some("highest"),
        Some("ultra"),
        Some("persistent"),
        Some("turbo"),
    ] {
        assert_eq!(rank(label), None, "{label:?}");
    }
    assert_eq!(
        highest(Some(&["low", "medium", "high", "xhigh", "max", "ultra"])),
        Some("high")
    );
    assert_eq!(highest(Some(&["ultra", "high", "low"])), Some("high"));
    assert_eq!(highest(Some(&["medium", "turbo"])), Some("medium"));
    assert_eq!(highest(Some(&["xhigh", "max", "ultra"])), None);
    assert_eq!(AUTO_EFFORT_CAP, "high");
    assert_eq!(effective_auto_cap(None), "high");
    assert_eq!(effective_auto_cap(Some("xhigh")), "high");
    assert_eq!(effective_auto_cap(Some("max")), "high");
    assert_eq!(effective_auto_cap(Some("medium")), "medium");
    assert_eq!(effective_auto_cap(Some("low")), "low");
    assert_eq!(cap_auto_effort("max"), "high");
    assert_eq!(cap_auto_effort("xhigh"), "high");
    assert_eq!(cap_auto_effort("high"), "high");
    assert_eq!(cap_auto_effort("medium"), "medium");
    assert_eq!(cap_auto_effort("highest"), "highest");
    assert_eq!(cap_auto_label("max"), "high");
    assert_eq!(cap_auto_label("xhigh"), "high");
    assert_eq!(cap_auto_label("highest"), "high");
    assert_eq!(cap_auto_label("ultra"), "high");
    assert_eq!(cap_auto_label("medium"), "medium");
}

#[test]
fn resolves_a_literal_or_highest_and_reports_the_metadata_used() {
    let levels = ["low", "medium", "high", "xhigh", "max", "ultra"];
    for (requested, launch) in [("high", "high"), ("highest", "high"), ("ultra", "ultra")] {
        assert_eq!(
            resolve(requested, Some(&levels), None).unwrap(),
            EffortResolution {
                requested,
                launch,
                levels: Some(&levels),
                metadata: Metadata::Listed
            },
        );
    }
    for levels in [None, Some(&[][..])] {
        assert_eq!(
            resolve("max", levels, None).unwrap(),
            EffortResolution {
                requested: "max",
                launch: "max",
                levels: None,
                metadata: Metadata::Missing
            },
        );
    }
    let listed = ["turbo", "persistent", "turbo"];
    let literal = resolve("persistent", Some(&listed), Some("m1")).unwrap();
    assert_eq!(literal.launch, "persistent");
    assert_eq!(literal.levels, Some(listed.as_slice()));
    assert_eq!(literal.metadata, Metadata::Listed);
}

#[test]
fn distinguishes_invalid_unsupported_and_missing_resolution_errors() {
    let error = resolve("max", Some(&["low", "medium", "high"]), Some("m1")).unwrap_err();
    assert_eq!(error.code(), "OAH_EFFORT_UNSUPPORTED");
    assert_eq!(
        error.to_string(),
        "OAH_EFFORT_UNSUPPORTED: m1 supports low, medium, high, not max; set the \
        tier's effort in .oah/config.toml to one of those levels, or to highest"
    );

    for levels in [
        None,
        Some(&[][..]),
        Some(&["ultra"][..]),
        Some(&["turbo"][..]),
        Some(&["xhigh", "max"][..]),
    ] {
        let error = resolve("highest", levels, Some("m1")).unwrap_err();
        assert_eq!(error.code(), "OAH_EFFORT_METADATA_MISSING", "{levels:?}");
        assert!(error.message().contains("never guesses"));
        assert!(error.message().contains("models --refresh"));
    }

    let error = resolve("high\" model=\"x", None, None).unwrap_err();
    assert_eq!(error.code(), "OAH_EFFORT_INVALID");
    assert!(error.message().starts_with("effort 'high\" model=\"x'"));
}

#[test]
fn resolves_clamps_and_checks_the_floor_with_the_same_candidate() {
    use Runnable::{CapBelowFloor, Launch, Unsupported};

    let short = &["medium", "high"][..];
    let tall = &["low", "medium", "high", "max"][..];
    let special = &["medium", "high", "ultra", "turbo"][..];
    let comparable = |launch| Launch {
        launch,
        comparable: true,
    };
    let unverified = |launch| Launch {
        launch,
        comparable: false,
    };
    for (levels, requested, floor, cap, expected) in [
        (
            short,
            "highest",
            "highest",
            Some("high"),
            comparable("high"),
        ),
        (tall, "highest", "highest", Some("high"), comparable("high")),
        (
            short,
            "highest",
            "medium",
            Some("xhigh"),
            comparable("high"),
        ),
        (tall, "highest", "medium", Some("xhigh"), comparable("high")),
        (
            &["xhigh", "max"],
            "highest",
            "medium",
            Some("high"),
            Unsupported,
        ),
        (&["xhigh", "max"], "max", "high", Some("high"), Unsupported),
        (
            &["xhigh", "max"],
            "max",
            "xhigh",
            Some("high"),
            CapBelowFloor,
        ),
        (short, "max", "medium", None, Unsupported),
        (short, "high", "low", None, Unsupported),
        (tall, "low", "high", None, Unsupported),
        (short, "high", "medium", Some("low"), CapBelowFloor),
        (&[], "high", "medium", Some("medium"), comparable("medium")),
        (&[], "highest", "medium", None, Unsupported),
        (special, "ultra", "medium", None, unverified("ultra")),
        (special, "turbo", "ultra", None, unverified("turbo")),
        (special, "high", "ultra", None, unverified("high")),
        (special, "ultra", "medium", Some("max"), Unsupported),
        (special, "high", "ultra", Some("max"), Unsupported),
        (special, "high", "medium", Some("turbo"), Unsupported),
    ] {
        assert_eq!(
            runnable(levels, requested, floor, cap),
            expected,
            "{levels:?} {requested} {floor} {cap:?}"
        );
    }
}

const ORACLE: &str = r#"
from dataclasses import asdict
from itertools import product
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(sys.argv[1]).resolve() / 'src'))
from oah.engines.effort import EngineError, highest, rank, resolve
from oah.models import ModelInfo, runnable

def emit(operation, expected, **inputs):
    print(json.dumps([dict(operation=operation, **inputs), expected]))

ordinary = ('none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max')
requests = (*ordinary, 'highest', 'ultra', 'persistent', 'turbo', 'a0-', 'a' * 32)
invalid = ('', 'High', ' low', '9high', 'high_1', 'high\n', 'a' * 33, 'high" model="x',
           "it's\\odd\n\0", "both'\"quotes", 'high\x7f\v\f\r\t', '\u00e9', '\u200b')
profiles = (
    (None, None),
    ('pin', []),
    ('short', ['medium', 'high']),
    ('tall', ['low', 'medium', 'high', 'max']),
    ('sparse', ['max', 'low', 'ultra', 'low', 'turbo']),
    ('special', ['ultra', 'turbo', 'persistent', 'highest']),
    ('full', ['xhigh', 'high', 'medium', 'low', 'minimal', 'none', 'max']),
    ('m\u00f8del', ['', '\u00f1', 'high', '\u00f1']),
    ('', ['none']),
)

for label in (None, *requests, *invalid):
    emit('rank', rank(label), label=label)
for model, levels in profiles:
    emit('highest', highest(levels), levels=levels)
    for requested in (*requests, *invalid):
        try:
            options = {} if model is None else {'model': model}
            expected = asdict(resolve(requested, levels, **options))
        except EngineError as error:
            expected = {'code': error.code, 'display': str(error)}
        emit('resolve', expected, levels=levels, model=model, requested=requested)
    if levels is not None:
        info = ModelInfo(model, tuple(levels))
        floors = (*ordinary, 'highest', 'ultra', 'turbo', '')
        for requested, floor, cap in product((*requests, '', '\u00e9'), floors, (None, *floors)):
            emit('runnable', asdict(runnable(info, requested, floor, cap)),
                 levels=levels, requested=requested, floor=floor, cap=cap)
"#;

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
enum Case {
    Rank {
        label: Option<String>,
    },
    Highest {
        levels: Option<Vec<String>>,
    },
    Resolve {
        levels: Option<Vec<String>>,
        model: Option<String>,
        requested: String,
    },
    Runnable {
        levels: Vec<String>,
        requested: String,
        floor: String,
        cap: Option<String>,
    },
}

fn level_refs(levels: &[String]) -> Vec<&str> {
    levels.iter().map(String::as_str).collect()
}

impl Case {
    fn actual(&self) -> Value {
        match self {
            Self::Rank { label } => json!(rank(label.as_deref())),
            Self::Highest { levels } => {
                let levels = levels.as_deref().map(level_refs);
                json!(highest(levels.as_deref()))
            }
            Self::Resolve {
                levels,
                model,
                requested,
            } => {
                let levels = levels.as_deref().map(level_refs);
                match resolve(requested, levels.as_deref(), model.as_deref()) {
                    Ok(result) => json!({
                        "requested": result.requested,
                        "launch": result.launch,
                        "levels": result.levels,
                        "metadata": result.metadata.as_str(),
                    }),
                    Err(error) => json!({"code": error.code(), "display": error.to_string()}),
                }
            }
            Self::Runnable {
                levels,
                requested,
                floor,
                cap,
            } => {
                let levels = level_refs(levels);
                let result = runnable(&levels, requested, floor, cap.as_deref());
                match result {
                    Runnable::Launch { launch, comparable } => {
                        json!({"launch": launch, "reason": null, "comparable": comparable})
                    }
                    Runnable::Unsupported => {
                        json!({"launch": null, "reason": "unsupported", "comparable": false})
                    }
                    Runnable::CapBelowFloor => {
                        json!({"launch": null, "reason": "cap-below-floor", "comparable": false})
                    }
                }
            }
        }
    }
}

#[test]
#[ignore = "requires CPython 3.14 and the released checkout via OAH_WORKER_EFFORT_ORACLE"]
fn matches_the_released_python_effort_rules() {
    let oracle =
        env::var_os("OAH_WORKER_EFFORT_ORACLE").expect("path to the released Python checkout");
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .arg("--no-optional-locks")
            .arg("-C")
            .arg(&oracle)
            .args(args)
            .output()
            .expect("inspect the released Python worktree");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("UTF-8 git output")
    };
    assert_eq!(git(&["rev-parse", "HEAD"]).trim(), RELEASED);
    let status = git(&[
        "status",
        "--porcelain=v1",
        "--untracked-files=all",
        "--",
        "src/oah",
    ]);
    assert!(
        status.is_empty(),
        "oracle sources differ from {RELEASED}:\n{status}"
    );

    let output = Command::new("python3.14")
        .args(["-I", "-S", "-B", "-c", ORACLE])
        .arg(oracle)
        .output()
        .expect("run the released Python effort oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let rows = std::str::from_utf8(&output.stdout).expect("UTF-8 oracle output");
    let (mut exact, mut code_only) = (0, 0);
    for row in rows.lines() {
        let (case, expected): (Case, Value) = serde_json::from_str(row).expect("effort oracle row");
        let actual = case.actual();
        if matches!(&case, Case::Resolve { requested, .. } if !requested.is_ascii()) {
            assert_eq!(actual["code"], "OAH_EFFORT_INVALID", "{row}");
            assert_eq!(actual["code"], expected["code"], "{row}");
            code_only += 1;
        } else {
            assert_eq!(actual, expected, "{row}");
            exact += 1;
        }
    }
    assert_eq!((exact, code_only), (16_092, 18));
    println!("worker_effort matched={exact} exact + {code_only} code-only at {RELEASED}");
}
