#[path = "../src/worker_tier.rs"]
mod worker_tier;

use oah_core::Coded;
use serde_json::{Value, json};
use std::{env, process::Command};
use worker_tier::{Axes, Tier, floor_tier, recommend, score_axes};

const RELEASED: &str = "a02ace8a61a86562eced2d32a093739584f47150";

#[test]
fn scores_stage_scope_risk_and_overrides_with_ordered_reasons() {
    let docs = score_axes("initial", None, &["README.md", "docs/guide.md"], &[]).unwrap();
    assert_eq!(
        docs.axes,
        worker_tier::ScoredAxisValues {
            kind: "implementation".into(),
            intensity: "low".into(),
            reasoning: "low".into(),
            risk: "normal".into()
        }
    );
    assert_eq!(
        docs.reasons,
        [
            "kind implementation from stage initial",
            "intensity low: 2 scope path(s)",
            "reasoning low: documents only"
        ]
    );
    let risky = score_axes(
        "review",
        None,
        &[
            r".github\workflows\auth-security-billing.yml",
            "src/payments/oauth.sql",
        ],
        &[("risk", "critical"), ("intensity", "max")],
    )
    .unwrap();
    assert_eq!(risky.axes.kind, "review");
    assert_eq!(risky.axes.intensity, "max");
    assert_eq!(risky.axes.reasoning, "high");
    assert_eq!(risky.axes.risk, "critical");
    assert_eq!(
        risky.reasons,
        [
            "kind review from stage review",
            "intensity low: 2 scope path(s)",
            "reasoning medium: code or other files",
            r"risk path .github\workflows\auth-security-billing.yml (workflow)",
            "risk path src/payments/oauth.sql (SQL)",
            "risk critical: given explicitly",
            "intensity max: given explicitly",
        ]
    );
    let empty = score_axes("correction", None, &[""], &[]).unwrap();
    assert_eq!(empty.axes.reasoning, "medium");
    assert_eq!(empty.warnings.len(), 1);
    let repo = score_axes("initial", None, &["repo", "README.md"], &[]).unwrap();
    assert_eq!(
        (&*repo.axes.intensity, &*repo.axes.reasoning),
        ("high", "medium")
    );
    let error = score_axes("deploy", None, &[], &[]).unwrap_err();
    assert_eq!(error.code(), "OAH_STAGE_UNKNOWN");
    assert_eq!(
        error.to_string(),
        "OAH_STAGE_UNKNOWN: stage 'deploy' is not known; use one of: initial, review, correction"
    );
    for (path, category) in [
        (".github/workflows", "workflow"),
        ("security/auth.rs", "security"),
        ("security-auth/payment.rs", "auth"),
    ] {
        let scored = score_axes("initial", None, &[path], &[]).unwrap();
        assert!(
            scored
                .reasons
                .iter()
                .any(|reason| reason == &format!("risk path {path} ({category})"))
        );
    }
}

const AXES_ORACLE: &str = r#"
import json, sys
from pathlib import Path
sys.path.insert(0, str(Path(sys.argv[1]).resolve() / 'src'))
from oah import routing
cases = json.loads(sys.stdin.read())
for stage, kind, scope, overrides in cases:
    try:
        scored = routing.score_axes(stage=stage, kind=kind, scope=scope, overrides=dict(overrides))
        result = {"axes": scored.axes.to_json(), "reasons": list(scored.reasons), "warnings": list(scored.warnings)}
    except routing.RoutingError as error:
        result = {"error": {"code": error.code, "message": str(error)}}
    print(json.dumps(result))
"#;

#[test]
#[ignore = "requires CPython 3.14 and the pinned v1.7.14 checkout via OAH_SCORE_AXES_ORACLE"]
fn matches_synthetic_score_axes_fixture_against_released_python() {
    let oracle = env::var_os("OAH_SCORE_AXES_ORACLE").expect("pinned v1.7.14 checkout");
    type ScoreAxesCase = (String, Option<String>, Vec<String>, Vec<(String, String)>);
    let cases: Vec<ScoreAxesCase> = vec![
        ("initial".into(), None, vec![], vec![]),
        ("review".into(), None, vec!["repo".into()], vec![]),
        (
            "correction".into(),
            Some("docs".into()),
            vec!["a.md".into(), "b.MARKDOWN".into(), "c.txt".into()],
            vec![],
        ),
        (
            "initial".into(),
            Some(String::new()),
            vec!["src/a.rs".into()],
            vec![],
        ),
        (
            "initial".into(),
            None,
            (0..4).map(|n| format!("src/{n}.rs")).collect(),
            vec![],
        ),
        (
            "initial".into(),
            None,
            (0..12).map(|n| format!("src/{n}.rs")).collect(),
            vec![],
        ),
        (
            "initial".into(),
            None,
            (0..13).map(|n| format!("src/{n}.rs")).collect(),
            vec![],
        ),
        (
            "initial".into(),
            None,
            vec![".github/workflows/ci.yml".into()],
            vec![],
        ),
        (
            "initial".into(),
            None,
            vec![".github/workflows".into()],
            vec![],
        ),
        (
            "initial".into(),
            None,
            vec![r".github\workflows\ci.yml".into()],
            vec![],
        ),
        (
            "initial".into(),
            None,
            vec!["src/security-auth-billing.rs".into()],
            vec![],
        ),
        (
            "initial".into(),
            None,
            vec!["security/auth.rs".into()],
            vec![],
        ),
        (
            "initial".into(),
            None,
            vec!["security-auth/payment.rs".into()],
            vec![],
        ),
        (
            "initial".into(),
            None,
            vec!["db/migrations/001.sql".into()],
            vec![],
        ),
        ("initial".into(), None, vec!["schema.sql".into()], vec![]),
        (
            "initial".into(),
            None,
            vec!["src/a.rs".into()],
            vec![
                ("risk".into(), "critical".into()),
                ("intensity".into(), "max".into()),
            ],
        ),
        ("deploy".into(), None, vec!["src/a.rs".into()], vec![]),
    ];
    let payload = serde_json::to_vec(&cases).unwrap();
    let mut child = Command::new("python3.14")
        .args(["-I", "-S", "-B", "-c", AXES_ORACLE])
        .arg(&oracle)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), &payload).unwrap();
    drop(child.stdin.take());
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(expected.len(), cases.len());
    for (case, expected) in cases.iter().zip(expected) {
        let (stage, kind, scope, overrides) = case;
        let scope: Vec<_> = scope.iter().map(String::as_str).collect();
        let overrides: Vec<_> = overrides
            .iter()
            .map(|(axis, value)| (axis.as_str(), value.as_str()))
            .collect();
        let actual = match score_axes(stage, kind.as_deref(), &scope, &overrides) {
            Ok(scored) => serde_json::to_value(scored).unwrap(),
            Err(error) => json!({"error": {"code": error.code(), "message": error.to_string()}}),
        };
        assert_eq!(actual, expected, "case={case:?}");
    }
}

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
