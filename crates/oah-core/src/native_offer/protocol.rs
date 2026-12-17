use std::fmt::Write;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::{Value, json};

use super::{
    Offer, Request,
    admission::{Authority, Checked},
};
use crate::init::INTENT_FOOTER;
use crate::review::json::{canonical, sha256_hex};
use crate::skills::selection::Selection;

const VERIFY_FOOTER: &str = include_str!("../../../../src/oah/templates/engines/verify_footer.md");
const RERANK: &str = "unused(disabled-by-brief)";

pub(super) fn platform() -> Option<(&'static str, &'static str)> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some(("darwin", "arm64")),
        ("macos", "x86_64") => Some(("darwin", "x86_64")),
        ("linux", "aarch64") => Some(("linux", "aarch64")),
        ("linux", "x86_64") => Some(("linux", "x86_64")),
        _ => None,
    }
}

pub(super) fn sha(data: &[u8]) -> String {
    format!("sha256:{}", sha256_hex(data))
}

pub(super) fn digest(value: &Value) -> String {
    sha(canonical(value).as_bytes())
}

pub(super) fn seconds(now: DateTime<Utc>) -> String {
    now.to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub(super) fn canary(run: &str) -> String {
    format!(
        "OAH-NATIVE-{}",
        &sha256_hex(format!("{run}\nNone").as_bytes())[..16]
    )
}

pub(super) fn identities(task: &Value, target: &Value, message_hash: &str) -> Value {
    let budget = budget_profile();
    let prep = digest(&json!({
        "operation": "dispatch", "task": task, "design": null,
        "target": target, "budget_profile": budget, "bundle": null,
    }));
    let pack = digest(
        &json!({"prep_id": prep, "bundle": null, "capabilities": null, "message": message_hash}),
    );
    json!({
        "task": task, "design": null, "target": target, "bundle_id": null,
        "budget_profile": budget, "prep_id": prep, "pack_id": pack,
    })
}

pub(super) fn budget_profile() -> String {
    digest(&json!({"skill_budget": 196608, "brief_budget": 524288, "items": 128}))
}

pub(super) fn records(
    request: &Request<'_>,
    checked: &Checked,
    run: &str,
    now: DateTime<Utc>,
) -> Option<(Offer, Value, Value)> {
    let token = canary(run);
    let message = prompt(request, checked, run, &token)?;
    let message_hash = sha(message.as_bytes());
    let authority = &checked.authority;
    let mut record = identities(&authority.identity, &authority.target, &message_hash);
    record.as_object_mut()?.extend(json!({
        "version": 1, "run": run,
        "message": {"bytes": message.len(), "sha256": message_hash}, "canary_sha256": sha(token.as_bytes()),
        "created_at": seconds(now), "expires_at": seconds(now + Duration::hours(24)),
        "authority": "none", "counted": false,
    }).as_object()?.clone());
    record["id"] = digest(&record).into();
    record["state"] = "offered".into();
    record["settlement"] = Value::Null;
    let warnings = authority.warnings.clone();
    let result = result(request, checked, run, now);
    let skills = skills_record(checked);
    Some((
        Offer {
            record,
            message,
            warnings,
        },
        result,
        skills,
    ))
}

fn skills_record(checked: &Checked) -> Value {
    let mut skills = checked.selection.to_record();
    skills["rerank"] = RERANK.into();
    skills
}

pub(super) fn verify_saved_skills(
    record: &Value,
    prompt: &[u8],
    authority: &Authority,
    mode: &str,
) -> bool {
    let Some((kind, risk, file_kinds)) = authority.identity["kind"]
        .as_str()
        .zip(authority.identity["risk"].as_str())
        .zip(serde_json::from_value::<Vec<String>>(record["file_kinds"].clone()).ok())
        .map(|((kind, risk), file_kinds)| (kind, risk, file_kinds))
    else {
        return false;
    };
    let intro = skills_intro(kind, risk, &file_kinds);
    let Ok(prompt) = std::str::from_utf8(prompt) else {
        return false;
    };
    let Some(start) = prompt.find("\n## Skills\n") else {
        return false;
    };
    let (preamble, block) = prompt.split_at(start + 1);
    let Some(details) = block.strip_prefix(&intro) else {
        return false;
    };
    if !preamble
        .lines()
        .any(|line| line == "- Skills: none were selected (see ## Skills below).")
    {
        return false;
    }
    let details = details.split("\n## ").next().unwrap_or_default();
    let bullets = |heading| {
        details
            .split_once(heading)
            .map_or_else(Vec::new, |(_, rest)| {
                rest.lines()
                    .map_while(|line| line.strip_prefix("- "))
                    .collect::<Vec<_>>()
            })
    };
    let unavailable = bullets("\nWanted but not used:\n")
        .into_iter()
        .map(|line| line.strip_prefix('`')?.split_once("`: ").map(|(id, _)| id))
        .collect::<Option<Vec<_>>>();
    let warnings = bullets("\nWarnings:\n")
        .into_iter()
        .map(|line| line.split_once(':').map_or(line, |(code, _)| code))
        .collect::<Vec<_>>();
    unavailable.is_some_and(|unavailable| {
        *record
            == json!({
                "kind": kind, "stage": "review", "risk": risk, "scope_count": authority.scope.len(),
                "mode": mode, "skills": [], "rerank": RERANK, "file_kinds": file_kinds,
                "unavailable": unavailable, "warnings": warnings,
            })
    })
}

fn result(request: &Request<'_>, checked: &Checked, run: &str, now: DateTime<Utc>) -> Value {
    let mut result = json!({
        "run_id": run, "task": request.task, "engine": "codex", "stage": "review", "status": "prepared",
        "created_at": now.to_rfc3339_opts(SecondsFormat::Micros, true),
        "read_only": true, "axes": checked.authority.recorded_axes, "tier": request.tier.as_str(), "tier_source": "flag",
        "override_stage": false, "warnings": checked.authority.warnings,
        "launcher": {"name": "native", "offer": "native-offer.json"}, "jev_status": "unused(native)",
    });
    for key in [
        "started_at",
        "finished_at",
        "duration_s",
        "exit_code",
        "timed_out",
        "pid",
        "command",
        "cwd",
        "cli_path",
        "requested_model",
        "model_source",
        "observed_models",
        "model_judge",
        "model_choice",
        "admission",
        "header_code",
        "effort_verified",
        "effort_observable",
        "tier_reasons",
        "advisory",
        "error",
        "worker_output",
        "rule_tier",
        "jev_tier",
        "jev_confidence",
        "jev_truncated",
        "model_judge_confidence",
        "tier_floor_raised",
    ] {
        result[key] = Value::Null;
    }
    for key in crate::saved_runs::UNVERIFIED {
        result[key] = "unverified".into();
    }
    result
}

fn prompt(request: &Request<'_>, checked: &Checked, run: &str, token: &str) -> Option<String> {
    let authority = &checked.authority;
    let intent = &authority.identity["intent"];
    let id = intent["id"].as_str()?;
    let revision = intent["revision"].as_u64()?;
    let digest = intent["digest"].as_str()?;
    let task = request.task;
    let source = &authority.source;
    let scope = if authority.lease_scope.is_empty() {
        "(empty: OAH_SCOPE_EMPTY, no paths were declared; stop and ask the lead for a scope before editing)".into()
    } else {
        authority.lease_scope.join(", ")
    };
    let skills = brief_skills(&checked.selection);
    let section = &authority.section;
    let instructions = match request.message.trim_end_matches('\n') {
        "" => "(none)",
        text => text,
    };
    let verify = VERIFY_FOOTER.trim_end_matches('\n');
    let text = format!("\
You are a native subagent the lead started for oah run {run}, task {task}: not a separate oah process. You share the lead's environment, so oah's worker guards are cooperative here; keep to them yourself. Skip any session-entry procedure, do only the task in this brief, and end your reply with the line `oah-canary: {token}`.

## Brief
- Task: {task} · Stage: review · Engine: codex
- Scope: {scope}
- Rules: stay inside the scope; never push, merge or open pull requests; write the evidence for every gate into the task's ledger; if you are blocked, stop and say so honestly.
- Packet: {source}
- Lease: the lease belongs to the dispatcher. Mutating workers use the dispatcher's leased worktree; reviews stay read-only. Work only inside the scope above; never start, renew or finish a lease. Return your changes and evidence to the dispatcher, who checks scope and gates at finish.
- Binding: INTENT {id}@r{revision} {digest}.
- Skills: none were selected (see ## Skills below).
- Return: a short summary, every command you ran with its result, and the INTENT and AC lines the intent rules below describe.

{skills}
{section}
## Round instructions
{instructions}

{verify}

{INTENT_FOOTER}");
    let marker = INTENT_FOOTER.lines().next()?;
    (text.lines().filter(|line| *line == marker).count() == 1 && text.len() <= 524288)
        .then_some(text)
}

fn brief_skills(selection: &Selection) -> String {
    let mut text = skills_intro(&selection.kind, &selection.risk, &selection.file_kinds);
    if !selection.unavailable.is_empty() {
        text.push_str("\nWanted but not used:\n");
        for item in &selection.unavailable {
            let _ = writeln!(text, "- `{}`: {}", item.skill, item.reason);
        }
    }
    for (title, items) in [
        ("Warnings", &selection.warnings),
        ("Notes", &selection.notes),
    ] {
        if !items.is_empty() {
            let _ = writeln!(text, "\n{title}:");
            for item in items {
                let _ = writeln!(text, "- {item}");
            }
        }
    }
    text
}

fn skills_intro(kind: &str, risk: &str, file_kinds: &[String]) -> String {
    let kinds = if file_kinds.is_empty() {
        String::new()
    } else {
        format!(", file kinds {}", file_kinds.join(", "))
    };
    format!(
        "## Skills\n\nSelected by rules for kind `{kind}`, stage `review` and risk `{risk}`{kinds}, from the skills installed on this machine. Other installed skills stay available when the work calls for them.\n\nSkill order: rerank={RERANK}\n\nNo installed skill was selected for this task.\n"
    )
}
