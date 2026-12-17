use std::fs;
use std::io::{self, Write};
use std::path::Path;

use num_bigint::BigInt;
use serde::Serialize;
use serde_json::json;

use super::binding::{lease_gates, lease_in_worktree, state_dir};
use super::guard::{self, Assessment};
use super::ledger::sha256_text;
use super::status::Verdict;
use super::tools::{GateTools, ToolError};
use crate::Coded;
use crate::config::{SourceValue, Value as ConfigValue};
use crate::fsx::{FileLock, LockOptions, read_regular_optional, write_atomic};
use crate::lease_document::{
    LeaseStatusSnapshotError, source_decode_reason, with_lease_status_entries,
};
use crate::paths::{Env, PathsErrorKind, ProjectKind, locate_project};

pub enum Decision {
    Message(String),
    Block(String),
    Handoff(String),
}

pub fn error_message(error: impl std::fmt::Display) -> Decision {
    Decision::Message(format!(
        "oah: the Stop hook could not check the gates ({error}); not blocking. Run oah gates status to see why."
    ))
}

pub fn decide(
    env: &Env,
    cwd: &Path,
    session: Option<&str>,
    payload: &[u8],
    configured: impl FnOnce(&Path) -> bool,
    handoff_json: impl FnOnce(&str) -> Option<String>,
) -> Option<Decision> {
    check(env, cwd, session, payload, configured, handoff_json)
        .unwrap_or_else(|error| Some(error_message(error)))
}

type CheckResult<T> = Result<T, String>;

struct Lease {
    task: String,
    agent: String,
    gates: Vec<String>,
}

