#[path = "../src/worker_admission.rs"]
mod worker_admission;
#[path = "../src/worker_effort.rs"]
pub mod worker_effort;
#[path = "../src/worker_scoring.rs"]
pub mod worker_scoring;
#[path = "../src/worker_tier.rs"]
pub mod worker_tier;

use oah_core::Coded;
use serde_json::{Value, json};
use std::{
    env,
    io::Write,
    process::{Command, Stdio},
};
use worker_admission::{
    Admission, AdmissionInput, ModelMetadata, ModelScore, ScoreEvidence, check_admission,
};
use worker_scoring::Profile;
use worker_tier::Tier;

const RELEASED: &str = "a02ace8a61a86562eced2d32a093739584f47150";
const LEVELS: &[&str] = &["low", "medium", "high", "max", "ultra"];
const ACTIVE: &[ModelScore<'_>] = &[
    scored("gpt-6.1-sol", "sol", 95.0),
    scored("gpt-6-luna", "luna", 30.0),
];
const RETIRED: &[ModelScore<'_>] = &[
    scored("gpt-6-sol", "sol", 75.0),
    scored("gpt-5.6-luna", "luna", 66.5),
];
const WARNING: &str = "OAH_MODEL_SUPERSEDED: gpt-6-sol was named in .oah/config.toml, so it runs, \
    but it is superseded. gpt-6.1-sol is the newer generation. Run `oah models`, and change that \
    line when you choose to";

const fn scored<'a>(model: &'a str, family: &'a str, score: f64) -> ModelScore<'a> {
    ModelScore {
        model,
        family,
        score,
    }
}

fn input() -> AdmissionInput<'static> {
    AdmissionInput {
        engine: "codex",
        model: "gpt-6-sol",
        model_source: "pin",
        launch_effort: "high",
        stage: Some("review"),
        tier: Tier::High,
        floor_tier: Tier::High,
        floor_effort: "medium",
        effort_cap: None,
        catalog_fresh: true,
        model_metadata: ModelMetadata::Listed(LEVELS),
        profile: Profile::Balanced,
        scores: ScoreEvidence {
            active: ACTIVE,
            retired: RETIRED,
            scale: Some((0.0, 100.0)),
            selected_superseded: true,
            source: "Epoch AI",
            date: "2026-11-02",
            credit: "Epoch AI, a credit line.",
            failure: "",
        },
    }
}

fn refused(input: AdmissionInput<'_>, code: &str) -> String {
    let error = check_admission(input).unwrap_err();
    assert_eq!(error.code(), code, "{error}");
    error.message()
}

#[test]
fn catalog_membership_precedes_effort_which_precedes_the_review_tier_and_score() {
    let mut call = AdmissionInput {
        model: "unsafe\x1b[2Jpin",
        model_metadata: ModelMetadata::Absent,
        launch_effort: "low",
        tier: Tier::Low,
        ..input()
    };
    assert_eq!(
        refused(call, "OAH_MODEL_NOT_LISTED"),
        "the codex CLI no longer lists this model, the model pinned for this tier, so nothing \
         was launched or spent. Run `oah models` to see the listed models, then change the pin in .oah/config.toml"
    );
    call.catalog_fresh = false;
    call.model = "gpt-5.6-luna";
    assert!(refused(call, "OAH_CONFIG_INVALID").contains("(unsupported)"));
    call.launch_effort = "high";
    assert!(refused(call, "OAH_MODEL_BELOW_FLOOR").starts_with("tier low is below the high floor"));
    call.tier = Tier::High;
    call.launch_effort = "ultra";
    assert!(
        refused(call, "OAH_MODEL_BELOW_FLOOR")
            .starts_with("gpt-5.6-luna scores 66.5, below the 66.7")
    );
}

