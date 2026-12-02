use super::{BAD_DATA, Entries, Entry, Problem, Provider, Read, qualified, text};
use crate::dto::PluginAction;
use serde::Deserialize;
use serde_json::value::RawValue;
use std::hash::BuildHasher;
use std::path::PathBuf;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Installed {
    id: String,
    version: Option<String>,
    scope: String,
    enabled: Option<bool>,
    project_enabled: Option<bool>,
    project_path: Option<PathBuf>,
    install_path: Option<PathBuf>,
    installed_at: Option<String>,
    git_commit_sha: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Available {
    plugin_id: String,
    name: String,
    description: Option<String>,
    marketplace_name: String,
    source: Box<RawValue>,
}

#[derive(Deserialize)]
struct Catalog {
    available: Vec<Available>,
}

pub(super) fn read(provider: &Provider<'_>, view: Read) -> Result<Entries, Problem> {
    match view {
        Read::Installed => installed(provider),
        Read::Catalog => catalog(provider),
    }
}

fn installed(provider: &Provider<'_>) -> Result<Entries, Problem> {
    let records: Vec<Installed> = provider.json(&["plugin", "list", "--json"])?;
    let mut rows = Vec::new();
    for record in records {
        let project_scope = matches!(record.scope.as_str(), "local" | "project");
        if project_scope {
            let project = record.project_path.as_deref().ok_or(BAD_DATA)?;
            if Some(project) != provider.selected_project() {
                continue;
            }
        }
        let (name, source) = qualified(&record.id).ok_or(BAD_DATA)?;
        let mut entry = Entry::new(record.id.clone(), name.to_owned());
        entry.row.id.push(':');
        entry.row.id.push_str(&record.scope);
        entry.row.source = Some(source.to_owned());
        entry.row.version = record.version.as_deref().and_then(|value| text(value, 120));
        entry.content_revision = record
            .git_commit_sha
            .as_deref()
            .and_then(|value| text(value, 120));
        entry.row.enabled = if project_scope {
            record.project_enabled.or(record.enabled)
        } else {
            record.enabled
        };
        if (project_scope || record.scope == "user") && !matches!(source, "synced" | "skills-dir") {
            entry.offer_update_if_verifiable();
            entry.row.actions.push(PluginAction::Remove);
            if let Some(enabled) = entry.row.enabled {
                entry.row.actions.push(if enabled {
                    PluginAction::Disable
                } else {
                    PluginAction::Enable
                });
            }
        }
        entry.row.scope = text(&record.scope, 40);
        entry.receipt = provider.session.agent_update_key.hash_one((
            &record.install_path,
            &record.installed_at,
            &record.git_commit_sha,
        ));
        rows.push(entry);
    }
    Ok(Entries { rows, notice: None })
}

fn catalog(provider: &Provider<'_>) -> Result<Entries, Problem> {
    let catalog: Catalog = provider.json(&["plugin", "list", "--json", "--available"])?;
    let mut rows = Vec::new();
    for record in catalog.available {
        let (_, source) = qualified(&record.plugin_id).ok_or(BAD_DATA)?;
        if source != record.marketplace_name {
            return Err(BAD_DATA);
        }
        let mut entry = Entry::new(
            record.plugin_id.clone(),
            text(&record.name, 120).ok_or(BAD_DATA)?,
        );
        entry.row.id.push_str(":user");
        entry.row.source = Some(record.marketplace_name);
        entry.row.scope = Some("user".to_owned());
        entry.row.description = record
            .description
            .as_deref()
            .and_then(|value| text(value, 500));
        entry.row.actions.push(PluginAction::Install);
        entry.receipt = provider
            .session
            .agent_update_key
            .hash_one(record.source.get());
        rows.push(entry);
    }
    Ok(Entries { rows, notice: None })
}
