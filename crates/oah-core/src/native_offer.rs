mod admission;
mod protocol;
mod settle;

pub use settle::{Settlement, SettlementRequest, settle};

use std::ffi::OsStr;

use chrono::Utc;
use serde_json::Value;

use crate::Coded;
use crate::fsx::LockOptions;
use crate::lease_document::{StateLock, append_skill_telemetry, lease_expired};
use crate::paths::{Env, Project, ProjectKind, locate_project};
use crate::saved_runs::publish_native_offer;
use crate::worker_tier::Tier;

pub struct Request<'a> {
    pub task: &'a str,
    pub tier: Tier,
    pub message: &'a str,
    pub packet: Option<&'a str>,
}

pub struct Offer {
    pub record: Value,
    pub message: String,
    pub warnings: Vec<String>,
}

/// `None` hands the original invocation to source compatibility before any writes.
pub fn prepare(env: &Env, request: &Request<'_>) -> Option<Result<Offer, String>> {
    let platform = protocol::platform()?;
    if env.var("OAH_WORKER") == Some(OsStr::new("1")) || !crate::intent::valid_id(request.task) {
        return None;
    }
    let project = local_project(env)?;
    let state = project.state_dir.parent()?;
    let now = Utc::now();
    let checked = admission::check(env, &project, state, request, platform, now)?;
    let mut random = [0; 4];
    if getrandom::fill(&mut random).is_err() {
        return Some(Err("OAH_STATE_IO: cannot allocate a run id".into()));
    }
    let run = format!(
        "r{}-{:08x}",
        now.format("%Y%m%dT%H%M%SZ"),
        u32::from_be_bytes(random)
    );
    let (mut offer, result, skills) = protocol::records(request, &checked, &run, now)?;

    let lock_name = OsStr::new(".lock");
    let lock = StateLock::acquire_existing(state, lock_name, LockOptions::default()).ok()?;
    let recheck = || {
        lock.verify_named(state, lock_name)?;
        let live = admission::check(env, &project, state, request, platform, Utc::now());
        let now = Utc::now().to_rfc3339();
        if live.as_ref() != Some(&checked)
            || lease_expired(checked.authority.expires_at.as_bytes(), now.as_bytes()) != Ok(false)
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "OAH_LEASE_CHANGED: native offer admission changed; run oah call again",
            ));
        }
        lock.verify_named(state, lock_name)
    };
    if let Err(error) = recheck() {
        return Some(Err(error.to_string()));
    }
    let files = [
        ("result.json", crate::review::json::pretty_bytes(&result, 2)),
        ("prompt.md", offer.message.clone()),
        ("skills.json", crate::review::json::pretty_bytes(&skills, 2)),
        (
            "native-offer.json",
            crate::review::json::pretty_bytes(&offer.record, 2),
        ),
    ];
    if let Err(error) = publish_native_offer(state, request.task, &run, &files, recheck) {
        return Some(Err(error));
    }
    drop(lock);
    if checked.telemetry {
        let mut record = checked.selection.to_record();
        record["at"] = protocol::seconds(now).into();
        if let Err(error) = append_skill_telemetry(state, &record) {
            offer.warnings.push(format!("OAH_SKILLS_TELEMETRY_FAILED: the local selection log was not updated ({}); selection still worked. Repair or remove {}", error.code(), state.join("skills-telemetry.jsonl").display()));
        }
        crate::app::skill_plugin_meta::record_selection_observations(
            env,
            Some(&project.root),
            &checked.selection,
        );
    }
    Some(Ok(offer))
}

fn local_project(env: &Env) -> Option<Project> {
    let project = locate_project(env, env.cwd()).ok()?;
    let state = project.state_dir.parent()?;
    (matches!(project.kind, ProjectKind::Git { .. }) && state.canonicalize().ok()? == state)
        .then_some(project)
}