#[test]
fn hidden_entries_are_known_and_stale_entries_still_supply_effort_metadata() {
    let mut call = AdmissionInput {
        model_metadata: ModelMetadata::Hidden(LEVELS),
        ..input()
    };
    assert!(check_admission(call).unwrap().floor_checked);
    call.catalog_fresh = false;
    call.model_metadata = ModelMetadata::Hidden(&["low", "medium"]);
    assert!(refused(call, "OAH_CONFIG_INVALID").contains("(unsupported)"));
    call.model_metadata = ModelMetadata::Absent;
    assert!(check_admission(call).unwrap().floor_checked);
    call.catalog_fresh = true;
    call.model_source = "scored";
    assert!(check_admission(call).unwrap().floor_checked);
}

#[test]
fn admission_rejects_an_effort_that_would_change_and_accepts_the_already_clamped_effort() {
    let mut call = AdmissionInput {
        launch_effort: "max",
        effort_cap: Some("high"),
        ..input()
    };
    assert!(refused(call, "OAH_CONFIG_INVALID").contains("(above-cap)"));
    call.launch_effort = "high";
    assert!(check_admission(call).unwrap().floor_checked);
    call.effort_cap = Some("low");
    assert!(refused(call, "OAH_CONFIG_INVALID").contains("(cap-below-floor)"));
    call.model_source = "pool";
    assert!(refused(call, "OAH_MODEL_BELOW_FLOOR").contains("(cap-below-floor)"));
    call.stage = Some("correction");
    assert!(refused(call, "OAH_MODEL_UNRESOLVED").contains("(cap-below-floor)"));
}

#[test]
fn review_receipt_keeps_score_provenance_and_superseded_warning_order() {
    let mut call = input();
    assert_eq!(
        check_admission(call).unwrap(),
        Admission {
            family: Some("sol"),
            floor_tier: Tier::High,
            floor_checked: true,
            profile: "balanced",
            score_source: Some("Epoch AI"),
            score_date: Some("2026-11-02"),
            score_credit: Some("Epoch AI, a credit line."),
            warnings: vec![WARNING.to_owned()],
        }
    );
    call.launch_effort = "ultra";
    let admitted = check_admission(call).unwrap();
    assert!(!admitted.floor_checked);
    assert_eq!(admitted.warnings.len(), 2);
    assert_eq!(admitted.warnings[0], WARNING);
    assert!(admitted.warnings[1].starts_with("OAH_MODEL_FLOOR_UNCHECKED: gpt-6-sol"));

    call.model = "unknown";
    call.scores = ScoreEvidence::default();
    let admitted = check_admission(call).unwrap();
    assert_eq!(admitted.family, None);
    assert_eq!(
        (
            admitted.score_source,
            admitted.score_date,
            admitted.score_credit
        ),
        (None, None, None)
    );
    assert!(!admitted.floor_checked);
    assert_eq!(admitted.warnings.len(), 1);
    assert!(admitted.warnings[0].starts_with("OAH_MODEL_FLOOR_UNCHECKED: unknown"));
}

#[test]
fn retired_scores_use_the_fixed_scale_even_when_there_are_no_active_models() {
    let mut call = AdmissionInput {
        profile: Profile::Efficient,
        ..input()
    };
    call.scores.active = &[];
    assert!(check_admission(call).unwrap().floor_checked);
    call.model = "gpt-5.6-luna";
    assert!(
        refused(call, "OAH_MODEL_BELOW_FLOOR")
            .starts_with("gpt-5.6-luna scores 66.5, below the 66.7")
    );
    call.stage = Some("correction");
    call.tier = Tier::Low;
    let admitted = check_admission(call).unwrap();
    assert_eq!(admitted.family, Some("luna"));
    assert_eq!(admitted.profile, "efficient");
    assert!(!admitted.floor_checked);
    assert_eq!(admitted.warnings.len(), 1);
    assert!(admitted.warnings[0].contains("superseded. Run `oah models`"));
    call.stage = Some("review");
    call.floor_tier = Tier::Low;
    call.scores.scale = Some((70.0, 100.0));
    assert!(check_admission(call).unwrap().floor_checked);
    call.tier = Tier::High;
    call.floor_tier = Tier::High;
    call.scores.scale = None;
    call.scores.failure = "fixture score bounds unavailable";
    assert_eq!(refused(call, "OAH_MODEL_NO_SCORES"), call.scores.failure);
}

