use super::advisories::utc_stamp;
use crate::stored_models::{ModelChoices, TIERS, TierPreview, UnpooledModel};
use serde::Serialize;
use serde_json::json;
use std::fmt::Write as _;

pub(super) fn write_choices(output: &mut String, choices: &[ModelChoices]) {
    if choices.is_empty() {
        return;
    }
    output.push_str("\nModel choice (from the stored catalog, the stored or packaged scores and current config; no network used):\n");
    for row in choices {
        let source = row.scores.as_ref().map_or_else(
            || "no usable scores".to_owned(),
            |scores| format!("scores {} {}", scores.source, scores.date),
        );
        writeln!(
            output,
            "  {}: profile {} · {source}",
            row.engine, row.profile
        )
        .unwrap();
        let tiers = TIERS.map(|tier| {
            let label = match &row.tiers[tier.as_str()] {
                TierPreview::Selected { model, .. } => model,
                TierPreview::Refused { error } => error.split(':').next().unwrap_or(error),
            };
            format!("{} {label}", tier.as_str())
        });
        writeln!(output, "      {}", tiers.join(" · ")).unwrap();
        if !row.left_out.is_empty() {
            let left_out: Vec<_> = row
                .left_out
                .iter()
                .map(|(name, why)| format!("{name} ({why})"))
                .collect();
            writeln!(output, "      left out: {}", left_out.join(" · ")).unwrap();
        }
        if let Some(scores) = &row.scores {
            let description = match &scores.fetched_at {
                Some(stamp) => {
                    let keyed = if scores.source == "Artificial Analysis" {
                        " with your key"
                    } else {
                        ""
                    };
                    format!("{}{keyed}, fetched {stamp}", scores.source)
                }
                None => format!(
                    "the {} snapshot shipped with oah ({})",
                    scores.source, scores.date
                ),
            };
            writeln!(
                output,
                "      scores from: {description}\n      credit: {}",
                scores.credit
            )
            .unwrap();
        }
        for notice in &row.notices {
            writeln!(output, "      {notice}").unwrap();
        }
    }
}

#[derive(Serialize)]
pub(super) struct ModelNotice {
    code: &'static str,
    engine: &'static str,
    model: String,
    pub(super) date: String,
    pub(super) message: String,
}

impl From<UnpooledModel<'_>> for ModelNotice {
    fn from(row: UnpooledModel<'_>) -> Self {
        const CODE: &str = "OAH_MODEL_NEW_UNPOOLED";
        let engine = row.engine.as_str();
        let model = row.model;
        let date = row
            .checked_at
            .and_then(|stamp| utc_stamp(&json!(stamp)))
            .map_or_else(String::new, |stamp| stamp[..10].to_owned());
        Self {
            code: CODE,
            engine,
            model: model.to_owned(),
            date,
            message: format!(
                "{CODE}: the {engine} CLI lists {model}, which is in no [engines.{engine}.tier_pools] entry, so the judge will not pick it. To qualify it, add the name to [engines.{engine}.tier_pools] in .oah/config.toml; oah will not add it for you"
            ),
        }
    }
}
