mod marketplaces;

use super::{
    BAD_DATA, Entries, Entry, Problem, Provider, Read, github_origin, part, qualified, text,
};
use crate::dto::PluginAction;
use crate::net::trending::GitHubRepositoryName;
use marketplaces::RepositorySources;
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::{HashMap, HashSet};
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
    installed: Vec<Installed>,
    available: Vec<Available>,
}

pub(super) fn read(provider: &Provider<'_>, view: Read) -> Result<Entries, Problem> {
    let rows = match view {
        Read::Installed => {
            let records: Vec<Installed> = provider.json(&["plugin", "list", "--json"])?;
            installed_rows(provider, &records)?
        }
        Read::Catalog => {
            let catalog = read_catalog(provider)?;
            let mut rows = catalog_rows(provider, &catalog.available, None)?;
            exclude_user_installs(&mut rows, &catalog.installed);
            rows
        }
    };
    Ok(Entries { rows, notice: None })
}

pub(super) fn repository(
    provider: &Provider<'_>,
    repo: GitHubRepositoryName<'_>,
    view: Read,
) -> Result<Entries, Problem> {
    let sources = RepositorySources::read(provider, repo)?;
    let catalog = read_catalog(provider)?;
    let mut available = catalog_rows(provider, &catalog.available, Some(&sources))?;
    let installed = Entries {
        rows: repository_installs(provider, &catalog.installed, &available, &sources)?,
        notice: None,
    };
    let mut matches = installed.matching(repo, Read::Installed);
    if view == Read::Catalog {
        exclude_user_installs(&mut available, &catalog.installed);
        matches.rows.extend(
            available
                .into_iter()
                .filter(|entry| entry.matches_repository(repo)),
        );
    }
    Ok(matches)
}

fn repository_installs(
    provider: &Provider<'_>,
    installed: &[Installed],
    available: &[Entry],
    sources: &RepositorySources<'_>,
) -> Result<Vec<Entry>, Problem> {
    let catalog_proof: HashMap<_, _> = available
        .iter()
        .map(|entry| {
            (
                entry.target.as_str(),
                entry.matches_repository(sources.repository),
            )
        })
        .collect();
    let mut manifests = HashMap::new();
    let mut rows = installed_rows(provider, installed)?;
    for entry in &mut rows {
        let (name, market) = qualified(&entry.target).ok_or(BAD_DATA)?;
        let verified = match catalog_proof.get(entry.target.as_str()) {
            Some(&matches) => matches,
            None => manifests
                .entry(market.to_owned())
                .or_insert_with(|| sources.manifest(provider, market))
                .as_ref()
                .and_then(|manifest| manifest.source(name))
                .is_some_and(|source| sources.matches(market, source)),
        };
        if verified {
            entry.repository = Some(sources.repository.as_str().to_owned());
        }
    }
    Ok(rows)
}

fn mutable_source(market: &str) -> bool {
    !matches!(market, "builtin" | "inline" | "synced" | "skills-dir")
}

fn installed_rows(provider: &Provider<'_>, records: &[Installed]) -> Result<Vec<Entry>, Problem> {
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
        entry.row.version = record
            .version
            .as_deref()
            .filter(|value| !value.trim().eq_ignore_ascii_case("unknown"))
            .and_then(|value| text(value, 120));
        entry.content_revision = record
            .git_commit_sha
            .as_deref()
            .and_then(|value| text(value, 120));
        entry.row.enabled = if project_scope {
            record.project_enabled.or(record.enabled)
        } else {
            record.enabled
        };
        if (project_scope || record.scope == "user") && mutable_source(source) {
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
    Ok(rows)
}

fn read_catalog(provider: &Provider<'_>) -> Result<Catalog, Problem> {
    provider.json(&["plugin", "list", "--json", "--available"])
}

fn exclude_user_installs(rows: &mut Vec<Entry>, installed: &[Installed]) {
    let installed_users: HashSet<_> = installed
        .iter()
        .filter(|record| record.scope == "user")
        .map(|record| record.id.as_str())
        .collect();
    rows.retain(|entry| !installed_users.contains(entry.target.as_str()));
}

fn catalog_rows(
    provider: &Provider<'_>,
    records: &[Available],
    repository: Option<&RepositorySources<'_>>,
) -> Result<Vec<Entry>, Problem> {
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for record in records {
        let (_, source) = qualified(&record.plugin_id).ok_or(BAD_DATA)?;
        if source != record.marketplace_name || !seen.insert(record.plugin_id.as_str()) {
            return Err(BAD_DATA);
        }
        let mut entry = Entry::new(
            record.plugin_id.clone(),
            text(&record.name, 120).ok_or(BAD_DATA)?,
        );
        entry.row.id.push_str(":user");
        entry.row.source = Some(record.marketplace_name.clone());
        entry.row.scope = Some("user".to_owned());
        entry.row.description = record
            .description
            .as_deref()
            .and_then(|value| text(value, 500));
        if mutable_source(&record.marketplace_name) {
            entry.row.actions.push(PluginAction::Install);
        }
        if let Some(sources) = repository
            && sources.matches(&record.marketplace_name, &record.source)
        {
            entry.repository = Some(sources.repository.as_str().to_owned());
        }
        entry.receipt = provider
            .session
            .agent_update_key
            .hash_one(record.source.get());
        rows.push(entry);
    }
    Ok(rows)
}
