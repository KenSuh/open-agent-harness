use serde_json::{Value, json};

use super::{COMPATIBILITY, Error, shape, string};

const PROGRESS: &[&str] = &["created", "prepared", "queued", "running"];
pub(super) const TERMINAL: &[&str] = &["finished", "failed", "timed_out", "refused", "lost"];
const UNVERIFIED: &[&str] = &[
    "cli_version",
    "resolved_model",
    "requested_effort",
    "launch_effort",
    "header_effort",
    "header_check",
    "resolved_inference_effort",
    "normalization_basis",
    "detached",
    "header_model",
];
const FIELDS: &[&str] = &[
    "run_id",
    "task",
    "engine",
    "stage",
    "status",
    "created_at",
    "started_at",
    "finished_at",
    "duration_s",
    "exit_code",
    "timed_out",
    "pid",
    "command",
    "cwd",
    "read_only",
    "cli_path",
    "cli_version",
    "requested_model",
    "resolved_model",
    "model_source",
    "observed_models",
    "model_judge",
    "model_choice",
    "admission",
    "header_model",
    "requested_effort",
    "launch_effort",
    "header_effort",
    "header_check",
    "header_code",
    "resolved_inference_effort",
    "normalization_basis",
    "effort_verified",
    "effort_observable",
    "axes",
    "tier",
    "tier_source",
    "tier_reasons",
    "advisory",
    "override_stage",
    "warnings",
    "error",
    "detached",
    "launcher",
    "worker_output",
    "rule_tier",
    "jev_tier",
    "jev_confidence",
    "jev_status",
    "jev_truncated",
    "model_judge_confidence",
    "tier_floor_raised",
];
const NESTED: &[&str] = &[
    "kind",
    "intensity",
    "reasoning",
    "risk",
    "stdout",
    "stderr",
    "bytes",
    "sha256",
    "family",
    "floor_tier",
    "floor_checked",
    "profile",
    "score_source",
    "score_date",
    "score_credit",
];

pub(super) fn status(data: &Value) -> Result<&'static str, Error> {
    let record = data.as_object().ok_or(Error("OAH_STATE_CORRUPT"))?;
    if record.keys().any(|key| !FIELDS.contains(&key.as_str())) {
        return Err(Error("OAH_STATE_CORRUPT"));
    }
    if !data["status"].is_null() && !data["status"].is_string()
        || ["warnings", "tier_reasons"]
            .iter()
            .any(|key| !data[key].is_null() && !data[key].is_array())
    {
        return Err(COMPATIBILITY);
    }
    Ok(TERMINAL
        .iter()
        .chain(PROGRESS)
        .copied()
        .find(|status| data["status"] == *status)
        .unwrap_or("unknown"))
}

pub(super) fn prepare_lost(data: &mut Value) -> Result<(), Error> {
    for field in UNVERIFIED {
        if data[field].is_null() || data[field] == "" {
            data[field] = json!("unverified");
        }
    }
    data["normalization_basis"] = json!("OAH_FIX_NORMALIZATION");
    let record = data.as_object().ok_or(Error("OAH_STATE_CORRUPT"))?;
    for (field, value) in record {
        if value.is_null() {
            continue;
        }
        let accepted = match field.as_str() {
            "run_id" | "task" | "engine" | "stage" | "status" | "error" => true,
            "tier_reasons" => list_of(value, &["OAH_FIX_ROUTING_RULE"]),
            "warnings" => list_of(value, &["OAH_FIX_WARNING", "OAH_EFFORT_CAPPED"]),
            "advisory" => matches!(
                string(value),
                "OAH_FIX_ADVISORY_USED" | "OAH_FIX_ADVISORY_UNUSED"
            ),
            "model_choice" => model_choice(value),
            _ => closed(value),
        };
        if !accepted {
            return Err(COMPATIBILITY);
        }
    }
    Ok(())
}

fn list_of(value: &Value, allowed: &[&str]) -> bool {
    value
        .as_array()
        .is_some_and(|items| items.iter().all(|item| allowed.contains(&string(item))))
}

