use super::{Project, Settings, approved_key, consent_for, destination, rerank_settings};
use crate::app::Ctx;
use crate::config::{SourceConfig, SourceValue};
use crate::dto::{JevApprovalScope, JevConsent};
use crate::impact_order::{self, CANDIDATE_LIMIT};
use crate::impact_rows::Row;
use crate::net::{Client, Token, jev_probe as wire};
use crate::project_tools::jev_auto;
use crate::project_tools::jev_device_keys::{SlotError, read_probe_key};
use crate::project_tools::jev_probe::{answer_fields, noul_probability, response_body};
use crate::recommend_request::breaker::Breaker;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

#[cfg(test)]
mod tests;

pub(crate) struct Options {
    pub(crate) enabled: bool,
    pub(crate) offline: bool,
    pub(crate) strong_only: bool,
}

pub(crate) fn order(
    ctx: &Ctx<'_>,
    root: &Path,
    rows: &mut Vec<&Row>,
    is_known_file: impl Fn(&str) -> bool,
    options: Options,
) -> String {
    order_with(ctx, root, rows, is_known_file, options, || {
        read_probe_key(ctx.env, ctx.cancel)
    })
    .map_or_else(|reason| format!("unused({reason})"), |()| "used".into())
}

fn order_with(
    ctx: &Ctx<'_>,
    root: &Path,
    rows: &mut Vec<&Row>,
    is_known_file: impl Fn(&str) -> bool,
    options: Options,
    device_key: impl FnOnce() -> Result<Option<Token>, SlotError>,
) -> Result<(), String> {
    let check_cancel = || ctx.cancel.check().map_err(|_| "error:cancelled");
    check_cancel()?;
    let auto_enabled = || {
        jev_auto::device_folder(ctx.env)
            .as_deref()
            .and_then(jev_auto::read_auto)
            == Some(true)
    };
    if !options.enabled && (options.offline || options.strong_only || !auto_enabled()) {
        return Err("not-enabled".into());
    }
    let config = SourceConfig::load(root).map_err(|_| "not-configured")?;
    let settings = rerank_settings(&config).map_err(|_| "not-configured")?;
    let value = |key| match settings.get(key) {
        Some(SourceValue::Value(value)) => Some(value.value()),
        _ => None,
    };
    let enabled = value("enabled").and_then(|value| value.as_bool()) == Some(true);
    let provider = destination::text(&settings, "provider", "");
    let configured = enabled && !provider.trim().is_empty();
    let impact_enabled = options.enabled && destination::permits(&config, "impact", "rerank");
    let try_auto = (!impact_enabled || !configured)
        && destination::permits(&config, "impact", "rerank")
        && destination::permits(&config, "rerank", "enabled")
        && (!options.enabled || auto_enabled());
    let find_project = || Project::find(ctx.env, ctx.cancel, root);
    let project = if try_auto { find_project() } else { None };
    let auto_eligible = project
        .as_ref()
        .and_then(|project| project.device_folder(ctx.env).ok().flatten())
        .as_deref()
        .and_then(jev_auto::read_auto)
        == Some(true);
    if !impact_enabled && (options.offline || options.strong_only || !auto_eligible) {
        return Err("not-enabled".into());
    }
    if !configured && !auto_eligible {
        return Err("not-configured".into());
    }
    if options.offline {
        return Err("offline".into());
    }

    let limit = value("max_candidates")
        .and_then(|value| value.as_integer())
        .and_then(|value| usize::try_from(value).ok())
        .filter(|limit| (1..=CANDIDATE_LIMIT).contains(limit))
        .unwrap_or(CANDIDATE_LIMIT);
    let candidates = impact_order::scoring_candidates(rows, &is_known_file, limit);
    if candidates.is_empty() {
        return Err("no-candidates".into());
    }
    let project = project.or_else(find_project).ok_or("device-state")?;
    let common = project.common_dir.as_ref().ok_or("device-state")?;
    let state = ctx
        .env
        .non_empty("OAH_STATE_DIR")
        .map_or_else(|| common.join("oah"), |path| ctx.env.cwd().join(path));
    let breaker = Breaker::new(&state, &settings).map_err(|_| "not-configured")?;

    let automatic = !configured && auto_eligible && matches!(provider.as_str(), "" | "typesafe");
    if !automatic && provider.trim() != "typesafe" {
        return Err(if enabled {
            "unknown-provider"
        } else {
            "not-enabled"
        }
        .into());
    }
    let target = Settings::from_config(&config, &settings)?;
    if !target.official {
        return Err("destination".into());
    }
    let consent = consent_for(ctx, &project, Ok(target));
    if !consent.official_scope_granted(JevApprovalScope::Impact) {
        let reason = match consent.consent {
            JevConsent::Disabled => "consent-revoked",
            JevConsent::DeviceState => "device-state",
            JevConsent::ConsentStale
                if consent
                    .scopes
                    .iter()
                    .any(|(policy, _)| policy.scope == JevApprovalScope::Impact) =>
            {
                "consent-stale"
            }
            _ => "no-consent",
        };
        return Err(reason.into());
    }

    check_cancel()?;
    let key = approved_key(ctx, automatic, device_key);
    check_cancel()?;
    let key = key?;
    breaker.reserve()?;
    let timeout = value("timeout_seconds")
        .and_then(|value| value.as_float())
        .filter(|seconds| *seconds > 0.0 && *seconds <= wire::DEADLINE.as_secs_f64())
        .map_or(wire::DEADLINE, |seconds| {
            Duration::from_secs_f64(seconds).max(Duration::from_nanos(1))
        });
    let target = consent.settings.expect("an approved destination");
    let request = wire::impact_request(&key, &target.binding.model, &candidates, timeout);
    drop(key);
    let transport = ctx.session.transport();
    check_cancel()?;
    let response = Client::new(transport.as_ref()).send(&request);
    check_cancel()?;
    let scores = response_body(response).and_then(|body| {
        let parse = || {
            let answers = answer_fields(&body)?;
            candidates
                .into_iter()
                .enumerate()
                .map(|(index, candidate)| {
                    let score = noul_probability(answers.get(&format!("c{index}"))?, false)?;
                    Some((candidate.name, score))
                })
                .collect::<Option<BTreeMap<_, _>>>()
        };
        parse().ok_or_else(|| "bad-response".into())
    });
    breaker.record(scores.as_ref().map(|_| ()).map_err(String::as_str));
    let scores = scores.map_err(|failure| format!("error:{failure}"))?;
    *rows = impact_order::apply_scores(rows, is_known_file, limit, &scores);
    Ok(())
}
