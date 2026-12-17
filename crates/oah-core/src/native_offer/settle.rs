mod storage;

use std::ffi::OsStr;
use std::io;
use std::path::Path;

use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};

use super::admission::QualificationFailure;
use super::{Request, admission, local_project, protocol};
use crate::Coded;
use crate::config::SourceValue;
use crate::fsx::{LockOptions, links};
use crate::lease_document::StateLock;
use crate::paths::Env;
use crate::saved_runs::find_run;
use crate::skills::selection;
use crate::skills::task_selection::{context, has_matching_selection};
use crate::worker_tier::Tier;
use storage::{FILE_LIMIT, RunDirectory, object, read};

const OFFER: &str = "native-offer.json";
const SETTLEMENT: &str = "native-settlement.json";
const RECEIVING: &str = "skills-receiving.json";
const RESULT_LIMIT: u64 = 65_536;
const SOURCES: [&str; 3] = ["result.json", "prompt.md", "skills.json"];
const MANAGED: [&str; 3] = ["capabilities.json", "design.json", "skills-reads.jsonl"];

pub struct SettlementRequest<'a> {
    pub run: &'a str,
    pub offer_digest: &'a str,
    pub child: &'a str,
    pub outcome: &'a str,
    pub result: &'a Path,
    pub canary: Option<&'a str>,
}

pub struct Settlement {
    pub existing: bool,
    pub settlement: Value,
    pub receiving: Value,
    pub offer: Value,
}

pub fn settle(env: &Env, request: &SettlementRequest<'_>) -> Option<Result<Settlement, String>> {
    if env.var("OAH_WORKER") == Some(OsStr::new("1")) {
        return Some(Err("OAH_SKILLS_WORKER_REFUSED: a dispatched worker cannot settle a native offer; the lead settles it after the subagent returns".into()));
    }
    let platform = protocol::platform()?;
    let project = local_project(env)?;
    let state = project.state_dir.parent()?;
    let run = find_run(state, request.run).ok()?;
    let raw = read(&run.path().join(OFFER), FILE_LIMIT).ok()??;
    let offer = object(&raw)?;
    let tier = ordinary_tier(&offer)?;
    if has_saved_compatibility_profile(run.path(), &offer) {
        return None;
    }
    let basis = Request {
        task: run.task(),
        tier,
        message: "",
        packet: None,
    };
    let qualify_authority =
        |now| admission::qualify_authority(env, &project, state, &basis, platform, now);
    let before_lock = match qualify_authority(Utc::now()) {
        Ok((authority, _)) => authority,
        Err(QualificationFailure::Unsupported) => return None,
        Err(QualificationFailure::InvalidAuthority) => {
            return Some(Err(stale(
                "the task no longer has a current local lease and packet",
            )));
        }
    };
    let operation = || -> Result<Option<Settlement>, String> {
        let lock_name = OsStr::new(".lock");
        let lock = StateLock::acquire_existing(state, lock_name, LockOptions::default())
            .map_err(|error| format!("{}: {}", error.code(), error.message()))?;
        let directory = RunDirectory::open(state, run.path()).map_err(state_error)?;
        let verify_run = || {
            lock.verify_named(state, lock_name)?;
            directory.verify()?;
            let live = find_run(state, request.run).map_err(io::Error::other)?;
            require_same(live.path() == run.path())
        };
        verify_run().map_err(state_error)?;
        let raw = read(&directory.file(OFFER), FILE_LIMIT)
            .map_err(state_error)?
            .ok_or_else(|| stale("the saved offer disappeared while acquiring the lock"))?;
        let live_offer = object(&raw).ok_or_else(|| stale("the saved offer is invalid"))?;
        if live_offer["id"] != offer["id"] {
            return Err(stale("the saved offer changed while acquiring the lock"));
        }
        let offer = live_offer;
        let sources = SOURCES.map(|name| read(&directory.file(name), FILE_LIMIT));
        let [result, prompt, skills] = sources.map(|source| {
            source
                .map_err(state_error)?
                .ok_or_else(|| stale("the saved native run is incomplete"))
        });
        let (result, prompt, skills) = (result?, prompt?, skills?);
        let now = Utc::now();
        let expires = check_offer(&offer, &basis, request.run, &result, &prompt, now)?;
        let (checked, config) = qualify_authority(now)
            .ok()
            .filter(|(current, _)| *current == before_lock)
            .ok_or_else(|| stale("the current lease or packet changed while acquiring the lock"))?;
        let digest = offer["message"]["sha256"]
            .as_str()
            .expect("validated message hash");
        let offered_generation = offer["task"]["lease"]["generation"]
            .as_u64()
            .filter(|offered| {
                checked.identity["lease"]["generation"]
                    .as_u64()
                    .is_some_and(|current| *offered <= current)
            })
            .ok_or_else(|| stale("the saved offer has an invalid lease generation"))?;
        let mut offered_task = checked.identity.clone();
        offered_task["lease"]["generation"] = offered_generation.into();
        if protocol::identities(&offered_task, &checked.target, digest)
            .as_object()
            .is_none_or(|identity| identity.iter().any(|(key, value)| offer[key] != *value))
        {
            return Err(stale(
                "the task, lease, packet, target, or preparation changed",
            ));
        }
        let settings = selection::settings_for(&config)
            .map_err(|_| stale("the saved offer's skill settings could not be verified"))?;
        let mode = match settings.get("mode") {
            Some(SourceValue::Value(leaf)) if leaf.value().as_str() == Some("attach") => "attach",
            _ => "reference",
        };
        if !object(&skills)
            .is_some_and(|record| protocol::verify_saved_skills(&record, &prompt, &checked, mode))
        {
            return Err(stale("the saved skills do not match the offered brief"));
        }
        let Ok(policy) = context::discovery_policy(&settings) else {
            return Ok(None);
        };
        let packet_digest = protocol::sha(checked.packet_text.as_bytes());
        let intent_digest = offered_task["intent"]["digest"]
            .as_str()
            .expect("checked intent");
        let lease_id = offered_task["lease"]["id"].as_str().expect("checked lease");
        let ordinary = || {
            matches!(
                has_matching_selection(state, &packet_digest, intent_digest, &policy, lease_id),
                Ok(false)
            )
        };
        if !ordinary() {
            return Ok(None);
        }
        let guard = || {
            verify_run()?;
            let now = Utc::now();
            require_same(
                now < expires
                    && qualify_authority(now).is_ok_and(|(live, _)| live == checked)
                    && ordinary(),
            )?;
            require_same(!has_managed_files(run.path())?)?;
            for (name, bytes) in SOURCES
                .into_iter()
                .zip([&result, &prompt, &skills])
                .chain([(OFFER, &raw)])
            {
                require_same(read(&directory.file(name), FILE_LIMIT)?.as_ref() == Some(bytes))?;
            }
            verify_run()
        };
        guard().map_err(state_error)?;
        let reply = claim(&offer, digest, request)?;
        record(&directory, offer, &raw, reply, now, guard).map(Some)
    };
    operation().transpose()
}

