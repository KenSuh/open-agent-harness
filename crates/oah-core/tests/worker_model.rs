#[path = "../src/worker_effort.rs"]
pub mod worker_effort;
#[path = "../src/worker_model.rs"]
mod worker_model;
#[path = "../src/worker_scoring.rs"]
pub mod worker_scoring;
#[path = "../src/worker_tier.rs"]
pub mod worker_tier;

use oah_core::Coded;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    process::Command,
};
use worker_effort::{Runnable, runnable};
use worker_model::{
    CatalogModel, ExplicitModelInput, ModelInput, ModelSelection, SelectionError, map_tier,
    select_explicit,
};
use worker_scoring::{Profile, ScoreSet, Scored, ScoringError};
use worker_tier::Tier;

const RELEASED: &str = "a02ace8a61a86562eced2d32a093739584f47150";
const CATALOG: &[CatalogModel<'_>] = &[
    CatalogModel {
        name: "sonnet",
        listed: true,
    },
    CatalogModel {
        name: "hidden",
        listed: false,
    },
    CatalogModel {
        name: "opus",
        listed: true,
    },
    CatalogModel {
        name: "haiku",
        listed: true,
    },
];

fn input<'a>(tier_pools: &'a BTreeMap<&'a str, &'a [&'a str]>) -> ExplicitModelInput<'a> {
    ExplicitModelInput {
        engine: "codex",
        tier: Tier::High,
        pin: "",
        catalog: Some(CATALOG),
        tier_pools,
        quality_order: &[],
        allowed: &[],
    }
}

#[test]
fn a_nonempty_pin_is_provisional_even_without_a_catalog_or_runnable_effort() {
    let pools = BTreeMap::from([("high", ["gone"].as_slice())]);
    let failed = ScoreSet {
        engine: "codex",
        source: "",
        models: &[],
        failure: "benchmark unavailable",
        scale: None,
    };
    let mut must_not_run = |_: &str| panic!("early pins bypass the effort predicate");
    for catalog in [None, Some(&[][..]), Some(CATALOG)] {
        let explicit = ExplicitModelInput {
            pin: "hidden",
            catalog,
            quality_order: &["opus"],
            allowed: &["opus"],
            ..input(&pools)
        };
        assert_eq!(
            select_explicit(&explicit, Some(&mut must_not_run)).unwrap(),
            Some(ModelSelection::ProvisionalPin("hidden"))
        );
        let result = map_tier(
            ModelInput {
                explicit,
                scores: Some(&failed),
                floor: Tier::Max,
                profile: Profile::Performance,
            },
            Some(&mut must_not_run),
        )
        .unwrap();
        assert_eq!(result, ModelSelection::ProvisionalPin("hidden"));
        assert_eq!(result.model_and_source(), ("hidden", "pin"));
    }
}

#[test]
fn a_pool_preserves_order_and_distinguishes_membership_and_effort_errors() {
    let pools = BTreeMap::from([("high", ["hidden", "opus", "sonnet", "haiku"].as_slice())]);
    let settings = || ExplicitModelInput {
        quality_order: &["haiku"],
        allowed: &["hidden", "opus", "sonnet", "haiku"],
        ..input(&pools)
    };
    assert_eq!(
        select_explicit(&settings(), Some(&mut |name| name != "opus")).unwrap(),
        Some(ModelSelection::Pool("sonnet"))
    );
    let error = select_explicit(&settings(), Some(&mut |_| false)).unwrap_err();
    assert!(matches!(error, SelectionError::PoolNotRunnable { .. }));
    assert!(error.is_floor_unmet());

    let error = select_explicit(
        &ExplicitModelInput {
            allowed: &["hidden"],
            ..settings()
        },
        None,
    )
    .unwrap_err();
    assert!(matches!(error, SelectionError::PoolUnavailable { .. }));
    assert!(!error.is_floor_unmet());
    assert!(error.message().contains("it lists: haiku, opus, sonnet"));
}

#[test]
fn tier_positions_follow_the_filtered_order_and_only_claude_ignores_the_old_default() {
    let pools = BTreeMap::from([("max", [].as_slice()), ("other", ["haiku"].as_slice())]);
    for (tier, expected) in [
        (Tier::Low, "haiku"),
        (Tier::Medium, "haiku"),
        (Tier::High, "sonnet"),
        (Tier::Max, "sonnet"),
    ] {
        let selected = select_explicit(
            &ExplicitModelInput {
                tier,
                quality_order: &["hidden", "sonnet", "opus", "haiku"],
                ..input(&pools)
            },
            Some(&mut |name| name != "opus"),
        )
        .unwrap()
        .unwrap();
        assert_eq!(selected.model_and_source(), (expected, "quality_order"));
    }
    for (engine, expected) in [
        ("claude", None),
        ("codex", Some(ModelSelection::QualityOrder("opus"))),
    ] {
        let selected = select_explicit(
            &ExplicitModelInput {
                engine,
                quality_order: &["opus", "sonnet", "haiku"],
                ..input(&pools)
            },
            None,
        )
        .unwrap();
        assert_eq!(selected, expected);
    }
}

#[test]
fn unavailable_catalog_and_unrunnable_order_are_distinct_from_scoring() {
    let pools = BTreeMap::new();
    let error = select_explicit(
        &ExplicitModelInput {
            catalog: None,
            ..input(&pools)
        },
        None,
    )
    .unwrap_err();
    assert_eq!(error.code(), "OAH_MODEL_CATALOG_UNAVAILABLE");
    let error = select_explicit(
        &ExplicitModelInput {
            quality_order: &["opus"],
            ..input(&pools)
        },
        Some(&mut |_| false),
    )
    .unwrap_err();
    assert!(matches!(
        error,
        SelectionError::QualityOrderNotRunnable { .. }
    ));
    assert!(error.is_floor_unmet());
    assert_eq!(
        select_explicit(
            &ExplicitModelInput {
                quality_order: &["hidden", "gone"],
                ..input(&pools)
            },
            None
        )
        .unwrap(),
        None
    );
}

#[test]
fn missing_empty_and_failed_scores_keep_their_own_no_scores_messages() {
    let pools = BTreeMap::new();
    let empty = ScoreSet {
        engine: "codex",
        source: "",
        models: &[],
        failure: "",
        scale: None,
    };
    let failed = ScoreSet {
        failure: "benchmark unavailable",
        ..empty
    };
    for (scores, expected) in [
        (
            None,
            "no benchmark scores are available for codex; run `oah doctor`, or set \
             [engines.codex.tiers] high = { model = \"<model>\" } in .oah/config.toml",
        ),
        (
            Some(&empty),
            "no scores are available for codex; pin a model with \
             [engines.codex.tiers] <tier> = { model = \"<model>\" } in .oah/config.toml",
        ),
        (Some(&failed), "benchmark unavailable"),
    ] {
        let error = map_tier(
            ModelInput {
                explicit: input(&pools),
                scores,
                floor: Tier::High,
                profile: Profile::Balanced,
            },
            Some(&mut |_| panic!("unavailable scores have no effort candidates")),
        )
        .unwrap_err();
        assert!(matches!(
            error,
            SelectionError::Scoring(ScoringError::NoScores(_))
        ));
        assert_eq!(error.code(), "OAH_MODEL_NO_SCORES");
        assert_eq!(error.message(), expected);
        assert!(!error.is_floor_unmet());
    }
}

#[test]
fn the_high_floor_refusal_names_66_7_on_the_published_scale() {
    let pools = BTreeMap::new();
    let scores = ScoreSet {
        engine: "codex",
        source: "fixture",
        models: &[Scored {
            model: "sonnet",
            score: 60.0,
            cost: None,
        }],
        failure: "",
        scale: Some((0.0, 100.0)),
    };
    let error = map_tier(
        ModelInput {
            explicit: input(&pools),
            scores: Some(&scores),
            floor: Tier::High,
            profile: Profile::Efficient,
        },
        Some(&mut |_| panic!("the numeric floor precedes effort admission")),
    )
    .unwrap_err();
    assert!(error.is_floor_unmet());
    assert_eq!(
        error.to_string(),
        "OAH_MODEL_UNRESOLVED: no model the codex CLI lists and allowed_models permits reaches the high \
         floor, which needs a score of 66.7, so nothing was launched or spent. Widen [engines.codex] \
         allowed_models in .oah/config.toml, or update the CLI if it lists no stronger model; \
         `oah models` shows each model's score"
    );
}

#[test]
fn scoring_checks_effort_in_score_order_and_keeps_the_borrowed_benchmark_source() {
    let pools = BTreeMap::new();
    let source = String::from("fixture benchmarks");
    let models = [
        Scored {
            model: "sonnet",
            score: 71.0,
            cost: Some(2.0),
        },
        Scored {
            model: "haiku",
            score: 65.0,
            cost: Some(1.0),
        },
        Scored {
            model: "opus",
            score: 100.0,
            cost: None,
        },
    ];
    let mut calls = Vec::new();
    let selection = {
        let scores = ScoreSet {
            engine: "codex",
            source: &source,
            models: &models,
            failure: "",
            scale: Some((0.0, 100.0)),
        };
        map_tier(
            ModelInput {
                explicit: ExplicitModelInput {
                    tier: Tier::Max,
                    ..input(&pools)
                },
                scores: Some(&scores),
                floor: Tier::High,
                profile: Profile::Balanced,
            },
            Some(&mut |name| {
                calls.push(name.to_owned());
                name != "opus"
            }),
        )
        .unwrap()
    };
    assert_eq!(calls, ["sonnet", "opus"]);
    assert_eq!(selection.model_and_source(), ("sonnet", "scored"));
    let ModelSelection::Scored(choice) = selection else {
        panic!("expected a scored choice");
    };
    assert_eq!(choice.source, source);
}

const ORACLE: &str = r#"
from dataclasses import asdict, replace
from itertools import product
import json
from pathlib import Path
import sys
from unittest.mock import patch

sys.path.insert(0, str(Path(sys.argv[1]).resolve() / 'src'))
from oah import models, scoring
from oah.engines.effort import EngineError

catalog = [
    dict(name='sonnet', efforts=['medium', 'high', 'max'], listed=True),
    dict(name='hidden', efforts=['low', 'medium', 'high', 'max'], listed=False),
    dict(name='opus', efforts=['medium', 'high'], listed=True),
    dict(name='haiku', efforts=['low', 'medium', 'high', 'max'], listed=True, default=True),
    dict(name='unverified', efforts=[], listed=True),
]

def emit(*, engine='codex', tier='high', pin='', catalog=catalog, pools=None, order=(),
         allowed=(), effort=None, scores=None, floor_tier='low', profile=scoring.DEFAULT_PROFILE):
    entry = None if catalog is None else models.Entry(engine, None, None, tuple(
        models.ModelInfo(**(row | {'efforts': tuple(row['efforts'])})) for row in catalog), 'fixture')
    calls = []

    def effort_rules(name):
        calls.append(name)
        info = (entry.model(name) if entry is not None else None) or models.ModelInfo(name, ())
        return models.runnable(info, effort['requested'], effort['floor'], effort['caps'].get(name)).reason is None

    with patch.object(scoring, 'choose', wraps=scoring.choose) as choose:
        try:
            name, source = models.map_tier(engine, tier, pin=pin, entry=entry, scores=scores, floor_tier=floor_tier,
                                           profile=profile, pools=pools, quality_order=order, allowed=allowed,
                                           effort_rules=None if effort is None else effort_rules)
            result = dict(model=name, source=source)
        except EngineError as error:
            result = {'code': error.code, 'display': str(error), 'class': type(error).__name__}
    result['effort_calls'] = calls
    if choose.called or result.get('code') == scoring.NO_SCORES:
        result = dict(scoring=result)
    case = dict(engine=engine, tier=tier, pin=pin, catalog=catalog, tier_pools=pools or {},
                quality_order=order, allowed=allowed, effort=effort, floor_tier=floor_tier, profile=profile)
    if scores is not None:
        case['scores'] = asdict(scores)
    print(json.dumps([case, result]))

old_order = ['opus', 'sonnet', 'haiku']
orders = ([], old_order, ['hidden', 'sonnet', 'opus', 'haiku'], ['sonnet', 'sonnet', 'opus'],
          ['hidden', 'gone'], ['unverified'])
allowances = ([], ['opus', 'haiku', 'hidden'], ['opus'], ['hidden', 'gone'])
policies = (
    None,
    dict(requested='high', floor='medium', caps={}),
    dict(requested='highest', floor='highest', caps={'sonnet': 'high', 'haiku': 'high', 'opus': 'high'}),
    dict(requested='max', floor='low', caps={'haiku': 'medium'}),
    dict(requested='turbo', floor='low', caps={}),
)
for engine, tier in product(('claude', 'codex'), ('low', 'medium', 'high', 'max')):
    other = 'low' if tier != 'low' else 'max'
    pools_for_tier = ({}, {tier: []}, {other: ['opus']}, {tier: ['hidden', 'gone']},
                      {tier: ['sonnet', 'hidden', 'haiku', 'opus']}, {tier: ['unverified']})
    for pools, order, allowed, effort in product(pools_for_tier, orders, allowances, policies):
        emit(engine=engine, tier=tier, pools=pools, order=order, allowed=allowed, effort=effort)

def score_set(*rows):
    return scoring.ScoreSet('codex', 'fixture', '', '', tuple(
        scoring.Scored(name, name, (1, 0), value, cost) for name, value, cost in rows), {}, scale=(0.0, 100.0))

strong = score_set(('opus', 0.0, 1.0), ('sonnet', 100.0, 1.0))
weak = score_set(('opus', 0.0, 1.0))
failed = scoring.failed('codex', EngineError(scoring.NO_SCORES, 'unavailable score fixture'))
for entry, pin in product((None, [], [catalog[1]]), ('', 'hidden', ' ')):
    emit(catalog=entry, pin=pin, pools={'high': ['gone']}, order=old_order,
         allowed=['opus'], effort=policies[3], scores=strong)
emit(pin='hidden', allowed=['opus'], pools={'high': ['gone']}, order=old_order, effort=policies[3])

duplicate = [dict(name='opus', efforts=['low'], listed=False), *catalog, catalog[2]]
for effort in (None, policies[1]):
    emit(catalog=duplicate, pools={'high': ['opus', 'sonnet']}, effort=effort)
emit(catalog=duplicate, pools={'high': ['gone']})

emit(scores=strong, pools={'high': ['opus']}, order=['sonnet'])
emit(scores=strong, order=['opus'])
emit(scores=strong, pools={'high': ['gone']}, order=['opus'])
emit(scores=strong)
emit(scores=failed)
emit(scores=weak, floor_tier='high')
emit(scores=weak, effort=policies[3])
emit(scores=weak, tier='max')

emit(scores=replace(score_set(), engine='claude'), effort=policies[1])
emit(scores=failed, catalog=None, effort=policies[1])
emit(scores=failed, pools={'high': ['opus']}, allowed=['haiku'], effort=policies[1])
emit(scores=failed, pools={'high': ['opus']}, effort=policies[4])
emit(scores=failed, order=['opus'], effort=policies[4])
emit(scores=failed, pin='hidden', effort=policies[4])
emit(scores=strong, order=['hidden', 'opus'], allowed=['haiku'], effort=policies[1])
emit(scores=replace(strong, engine='claude'), engine='claude', order=old_order, effort=policies[1])
emit(scores=strong, engine='codex', order=old_order, effort=policies[1])
emit(scores=weak, effort=policies[4])
emit(scores=weak, floor_tier='high', effort=policies[4])

varied = score_set(('unverified', 78.0, None), ('haiku', 43.0, 0.1), ('opus', 100.0, 4.0),
                   ('sonnet', 66.0, 1.0))
for tier, floor, profile, effort in product(scoring.TIERS, scoring.TIERS, scoring.PROFILES, (None, policies[3])):
    emit(scores=varied, tier=tier, floor_tier=floor, profile=profile, effort=effort)
emit(scores=replace(varied, scale=None), tier='high', floor_tier='medium', effort=policies[3])
"#;

#[derive(Deserialize)]
struct OracleModel {
    name: String,
    listed: bool,
    efforts: Vec<String>,
}

#[derive(Deserialize)]
struct EffortPolicy {
    requested: String,
    floor: String,
    caps: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct OracleScore {
    model: String,
    score: f64,
    cost: Option<f64>,
}

#[derive(Deserialize)]
struct OracleScores {
    engine: String,
    source: String,
    models: Vec<OracleScore>,
    failure: String,
    scale: Option<(f64, f64)>,
}

#[derive(Deserialize)]
struct OracleCase {
    engine: String,
    tier: String,
    pin: String,
    catalog: Option<Vec<OracleModel>>,
    tier_pools: BTreeMap<String, Vec<String>>,
    quality_order: Vec<String>,
    allowed: Vec<String>,
    effort: Option<EffortPolicy>,
    scores: Option<OracleScores>,
    floor_tier: String,
    profile: String,
}

fn str_refs(values: &[String]) -> Vec<&str> {
    values.iter().map(String::as_str).collect()
}

fn fixture_tier(name: &str) -> Tier {
    match name {
        "low" => Tier::Low,
        "medium" => Tier::Medium,
        "high" => Tier::High,
        "max" => Tier::Max,
        _ => panic!("unknown fixture tier {name}"),
    }
}

fn outcome(
    result: Result<Option<ModelSelection<'_>>, SelectionError<'_>>,
    effort_calls: Vec<String>,
) -> Value {
    match result {
        Ok(Some(selection)) => {
            let (model, source) = selection.model_and_source();
            json!({"model": model, "source": source, "effort_calls": effort_calls})
        }
        Ok(None) => json!({"needs_scoring": true, "effort_calls": effort_calls}),
        Err(error) => {
            let class = if error.is_floor_unmet() {
                "FloorUnmet"
            } else {
                "EngineError"
            };
            json!({"code": error.code(), "display": error.to_string(), "class": class, "effort_calls": effort_calls})
        }
    }
}

impl OracleCase {
    fn record_effort<T>(
        &self,
        select: impl FnOnce(Option<&mut dyn FnMut(&str) -> bool>) -> T,
    ) -> (T, Vec<String>) {
        let mut calls = Vec::new();
        let mut check = self.effort.as_ref().map(|policy| {
            let calls = &mut calls;
            move |name: &str| {
                calls.push(name.to_owned());
                let levels = self
                    .catalog
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .find(|model| model.name == name)
                    .map_or_else(Vec::new, |model| str_refs(&model.efforts));
                matches!(
                    runnable(
                        &levels,
                        &policy.requested,
                        &policy.floor,
                        policy.caps.get(name).map(String::as_str)
                    ),
                    Runnable::Launch { .. }
                )
            }
        });
        let result = select(
            check
                .as_mut()
                .map(|check| check as &mut dyn FnMut(&str) -> bool),
        );
        (result, calls)
    }

    fn actual(&self) -> (Value, Value) {
        let catalog = self.catalog.as_ref().map(|rows| {
            rows.iter()
                .map(|row| CatalogModel {
                    name: &row.name,
                    listed: row.listed,
                })
                .collect::<Vec<_>>()
        });
        let pool_names: Vec<_> = self
            .tier_pools
            .iter()
            .map(|(tier, names)| (tier.as_str(), str_refs(names)))
            .collect();
        let tier_pools = pool_names
            .iter()
            .map(|(tier, names)| (*tier, names.as_slice()))
            .collect();
        let quality_order = str_refs(&self.quality_order);
        let allowed = str_refs(&self.allowed);
        let explicit = ExplicitModelInput {
            engine: &self.engine,
            tier: fixture_tier(&self.tier),
            pin: &self.pin,
            catalog: catalog.as_deref(),
            tier_pools: &tier_pools,
            quality_order: &quality_order,
            allowed: &allowed,
        };
        let (partial, calls) = self.record_effort(|check| select_explicit(&explicit, check));
        let partial = outcome(partial, calls);

        let models: Vec<_> = self
            .scores
            .iter()
            .flat_map(|scores| &scores.models)
            .map(|row| Scored {
                model: &row.model,
                score: row.score,
                cost: row.cost,
            })
            .collect();
        let scores = self.scores.as_ref().map(|scores| ScoreSet {
            engine: &scores.engine,
            source: &scores.source,
            models: &models,
            failure: &scores.failure,
            scale: scores.scale,
        });
        let input = ModelInput {
            explicit,
            scores: scores.as_ref(),
            floor: fixture_tier(&self.floor_tier),
            profile: match self.profile.as_str() {
                "performance" => Profile::Performance,
                "balanced" => Profile::Balanced,
                "efficient" => Profile::Efficient,
                name => panic!("unknown fixture profile {name}"),
            },
        };
        let (complete, calls) = self.record_effort(|check| map_tier(input, check));
        (partial, outcome(complete.map(Some), calls))
    }
}

#[test]
#[ignore = "requires CPython 3.14 and the released checkout via OAH_WORKER_MODEL_ORACLE"]
fn matches_the_released_python_explicit_and_complete_selection() {
    let oracle =
        env::var_os("OAH_WORKER_MODEL_ORACLE").expect("path to the released Python checkout");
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

    let output = Command::new("python3.14")
        .args(["-I", "-S", "-B", "-c", ORACLE])
        .arg(oracle)
        .output()
        .expect("run the released Python model oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows = std::str::from_utf8(&output.stdout).expect("UTF-8 oracle output");
    let (mut explicit, mut continuations) = (0, 0);
    let mut score_outcomes = BTreeSet::new();
    for row in rows.lines() {
        let (case, expected): (OracleCase, Value) =
            serde_json::from_str(row).expect("model oracle row");
        let (partial, complete) = case.actual();
        if let Some(scored) = expected.get("scoring") {
            assert_eq!(
                partial,
                json!({"needs_scoring": true, "effort_calls": []}),
                "{row}"
            );
            assert_eq!(&complete, scored, "{row}");
            score_outcomes.insert((
                scored["source"]
                    .as_str()
                    .or(scored["code"].as_str())
                    .expect("scoring source or error")
                    .to_string(),
                scored["class"] == "FloorUnmet",
            ));
            continuations += 1;
        } else {
            assert_eq!(partial, expected, "{row}");
            assert_eq!(complete, expected, "{row}");
            explicit += 1;
        }
    }
    assert_eq!(explicit + continuations, 5_889);
    assert_eq!(
        score_outcomes,
        BTreeSet::from([
            ("scored".to_string(), false),
            ("OAH_MODEL_NO_SCORES".to_string(), false),
            ("OAH_MODEL_UNRESOLVED".to_string(), true),
        ])
    );
    println!(
        "worker_model matched {} complete paths ({explicit} explicit + {continuations} scoring continuations) at {RELEASED}",
        explicit + continuations
    );
}
