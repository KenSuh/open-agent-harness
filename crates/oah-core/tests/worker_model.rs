#[path = "../src/worker_effort.rs"]
pub mod worker_effort;
#[path = "../src/worker_model.rs"]
mod worker_model;

use oah_core::Coded;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    process::Command,
};
use worker_effort::{Runnable, runnable};
use worker_model::{CatalogModel, ExplicitModelInput, ModelSelection, SelectionError, map_tier};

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
        tier: "high",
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
    let must_not_run = |_: &str| panic!("early pins bypass the effort predicate");
    for catalog in [None, Some(&[][..]), Some(CATALOG)] {
        let result = map_tier(
            ExplicitModelInput {
                pin: "hidden",
                catalog,
                quality_order: &["opus"],
                allowed: &["opus"],
                ..input(&pools)
            },
            Some(&must_not_run),
        )
        .unwrap();
        assert_eq!(result, ModelSelection::ProvisionalPin("hidden"));
        assert_eq!(result.model_and_source(), Some(("hidden", "pin")));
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
        map_tier(settings(), Some(&|name| name != "opus")).unwrap(),
        ModelSelection::Pool("sonnet")
    );
    let error = map_tier(settings(), Some(&|_| false)).unwrap_err();
    assert!(matches!(error, SelectionError::PoolNotRunnable { .. }));
    assert!(error.is_floor_unmet());

    let error = map_tier(
        ExplicitModelInput {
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
        ("low", "haiku"),
        ("medium", "haiku"),
        ("high", "sonnet"),
        ("max", "sonnet"),
    ] {
        let selected = map_tier(
            ExplicitModelInput {
                tier,
                quality_order: &["hidden", "sonnet", "opus", "haiku"],
                ..input(&pools)
            },
            Some(&|name| name != "opus"),
        )
        .unwrap();
        assert_eq!(
            selected.model_and_source(),
            Some((expected, "quality_order"))
        );
    }
    for (engine, expected) in [
        ("claude", ModelSelection::NeedsScoring),
        ("codex", ModelSelection::QualityOrder("opus")),
    ] {
        let selected = map_tier(
            ExplicitModelInput {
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
    let error = map_tier(
        ExplicitModelInput {
            catalog: None,
            ..input(&pools)
        },
        None,
    )
    .unwrap_err();
    assert_eq!(error.code(), "OAH_MODEL_CATALOG_UNAVAILABLE");
    let error = map_tier(
        ExplicitModelInput {
            quality_order: &["opus"],
            ..input(&pools)
        },
        Some(&|_| false),
    )
    .unwrap_err();
    assert!(matches!(
        error,
        SelectionError::QualityOrderNotRunnable { .. }
    ));
    assert!(error.is_floor_unmet());
    assert_eq!(
        map_tier(
            ExplicitModelInput {
                quality_order: &["hidden", "gone"],
                ..input(&pools)
            },
            None
        )
        .unwrap(),
        ModelSelection::NeedsScoring
    );
}

const ORACLE: &str = r#"
from dataclasses import asdict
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
         allowed=(), effort=None, scores=None, floor_tier='low'):
    entry = None if catalog is None else models.Entry(engine, None, None, tuple(
        models.ModelInfo(**(row | {'efforts': tuple(row['efforts'])})) for row in catalog), 'fixture')

    def effort_rules(name):
        info = (entry.model(name) if entry is not None else None) or models.ModelInfo(name, ())
        return models.runnable(info, effort['requested'], effort['floor'], effort['caps'].get(name)).reason is None

    with patch.object(scoring, 'choose', wraps=scoring.choose) as choose:
        try:
            name, source = models.map_tier(engine, tier, pin=pin, entry=entry, scores=scores, floor_tier=floor_tier,
                                           pools=pools, quality_order=order, allowed=allowed,
                                           effort_rules=None if effort is None else effort_rules)
            result = dict(model=name, source=source)
        except EngineError as error:
            result = dict(code=error.code, display=str(error), floor_unmet=isinstance(error, scoring.FloorUnmet))
    if choose.called or result.get('code') == scoring.NO_SCORES:
        result = dict(scoring=result)
    case = dict(engine=engine, tier=tier, pin=pin, catalog=catalog, tier_pools=pools or {},
                quality_order=order, allowed=allowed, effort=effort)
    if scores is not None:
        case.update(scores=asdict(scores), floor_tier=floor_tier)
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
        scoring.Scored(name, name, (1, 0), value, 1.0) for name, value in rows), {}, scale=(0.0, 100.0))

strong = score_set(('opus', 0.0), ('sonnet', 100.0))
weak = score_set(('opus', 0.0))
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
emit(scores=scoring.failed('codex', EngineError(scoring.NO_SCORES, 'unavailable score fixture')))
emit(scores=weak, floor_tier='high')
emit(scores=weak, effort=policies[3])
emit(scores=weak, tier='max')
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
struct OracleCase {
    engine: String,
    tier: String,
    pin: String,
    catalog: Option<Vec<OracleModel>>,
    tier_pools: BTreeMap<String, Vec<String>>,
    quality_order: Vec<String>,
    allowed: Vec<String>,
    effort: Option<EffortPolicy>,
}

fn str_refs(values: &[String]) -> Vec<&str> {
    values.iter().map(String::as_str).collect()
}

impl OracleCase {
    fn actual(&self) -> Value {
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
        let check_effort = |name: &str| {
            let policy = self.effort.as_ref().expect("effort policy was supplied");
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
        };
        let predicate = self
            .effort
            .as_ref()
            .map(|_| &check_effort as &dyn Fn(&str) -> bool);
        let quality_order = str_refs(&self.quality_order);
        let allowed = str_refs(&self.allowed);
        let result = map_tier(
            ExplicitModelInput {
                engine: &self.engine,
                tier: &self.tier,
                pin: &self.pin,
                catalog: catalog.as_deref(),
                tier_pools: &tier_pools,
                quality_order: &quality_order,
                allowed: &allowed,
            },
            predicate,
        );
        match result {
            Ok(selection) => match selection.model_and_source() {
                Some((model, source)) => json!({"model": model, "source": source}),
                None => json!({"needs_scoring": true}),
            },
            Err(error) => {
                json!({"code": error.code(), "display": error.to_string(), "floor_unmet": error.is_floor_unmet()})
            }
        }
    }
}

#[test]
#[ignore = "requires CPython 3.14 and the released checkout via OAH_WORKER_MODEL_ORACLE"]
fn matches_the_released_python_explicit_selection() {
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
        let actual = case.actual();
        if let Some(scored) = expected.get("scoring") {
            assert_eq!(actual, json!({"needs_scoring": true}), "{row}");
            score_outcomes.insert((
                scored["source"]
                    .as_str()
                    .or(scored["code"].as_str())
                    .expect("scoring source or error")
                    .to_string(),
                scored["floor_unmet"].as_bool().unwrap_or_default(),
            ));
            continuations += 1;
        } else {
            assert_eq!(actual, expected, "{row}");
            explicit += 1;
        }
    }
    assert_eq!(explicit + continuations, 5_781);
    assert_eq!(
        score_outcomes,
        BTreeSet::from([
            ("scored".to_string(), false),
            ("OAH_MODEL_NO_SCORES".to_string(), false),
            ("OAH_MODEL_UNRESOLVED".to_string(), true),
        ])
    );
    println!(
        "worker_model matched={explicit} explicit + {continuations} scoring continuations at {RELEASED}"
    );
}