fn ordinary_tier(offer: &Value) -> Option<Tier> {
    if offer["version"].as_u64() != Some(1)
        || offer["target"]["engine"] != "codex"
        || offer["target"]["route"] != "native"
        || offer["task"]["dispatch_stage"] != "review"
        || offer.get("design") != Some(&Value::Null)
        || offer.get("bundle_id") != Some(&Value::Null)
    {
        return None;
    }
    match offer["target"]["profile_id"].as_str()? {
        "oah-low" => Some(Tier::Low),
        "oah-medium" => Some(Tier::Medium),
        "oah-high" => Some(Tier::High),
        "oah-max" => Some(Tier::Max),
        _ => None,
    }
}

fn has_managed_files(run: &Path) -> io::Result<bool> {
    for name in MANAGED {
        if links::inspect(&run.join(name)).map_err(io::Error::other)? != links::Entry::Missing {
            return Ok(true);
        }
    }
    Ok(false)
}

fn has_saved_compatibility_profile(run: &Path, offer: &Value) -> bool {
    let Some(skills) = read(&run.join("skills.json"), FILE_LIMIT)
        .ok()
        .flatten()
        .and_then(|raw| object(&raw))
    else {
        return false;
    };
    let prepared = &skills["prepared_e"];
    if offer["budget_profile"] != protocol::budget_profile()
        && prepared["digest"].is_string()
        && prepared["profile"].is_object()
        && offer["budget_profile"] == protocol::digest(&prepared["profile"])
    {
        return true;
    }
    let Some(ids) = skills["skills"]
        .as_array()
        .filter(|items| !items.is_empty())
        .and_then(|items| {
            items
                .iter()
                .map(|item| item["id"].as_str())
                .collect::<Option<Vec<_>>>()
        })
    else {
        return false;
    };
    read(&run.join("prompt.md"), FILE_LIMIT)
        .ok()
        .flatten()
        .is_some_and(|prompt| {
            offer["message"] == json!({"bytes": prompt.len(), "sha256": protocol::sha(&prompt)})
                && std::str::from_utf8(&prompt).ok().and_then(|prompt| {
                    prompt
                        .lines()
                        .take_while(|line| *line != "## Skills")
                        .find(|line| line.starts_with("- Skills: "))
                }) == Some(&format!(
                    "- Skills: {} (reasons in ## Skills below)",
                    ids.join(", ")
                ))
        })
}

