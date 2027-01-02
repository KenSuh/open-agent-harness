use super::{
    Engine,
    benchmarks::{
        AA_CREDIT, AA_TASKS, AA_URL, Benchmark, EPOCH_URL, Source, StoredBenchmarks, Tasks,
        epoch_credit,
    },
    current::within_ttl,
    epoch::epoch_scores,
    families::known_family,
    state,
};
use crate::{
    dto::rfc3339_utc,
    lease_document::lease_expired,
    net::{Client, NetError, Offline, Token, Transport, model_benchmarks as endpoints},
    paths::Env,
    project_tools::jev_device_keys::read_benchmark_key,
};
use regex::Regex;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, io, path::Path, sync::LazyLock, time::SystemTime};
use zeroize::{Zeroize, Zeroizing};

#[cfg(test)]
mod tests;

impl StoredBenchmarks {
    pub(super) fn refresh(
        &mut self,
        dir: &Path,
        env: &Env,
        ttl: f64,
        transport: &dyn Transport,
    ) -> Vec<String> {
        refresh(self, dir, ttl, transport, SystemTime::now(), || {
            read_benchmark_key(env)
        })
    }
}

fn refresh(
    store: &mut StoredBenchmarks,
    dir: &Path,
    ttl: f64,
    transport: &dyn Transport,
    now: SystemTime,
    key: impl FnOnce() -> Option<Zeroizing<String>>,
) -> Vec<String> {
    let stamp = rfc3339_utc(now);
    let mut warnings = Vec::new();
    let mut key = Some(key);
    for (source, cached) in [
        (Source::Epoch, &mut store.epoch),
        (Source::Aa, &mut store.aa),
    ] {
        let checked = cached.as_ref().and_then(|data| data.fetched_at.as_deref());
        if checked.is_some_and(|at| {
            within_ttl(at, now, ttl) && lease_expired(at.as_bytes(), stamp.as_bytes()) == Ok(true)
        }) {
            continue;
        }
        let path = dir.join(source.filename());
        let result = if source == Source::Aa {
            let Some(key) = key.take().and_then(|read| read()) else {
                let _ = state::update(dir, || match fs::remove_file(&path) {
                    Ok(()) => Ok(()),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                    Err(error) => Err(state::io_error(&path, &error)),
                });
                *cached = None;
                continue;
            };
            match Token::new(&key) {
                Some(token) => fetch(source, Some(&token), transport, &stamp),
                None => Err("was not asked: the stored key has characters a request header cannot carry; store it again".to_owned()),
            }
        } else {
            fetch(source, None, transport, &stamp)
        };
        let reason = match result {
            Ok((value, data)) => {
                if state::update(dir, || state::write_json(&path, &value, source.limit())).is_ok() {
                    *cached = Some(data);
                    continue;
                }
                "sent data that could not be saved in the state folder".to_owned()
            }
            Err(reason) => reason,
        };
        let (name, fallback) = match source {
            Source::Epoch => ("Epoch AI", "the snapshot shipped with oah"),
            Source::Aa => ("Artificial Analysis", "Epoch AI scores"),
        };
        let using = checked.map_or_else(
            || fallback.to_owned(),
            |date| format!("the copy fetched {date}"),
        );
        warnings.push(format!("OAH_SCORES_REFRESH_FAILED: {name} {reason}; using {using}. oah tries again at the next catalog rebuild, and `[models] fetch_scores = false` in .oah/config.toml stops these requests"));
    }
    warnings
}

fn fetch(
    source: Source,
    token: Option<&Token>,
    transport: &dyn Transport,
    stamp: &str,
) -> Result<(Value, Benchmark), String> {
    let mut request = endpoints::request(token);
    let limit = request.limit;
    let result = Client::new(transport).send(&request);
    for (name, value) in &mut request.headers {
        if name == "x-api-key" {
            value.zeroize();
        }
    }
    let response = result.map_err(|error| match error {
        NetError::Offline {
            reason: Offline::Timeout,
            ..
        } => "did not answer within 10 seconds, a temporary problem".to_owned(),
        NetError::TooLarge { .. } => format!("sent more than {} MB", limit / (1024 * 1024)),
        _ => "could not be reached".to_owned(),
    })?;
    match response.status {
        200 => {}
        status @ 300..=399 => {
            return Err(format!(
                "answered with a redirect (HTTP {status}), which oah does not follow"
            ));
        }
        429 => return Err("is busy (HTTP 429), a temporary problem".to_owned()),
        401 if token.is_some() => {
            return Err(format!(
                "refused the key (HTTP 401); check the key stored as {}",
                endpoints::KEY_NAME
            ));
        }
        status => return Err(format!("answered HTTP {status}")),
    }
    let date = &stamp[..10];
    let value = match source {
        Source::Epoch => {
            let scores = epoch_scores(&response.body).map_err(|_| "sent data oah cannot read")?;
            json!({"schema": 1, "source": "Epoch AI", "date": date, "license": "CC BY 4.0", "url": EPOCH_URL,
                "credit": epoch_credit(date), "scores": scores, "fetched_at": stamp, "source_url": endpoints::EPOCH_URL})
        }
        Source::Aa => {
            let scores = aa_scores(&response.body)?;
            json!({"schema": 1, "source": "Artificial Analysis", "date": date, "url": AA_URL, "credit": AA_CREDIT,
                "min_tasks": 1, "scores": scores, "fetched_at": stamp, "source_url": endpoints::AA_URL})
        }
    };
    source
        .validate(&value)
        .map_err(|_| "sent data oah cannot read")?;
    let data = serde_json::from_value(value.clone()).map_err(|_| "sent data oah cannot read")?;
    Ok((value, data))
}

static CODEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\Agpt-(?<major>[0-9]{1,3})(?:-(?<minor>[0-9]{1,3}))?-(?<family>[a-z]{2,16})(?:-(?<effort>[a-z]+))?\z")
        .expect("Artificial Analysis Codex slug")
});
static CLAUDE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\Aclaude-(?<family>[a-z]{2,16})-(?<major>[0-9]+)(?:-(?<minor>[0-9]+))?")
        .expect("Artificial Analysis Claude slug")
});
static GROK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\Agrok-(?<major>[0-9]{1,3})(?:-(?<minor>[0-9]{1,3}))?(?:-(?<variant>beta|fast|mini))?(?:-(?<effort>max|xhigh|high|reasoning))?\z")
        .expect("Artificial Analysis Grok slug")
});

type Indexes = [Option<f64>; 2];

fn aa_scores(body: &[u8]) -> Result<BTreeMap<String, Tasks>, &'static str> {
    let reply: Value = serde_json::from_slice(body).map_err(|_| "sent a reply oah cannot read")?;
    let rows = reply["data"]
        .as_array()
        .ok_or("sent a reply oah cannot read")?;
    let mut codex = BTreeMap::<String, (u8, Indexes)>::new();
    let mut claude = BTreeMap::<String, Indexes>::new();
    let mut grok = BTreeMap::<String, (u8, Indexes)>::new();
    for row in rows {
        let Some(slug) = row["slug"].as_str() else {
            continue;
        };
        let indexes = [
            "artificial_analysis_coding_index",
            "artificial_analysis_intelligence_index",
        ]
        .map(|field| {
            row["evaluations"][field]
                .as_f64()
                .filter(|value| (0.0..=100.0).contains(value))
                .map(|value| value / 100.0)
        });
        if indexes.iter().all(Option::is_none) {
            continue;
        }
        match row["model_creator"]["slug"].as_str() {
            Some("openai") => {
                let Some(parts) = CODEX.captures(slug) else {
                    continue;
                };
                let family = &parts["family"];
                if !known_family(Engine::Codex, family) {
                    continue;
                }
                let rank = match parts.name("effort").map(|effort| effort.as_str()) {
                    Some("max") => 0,
                    Some("xhigh") => 1,
                    None => 2,
                    _ => continue,
                };
                let major = &parts["major"];
                let minor = parts
                    .name("minor")
                    .map_or_else(String::new, |part| format!(".{}", decimal(part.as_str())));
                let id = format!("gpt-{}{minor}-{family}", decimal(major));
                let previous = codex.entry(id).or_insert((rank, indexes));
                if rank < previous.0 {
                    *previous = (rank, indexes);
                }
            }
            Some("anthropic") => {
                let Some(parts) = CLAUDE.captures(slug) else {
                    continue;
                };
                let family = &parts["family"];
                let major = &parts["major"];
                if major.len() > 3 || !known_family(Engine::Claude, family) {
                    continue;
                }
                let minor = parts
                    .name("minor")
                    .filter(|part| part.len() <= 3)
                    .map_or_else(String::new, |part| format!("-{}", decimal(part.as_str())));
                let id = format!("claude-{family}-{}{minor}", decimal(major));
                let merged = claude.entry(id).or_default();
                for (stored, new) in merged.iter_mut().zip(indexes) {
                    if new > *stored {
                        *stored = new;
                    }
                }
            }
            Some("xai") => {
                let Some(parts) = GROK.captures(slug) else {
                    continue;
                };
                let rank = match parts.name("effort").map(|effort| effort.as_str()) {
                    Some("max") => 0,
                    Some("xhigh") => 1,
                    Some("high") => 2,
                    Some("reasoning") => 3,
                    None => 4,
                    _ => continue,
                };
                let major = &parts["major"];
                let minor = parts
                    .name("minor")
                    .map_or_else(String::new, |part| format!(".{}", decimal(part.as_str())));
                let variant = parts
                    .name("variant")
                    .map_or_else(String::new, |part| format!("-{}", part.as_str()));
                let id = format!("grok-{}{minor}{variant}", decimal(major));
                let previous = grok.entry(id).or_insert((rank, indexes));
                if rank < previous.0 {
                    *previous = (rank, indexes);
                }
            }
            _ => {}
        }
    }
    let codex: BTreeMap<_, _> = codex
        .into_iter()
        .map(|(name, (_, indexes))| (name, indexes))
        .collect();
    let grok: BTreeMap<_, _> = grok
        .into_iter()
        .map(|(name, (_, indexes))| (name, indexes))
        .collect();
    let mut scores = BTreeMap::new();
    for rows in [claude, codex, grok] {
        let index = usize::from(rows.values().any(|scores| scores[0].is_none()));
        scores.extend(rows.into_iter().filter_map(|(name, indexes)| {
            Some((
                name,
                BTreeMap::from([(AA_TASKS[index].to_owned(), indexes[index]?)]),
            ))
        }));
    }
    if scores.is_empty() {
        return Err("sent no model of a family oah knows");
    }
    Ok(scores)
}

fn decimal(digits: &str) -> u16 {
    digits.parse().expect("at most three digits")
}
