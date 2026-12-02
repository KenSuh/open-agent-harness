use super::{
    BAD_DATA, Entries, Entry, Problem, Provider, Read, github_origin, part, qualified, text,
};
use crate::dto::PluginAction;
use crate::net::trending::GitHubRepositoryName;
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::HashSet;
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

#[derive(Deserialize)]
struct Marketplace {
    name: String,
    source: String,
    repo: Option<String>,
}

pub(super) fn read(provider: &Provider<'_>, view: Read) -> Result<Entries, Problem> {
    match view {
        Read::Installed => installed(provider),
        Read::Catalog => catalog(provider, None),
    }
}

pub(super) fn repository(
    provider: &Provider<'_>,
    repo: GitHubRepositoryName<'_>,
    view: Read,
) -> Result<Entries, Problem> {
    let markets: Vec<Marketplace> = provider.json(&["plugin", "marketplace", "list", "--json"])?;
    let mut seen = HashSet::new();
    let mut matched = HashSet::new();
    for market in markets {
        if !part(&market.name) || !seen.insert(market.name.clone()) {
            return Err(BAD_DATA);
        }
        if market.source == "github"
            && market
                .repo
                .as_deref()
                .and_then(GitHubRepositoryName::parse)
                .is_some_and(|origin| origin.as_str().eq_ignore_ascii_case(repo.as_str()))
        {
            matched.insert(market.name);
        }
    }
    if matched.is_empty() {
        return Ok(Entries::default());
    }
    let mut installed = installed(provider)?;
    let catalog = match view {
        Read::Installed => None,
        Read::Catalog => Some(catalog(provider, Some((&matched, repo)))?),
    };
    let known_targets: HashSet<_> = catalog
        .iter()
        .flat_map(|catalog| &catalog.rows)
        .filter(|entry| entry.matches_repository(repo))
        .map(|entry| entry.target.as_str())
        .collect();
    for entry in &mut installed.rows {
        if entry
            .row
            .source
            .as_ref()
            .is_some_and(|market| mutable_source(market) && matched.contains(market))
            && (view == Read::Installed || known_targets.contains(entry.target.as_str()))
        {
            entry.repository = Some(repo.as_str().to_owned());
        }
    }
    let Some(catalog) = catalog else {
        return Ok(installed.matching(repo, Read::Installed));
    };
    let labeled: HashSet<_> = installed
        .rows
        .iter()
        .map(|entry| entry.row.id.as_str())
        .collect();
    let mut matches = catalog.matching(repo, Read::Catalog);
    matches
        .rows
        .retain(|entry| !labeled.contains(entry.row.id.as_str()));
    let mut installed = installed.matching(repo, Read::Installed);
    installed.rows.extend(matches.rows);
    Ok(installed)
}

fn mutable_source(market: &str) -> bool {
    !matches!(market, "builtin" | "inline" | "synced" | "skills-dir")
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
    Ok(Entries { rows, notice: None })
}

fn catalog(
    provider: &Provider<'_>,
    repository: Option<(&HashSet<String>, GitHubRepositoryName<'_>)>,
) -> Result<Entries, Problem> {
    let catalog: Catalog = provider.json(&["plugin", "list", "--json", "--available"])?;
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for record in catalog.available {
        let (_, source) = qualified(&record.plugin_id).ok_or(BAD_DATA)?;
        if source != record.marketplace_name || !seen.insert(record.plugin_id.clone()) {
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
        if let Some((markets, repo)) = repository
            && markets.contains(&record.marketplace_name)
            && uses_market_repository(&record.source, repo)
        {
            entry.repository = Some(repo.as_str().to_owned());
        }
        entry.receipt = provider
            .session
            .agent_update_key
            .hash_one(record.source.get());
        rows.push(entry);
    }
    Ok(Entries { rows, notice: None })
}

fn uses_market_repository(source: &RawValue, repository: GitHubRepositoryName<'_>) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(source.get()) else {
        return false;
    };
    if let Some(path) = value.as_str() {
        if matches!(path, "." | "./") {
            return true;
        }
        let path = path.strip_prefix("./").unwrap_or(path);
        return !path.is_empty()
            && !path.contains(['\\', ':'])
            && !path.chars().any(char::is_control)
            && path.split('/').all(|part| !matches!(part, "" | "." | ".."));
    }
    let origin = match value["source"].as_str() {
        Some("github") => value["repo"].as_str().and_then(GitHubRepositoryName::parse),
        Some("url") => value["url"].as_str().and_then(github_origin),
        _ => None,
    };
    origin.is_some_and(|origin| origin.as_str().eq_ignore_ascii_case(repository.as_str()))
}
