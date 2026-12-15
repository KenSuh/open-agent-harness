mod agent_target;

use super::agent_files::agent_values;
use super::render::preview::preview_text;
use super::{Classification, agent_path, classify, tier_agents};
use crate::Coded;
use crate::config::SourceConfig;
use crate::dto::rfc3339_utc;
use crate::lease_document::{DesignField, LeaseStatusSnapshotError, with_lease_status_entries};
use crate::paths::{Env, ProjectKind, locate_project};
use crate::rules::input::{ExpectedEntry, InspectedEntry, inspect_project_entry};
use crate::stored_models::{SelectionSettings, StoredModels, TIERS, shown};
use std::path::Path;
use std::time::SystemTime;

const UNSAFE: &str = "OAH_SESSION_START_UNSAFE: omitted unsafe session guidance; remove private or control data from the source entry before starting another session.";

pub fn session_start(env: &Env, cwd: &Path) -> Vec<String> {
    let Ok(project) = locate_project(env, cwd) else {
        return Vec::new();
    };
    let ProjectKind::Git { common_dir } = project.kind else {
        return Vec::new();
    };
    let root = &project.root;
    let state = env
        .non_empty("OAH_STATE_DIR")
        .map_or_else(|| common_dir.join("oah"), |path| env.cwd().join(path));
    let config = SourceConfig::load(root);
    let mut guide = vec!["oah: this repository uses open-agent-harness. Its rules are the oah block in AGENTS.md, which CLAUDE.md imports; follow them.".to_owned()];
    guide.extend(lease_lines(&state));
    if let Ok(config) = &config {
        guide.extend(
            crate::wiki::session_log_lines(root, config)
                .into_iter()
                .flatten(),
        );
    }
    guide.push("Before you edit: run `oah status` and `oah preflight`, then take a lease with `oah start --task <task> --agent <you> --scope <paths>`.".to_owned());
    for line in &mut guide {
        if preview_text(line.as_bytes()).is_none() {
            *line = UNSAFE.to_owned();
        }
    }
    refresh_agents(root, &state, config.as_ref().ok(), &mut guide);
    guide
}

fn lease_lines(state: &Path) -> Vec<String> {
    let projected = with_lease_status_entries(
        state,
        || rfc3339_utc(SystemTime::now()),
        |doc, entries| {
            if entries.is_empty() {
                return vec!["Active leases: none.".into()];
            }
            let mut lines = vec![format!("Active leases ({}):", entries.len())];
            let mut designed = false;
            for lease in entries.iter().take(5) {
                let line = (|| {
                    let task = std::str::from_utf8(&lease.record.task).ok()?;
                    let agent: String = serde_json::from_str(lease.core_field("agent")?).ok()?;
                    let expires: String =
                        serde_json::from_str(lease.core_field("expires_at")?).ok()?;
                    let scope = lease.scope().ok()?;
                    let remaining = scope.len().saturating_sub(3);
                    let mut scope = scope[..scope.len().min(3)].join(",");
                    if remaining > 0 {
                        scope.push_str(&format!(",+{remaining} more"));
                    }
                    let when = if lease.stale {
                        "STALE, expired"
                    } else {
                        "expires"
                    };
                    Some(format!(
                        "- task={task} agent={agent} scope={scope} ({when} {expires})"
                    ))
                })();
                lines.push(line.unwrap_or_else(|| UNSAFE.to_owned()));
                if let Some(design) = design_label(&lease.record.design, doc.raw) {
                    lines.push(format!("  {design}"));
                    designed = true;
                }
            }
            if entries.len() > 5 {
                lines.push(format!(
                    "- and {} more; `oah status` lists them all.",
                    entries.len() - 5
                ));
            }
            if designed {
                lines.push("Read a task's bound design and its current state with `oah design task <task>`.".into());
            }
            lines
        },
    );
    projected.unwrap_or_else(|error| {
        let code = match error {
            LeaseStatusSnapshotError::Storage(error) => error.code(),
            LeaseStatusSnapshotError::Comparison(_) => "ValueError",
        };
        vec![format!(
            "Active leases: unreadable ({code}); run `oah status` to see why."
        )]
    })
}

