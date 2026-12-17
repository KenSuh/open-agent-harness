use super::{Project, read_record};
use crate::init::{Classification, agent_path, agent_text, classify};
use crate::rules::input::{ExpectedEntry, InspectedEntry, inspect_project_entry};
use crate::stored_models::{SelectionSettings, StoredModels, TIERS, shown};
use serde::Serialize;
use serde_json::Value;
use std::{io, path::Path};

const LIMIT: u64 = 2 * 1024 * 1024;

#[derive(Serialize)]
pub(super) struct AgentNotice {
    code: &'static str,
    file: String,
    pub(super) message: String,
}

pub(super) fn read(
    project: &Project,
    settings: Result<&SelectionSettings, &'static str>,
    store: Result<&StoredModels, &'static str>,
) -> Result<Vec<AgentNotice>, &'static str> {
    let claude = project.root.join(".claude");
    let agents = claude.join("agents");
    let allowed = |path: &Path, kind| {
        inspect_project_entry(path, kind).is_ok_and(|entry| entry == InspectedEntry::Allowed)
    };
    if ![&claude, &agents]
        .into_iter()
        .all(|dir| allowed(dir, ExpectedEntry::Directory))
    {
        return Ok(Vec::new());
    }
    let files: Vec<_> = TIERS
        .into_iter()
        .filter_map(|tier| {
            let file = agent_path(tier);
            allowed(&project.root.join(&file), ExpectedEntry::RegularFile).then_some((tier, file))
        })
        .collect();
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let settings = settings?;
    let pairs = store?.claude_agent_pairs(settings);
    let hooked = session_hook_installed(&claude)?;
    let step = "delete it and run `oah init --with-agents` to have oah write it again";
    let mut notices = Vec::new();
    for (tier, file) in files {
        let (model, effort) = &pairs[tier as usize];
        let old = read_record(&project.root.join(&file), LIMIT)
            .map_err(io_error)?
            .ok_or("FileNotFoundError")?;
        match classify(tier, &old, &agent_text(tier, model, effort)) {
            Classification::Current => {}
            Classification::Stale { .. } if hooked => {}
            Classification::Stale {
                model: old,
                effort: old_effort,
                ..
            } => {
                let code = "OAH_AGENT_FILE_STALE";
                let message = format!(
                    "{code}: {file} names {} at effort {}, but oah now chooses {} at effort {}, and no session-start hook will update it. Install it with `oah hooks install session-start`, or {step}",
                    shown(&old),
                    shown(&old_effort),
                    shown(model),
                    shown(effort)
                );
                notices.push(AgentNotice {
                    code,
                    file,
                    message,
                });
            }
            Classification::Edited => {
                let code = "OAH_AGENT_FILE_EDITED";
                let message = format!(
                    "{code}: {file} was edited, so it is left alone and oah no longer keeps its model current. To hand it back to oah, {step}"
                );
                notices.push(AgentNotice {
                    code,
                    file,
                    message,
                });
            }
        }
    }
    Ok(notices)
}

fn io_error(error: io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::NotFound => "FileNotFoundError",
        io::ErrorKind::PermissionDenied => "PermissionError",
        io::ErrorKind::IsADirectory => "IsADirectoryError",
        _ => "OSError",
    }
}

fn session_hook_installed(claude: &Path) -> Result<bool, &'static str> {
    for file in ["settings.local.json", "settings.json"] {
        let Some(raw) = read_record(&claude.join(file), LIMIT).map_err(io_error)? else {
            continue;
        };
        let Ok(data) = serde_json::from_slice::<Value>(&raw) else {
            continue;
        };
        let Some(hooks) = data["hooks"].as_object() else {
            continue;
        };
        if !hooks.values().all(|groups| {
            groups
                .as_array()
                .is_some_and(|groups| groups.iter().all(Value::is_object))
        }) {
            continue;
        }
        if hooks
            .get("SessionStart")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .flat_map(|group| group["hooks"].as_array().into_iter().flatten())
            .any(|hook| hook["type"] == "command" && hook["command"] == "oah hook session-start")
        {
            return Ok(true);
        }
    }
    Ok(false)
}
