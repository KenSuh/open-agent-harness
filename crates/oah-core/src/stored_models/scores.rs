use super::{
    Engine,
    benchmarks::Benchmark,
    catalog::Entry,
    families::{Candidate, candidate, claude_ids_for_admission, in_data},
};
use crate::worker_admission::ModelScore;
use crate::worker_scoring::Scored;
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct ScorePreparation<'a> {
    pub models: Vec<Scored<'a>>,
    pub families: BTreeMap<&'a str, &'a str>,
    pub retired: Vec<ModelScore<'a>>,
    pub left_out: BTreeMap<&'a str, &'static str>,
    pub stays: BTreeMap<&'a str, &'a str>,
    pub scale: Option<(f64, f64)>,
    pub failure: String,
}

pub(super) fn prepare<'a>(
    (engine, entry): (Engine, &'a Entry),
    data: &'a Benchmark,
    allowed: &[String],
) -> ScorePreparation<'a> {
    let pin = format!(
        "run `oah models` to see why each was left out, or pin a model with [engines.{engine}.tiers] <tier> = {{ model = \"<model>\" }} in .oah/config.toml"
    );
    let none_listed = format!(
        "no model the {engine} CLI lists has a usable score, so scores cannot choose one; {pin}"
    );
    let mut result = ScorePreparation {
        models: Vec::new(),
        families: BTreeMap::new(),
        retired: Vec::new(),
        left_out: BTreeMap::new(),
        stays: BTreeMap::new(),
        scale: None,
        failure: none_listed,
    };
    let leaders = scale_leaders(engine, data);
    if leaders.is_empty() {
        return result;
    }
    let common = common_tasks(&leaders.iter().collect::<Vec<_>>());
    let bounds: Vec<_> = common
        .iter()
        .map(|&key| {
            let values = leaders
                .iter()
                .filter_map(|item| item.tasks.and_then(|tasks| tasks.get(key)))
                .copied();
            let (low, high) = values
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), value| {
                    (low.min(value), high.max(value))
                });
            (key, low, high)
        })
        .collect();
    let record = |item: &Candidate<'a>| Scored {
        model: item.model,
        score: bounds
            .iter()
            .map(|&(key, low, high)| {
                let value = item.tasks.expect("ranked candidate has tasks")[key];
                if high > low {
                    (value.clamp(low, high) - low) / (high - low) * 100.0
                } else {
                    0.0
                }
            })
            .sum::<f64>()
            / bounds.len() as f64,
        cost: Some(item.cost),
    };
    let mut candidates = Vec::new();
    for model in entry.models.iter().filter(|model| model.listed) {
        if let Some(item) = candidate(engine, &model.name, data) {
            candidates.push(item);
        } else {
            result
                .left_out
                .insert(model.name.as_str(), "unknown-family");
        }
    }
    let mut newest: BTreeMap<&str, usize> = BTreeMap::new();
    for (index, item) in candidates.iter().enumerate().filter(|(_, item)| {
        item.tasks
            .is_some_and(|tasks| common.iter().all(|&key| tasks.contains_key(key)))
    }) {
        let best = newest.entry(item.family).or_insert(index);
        let prior = &candidates[*best];
        if (item.generation, item.model) > (prior.generation, prior.model) {
            *best = index;
        }
    }
    for (index, item) in candidates.iter().enumerate() {
        match newest.get(item.family).copied() {
            None => {
                result.left_out.insert(item.model, "unscored");
            }
            Some(best) if item.generation > candidates[best].generation => {
                result.left_out.insert(item.model, "unscored");
                result.stays.insert(item.model, candidates[best].model);
            }
            Some(best) if index != best => {
                result.left_out.insert(item.model, "superseded");
            }
            Some(_) => {}
        }
    }
    for &index in newest.values() {
        let item = &candidates[index];
        if allowed.is_empty() || allowed.iter().any(|model| model == item.model) {
            result.families.insert(item.model, item.family);
            result.models.push(record(item));
        } else {
            result.left_out.insert(item.model, "not-allowed");
        }
    }
    result.models.sort_by(|left, right| {
        right
            .score
            .total_cmp(&left.score)
            .then(left.model.cmp(right.model))
    });
    let mut retired = BTreeMap::new();
    let full_ids = (engine == Engine::Claude)
        .then(|| claude_ids_for_admission(data))
        .into_iter()
        .flatten();
    for item in in_data(engine, data).chain(full_ids).chain(candidates) {
        if !result.families.contains_key(item.model)
            && item
                .tasks
                .is_some_and(|tasks| common.iter().all(|&key| tasks.contains_key(key)))
        {
            retired.insert(
                item.model,
                ModelScore {
                    model: item.model,
                    family: item.family,
                    score: record(&item).score,
                },
            );
        }
    }
    result.retired = retired.into_values().collect();
    result.scale = Some(
        leaders
            .iter()
            .map(|item| record(item).score)
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), score| {
                (low.min(score), high.max(score))
            }),
    );
    if !result.models.is_empty() {
        result.failure.clear();
    } else if !newest.is_empty() {
        result.failure = format!(
            "no model in [engines.{engine}] allowed_models has a usable score, so scores cannot choose one; {pin}"
        );
    }
    result
}

fn common_tasks<'a>(items: &[&Candidate<'a>]) -> BTreeSet<&'a str> {
    let Some(first) = items.first().and_then(|item| item.tasks) else {
        return BTreeSet::new();
    };
    first
        .keys()
        .map(String::as_str)
        .filter(|key| {
            items
                .iter()
                .skip(1)
                .all(|item| item.tasks.is_some_and(|tasks| tasks.contains_key(*key)))
        })
        .collect()
}

fn scale_leaders(engine: Engine, data: &Benchmark) -> Vec<Candidate<'_>> {
    let mut queues: BTreeMap<&str, Vec<Candidate<'_>>> = BTreeMap::new();
    for item in in_data(engine, data).filter(|item| item.coverage() != 0) {
        queues.entry(item.family).or_default().push(item);
    }
    for queue in queues.values_mut() {
        queue.sort_by_key(|item| (item.generation, item.model));
    }
    loop {
        let front: Vec<_> = queues.values().filter_map(|queue| queue.last()).collect();
        let mut kept = front.clone();
        while !kept.is_empty() && common_tasks(&kept).len() < data.min_tasks {
            let weakest = kept
                .iter()
                .enumerate()
                .min_by_key(|(_, item)| (item.coverage(), item.generation, item.model))
                .map(|(index, _)| index)
                .expect("checked nonempty");
            kept.remove(weakest);
        }
        if kept.len() == front.len() {
            return queues
                .into_values()
                .filter_map(|mut queue| queue.pop())
                .collect();
        }
        let retained: BTreeSet<_> = kept.iter().map(|item| item.family).collect();
        for (family, queue) in &mut queues {
            if !retained.contains(family) {
                queue.pop();
            }
        }
    }
}
