#[path = "../src/worker_tier.rs"]
mod worker_tier;

use oah_core::Coded;
use serde_json::{Value, json};
use std::{env, process::Command};
use worker_tier::{Axes, Tier, floor_tier, recommend};

const RELEASED: &str = "a02ace8a61a86562eced2d32a093739584f47150";

#[test]
fn reports_the_first_invalid_axis_with_its_flag_and_choices() {
    const KIND_CHOICES: &str = "quick, docs, research, review, implementation, refactor, broad-audit, packet, \
         adversarial-review, migration, security, high-risk-review, design";
    let cases = [
        (
            ["nope", "huge", "deep", "extreme"],
            "--kind",
            "'nope'",
            KIND_CHOICES,
        ),
        (
            ["quick", "huge", "deep", "extreme"],
            "--intensity",
            "'huge'",
            "low, medium, high, max",
        ),
        (
            ["quick", "low", "deep", "extreme"],
            "--reasoning",
            "'deep'",
            "low, medium, high, xhigh, max",
        ),
        (
            ["quick", "low", "low", "extreme"],
            "--risk",
            "'extreme'",
            "low, normal, high, critical",
        ),
        (
            ["Quick", "low", "low", "low"],
            "--kind",
            "'Quick'",
            KIND_CHOICES,
        ),
        (
            ["quick", "low", "low", "it's\\odd\n\0"],
            "--risk",
            r#""it's\\odd\n\x00""#,
            "low, normal, high, critical",
        ),
    ];
    for ([kind, intensity, reasoning, risk], flag, label, choices) in cases {
        let error = recommend(Axes {
            kind,
            intensity,
            reasoning,
            risk,
        })
        .unwrap_err();
        assert_eq!(error.code(), "OAH_RECOMMEND_INVALID");
        assert_eq!(error.flag, flag);
        assert_eq!(
            error.to_string(),
            format!(
                "OAH_RECOMMEND_INVALID: {flag} {label} is not a known value; use one of: {choices}"
            )
        );
    }
    assert_eq!(floor_tier("nope"), Tier::Low);
}

const ORACLE: &str = r#"
from itertools import product
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(sys.argv[1]).resolve() / 'src'))
from oah import routing

for axes in product(routing.KIND_SCORES, routing.INTENSITY_SCORES,
                    routing.REASONING_SCORES, routing.RISK_SCORES):
    result = routing.recommend(routing.Axes(*axes))
    print(json.dumps([axes, routing.floor_tier(axes[0]), result.to_json()]))
"#;

#[test]
#[ignore = "requires CPython 3.14 and the released checkout via OAH_WORKER_TIER_ORACLE"]
fn matches_every_released_python_recommendation() {
    let oracle =
        env::var_os("OAH_WORKER_TIER_ORACLE").expect("path to the released Python checkout");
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
    let head = git(&["rev-parse", "HEAD"]);
    assert_eq!(head.trim(), RELEASED);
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
        .expect("run the released Python routing oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows = std::str::from_utf8(&output.stdout).expect("UTF-8 oracle output");
    for row in rows.lines() {
        let (values, floor, expected): ([String; 4], String, Value) =
            serde_json::from_str(row).expect("recommendation oracle row");
        let [kind, intensity, reasoning, risk] = &values;
        let recommendation = recommend(Axes {
            kind,
            intensity,
            reasoning,
            risk,
        })
        .unwrap();
        assert_eq!(floor_tier(kind).as_str(), floor, "{values:?}");
        assert_eq!(
            json!({
                "score": recommendation.score,
                "base": recommendation.base.as_str(),
                "tier": recommendation.tier.as_str(),
                "reasons": recommendation.reasons,
            }),
            expected,
            "{values:?}"
        );
    }
    assert_eq!(rows.lines().count(), 1_040);
    println!("worker_tier matched=1040/1040 at {RELEASED}");
}