fn check_offer(
    offer: &Value,
    basis: &Request<'_>,
    run: &str,
    result: &[u8],
    prompt: &[u8],
    now: DateTime<Utc>,
) -> Result<DateTime<Utc>, String> {
    let result = object(result).ok_or_else(|| stale("the saved run record is invalid"))?;
    if result["run_id"] != run
        || result["task"] != basis.task
        || result["engine"] != "codex"
        || result["stage"] != "review"
        || result["status"] != "prepared"
        || result["read_only"] != true
        || result["override_stage"] != false
        || result["tier"] != basis.tier.as_str()
        || result["launcher"] != json!({"name": "native", "offer": OFFER})
    {
        return Err(stale(
            "the run is no longer the prepared local review for this offer",
        ));
    }
    let mut stated = offer.clone();
    let fields = stated.as_object_mut().expect("saved offer object");
    for key in ["id", "state", "settlement"] {
        fields.remove(key);
    }
    let expiry = timestamp(&offer["expires_at"]);
    let created = timestamp(&offer["created_at"]);
    let state_matches = match offer["state"].as_str() {
        Some("offered") => offer.get("settlement") == Some(&Value::Null),
        Some("settled-succeeded" | "settled-failed") => offer["settlement"].is_string(),
        _ => false,
    };
    if fields.len() != 15
        || offer["id"] != protocol::digest(&stated)
        || offer["run"] != run
        || offer["version"].as_u64() != Some(1)
        || offer["authority"] != "none"
        || offer["counted"] != false
        || !state_matches
        || created.is_none_or(|at| at > now || at.checked_add_signed(Duration::hours(24)) != expiry)
        || timestamp(&result["created_at"])
            .zip(created)
            .is_none_or(|(result, offer)| result.timestamp() != offer.timestamp())
        || prompt.len() > 524_288
        || std::str::from_utf8(prompt).is_err()
        || offer["message"] != json!({"bytes": prompt.len(), "sha256": protocol::sha(prompt)})
        || offer["canary_sha256"] != protocol::sha(protocol::canary(run).as_bytes())
    {
        return Err(stale(
            "the saved offer or its brief no longer matches the run",
        ));
    }
    expiry
        .filter(|at| now < *at)
        .ok_or_else(|| stale("the offer expired"))
}

fn timestamp(value: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value.as_str()?)
        .ok()
        .map(|at| at.to_utc())
}

fn claim(offer: &Value, digest: &str, request: &SettlementRequest<'_>) -> Result<Value, String> {
    if request.offer_digest != digest {
        return Err(conflict("pass the message digest the offer printed"));
    }
    if request.child.trim().is_empty() || !matches!(request.outcome, "succeeded" | "failed") {
        return Err(conflict(
            "a host child ID and a succeeded or failed outcome are required",
        ));
    }
    let bytes = request
        .result
        .canonicalize()
        .and_then(|path| read(&path, RESULT_LIMIT))
        .and_then(|bytes| bytes.ok_or_else(|| io::ErrorKind::NotFound.into()))
        .map_err(state_error)?;
    if bytes.len() as u64 > RESULT_LIMIT {
        return Err(
            "OAH_NATIVE_RESULT_INVALID(too-large): the result file is over 65536 bytes".into(),
        );
    }
    let text = std::str::from_utf8(&bytes).map_err(
        |_| "OAH_NATIVE_RESULT_INVALID(not-utf8): the result file is not valid UTF-8 text",
    )?;
    if text.split('\n').any(|line| {
        line.trim_start_matches(|ch: char| ch.is_whitespace() || matches!(ch, '\u{1c}'..='\u{1f}'))
            .as_bytes()
            .get(..8)
            .is_some_and(|start| start.eq_ignore_ascii_case(b"<!-- oah"))
    }) {
        return Err(
            "OAH_NATIVE_RESULT_INVALID(marker): the result file has a line starting with <!-- oah"
                .into(),
        );
    }
    let canary = match request.canary {
        None => "absent",
        Some(value) if offer["canary_sha256"] == protocol::sha(value.as_bytes()) => "match",
        Some(_) => "mismatch",
    };
    Ok(json!({
        "version": 1, "offer_id": offer["id"], "offer_digest": digest,
        "host_child_id_digest": protocol::sha(request.child.as_bytes()),
        "task_fingerprint": protocol::digest(&offer["task"]), "bundle_id": null,
        "result": {"bytes": bytes.len(), "sha256": protocol::sha(&bytes)}, "outcome": request.outcome,
        "delivery": "parent-attested", "canary": canary, "attestation": "cooperative", "counted": false,
    }))
}

