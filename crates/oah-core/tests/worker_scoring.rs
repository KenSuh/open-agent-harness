#[path = "../src/worker_scoring.rs"]
mod worker_scoring;
#[path = "../src/worker_tier.rs"]
pub mod worker_tier;

use oah_core::Coded;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{env, process::Command};
use worker_scoring::{Choice, Profile, ScoreSet, Scored, ScoringError, choose};
use worker_tier::Tier;

const RELEASED: &str = "a02ace8a61a86562eced2d32a093739584f47150";
const PROFILES: [Profile; 3] = [Profile::Performance, Profile::Balanced, Profile::Efficient];

fn model(name: &str, score: f64, cost: Option<f64>) -> Scored<'_> {
    Scored {
        model: name,
        score,
        cost,
    }
}

fn scores<'a>(models: &'a [Scored<'a>]) -> ScoreSet<'a> {
    ScoreSet {
        engine: "codex",
        source: "fixture scores",
        models,
        failure: "",
        scale: None,
    }
}

#[test]
fn profile_steps_use_the_fixed_scale_or_derive_it_from_all_models() {
    use Profile::{Balanced, Efficient, Performance};
    use Tier::{High, Low, Max};

    let models = [
        model("near-high", 0.65, Some(1.0)),
        model("near-medium", 0.32, Some(0.2)),
        model("below-margin", 0.30, Some(0.0)),
        model("top", 1.0, Some(25.0)),
    ];
    let fixed = ScoreSet {
        scale: Some((0.0, 1.0)),
        ..scores(&models)
    };
    for (tier, floor, profile, name, [step, floor_step, lowest_step], required) in [
        (Low, Low, Performance, "near-high", [1, 0, 1], 1.0 / 3.0),
        (High, Low, Performance, "top", [3, 0, 3], 1.0),
        (High, Low, Balanced, "near-high", [2, 0, 2], 2.0 / 3.0),
        (High, Low, Efficient, "near-medium", [2, 0, 1], 1.0 / 3.0),
        (Low, High, Efficient, "top", [2, 2, 2], 2.0 / 3.0),
        (Max, Max, Performance, "top", [3, 3, 3], 1.0),
    ] {
        assert_eq!(
            choose(&fixed, tier, floor, profile, None).unwrap(),
            Choice {
                model: name,
                step,
                floor_step,
                required,
                source: fixed.source,
                lowest_step
            }
        );
    }

    let narrowed = &models[..3];
    let derived = choose(&scores(narrowed), Max, Max, Balanced, None).unwrap();
    assert_eq!((derived.model, derived.required), ("near-high", 0.65));
    let above_some_models = ScoreSet {
        scale: Some((0.5, 1.0)),
        ..scores(narrowed)
    };
    let low = choose(&above_some_models, Low, Low, Balanced, None).unwrap();
    assert_eq!((low.model, low.required), ("below-margin", 0.5));

    let candidates = [
        model("top", 0.65, Some(5.0)),
        model("bottom", 0.0, Some(1.0)),
    ];
    let mut only_bottom = |name: &str| name == "bottom";
    let result = choose(
        &scores(&candidates),
        Max,
        Low,
        Balanced,
        Some(&mut only_bottom),
    )
    .unwrap();
    assert_eq!((result.model, result.required), ("bottom", 0.65));
}

#[test]
fn score_at_the_released_medium_floor_is_eligible() {
    // A raw task score of 1 with leader bounds 0 and 3 becomes this score in score_set.
    let medium_score = (1.0_f64 / 3.0) * 100.0;
    let models = [
        model("below-floor", medium_score.next_down(), Some(0.0)),
        model("on-floor", medium_score, Some(1.0)),
    ];
    let fixed = ScoreSet {
        scale: Some((0.0, 100.0)),
        ..scores(&models)
    };
    let mut calls = Vec::new();
    let mut usable = |name: &str| {
        calls.push(name.to_owned());
        true
    };

    let choice = choose(
        &fixed,
        Tier::Low,
        Tier::Medium,
        Profile::Balanced,
        Some(&mut usable),
    )
    .expect("the model at the medium floor qualifies");

    assert_eq!((choice.model, choice.required), ("on-floor", medium_score));
    assert_eq!(calls, ["on-floor"]);
}

#[test]
fn checks_effort_in_input_order_for_every_model_meeting_the_floor() {
    let models = [
        model("strongest-unknown-price", 0.6, None),
        model("effort-refused", 0.99, Some(1.0)),
        model("below-floor", 0.3, Some(0.0)),
        model("strongest-known-b", 0.6, Some(5.0)),
        model("weaker", 0.5, Some(0.0)),
        model("strongest-known-a", 0.6, Some(5.0)),
    ];
    let fixed = ScoreSet {
        scale: Some((0.0, 1.0)),
        ..scores(&models)
    };
    for profile in PROFILES {
        let mut calls = Vec::new();
        let mut usable = |name: &str| {
            calls.push(name.to_owned());
            name != "effort-refused"
        };
        let choice = choose(&fixed, Tier::Max, Tier::Medium, profile, Some(&mut usable)).unwrap();
        assert_eq!(choice.model, "strongest-known-a");
        assert_eq!(
            calls,
            [
                "strongest-unknown-price",
                "effort-refused",
                "strongest-known-b",
                "weaker",
                "strongest-known-a"
            ]
        );
    }
}

#[test]
fn refusals_preserve_the_class_code_and_message() {
    let mut should_not_run = |name: &str| panic!("unexpected effort check for {name}");
    let empty = scores(&[]);
    let failed = ScoreSet {
        failure: "the scores were unreadable",
        scale: Some((0.0, 1.0)),
        ..scores(&[])
    };
    for (score_set, message) in [
        (
            &empty,
            "no scores are available for codex; pin a model with [engines.codex.tiers] \
                  <tier> = { model = \"<model>\" } in .oah/config.toml",
        ),
        (&failed, "the scores were unreadable"),
    ] {
        let error = choose(
            score_set,
            Tier::High,
            Tier::Low,
            Profile::Balanced,
            Some(&mut should_not_run),
        )
        .unwrap_err();
        assert!(matches!(error, ScoringError::NoScores(_)));
        assert_eq!(error.code(), "OAH_MODEL_NO_SCORES");
        assert_eq!(error.message(), message);
    }

    let models = [model("near-top", 0.249, Some(1.0))];
    let fixed = ScoreSet {
        scale: Some((0.0, 0.25)),
        ..scores(&models)
    };
    let missed = choose(
        &fixed,
        Tier::Low,
        Tier::Max,
        Profile::Efficient,
        Some(&mut should_not_run),
    )
    .unwrap_err();
    assert!(matches!(missed, ScoringError::FloorUnmet(_)));
    assert_eq!(missed.code(), "OAH_MODEL_UNRESOLVED");
    assert_eq!(
        missed.message(),
        "no model the codex CLI lists and allowed_models permits reaches the max floor, which needs \
         a score of 0.2, so nothing was launched or spent. Widen [engines.codex] allowed_models in \
         .oah/config.toml, or update the CLI if it lists no stronger model; `oah models` shows each \
         model's score"
    );

    let mut calls = Vec::new();
    let mut refuse = |name: &str| {
        calls.push(name.to_owned());
        false
    };
    let unrunnable = choose(
        &fixed,
        Tier::Max,
        Tier::High,
        Profile::Balanced,
        Some(&mut refuse),
    )
    .unwrap_err();
    assert_eq!(calls, ["near-top"]);
    assert!(matches!(unrunnable, ScoringError::FloorUnmet(_)));
    assert_eq!(
        unrunnable.to_string(),
        "OAH_MODEL_UNRESOLVED: no model reaching the high floor is runnable; nothing was launched \
         or spent. Change [engines.codex.tiers] effort or [engines.codex.effort_caps] in \
         .oah/config.toml, or widen allowed_models; `oah models` shows why each model was left out"
    );
}

#[test]
fn top_step_uses_the_exact_endpoint_and_either_signed_zero_compares_equal() {
    let top = 0.009_f64;
    let models = [
        model("lowest", 0.001, Some(0.0)),
        model("top", top, Some(1.0)),
    ];
    let exact = choose(
        &scores(&models),
        Tier::Max,
        Tier::Max,
        Profile::Performance,
        None,
    )
    .unwrap();
    assert_eq!(
        (exact.model, exact.required.to_bits()),
        ("top", top.to_bits())
    );

    let equal_scores = [
        model("z-minus", -0.0, Some(2.0)),
        model("a-plus", 0.0, Some(2.0)),
    ];
    let equal_prices = [
        model("z-minus", 0.5, Some(-0.0)),
        model("a-plus", 0.5, Some(0.0)),
    ];
    for profile in PROFILES {
        for models in [&equal_scores, &equal_prices] {
            let choice = choose(&scores(models), Tier::Low, Tier::Low, profile, None).unwrap();
            assert_eq!(choice.model, "a-plus", "{profile:?}");
        }
    }
    let exact = choose(
        &scores(&equal_scores),
        Tier::Max,
        Tier::Max,
        Profile::Balanced,
        None,
    )
    .unwrap();
    assert_eq!(exact.required.to_bits(), (-0.0_f64).to_bits());
}

#[test]
fn ties_follow_each_profiles_score_price_and_name_order() {
    let same_price = [
        model("a-higher", 0.6, Some(1.0)),
        model("z-lower", 0.5, Some(1.0)),
        model("b-lower", 0.5, Some(1.0)),
        model("more-expensive", 0.5, Some(2.0)),
    ];
    let equal_value = [
        model("a-higher", 0.5, Some(2.0)),
        model("z-lower", 0.25, Some(1.0)),
    ];
    let zero_value = [
        model("a-expensive", 0.0, Some(2.0)),
        model("z-cheap", 0.0, Some(1.0)),
    ];
    for (profile, models, expected) in [
        (Profile::Balanced, same_price.as_slice(), "b-lower"),
        (Profile::Performance, same_price.as_slice(), "a-higher"),
        (Profile::Efficient, same_price.as_slice(), "a-higher"),
        (Profile::Efficient, equal_value.as_slice(), "z-lower"),
        (Profile::Efficient, zero_value.as_slice(), "z-cheap"),
    ] {
        let choice = choose(&scores(models), Tier::Low, Tier::Low, profile, None).unwrap();
        assert_eq!(choice.model, expected);
    }
}

#[test]
fn known_prices_include_free_huge_and_subnormal_values() {
    let high_price = 1.0e308;
    let overflow = [
        model("a-unknown", 0.5, None),
        model("z-known", 0.5, Some(high_price + high_price)),
    ];
    let finite = [
        model("a-overflow", 0.5, overflow[1].cost),
        model("z-finite", 0.5, Some(high_price)),
    ];
    for profile in PROFILES {
        for (models, expected) in [(&overflow, "z-known"), (&finite, "z-finite")] {
            let choice = choose(&scores(models), Tier::Low, Tier::Low, profile, None).unwrap();
            assert_eq!(choice.model, expected);
        }
    }

    let tiny = f64::from_bits(1);
    let zero_and_tiny = [
        model("free", 0.5, Some(0.0)),
        model("tiny-price", 0.25, Some(tiny)),
    ];
    let efficient = choose(
        &scores(&zero_and_tiny),
        Tier::Low,
        Tier::Low,
        Profile::Efficient,
        None,
    )
    .unwrap();
    let balanced = choose(
        &scores(&zero_and_tiny),
        Tier::Low,
        Tier::Low,
        Profile::Balanced,
        None,
    )
    .unwrap();
    assert_eq!((efficient.model, balanced.model), ("tiny-price", "free"));
}

const ORACLE: &str = r#"
from dataclasses import asdict
from itertools import product
import json
from math import inf, isfinite, nextafter
from pathlib import Path
import struct
import sys

checkout = Path(sys.argv[1]).resolve()
sys.path.insert(0, str(checkout / 'src'))
from oah import scoring
from oah.engines.effort import EngineError
from oah.routing import TIERS

def score_set(rows, scale=None, failure='', engine='codex', source='fixture scores'):
    models = tuple(scoring.Scored(name, name, (1, 0), score, price) for name, score, price in rows)
    return scoring.ScoreSet(engine, source, '', '', models, {}, failure=failure, scale=scale)

def bits(value):
    return struct.unpack('>Q', struct.pack('>d', value))[0]

benchmark_prices = [1.0e308, 1.0e308]
aggregate = sum(benchmark_prices)
assert all(map(isfinite, benchmark_prices)) and aggregate == inf
tiny = nextafter(0.0, inf)
threshold = 2 / 3
slack_boundary = threshold - 0.02
raw_medium = (1.0 / 3.0) * 100.0

datasets = {
    'derived': score_set([('mid', 0.65, 2.0), ('top', 0.9, 7.0), ('low', 0.32, 0.3)]),
    'fixed': score_set([('mid', 0.65, 2.0), ('top', 0.9, 7.0), ('low', 0.32, 0.3)], (0.4, 1.0)),
    'top-cancellation': score_set([('low', 0.001, 0.0), ('top', 0.009, 1.0)]),
    'floor-boundary': score_set([('under', nextafter(threshold, 0.0), 0.0),
                                 ('on', threshold, 1.0), ('over', nextafter(threshold, inf), 2.0)], (0.0, 1.0)),
    'raw-medium-floor': score_set([('under', nextafter(raw_medium, 0.0), 0.0),
                                   ('on', raw_medium, 1.0)], (0.0, 100.0)),
    'slack-boundary': score_set([('under', nextafter(slack_boundary, 0.0), 0.0),
                                 ('on', slack_boundary, 1.0), ('over', nextafter(slack_boundary, inf), 2.0),
                                 ('top', 1.0, 10.0)], (0.0, 1.0)),
    'format-tie': score_set([('low', 0.125, 1.0)], (0.0, 0.25)),
    'format-above-tie': score_set([('low', 0.125, 1.0)], (0.0, nextafter(0.25, inf))),
    'signed-score': score_set([('z-minus', -0.0, 2.0), ('a-plus', 0.0, 2.0)]),
    'signed-price': score_set([('z-minus', 0.5, -0.0), ('a-plus', 0.5, 0.0)]),
    'unknown-and-infinite': score_set([('unknown', 0.5, None), ('infinite', 0.5, aggregate)]),
    'explicit-high-prices': score_set([('a-infinite', 0.5, aggregate), ('z-high', 0.5, 1.7e308),
                                      ('b-high', 0.5, 1.6e308)]),
    'tiny-and-free': score_set([('free', 0.5, 0.0), ('tiny', 0.25, tiny),
                                ('twice-tiny', 0.25, tiny * 2), ('unknown', 0.0, None)]),
    'equal-value': score_set([('expensive', 0.5, 2.0), ('cheap-z', 0.25, 1.0),
                              ('cheap-a', 0.25, 1.0)]),
    'empty': score_set([]),
    'empty-with-reason': score_set([], scale=(0.0, 1.0), failure='read failed: no usable common tasks'),
}

packaged = sorted((checkout / 'conformance/v0.4.0/models').glob('packaged-*/expect.json'))
assert len(packaged) == 6
packaged_choices = {}
for path in packaged:
    fixture = json.loads(path.read_bytes())['ok']
    data = fixture['score_set']
    scale = tuple(data['scale'])
    rows = [(row['model'], row['score'], row['cost']) for row in data['models']]
    datasets[path.parent.name] = score_set(rows, scale, data['failure'], data['engine'], data['source'])
    packaged_choices[path.parent.name] = fixture['choices']

for name, scores in datasets.items():
    models = [(model.model, bits(model.score), None if model.cost is None else bits(model.cost))
              for model in scores.models]
    scale = None if scores.scale is None else list(map(bits, scores.scale))
    names = tuple(model.model for model in scores.models)
    policies = dict.fromkeys((None, (), names[::2], names[1::2]))
    for tier, floor, profile, allowed in product(TIERS, TIERS, scoring.PROFILES, policies):
        calls = []

        def usable(model):
            calls.append(model)
            return model in allowed

        try:
            result = asdict(scoring.choose(scores, tier, floor, profile, usable=None if allowed is None else usable))
        except EngineError as error:
            result = {'class': type(error).__name__, 'code': error.code, 'message': str(error).split(': ', 1)[1]}

        if allowed is None and name in packaged_choices:
            # The archived choices anchor the Python run to the released score units.
            archived = packaged_choices[name][f'{tier}/{floor}/{profile}']
            actual = {'error': result['code']} if 'code' in result else result
            assert actual == {key: value for key, value in archived.items() if key != 'band'}, (name, actual, archived)
        if 'required' in result:
            result['required'] = bits(result['required'])

        inputs = dict(name=name, engine=scores.engine, source=scores.source, models=models, scale=scale,
                      failure=scores.failure, tier=tier, floor=floor, profile=profile, allowed=allowed)
        print(json.dumps([inputs, [result, calls]]))
"#;

#[derive(Deserialize)]
struct OracleCase {
    name: String,
    engine: String,
    source: String,
    models: Vec<(String, u64, Option<u64>)>,
    scale: Option<(u64, u64)>,
    failure: String,
    tier: String,
    floor: String,
    profile: String,
    allowed: Option<Vec<String>>,
}

impl OracleCase {
    fn actual(&self) -> Value {
        let tier = |name: &str| match name {
            "low" => Tier::Low,
            "medium" => Tier::Medium,
            "high" => Tier::High,
            "max" => Tier::Max,
            _ => panic!("unknown fixture tier {name}"),
        };
        let profile = match self.profile.as_str() {
            "performance" => Profile::Performance,
            "balanced" => Profile::Balanced,
            "efficient" => Profile::Efficient,
            name => panic!("unknown fixture profile {name}"),
        };
        let models: Vec<_> = self
            .models
            .iter()
            .map(|(name, score, cost)| {
                model(name, f64::from_bits(*score), cost.map(f64::from_bits))
            })
            .collect();
        let scores = ScoreSet {
            engine: &self.engine,
            source: &self.source,
            models: &models,
            scale: self
                .scale
                .map(|(low, high)| (f64::from_bits(low), f64::from_bits(high))),
            failure: &self.failure,
        };
        let mut calls = Vec::new();
        let mut usable = |name: &str| {
            calls.push(name.to_owned());
            self.allowed
                .as_ref()
                .unwrap()
                .iter()
                .any(|model| model == name)
        };
        let predicate = self
            .allowed
            .as_ref()
            .map(|_| &mut usable as &mut dyn FnMut(&str) -> bool);
        let outcome = match choose(
            &scores,
            tier(&self.tier),
            tier(&self.floor),
            profile,
            predicate,
        ) {
            Ok(choice) => json!({
                "model": choice.model, "step": choice.step, "floor_step": choice.floor_step,
                "required": choice.required.to_bits(), "source": choice.source, "lowest_step": choice.lowest_step,
            }),
            Err(error) => {
                let class = match error {
                    ScoringError::NoScores(_) => "EngineError",
                    ScoringError::FloorUnmet(_) => "FloorUnmet",
                };
                json!({"class": class, "code": error.code(), "message": error.message()})
            }
        };
        json!([outcome, calls])
    }
}

#[test]
#[ignore = "requires CPython 3.14 and the released checkout via OAH_WORKER_SCORING_ORACLE"]
fn matches_the_released_python_scoring_choices_and_predicate_calls() {
    let oracle =
        env::var_os("OAH_WORKER_SCORING_ORACLE").expect("path to the released Python checkout");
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
        "conformance/v0.4.0/models",
    ]);
    assert!(
        status.is_empty(),
        "oracle inputs differ from {RELEASED}:\n{status}"
    );

    let output = Command::new("python3.14")
        .args(["-I", "-S", "-B", "-c", ORACLE])
        .arg(oracle)
        .output()
        .expect("run the released Python scoring oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows = std::str::from_utf8(&output.stdout).expect("UTF-8 oracle output");
    let mut count = 0;
    let mut packaged = 0;
    for row in rows.lines() {
        let (case, expected): (OracleCase, Value) =
            serde_json::from_str(row).expect("scoring oracle row");
        assert_eq!(case.actual(), expected, "{row}");
        count += 1;
        packaged += usize::from(case.name.starts_with("packaged-"));
    }
    assert!(packaged >= 6 * 48 && count > packaged);
    println!(
        "Compared {count} scoring choices and predicate traces ({packaged} from packaged models fixtures)"
    );
}
