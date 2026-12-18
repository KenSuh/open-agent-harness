use super::{
    Engine,
    benchmarks::{Benchmark, Tasks},
    catalog::{Entry, Model},
};
use regex::Regex;
use serde::Deserialize;
use std::{collections::BTreeMap, sync::LazyLock};

#[derive(Deserialize)]
struct Families {
    engines: FamilyRules,
}

#[derive(Deserialize)]
struct FamilyRules {
    claude: ClaudeRules,
    codex: CodexRules,
}

#[derive(Deserialize)]
struct ClaudeRules {
    aliases: BTreeMap<String, [f64; 2]>,
}

#[derive(Deserialize)]
struct CodexRules {
    identity: String,
    families: BTreeMap<String, [f64; 2]>,
}

static FAMILIES: LazyLock<Families> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../templates/engines/families.json"))
        .expect("packaged release family rules")
});
static CODEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&FAMILIES.engines.codex.identity).expect("packaged Codex family pattern")
});
static CLAUDE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\Aclaude-(?<family>[a-z]{2,16})-(?<major>[0-9]{1,3})(?:-(?<minor>[0-9]{1,3}))?\z")
        .expect("Claude family pattern")
});

pub(super) fn offline_claude() -> &'static Entry {
    static ENTRY: LazyLock<Entry> = LazyLock::new(|| Entry {
        models: FAMILIES
            .engines
            .claude
            .aliases
            .keys()
            .map(|name| Model::basic(name.clone(), Vec::new(), false, true))
            .collect(),
        ..Entry::default()
    });
    &ENTRY
}

pub(super) fn claude_aliases() -> impl Iterator<Item = &'static str> {
    FAMILIES.engines.claude.aliases.keys().map(String::as_str)
}

pub(super) fn packaged_names() -> impl Iterator<Item = &'static str> {
    claude_aliases().chain(FAMILIES.engines.codex.families.keys().map(String::as_str))
}

pub(super) struct Candidate<'a> {
    pub(super) model: &'a str,
    pub(super) family: &'a str,
    pub(super) generation: (u16, u16),
    pub(super) cost: f64,
    pub(super) tasks: Option<&'a Tasks>,
}

impl Candidate<'_> {
    pub(super) fn coverage(&self) -> usize {
        self.tasks.map_or(0, BTreeMap::len)
    }
}

pub(super) fn candidate<'a>(
    engine: Engine,
    name: &'a str,
    data: &'a Benchmark,
) -> Option<Candidate<'a>> {
    let identity = |parts: &regex::Captures<'_>| {
        let major = parts
            .name("major")
            .and_then(|part| part.as_str().parse().ok())?;
        let minor = parts
            .name("minor")
            .and_then(|part| part.as_str().parse().ok())
            .unwrap_or(0);
        Some((major, minor))
    };
    let rules = &FAMILIES.engines;
    let (family, prices, generation, tasks) = match engine {
        Engine::Claude => {
            let prices = rules.claude.aliases.get(name)?;
            let newest = data
                .scores
                .iter()
                .filter_map(|(model, tasks)| {
                    let parts = CLAUDE.captures(model)?;
                    (parts.name("family")?.as_str() == name).then_some((identity(&parts)?, tasks))
                })
                .max_by_key(|(generation, _)| *generation);
            let (generation, tasks) = newest.map_or(((0, 0), None), |(generation, tasks)| {
                (generation, Some(tasks))
            });
            (name, prices, generation, tasks)
        }
        Engine::Codex => {
            let parts = CODEX.captures(name)?;
            if parts.get(0)?.as_str() != name {
                return None;
            }
            let family = parts.name("family")?.as_str();
            (
                family,
                rules.codex.families.get(family)?,
                identity(&parts)?,
                data.scores.get(name),
            )
        }
    };
    Some(Candidate {
        model: name,
        family,
        generation,
        cost: prices.iter().sum(),
        tasks,
    })
}

fn listed<'a>(
    engine: Engine,
    entry: &'a Entry,
    data: &'a Benchmark,
) -> impl Iterator<Item = Candidate<'a>> {
    entry
        .models
        .iter()
        .filter(|model| model.listed)
        .filter_map(move |model| candidate(engine, &model.name, data))
}

pub(super) fn covers(engine: Engine, entry: &Entry, data: &Benchmark) -> bool {
    missing(engine, entry, data).is_empty()
}

pub(super) fn known_family(engine: Engine, family: &str) -> bool {
    match engine {
        Engine::Claude => FAMILIES.engines.claude.aliases.contains_key(family),
        Engine::Codex => FAMILIES.engines.codex.families.contains_key(family),
    }
}

pub(super) fn missing<'a>(engine: Engine, entry: &'a Entry, data: &'a Benchmark) -> Vec<&'a str> {
    let mut newest = BTreeMap::new();
    for item in listed(engine, entry, data) {
        let best = newest
            .entry(item.family)
            .or_insert((item.generation, item.tasks, item.model));
        if item.generation > best.0 {
            *best = (item.generation, item.tasks, item.model);
        }
    }
    let mut missing: Vec<_> = newest
        .into_values()
        .filter_map(|(_, tasks, model)| tasks.is_none().then_some(model))
        .collect();
    missing.sort_unstable();
    missing
}

pub(super) fn in_data(engine: Engine, data: &Benchmark) -> impl Iterator<Item = Candidate<'_>> {
    let names = match engine {
        Engine::Claude => FAMILIES.engines.claude.aliases.keys().collect::<Vec<_>>(),
        Engine::Codex => data.scores.keys().collect(),
    };
    names
        .into_iter()
        .filter_map(move |name| candidate(engine, name, data))
}

pub(super) fn price_for(engine: Engine, name: &str) -> Option<f64> {
    let rules = &FAMILIES.engines;
    match engine {
        Engine::Claude => {
            if let Some(prices) = rules.claude.aliases.get(name) {
                return Some(prices.iter().sum());
            }
            let parts = CLAUDE.captures(name)?;
            let family = parts.name("family")?.as_str();
            rules.claude.aliases.get(family).map(|p| p.iter().sum())
        }
        Engine::Codex => {
            let parts = CODEX.captures(name)?;
            if parts.get(0)?.as_str() != name {
                return None;
            }
            let family = parts.name("family")?.as_str();
            rules.codex.families.get(family).map(|p| p.iter().sum())
        }
    }
}

pub(super) fn claude_ids_for_admission(data: &Benchmark) -> impl Iterator<Item = Candidate<'_>> {
    data.scores.iter().filter_map(|(name, tasks)| {
        let parts = CLAUDE.captures(name)?;
        let family = parts.name("family")?.as_str();
        let prices = FAMILIES.engines.claude.aliases.get(family)?;
        Some(Candidate {
            model: name,
            family,
            generation: (
                parts["major"].parse().ok()?,
                parts.name("minor").map_or(0, |part| {
                    part.as_str().parse().expect("matched minor version")
                }),
            ),
            cost: prices.iter().sum(),
            tasks: Some(tasks),
        })
    })
}