fn record(
    directory: &RunDirectory,
    mut offer: Value,
    raw_offer: &[u8],
    claim: Value,
    now: DateTime<Utc>,
    guard: impl Fn() -> io::Result<()>,
) -> Result<Settlement, String> {
    let read = |name| read(&directory.file(name), FILE_LIMIT).map_err(state_error);
    let stored_settlement = read(SETTLEMENT)?;
    let stored_receiving = read(RECEIVING)?;
    let receiving_at = |at: &str| {
        with_id(json!({
            "version": 1, "run": offer["run"], "bundle_id": null,
            "target_digest": protocol::digest(&offer["target"]), "session_id_digest": null,
            "delivery": "parent-attested", "items": [], "reference_delivery": "not-needed",
            "capability_receiving_ref": null, "at": at,
        }))
    };
    let claimed_at = |receiving: &Value, at: &str| {
        let mut settlement = claim.clone();
        settlement["at"] = at.into();
        settlement["receiving_ref"] = receiving["id"].clone();
        with_id(settlement)
    };
    let verify = |name, expected: Option<&[u8]>| {
        let live = storage::read(&directory.file(name), FILE_LIMIT)?;
        require_same(live.as_deref() == expected)
    };
    let existing = stored_settlement.is_some();
    let (settlement, receiving) = if let Some(raw) = &stored_settlement {
        let saved = object(raw).ok_or_else(|| stale("the first settlement receipt is invalid"))?;
        let receiving = stored_receiving
            .as_deref()
            .and_then(object)
            .ok_or_else(|| stale("the first receiving receipt is missing or invalid"))?;
        let at = saved["at"]
            .as_str()
            .filter(|_| timestamp(&saved["at"]).is_some())
            .ok_or_else(|| stale("the first settlement timestamp is invalid"))?;
        if receiving != receiving_at(at) || saved["receiving_ref"] != receiving["id"] {
            return Err(stale(
                "the first receiving receipt no longer matches its settlement",
            ));
        }
        let expected = claimed_at(&receiving, at);
        if saved != expected {
            return Err(conflict("the first receipt differs from this claim"));
        }
        (saved, receiving)
    } else {
        if offer["state"] != "offered" {
            return Err(stale("the settled offer is missing its first receipt"));
        }
        let at = protocol::seconds(now);
        let receiving = receiving_at(&at);
        let settlement = claimed_at(&receiving, &at);
        directory
            .write(RECEIVING, &receiving, stored_receiving.as_deref(), || {
                guard()?;
                verify(SETTLEMENT, None)?;
                verify(RECEIVING, stored_receiving.as_deref())
            })
            .map_err(state_error)?;
        directory
            .write(SETTLEMENT, &settlement, None, || {
                guard()?;
                verify(
                    RECEIVING,
                    Some(crate::review::json::pretty_bytes(&receiving, 2).as_bytes()),
                )
            })
            .map_err(state_error)?;
        (settlement, receiving)
    };
    let state = format!(
        "settled-{}",
        claim["outcome"].as_str().expect("validated outcome")
    );
    let verify_receipts = || {
        guard()?;
        for (name, receipt) in [(RECEIVING, &receiving), (SETTLEMENT, &settlement)] {
            let live = storage::read(&directory.file(name), FILE_LIMIT)?;
            require_same(live.as_deref().and_then(object).as_ref() == Some(receipt))?;
        }
        Ok(())
    };
    if offer["state"] == "offered" {
        offer["state"] = state.into();
        offer["settlement"] = settlement["id"].clone();
        directory
            .write(OFFER, &offer, Some(raw_offer), verify_receipts)
            .map_err(state_error)?;
    } else if offer["state"] != state || offer["settlement"] != settlement["id"] {
        return Err(stale("the offer points to another settlement"));
    } else {
        verify_receipts().map_err(state_error)?;
    }
    Ok(Settlement {
        existing,
        settlement,
        receiving,
        offer,
    })
}

fn with_id(mut record: Value) -> Value {
    record["id"] = protocol::digest(&record).into();
    record
}

fn require_same(same: bool) -> io::Result<()> {
    same.then_some(())
        .ok_or_else(|| io::ErrorKind::WouldBlock.into())
}

fn state_error(error: io::Error) -> String {
    if error.kind() == io::ErrorKind::WouldBlock {
        stale("the saved run or current authority changed during settlement")
    } else {
        format!("OAH_STATE_IO: {error}")
    }
}

fn stale(reason: &str) -> String {
    format!("OAH_NATIVE_OFFER_STALE: {reason}; offer again with oah call --launcher native")
}

fn conflict(reason: &str) -> String {
    format!("OAH_NATIVE_SETTLE_CONFLICT: {reason}")
}