#[test]
fn review_floor_refuses_a_nan_score() {
    let active = [scored("gpt-6-sol", "sol", f64::NAN)];
    let mut call = input();
    call.scores.active = &active;

    let error = check_admission(call).unwrap_err();

    assert_eq!(error.code(), "OAH_MODEL_BELOW_FLOOR");
}

#[test]
fn review_floor_refuses_a_nan_threshold() {
    let mut call = input();
    call.scores.scale = Some((0.0, f64::NAN));

    let error = check_admission(call).unwrap_err();

    assert_eq!(error.code(), "OAH_MODEL_BELOW_FLOOR");
}

#[test]
fn review_floor_accepts_a_score_equal_to_the_lower_step_threshold() {
    let active = [scored("gpt-6-sol", "sol", 25.0)];
    let mut call = input();
    call.floor_tier = Tier::Medium;
    call.scores.scale = Some((0.0, 75.0));
    call.scores.active = &active;

    let admission = check_admission(call).unwrap();

    assert!(admission.floor_checked);
}

#[test]
fn exact_active_score_wins_and_an_unlisted_full_claude_name_uses_its_retired_score() {
    let retired = [scored("claude-opus-5-5", "opus", 50.0)];
    let active = [scored("claude-opus-5-5", "active", 80.0)];
    let mut call = AdmissionInput {
        engine: "claude",
        model: "claude-opus-5-5",
        model_metadata: ModelMetadata::Absent,
        scores: ScoreEvidence {
            active: &active,
            retired: &retired,
            scale: Some((0.0, 100.0)),
            ..ScoreEvidence::default()
        },
        ..input()
    };
    assert_eq!(check_admission(call).unwrap().family, Some("active"));
    call.scores.active = &[];
    assert!(refused(call, "OAH_MODEL_BELOW_FLOOR").starts_with("claude-opus-5-5 scores 50.0"));
    call.floor_tier = Tier::Medium;
    assert_eq!(check_admission(call).unwrap().family, Some("opus"));
}

const ORACLE: &str = r#"
import json, pathlib, sys
sys.path.insert(0, str(pathlib.Path(sys.argv[1]) / "src"))
from oah import call, models, scoring
from oah.engines.effort import EngineError

def expected(row):
    engine, model, effort = row["engine"], row["model"], row["launch_effort"]
    tier, floor = row["tier"], row["floor_tier"]
    catalog = [models.ModelInfo("unrelated", ("medium",))]
    if (known := row["model_metadata"]) is not None:
        catalog.append(models.ModelInfo(model, tuple(known["levels"]), listed=known["listed"]))
    entry = models.Entry(engine, "fixture", "2026-11-02T00:00:00Z", tuple(catalog), "fixture")
    warnings = () if row["catalog_fresh"] else ("OAH_MODELS_REFRESH_FAILED: fixture",)
    supplied = row["scores"]
    scores = scoring.ScoreSet(
        engine, supplied["source"], supplied["date"], supplied["credit"],
        tuple(scoring.Scored(name, family, (0, 0), value, None) for name, family, value in supplied["active"]),
        {model: "superseded"} if supplied["selected_superseded"] else {},
        retired=tuple(scoring.Scored(name, family, (0, 0), value, None) for name, family, value in supplied["retired"]),
        scale=supplied["scale"], failure=supplied["failure"],
    )
    settings = call.Settings(stages={}, engines={engine: {
        "tiers": {floor: {"effort": row["floor_effort"]}},
        "effort_caps": {model: row["effort_cap"]},
    }}, models={"profile": row["profile"]})
    selected = call.Resolution(engine, tier, (), None, model, model, row["model_source"], effort, effort, 0, (), ())

    def admit(entry, warnings):
        freshness = models.Freshness(entry, None, warnings, scores=scores)
        try:
            admission = call._check_admission(selected, settings, stage=row["stage"], tier=tier,
                                              floor_tier=floor, freshness=freshness)
        except EngineError as error:
            return {"code": error.code, "message": str(error).split(": ", 1)[1]}
        return {"receipt": admission.to_json(), "warnings": admission.warnings}

    result = admit(entry, warnings)
    if not row["catalog_fresh"] and row["model_metadata"] is None:
        assert result == admit(models.Entry(engine, None, None, (), ""), ()), row
    return result

