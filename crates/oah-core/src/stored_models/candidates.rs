use super::{Tier, prepared::Prepared, report::Ordered};
use crate::{
    worker_effort::{Runnable, cap_auto_effort, rank, runnable},
    worker_scoring::{choose, required_score},
};
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct Candidates {
    pub mode: Option<&'static str>,
    pub note: Option<String>,
    pub candidates: Vec<(String, String)>,
    pub excluded: Ordered<String>,
}

impl Prepared<'_> {
    pub(super) fn listed_order(&self) -> Vec<&str> {
        let order: Vec<_> = self.config.order.iter().map(String::as_str).collect();
        if crate::worker_model::old_order(self.engine.as_str(), &order) {
            return Vec::new();
        }
        order
            .into_iter()
            .filter(|name| self.entry.model(name).is_some_and(|model| model.listed))
            .collect()
    }

    pub(super) fn pool(&self, tier: Tier) -> &[String] {
        self.config
            .pools
            .iter()
            .find(|(name, _)| name == tier.as_str())
            .and_then(|(_, pool)| pool.as_deref())
            .unwrap_or_default()
    }

    pub(super) fn candidates(&self, tier: Tier, floor_model: &str) -> Result<Candidates, String> {
        let settings = &self.config.tiers[tier as usize];
        let mut result = Candidates {
            mode: None,
            note: Some("unused(pinned)".to_owned()),
            candidates: Vec::new(),
            excluded: Ordered(Vec::new()),
        };
        if !settings.pin.is_empty() {
            return Ok(result);
        }
        let order = self.listed_order();
        let pool = self.pool(tier);
        let has_pools = !self.config.pools.is_empty();
        let ranked = order.iter().position(|&name| name == floor_model);
        let (mode, names) = if ranked.is_some() {
            ("ranked", order.clone())
        } else if !pool.is_empty() {
            ("pools", unique(pool.iter().map(String::as_str)))
        } else if order.is_empty() && !has_pools && !self.scores.models.is_empty() {
            let scores = self.score_set();
            let mut usable = |name: &str| self.effort(tier, tier, name).is_ok();
            let choice = choose(&scores, tier, tier, self.profile, Some(&mut usable))
                .map_err(|error| error.to_string())?;
            let bounds = self.scores.scale.expect("active scores have a scale");
            let low = required_score(bounds, choice.lowest_step);
            let high = if choice.lowest_step < Tier::Max as u8 {
                required_score(bounds, choice.lowest_step + 1)
            } else {
                f64::INFINITY
            };
            let mut names = vec![floor_model];
            names.extend(
                self.scores
                    .models
                    .iter()
                    .filter(|row| row.model != floor_model && (low..=high).contains(&row.score))
                    .map(|row| row.model),
            );
            ("scored", names)
        } else {
            ("deterministic", vec![floor_model])
        };
        result.mode = Some(mode);
        result.note = (mode == "deterministic").then(|| {
            let why = if has_pools {
                format!("no tier pool for {}", tier.as_str())
            } else {
                "no tier pools".to_owned()
            };
            if order.is_empty() {
                format!("model choice off: no ranking and {why}")
            } else {
                format!("model choice off: quality_order does not rank {floor_model} and {why}")
            }
        });
        let allowed = &self.config.allowed;
        let mut all_names = names.clone();
        if mode == "pools" {
            all_names.extend(
                unique(pool.iter().chain(allowed).map(String::as_str))
                    .into_iter()
                    .filter(|name| !names.contains(name)),
            );
        }
        for name in all_names {
            let mut passing = Vec::new();
            let mut rejected = Vec::new();
            if let Some(model) = self.entry.model(name).filter(|model| model.listed) {
                let levels: Vec<_> = model.efforts.iter().map(String::as_str).collect();
                for &effort in &levels {
                    let reason = if !allowed.is_empty() && !allowed.iter().any(|item| item == name)
                    {
                        Some("not-allowed")
                    } else if rank(Some(effort)).is_none() {
                        Some("unsupported-effort")
                    } else if has_pools && !pool.iter().any(|item| item == name) {
                        Some("not-in-tier-pool")
                    } else if ranked.is_some_and(|limit| {
                        order
                            .iter()
                            .position(|&item| item == name)
                            .is_none_or(|pos| pos > limit)
                    }) {
                        Some("below-floor")
                    } else {
                        match runnable(
                            &levels,
                            effort,
                            cap_auto_effort(&settings.effort),
                            Some(self.effective_cap(name)),
                        ) {
                            Runnable::Launch { launch, .. } if launch == effort => None,
                            Runnable::Launch { .. } | Runnable::CapBelowFloor => Some("above-cap"),
                            Runnable::Unsupported => Some("below-floor"),
                        }
                    };
                    if let Some(reason) = reason {
                        rejected.push(reason);
                    } else {
                        passing.push(effort);
                    }
                }
            }
            if mode == "pools" && passing.is_empty() {
                let reason = [
                    "not-allowed",
                    "not-in-tier-pool",
                    "above-cap",
                    "below-floor",
                    "unsupported-effort",
                ]
                .into_iter()
                .find(|reason| rejected.contains(reason))
                .unwrap_or("outside-candidates");
                result.excluded.0.push((name.to_owned(), reason.to_owned()));
            }
            if names.contains(&name) {
                passing.sort_by_key(|effort| rank(Some(effort)));
                result.candidates.extend(
                    passing
                        .into_iter()
                        .map(|effort| (name.to_owned(), effort.to_owned())),
                );
            }
        }
        Ok(result)
    }
}

fn unique<'a>(values: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut seen = std::collections::BTreeSet::new();
    values.filter(|value| seen.insert(*value)).collect()
}