fn check(
    env: &Env,
    cwd: &Path,
    session: Option<&str>,
    payload: &[u8],
    configured: impl FnOnce(&Path) -> bool,
    handoff_json: impl FnOnce(&str) -> Option<String>,
) -> CheckResult<Option<Decision>> {
    let project = match locate_project(env, cwd) {
        Ok(project) if matches!(project.kind, ProjectKind::Git { .. }) => project,
        Ok(_) => return Ok(None),
        Err(error)
            if matches!(
                error.kind(),
                PathsErrorKind::ProjectMissing | PathsErrorKind::GitProbeFailed
            ) =>
        {
            return Ok(None);
        }
        Err(error)
            if error.kind() == PathsErrorKind::GitMissing
                && error.message().starts_with("git was not found on PATH") =>
        {
            return Err("GitMissing: OAH_GIT_MISSING: git was not found on PATH".into());
        }
        Err(error) => return Err(format!("GitError: {error}")),
    };
    let root = &project.root;
    let state = state_dir(&project);
    let settings = super::settings(root).map_err(|error| {
        error.source_exception().map_or_else(
            || format!("ConfigError: {error}"),
            |exception| format!("{exception}: {}", error.message()),
        )
    })?;
    let setting = |name| match settings.get(name) {
        Some(SourceValue::Value(leaf)) => leaf.value(),
        _ => unreachable!("gates section checked the setting type"),
    };
    let agents: Vec<_> = setting("stop_agents")
        .as_array()
        .expect("stop_agents is an array")
        .iter()
        .map(ConfigValue::as_str)
        .collect::<Option<_>>()
        .ok_or_else(|| format!(
            "ConfigError: OAH_CONFIG_INVALID: {}: gates.stop_agents must be an array of agent names (strings); quote every entry or remove the key to use the default",
            project.config_file().display(),
        ))?;
    let max_blocks = setting("stop_max_blocks");
    let max_blocks = match max_blocks {
        ConfigValue::Integer(count) => (*count).into(),
        ConfigValue::WideInteger(count) => count.get().clone(),
        _ => unreachable!("stop_max_blocks is an integer"),
    };

    let leases = with_lease_status_entries(
        state,
        || chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
        |_, entries| {
            let mut leases = Vec::new();
            for entry in entries.iter().filter(|entry| !entry.stale) {
                if !lease_in_worktree(root, entry).map_err(|error| error.to_string())? {
                    continue;
                }
                let task = String::from_utf8_lossy(&entry.record.task).into_owned();
                let agent = serde_json::from_str(entry.core_field("agent").unwrap_or("null"))
                    .map_err(|error| error.to_string())?;
                let gates = lease_gates(entry).map_err(|error| error.to_string())?;
                leases.push(Lease { task, agent, gates });
            }
            Ok::<_, String>(leases)
        },
    )
    .map_err(|error| match error {
        LeaseStatusSnapshotError::Storage(error) => format!(
            "{}: {}",
            state_exception(error.code()).unwrap_or("StateCorrupt"),
            error.status_diagnostic(env.non_empty("OAH_STATE_DIR").map(Path::new))
        ),
        LeaseStatusSnapshotError::Comparison(error) => format!("TypeError: {error}"),
    })??;

    let (governing, skipped): (Vec<_>, Vec<_>) = leases
        .into_iter()
        .partition(|lease| agents.is_empty() || agents.contains(&lease.agent.as_str()));
    if governing.is_empty() {
        if !configured(root)
            && let Some(decision) = hand_over(env, root, payload, handoff_json)?
        {
            return Ok(Some(decision));
        }
        if skipped.is_empty() {
            return Ok(None);
        }
        let held: Vec<_> = skipped
            .iter()
            .map(|lease| format!("task {} held by {}", lease.task, lease.agent))
            .collect();
        return Ok(Some(Decision::Message(format!(
            "oah: not checking the gates of {}: [gates] stop_agents does not name that agent; oah finish still checks them.",
            shown(&held),
        ))));
    }

    let mut problems = Vec::new();
    let mut handoffs = Vec::new();
    let mut notes = Vec::new();
    let mut progress = Vec::new();
    for Lease { task, gates, .. } in governing {
        let found = match guard::assess(env, &project, &task, &gates) {
            Ok(found) if found.ledgers.is_empty() => continue,
            Ok(found) => found,
            Err(error) if unlazy_error(&error) => return Err(format!("UnlazyError: {error}")),
            Err(error) => {
                if let Some(exception) = state_exception(error.code) {
                    return Err(format!("{exception}: {error}"));
                }
                problems.push(format!("task {task}: {error}"));
                progress.push(format!("{task}:refused"));
                continue;
            }
        };
        progress.push(assessment_progress(&task, &found));
        let open: Vec<_> = found
            .invalid
            .into_iter()
            .map(|item| format!("invalid {item}"))
            .chain(found.unmet)
            .chain(found.stale.into_iter().filter(|_| found.verified))
            .collect();
        if !open.is_empty() {
            problems.push(format!(
                "task {task}: {} need work. Run oah gates check {task} (inspect the CHECK commands; add --approve to run them)",
                shown(&open),
            ));
        } else if !found.verified {
            notes.push(format!(
                "task {task} is met on structural only grounds ({})",
                found.reason
            ));
        }
        handoffs.extend(
            found
                .handoff
                .into_iter()
                .map(|gate| format!("{task}:{gate}")),
        );
    }
    let handoff = if handoffs.is_empty() {
        String::new()
    } else {
        format!(
            " HANDOFF REQUIRED: abandoned gates {}; name them in your report.",
            shown(&handoffs)
        )
    };
    if problems.is_empty() {
        blocks(state, session, None)?;
        return Ok(if !notes.is_empty() {
            Some(Decision::Message(format!(
                "oah: {}.{handoff}",
                notes.join("; ")
            )))
        } else if !handoff.is_empty() {
            Some(Decision::Message(format!("oah:{handoff}")))
        } else {
            None
        });
    }

    progress.sort_unstable();
    let fingerprint = sha256_text(&progress.join("\n"));
    let count = blocks(state, session, Some(&fingerprint))?;
    let problems = problems.join(" | ");
    Ok(Some(if count > max_blocks {
        Decision::Message(format!(
            "oah: releasing after {max_blocks} blocks without progress; still open: {problems}.{handoff}"
        ))
    } else {
        Decision::Block(format!(
            "oah: the leased work is not done. {problems}. If a gate is genuinely impossible, write ABANDON: <id> <reason> in its ledger.{handoff}"
        ))
    }))
}

fn unlazy_error(error: &ToolError) -> bool {
    error.code.starts_with("OAH_UNLAZY_") || error.code.starts_with("OAH_NODE_")
}

fn state_exception(code: &str) -> Option<&'static str> {
    match code {
        "OAH_STATE_CORRUPT" => Some("StateCorrupt"),
        "OAH_STATE_IO" => Some("StorageError"),
        "OAH_STATE_PENDING" => Some("PendingTransaction"),
        _ => None,
    }
}

fn hand_over(
    env: &Env,
    root: &Path,
    payload: &[u8],
    handoff_json: impl FnOnce(&str) -> Option<String>,
) -> CheckResult<Option<Decision>> {
    match GateTools::find(root, env) {
        Ok(GateTools::Available(unlazy)) => {
            let output = unlazy
                .stop(env, root, payload)
                .map_err(|error| format!("UnlazyError: {error}"))?;
            Ok(handoff_json(&output.stdout).map(Decision::Handoff))
        }
        Ok(GateTools::Unavailable(_)) => Ok(None),
        Err(error) => Ok(Some(Decision::Message(format!(
            "oah: not running unlazy's Stop hook: {error}"
        )))),
    }
}