fn model_choice(value: &Value) -> bool {
    let Some(items) = value.as_object() else {
        return closed(value);
    };
    items.iter().all(|(key, value)| match key.as_str() {
        "deterministic" | "floor" => members(
            value,
            &[
                "model",
                "effort",
                if key == "floor" { "tier" } else { "source" },
            ],
        ),
        "proposal" | "requested" => members(value, &["model", "effort"]),
        "excluded" => value.as_object().is_some_and(|map| {
            map.iter()
                .all(|(key, rule)| shape::is_digest(key) && closed(rule))
        }),
        "mode" | "note" | "candidates" | "provider" => closed(value),
        _ => false,
    })
}

fn members(value: &Value, keys: &[&str]) -> bool {
    value.as_object().is_some_and(|map| {
        map.iter()
            .all(|(key, item)| keys.contains(&key.as_str()) && closed(item))
    })
}

pub(super) fn hex(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn closed(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => true,
        Value::Array(items) => items.iter().all(closed),
        Value::Object(_) => members(value, NESTED),
        Value::String(text) => {
            shape::is_digest(text)
                || hex(text, 64)
                || hex(text, 40)
                || (text.ends_with('Z')
                    && chrono::DateTime::parse_from_rfc3339(text).is_ok()
                    && text.as_bytes().get(10) == Some(&b'T'))
                || matches!(
                    text.as_str(),
                    "unverified"
                        | "match"
                        | "mismatch"
                        | "downgraded"
                        | "low"
                        | "medium"
                        | "high"
                        | "xhigh"
                        | "max"
                        | "highest"
                        | "none"
                        | "minimal"
                        | "normal"
                        | "critical"
                        | "flag"
                        | "packet"
                        | "rules"
                        | "jev"
                        | "pin"
                        | "pool"
                        | "scored"
                        | "quality_order"
                        | "quality_order(unconfirmed)"
                        | "cli_default"
                        | "effective_config"
                        | "quick"
                        | "docs"
                        | "research"
                        | "implementation"
                        | "refactor"
                        | "broad-audit"
                        | "design"
                        | "adversarial-review"
                        | "migration"
                        | "security"
                        | "high-risk-review"
                        | "performance"
                        | "balanced"
                        | "efficient"
                        | "OAH_FIX_NORMALIZATION"
                        | "OAH_EFFORT_CAPPED"
                        | "ranked"
                        | "pools"
                        | "deterministic"
                        | "outside-candidates"
                        | "not-allowed"
                        | "unsupported-effort"
                        | "unranked-model"
                        | "not-in-tier-pool"
                        | "below-floor"
                        | "above-cap"
                        | "outside-score-bound"
                        | "superseded"
                        | "unknown-family"
                        | "unscored"
                        | "judge"
                        | "used"
                        | "unused(pinned)"
                        | "unused(floor-unresolved)"
                        | "unused(disabled-by-brief)"
                        | "unused(not-enabled)"
                        | "unused(not-configured)"
                        | "unused(unknown-provider)"
                        | "unused(no key)"
                        | "unused(no-consent)"
                        | "unused(consent-revoked)"
                        | "unused(consent-stale)"
                        | "unused(device-state)"
                        | "unused(destination)"
                        | "unused(key-locked)"
                        | "unused(key-denied)"
                        | "unused(key-store-unavailable)"
                        | "unused(no-candidates)"
                        | "unused(no-pool-for-tier)"
                        | "unused(one-candidate)"
                        | "unused(too-many-candidates)"
                        | "unused(tier-given)"
                        | "unused(secret)"
                        | "unused(no-text)"
                        | "unused(circuit-open)"
                        | "unused(circuit-busy)"
                        | "unused(daily-limit)"
                        | "claude"
                        | "codex"
                        | "human"
                        | "initial"
                        | "review"
                        | "correction"
                        | "OAH_MODEL_MISMATCH"
                )
        }
    }
}