fn design_label(field: &DesignField<'_>, raw: Option<&[u8]>) -> Option<String> {
    let span = match field {
        DesignField::Absent => return None,
        DesignField::Invalid(_) => {
            return Some("design: invalid record; run oah design task <task>".into());
        }
        DesignField::Valid { span } => span,
    };
    let design: serde_json::Value = serde_json::from_slice(raw?.get(span.clone())?).ok()?;
    let binding = design.get("binding")?;
    let project = binding["project"].as_str()?;
    let design = binding["design"].as_str()?;
    let revision = &binding["revision"];
    let label = format!("design={project}/{design}@r{revision}");
    if preview_text(label.as_bytes()).is_some() {
        return Some(label);
    }
    let label = format!("project: {project}; design: {design}; revision: {revision}");
    Some(
        preview_text(label.as_bytes())
            .unwrap_or("design: bound; run oah design task <task>")
            .to_owned(),
    )
}

fn refresh_agents(root: &Path, state: &Path, config: Option<&SourceConfig>, out: &mut Vec<String>) {
    let allowed = |path: &Path, kind| {
        inspect_project_entry(path, kind).is_ok_and(|entry| entry == InspectedEntry::Allowed)
    };
    if ![".claude", ".claude/agents"]
        .into_iter()
        .all(|dir| allowed(&root.join(dir), ExpectedEntry::Directory))
    {
        return;
    }
    let present: Vec<_> = TIERS
        .into_iter()
        .filter(|tier| allowed(&root.join(agent_path(*tier)), ExpectedEntry::RegularFile))
        .collect();
    if present.is_empty() {
        return;
    }
    let result = (|| -> Result<(), &'static str> {
        let settings = SelectionSettings::from_config(config.ok_or("ConfigError")?)
            .map_err(|error| error.source_name())?;
        let store = StoredModels::read(state);
        let expected = tier_agents(&settings, Some(&store));
        let target = agent_target::AgentTarget::open(root).map_err(exception_name)?;
        for tier in present {
            let file = &expected.files[tier as usize];
            let name = file.path.rsplit('/').next().expect("agent file name");
            let (before, original) = target.snapshot(name).map_err(exception_name)?;
            let Classification::Stale {
                model,
                effort,
                replacement,
            } = classify(tier, &before, &file.bytes)
            else {
                continue;
            };
            if !target.replace(name, (&before, original), &replacement) {
                out.push(format!("oah: could not update {}: file changed, vanished or could not be safely replaced; run `oah doctor` to see the manual step", file.path));
                continue;
            }
            let (new_model, new_effort) =
                agent_values(&file.bytes).expect("generated model and effort");
            let mut change = format!("model {} -> {}", shown(&model), shown(&new_model));
            if effort != new_effort {
                change.push_str(&format!(
                    ", effort {} -> {}",
                    shown(&effort),
                    shown(&new_effort)
                ));
            }
            let scores = &expected.scores;
            let safe = scores.len() <= 64
                && scores
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && scores
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b" ._-".contains(&byte));
            let scores = if safe { scores.as_str() } else { "unknown" };
            out.push(format!(
                "oah: updated {}: {change} (scores {scores})",
                file.path
            ));
        }
        Ok(())
    })();
    if let Err(error) = result {
        out.push(format!("oah: could not update the oah subagent files in .claude/agents ({error}); run `oah doctor` to see the manual step"));
    }
}

fn exception_name(error: std::io::Error) -> &'static str {
    match error.kind() {
        std::io::ErrorKind::NotFound => "FileNotFoundError",
        std::io::ErrorKind::PermissionDenied => "PermissionError",
        std::io::ErrorKind::NotADirectory => "NotADirectoryError",
        std::io::ErrorKind::IsADirectory => "IsADirectoryError",
        _ => "OSError",
    }
}