fn shown(items: &[String]) -> String {
    let mut text = items[..items.len().min(6)].join(", ");
    if items.len() > 6 {
        text.push_str(&format!(" and {} more", items.len() - 6));
    }
    text
}

fn assessment_progress(task: &str, found: &Assessment) -> String {
    let mut ledgers: Vec<_> = found.ledgers.iter().collect();
    ledgers.sort_unstable_by_key(|entry| &entry.key);
    let states: Vec<_> = ledgers
        .iter()
        .map(|entry| {
            (
                &entry.key,
                entry
                    .status
                    .states
                    .iter()
                    .map(|(id, state)| (id, state.as_str()))
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    let fresh: Vec<_> = ledgers
        .iter()
        .filter(|entry| found.verified && entry.status.verdict != Verdict::Invalid)
        .map(|entry| {
            let mut states: Vec<_> = entry
                .freshness
                .iter()
                .map(|(id, state)| (id, state.as_str()))
                .collect();
            states.sort_unstable();
            (&entry.key, states)
        })
        .collect();

    // Match the released progress hash so upgrading preserves an in-flight session's block count.
    struct SpacedArrays;
    impl serde_json::ser::Formatter for SpacedArrays {
        fn begin_array_value<W: ?Sized + Write>(
            &mut self,
            writer: &mut W,
            first: bool,
        ) -> io::Result<()> {
            if first {
                Ok(())
            } else {
                writer.write_all(b", ")
            }
        }
    }
    let mut json = Vec::new();
    (task, states, fresh, &found.invalid)
        .serialize(&mut serde_json::Serializer::with_formatter(
            &mut json,
            SpacedArrays,
        ))
        .expect("assessment serializes");
    use std::fmt::Write as _;
    let mut ascii = String::new();
    for unit in String::from_utf8(json)
        .expect("JSON is UTF-8")
        .encode_utf16()
    {
        if unit < 127 {
            ascii.push(char::from(unit as u8));
        } else {
            write!(ascii, "\\u{unit:04x}").expect("write to string");
        }
    }
    ascii
}

fn blocks(state: &Path, session: Option<&str>, progress: Option<&str>) -> CheckResult<BigInt> {
    let session =
        session.ok_or_else(|| "UnicodeEncodeError: session ID is not UTF-8".to_owned())?;
    let dir = state.join("hooks");
    let session_hash = sha256_text(session);
    let path = dir.join(format!("stop-{}.json", &session_hash[..24]));
    let io_error = |error: io::Error| format!("OSError: {error}");
    if progress.is_some() {
        fs::create_dir_all(&dir).map_err(io_error)?;
    } else if matches!(path.symlink_metadata(), Err(error) if error.kind() == io::ErrorKind::NotFound)
    {
        return Ok(0.into());
    }
    let lock = FileLock::acquire(&path, LockOptions::default())
        .map_err(|error| format!("StorageError: {error}"))?;
    let Some(progress) = progress else {
        match fs::remove_file(&path) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(io_error(error)),
        }
        return Ok(0.into());
    };
    let mut blocks = BigInt::from(1);
    if let Some((raw, _)) =
        read_regular_optional(&path).map_err(|error| format!("StorageError: {error}"))?
    {
        use serde_json::value::RawValue;
        let record: Option<std::collections::BTreeMap<String, &RawValue>> = serde_json::from_slice::<&RawValue>(&raw)
            .map(|data| serde_json::from_str(data.get()).ok())
            .map_err(|error| {
                let detail = match std::str::from_utf8(&raw) {
                    Ok(text) => source_decode_reason(text).unwrap_or_else(|| error.to_string()),
                    Err(error) => crate::error::python_utf8_error(&raw, error),
                };
                format!("StateCorrupt: OAH_STATE_CORRUPT: {} is not valid UTF-8 JSON ({detail}). oah never resets it; repair or remove the file by hand.", path.display())
            })?;
        if let Some(record) = record
            && record
                .get("progress")
                .and_then(|value| serde_json::from_str::<String>(value.get()).ok())
                .as_deref()
                == Some(progress)
            && let Some(count) = record.get("blocks")
        {
            let previous: BigInt = match count.get() {
                "true" => 1.into(),
                "false" => 0.into(),
                number => number
                    .parse()
                    .map_err(|_| "TypeError: invalid Stop block count".to_owned())?,
            };
            blocks += previous;
        }
    }
    let text = format!(
        "{{\n  \"blocks\": {blocks},\n  \"progress\": {}\n}}\n",
        json!(progress)
    );
    write_atomic(&path, text.as_bytes()).map_err(|error| format!("StorageError: {error}"))?;
    lock.release()
        .map_err(|error| format!("StorageError: {error}"))?;
    Ok(blocks)
}