print(json.dumps([expected(row) for row in json.load(sys.stdin)]))
"#;

fn oracle_input(input: AdmissionInput<'_>) -> Value {
    let metadata = match input.model_metadata {
        ModelMetadata::Absent => Value::Null,
        ModelMetadata::Listed(levels) => json!({"levels": levels, "listed": true}),
        ModelMetadata::Hidden(levels) => json!({"levels": levels, "listed": false}),
    };
    let rows = |models: &[ModelScore<'_>]| {
        models
            .iter()
            .map(|m| json!([m.model, m.family, m.score]))
            .collect::<Vec<_>>()
    };
    json!({
        "engine": input.engine,
        "model": input.model,
        "model_source": input.model_source,
        "launch_effort": input.launch_effort,
        "stage": input.stage,
        "tier": input.tier.as_str(),
        "floor_tier": input.floor_tier.as_str(),
        "floor_effort": input.floor_effort,
        "effort_cap": input.effort_cap,
        "catalog_fresh": input.catalog_fresh,
        "model_metadata": metadata,
        "profile": match input.profile {
            Profile::Performance => "performance",
            Profile::Balanced => "balanced",
            Profile::Efficient => "efficient",
        },
        "scores": {
            "active": rows(input.scores.active),
            "retired": rows(input.scores.retired),
            "scale": input.scores.scale,
            "selected_superseded": input.scores.selected_superseded,
            "source": input.scores.source,
            "date": input.scores.date,
            "credit": input.scores.credit,
            "failure": input.scores.failure,
        },
    })
}

fn oracle_cases() -> Vec<AdmissionInput<'static>> {
    let mut cases = Vec::new();
    for catalog_fresh in [true, false] {
        for model_metadata in [
            ModelMetadata::Listed(LEVELS),
            ModelMetadata::Hidden(LEVELS),
            ModelMetadata::Absent,
        ] {
            for (stage, tier) in [
                (None, Tier::High),
                (Some("correction"), Tier::Low),
                (Some("review"), Tier::Low),
                (Some("review"), Tier::High),
            ] {
                for (launch_effort, floor_effort, effort_cap) in [
                    ("high", "medium", Some("high")),
                    ("max", "medium", Some("high")),
                    ("max", "high", Some("low")),
                    ("low", "medium", None),
                    ("ultra", "medium", None),
                    ("high", "highest", Some("high")),
                ] {
                    cases.push(AdmissionInput {
                        catalog_fresh,
                        model_metadata,
                        stage,
                        tier,
                        launch_effort,
                        floor_effort,
                        effort_cap,
                        ..input()
                    });
                }
            }
        }
    }

    const CLAUDE: &[ModelScore<'_>] = &[scored("claude-opus-5-5", "opus", 50.0)];
    for (engine, model, scores) in [
        (
            "codex",
            "gpt-6.1-sol",
            ScoreEvidence {
                selected_superseded: false,
                ..input().scores
            },
        ),
        ("codex", "gpt-5.6-luna", input().scores),
        (
            "codex",
            "gpt-5.6-luna",
            ScoreEvidence {
                active: &[],
                ..input().scores
            },
        ),
        (
            "codex",
            "gpt-5.6-luna",
            ScoreEvidence {
                scale: None,
                ..input().scores
            },
        ),
        (
            "codex",
            "gpt-5.6-luna",
            ScoreEvidence {
                active: &[],
                scale: None,
                failure: "fixture score bounds unavailable",
                ..input().scores
            },
        ),
        ("codex", "gpt-7-nova", ScoreEvidence::default()),
        (
            "codex",
            "unsafe\x1b[2Jpin",
            ScoreEvidence {
                selected_superseded: true,
                ..ScoreEvidence::default()
            },
        ),
        (
            "claude",
            "claude-opus-5-5",
            ScoreEvidence {
                active: &[],
                retired: CLAUDE,
                selected_superseded: false,
                ..input().scores
            },
        ),
    ] {
        for (stage, model_source, profile, floor_tier) in [
            (Some("review"), "pin", Profile::Balanced, Tier::High),
            (Some("review"), "pin", Profile::Performance, Tier::Low),
            (Some("review"), "pin", Profile::Balanced, Tier::Max),
            (Some("review"), "scored", Profile::Efficient, Tier::Medium),
            (
                Some("correction"),
                "quality_order",
                Profile::Balanced,
                Tier::High,
            ),
        ] {
            cases.push(AdmissionInput {
                engine,
                model,
                scores,
                stage,
                model_source,
                profile,
                tier: Tier::Max,
                floor_tier,
                model_metadata: ModelMetadata::Absent,
                catalog_fresh: engine == "claude",
                ..input()
            });
        }
    }
    for stage in [Some("review"), Some("correction")] {
        for model_source in ["pin", "pool", "scored"] {
            cases.push(AdmissionInput {
                stage,
                model_source,
                launch_effort: "max",
                effort_cap: Some("low"),
                ..input()
            });
        }
    }
    for (catalog_fresh, launch_effort, tier) in [
        (true, "low", Tier::Low),
        (false, "low", Tier::Low),
        (false, "high", Tier::Low),
        (false, "ultra", Tier::High),
    ] {
        cases.push(AdmissionInput {
            model: "gpt-5.6-luna",
            model_metadata: ModelMetadata::Absent,
            catalog_fresh,
            launch_effort,
            tier,
            ..input()
        });
    }
    cases
}

