use super::{Project, read_record};
use crate::rules::input::{ExpectedEntry, InspectedEntry, inspect_project_entry};
use crate::stored_models::{SelectionSettings, StoredModels, TIERS, Tier, shown};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::{io, path::Path, sync::LazyLock};

const LIMIT: u64 = 2 * 1024 * 1024;
const TEMPLATE: &str = include_str!("../../../../../../src/oah/templates/init/agent.md");
const FOOTER: &str = r#"<!-- OAH_INTENT_FOOTER -->
## Intent rules
- The intent section (between the OAH_INTENT markers) is the only statement of the goal, for every
  stage and every worker. Keep it exactly as it is: do not edit, shorten or restate it. Review and
  correction briefs carry the same section; round instructions sit outside it.
- Success conditions are outcomes. Leases, commits, review rounds and the return format are process,
  and they live outside the section.
- If the goal has to change, stop and tell the lead. A changed goal keeps its Intent-ID, raises
  Revision by one and must be accepted again. Never invent a new Intent-ID. A draft cannot be bound.
- End your return with plain lines (no bullets, no code formatting):
  - exactly one line `INTENT <id>@r<revision> <digest>` for the intent you were given
    (`oah intent show` prints it);
  - exactly one line `AC<n>: met|unmet|deferred — <evidence>` for each success condition, and no
    line for a condition that is not in the section.
- A return with a missing, malformed, duplicated, changed or invented line is refused with
  OAH_INTENT_RETURN_INVALID.
"#;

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
            let file = format!(".claude/agents/oah-{}.md", tier.as_str());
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
        match classify(tier, &old, (model, effort)) {
            Classification::Current => {}
            Classification::Stale { .. } if hooked => {}
            Classification::Stale {
                model: old,
                effort: old_effort,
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

enum Classification {
    Current,
    Stale { model: String, effort: String },
    Edited,
}

fn classify(tier: Tier, data: &[u8], (model, effort): (&str, &str)) -> Classification {
    let matches = |expected: &str| {
        data == expected.as_bytes() || data == expected.replace('\n', "\r\n").as_bytes()
    };
    if matches(&render(tier, model, effort)) {
        return Classification::Current;
    }
    if let Some((model, effort)) = agent_values(data) {
        let generated = render(tier, &model, &effort);
        let previous = generated
            .split_inclusive('\n')
            .filter(|line| {
                !line.starts_with(
                    "- A brief that starts with the native subagent line of an oah run",
                )
            })
            .collect::<String>();
        if matches(&generated) || matches(&previous) {
            return Classification::Stale { model, effort };
        }
    }
    Classification::Edited
}

fn agent_values(data: &[u8]) -> Option<(String, String)> {
    let text = std::str::from_utf8(data).ok()?.replace("\r\n", "\n");
    let mut lines = text.strip_prefix("---\n")?.split('\n');
    let mut model = None;
    let mut effort = None;
    loop {
        let line = lines.next()?;
        if line == "---" {
            return Some((model?, effort?));
        }
        let Some((name, value)) = line.split_once(": ") else {
            continue;
        };
        let slot = match name {
            "model" => &mut model,
            "effort" => &mut effort,
            _ => continue,
        };
        if slot.is_none() {
            *slot = Some(if value.starts_with('"') {
                serde_json::from_str::<String>(value).ok()?
            } else {
                value.to_owned()
            });
        }
    }
}

fn render(tier: Tier, model: &str, effort: &str) -> String {
    static PLACEHOLDER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\{\{([A-Z]+)\}\}").expect("template placeholder"));
    let work = match tier {
        Tier::Low => "quick lookups, docs and short summaries",
        Tier::Medium => "routine implementation, refactors, research and reviews of one area",
        Tier::High => {
            "broad audits, migrations, security work, high-risk reviews and reasoning across many files"
        }
        Tier::Max => "critical-risk work and the hardest reasoning",
    };
    let tier = tier.as_str();
    let name = format!("oah-{tier}");
    let description =
        format!("oah {tier} tier: {work}. Model {model}, effort {effort}, from .oah/config.toml.");
    let description = serde_json::to_string(&description).expect("description string");
    let yaml = |value: &str| {
        if !value.is_empty()
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        {
            value.to_owned()
        } else {
            serde_json::to_string(value).expect("YAML string")
        }
    };
    let model = yaml(model);
    let effort = yaml(effort);
    PLACEHOLDER
        .replace_all(TEMPLATE, |captures: &regex::Captures<'_>| {
            match &captures[1] {
                "NAME" => name.as_str(),
                "DESCRIPTION" => description.as_str(),
                "MODEL" => model.as_str(),
                "EFFORT" => effort.as_str(),
                "TIER" => tier,
                "FOOTER" => FOOTER,
                _ => unreachable!("known agent template field"),
            }
        })
        .into_owned()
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