#[test]
#[ignore = "requires CPython 3.14 and the released checkout via OAH_WORKER_ADMISSION_ORACLE"]
fn matches_the_released_python_admission_decision() {
    let oracle =
        env::var_os("OAH_WORKER_ADMISSION_ORACLE").expect("path to the released Python checkout");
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
        "--ignored=matching",
        "--untracked-files=all",
        "--",
        "src/oah",
    ]);
    assert!(
        status.is_empty(),
        "oracle sources differ from {RELEASED}:\n{status}"
    );

    let cases = oracle_cases();
    let fixtures: Vec<_> = cases.iter().copied().map(oracle_input).collect();
    let mut python = Command::new("python3.14")
        .args(["-I", "-S", "-B", "-c", ORACLE])
        .arg(oracle)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the Python oracle");
    python
        .stdin
        .take()
        .expect("oracle input pipe")
        .write_all(&serde_json::to_vec(&fixtures).unwrap())
        .expect("send fixtures");
    let output = python.wait_with_output().expect("run the Python oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected: Vec<Value> =
        serde_json::from_slice(&output.stdout).expect("admission oracle results");
    assert_eq!(expected.len(), cases.len());
    let mut admitted = 0;
    for ((call, fixture), expected) in cases.into_iter().zip(&fixtures).zip(expected) {
        let actual = match check_admission(call) {
            Ok(receipt) => {
                admitted += 1;
                json!({"receipt": {
                    "family": receipt.family,
                    "floor_tier": receipt.floor_tier.as_str(),
                    "floor_checked": receipt.floor_checked,
                    "profile": receipt.profile,
                    "score_source": receipt.score_source,
                    "score_date": receipt.score_date,
                    "score_credit": receipt.score_credit,
                }, "warnings": receipt.warnings})
            }
            Err(error) => json!({"code": error.code(), "message": error.message()}),
        };
        assert_eq!(actual, expected, "{fixture}");
    }
    let refused = fixtures.len() - admitted;
    assert!(admitted > 0 && refused > 0);
    println!("worker_admission matched {admitted} admissions and {refused} refusals at {RELEASED}");
}
