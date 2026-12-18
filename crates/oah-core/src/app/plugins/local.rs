use super::{
    BAD_DATA, Entries, Entry, MetaIdentity, Problem, Provider, Read, catalogs, github_origin, part,
    text,
};
use crate::config::AgentId;
use crate::dto::PluginAction;
use crate::net::trending::GitHubRepositoryName;
use serde::Deserialize;
use std::collections::HashSet;
use std::hash::BuildHasher;
use std::time::Duration;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Extension {
    id: String,
    name: String,
    version: Option<String>,
    is_active: bool,
    install_metadata: Option<ExtensionSource>,
}

#[derive(Deserialize)]
struct ExtensionSource {
    source: Option<String>,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct AntigravityPlugin {
    name: String,
    enabled: bool,
    version: Option<String>,
    source: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CopilotPlugin {
    name: String,
    version: Option<String>,
    enabled: bool,
    source: String,
    marketplace: String,
    installed_from: Option<String>,
    root_path: Option<String>,
}

#[derive(Deserialize)]
struct CopilotCatalogPlugin {
    name: String,
    marketplace: String,
    description: Option<String>,
}

#[derive(Deserialize)]
struct CopilotMarketplace {
    name: String,
    source: String,
}

const COPILOT_MARKETPLACE: &str = "awesome-copilot";
const COPILOT_REPOSITORY: &str = "github/awesome-copilot";

pub(super) fn read(provider: &Provider<'_>, view: Read) -> Result<Entries, Problem> {
    let (rows, notice) = match (provider.agent, view) {
        (AgentId::Gemini, Read::Installed) => (gemini(provider)?, None),
        (AgentId::Antigravity, Read::Installed) => (antigravity(provider)?, None),
        (AgentId::Copilot, Read::Installed) => (copilot(provider, None)?, None),
        (AgentId::Gemini, Read::Catalog) => return catalogs::gemini(provider, gemini(provider)?),
        (AgentId::Antigravity, Read::Catalog) => {
            return catalogs::antigravity(provider, antigravity(provider)?);
        }
        (AgentId::Copilot, Read::Catalog) => return copilot_catalog(provider),
        _ => return Err(BAD_DATA),
    };
    Ok(Entries { rows, notice })
}

pub(super) fn repository(
    provider: &Provider<'_>,
    repository: GitHubRepositoryName<'_>,
    view: Read,
) -> Result<Entries, Problem> {
    match provider.agent {
        AgentId::Gemini => {
            let rows = gemini(provider)?;
            if view == Read::Installed || rows.iter().any(|row| row.matches_repository(repository))
            {
                return Ok(Entries { rows, notice: None }.matching(repository, Read::Installed));
            }
            Ok(catalogs::gemini(provider, rows)?.matching(repository, view))
        }
        AgentId::Copilot if repository.as_str().eq_ignore_ascii_case(COPILOT_REPOSITORY) => {
            let origin = verify_copilot_marketplace(provider)?;
            let rows = copilot(provider, Some(origin))?;
            if view == Read::Installed {
                return Ok(Entries { rows, notice: None }.matching(repository, Read::Installed));
            }
            let catalog = browse_copilot(provider, &rows, origin)?.matching(repository, view);
            let mut installed = Entries {
                rows,
                notice: catalog.notice,
            }
            .matching(repository, Read::Installed);
            installed.rows.extend(catalog.rows);
            Ok(installed)
        }
        AgentId::Copilot => Err(Problem::Unsupported(super::repository_guidance(
            provider.agent,
        ))),
        _ => Err(BAD_DATA),
    }
}

fn gemini(provider: &Provider<'_>) -> Result<Vec<Entry>, Problem> {
    let gemini_root = provider.config_root("GEMINI_CLI_HOME", &[]).join(".gemini");
    let records: Vec<Extension> = provider.json_output(
        &["extensions", "list", "--output-format", "json"],
        Duration::from_secs(10),
        true,
    )?;
    records
        .into_iter()
        .map(|extension| {
            if !part(&extension.name) {
                return Err(BAD_DATA);
            }
            let mut entry = Entry::new(extension.name.clone(), extension.name);
            entry.row.enabled = Some(extension.is_active);
            entry.row.version = extension
                .version
                .as_deref()
                .and_then(|value| text(value, 120));
            entry.row.scope = Some("user".to_owned());
            entry.meta_identity = Some(MetaIdentity {
                scope: entry.row.scope.clone(),
                install_root: gemini_root.clone(),
                project_id: None,
                stable_id: entry.target.clone(),
                usage_observable: false,
            });
            entry
                .row
                .actions
                .extend([PluginAction::Remove, toggle(extension.is_active)]);
            if let Some(metadata) = extension.install_metadata {
                let source = metadata.source.as_deref().and_then(github_origin);
                entry.row.source = source.map(GitHubRepositoryName::https_url).or_else(|| {
                    Some(match metadata.kind.as_str() {
                        "link" => "Linked directory".to_owned(),
                        "local" => "Local extension".to_owned(),
                        "git" | "github-release" => "Git repository".to_owned(),
                        _ => "Gemini CLI".to_owned(),
                    })
                });
                if matches!(metadata.kind.as_str(), "git" | "github-release") {
                    entry.repository = source.map(|repo| repo.as_str().to_owned());
                    entry.offer_update_if_verifiable();
                }
                entry.receipt = provider.session.agent_update_key.hash_one((
                    &extension.id,
                    &metadata.source,
                    &metadata.kind,
                ));
            } else {
                entry.receipt = provider.session.agent_update_key.hash_one(&extension.id);
            }
            Ok(entry)
        })
        .collect()
}

fn antigravity(provider: &Provider<'_>) -> Result<Vec<Entry>, Problem> {
    let agy_root = provider.config_root("", &[".gemini", "antigravity"]);
    let records: Vec<AntigravityPlugin> = provider.json(&["plugin", "list", "--json"])?;
    records
        .into_iter()
        .map(|plugin| {
            if !part(&plugin.name) {
                return Err(BAD_DATA);
            }
            let mut entry = Entry::new(plugin.name.clone(), plugin.name);
            entry.row.version = plugin.version.as_deref().and_then(|value| text(value, 120));
            entry.row.enabled = Some(plugin.enabled);
            entry.row.scope = Some("user".to_owned());
            entry.meta_identity = Some(MetaIdentity {
                scope: entry.row.scope.clone(),
                install_root: agy_root.clone(),
                project_id: None,
                stable_id: entry.target.clone(),
                usage_observable: false,
            });
            entry.row.source = plugin
                .source
                .as_deref()
                .filter(|value| part(value))
                .map(str::to_owned);
            entry
                .row
                .actions
                .extend([PluginAction::Remove, toggle(plugin.enabled)]);
            entry.receipt = provider.session.agent_update_key.hash_one(&plugin.source);
            Ok(entry)
        })
        .collect()
}

fn copilot(
    provider: &Provider<'_>,
    verified_default: Option<GitHubRepositoryName<'_>>,
) -> Result<Vec<Entry>, Problem> {
    let copilot_root = provider.config_root("COPILOT_HOME", &[".copilot"]);
    let records: Vec<CopilotPlugin> = provider.json(&["plugin", "list", "--json"])?;
    let mut seen = HashSet::new();
    records
        .into_iter()
        .map(|plugin| {
            if !part(&plugin.name) {
                return Err(BAD_DATA);
            }
            let market = part(&plugin.marketplace).then_some(plugin.marketplace);
            let id = market.as_deref().map_or_else(
                || plugin.name.clone(),
                |market| format!("{}@{market}", plugin.name),
            );
            if !seen.insert(id.clone()) {
                return Err(BAD_DATA);
            }
            let mut entry = Entry::new(id, plugin.name);
            entry.row.enabled = Some(plugin.enabled);
            entry.row.version = plugin.version.as_deref().and_then(|value| text(value, 120));
            entry.receipt = provider.session.agent_update_key.hash_one((
                &plugin.source,
                &plugin.installed_from,
                &plugin.root_path,
            ));
            if let Some(market) = market {
                let verified_origin = verified_default.filter(|_| market == COPILOT_MARKETPLACE);
                let origin = match plugin.installed_from.as_deref() {
                    None => verified_origin,
                    Some(source) => github_origin(source)
                        .or_else(|| verified_origin.and_then(|_| copilot_display_origin(source))),
                };
                entry.repository = origin.map(|repo| repo.as_str().to_owned());
                entry.row.source = Some(market);
                entry.row.scope = Some("user".to_owned());
                entry
                    .row
                    .actions
                    .extend([PluginAction::Remove, toggle(plugin.enabled)]);
                if plugin.source != "live" {
                    entry.offer_update_if_verifiable();
                }
            } else if plugin.source == "builtin" {
                entry.row.scope = Some("built-in".to_owned());
                entry.row.source = Some("GitHub Copilot CLI".to_owned());
            }
            entry.meta_identity = Some(MetaIdentity {
                scope: entry.row.scope.clone(),
                install_root: copilot_root.clone(),
                project_id: None,
                stable_id: entry.target.clone(),
                usage_observable: false,
            });
            Ok(entry)
        })
        .collect()
}

fn copilot_catalog(provider: &Provider<'_>) -> Result<Entries, Problem> {
    let origin = verify_copilot_marketplace(provider)?;
    browse_copilot(provider, &copilot(provider, Some(origin))?, origin)
}

fn copilot_display_origin(source: &str) -> Option<GitHubRepositoryName<'_>> {
    GitHubRepositoryName::parse(source.strip_prefix("GitHub: ")?)
}

fn verify_copilot_marketplace(
    provider: &Provider<'_>,
) -> Result<GitHubRepositoryName<'static>, Problem> {
    let canonical = GitHubRepositoryName::parse(COPILOT_REPOSITORY).ok_or(BAD_DATA)?;
    let marketplaces: Vec<CopilotMarketplace> =
        provider.json(&["plugin", "marketplace", "list", "--json"])?;
    let mut default = marketplaces
        .iter()
        .filter(|market| market.name == COPILOT_MARKETPLACE);
    if default
        .next()
        .and_then(|market| copilot_display_origin(&market.source))
        .is_none_or(|origin| !origin.as_str().eq_ignore_ascii_case(canonical.as_str()))
        || default.next().is_some()
    {
        return Err(Problem::Unsupported(
            "The default GitHub Copilot marketplace is not registered for this profile.",
        ));
    }
    Ok(canonical)
}

fn browse_copilot(
    provider: &Provider<'_>,
    installed: &[Entry],
    origin: GitHubRepositoryName<'_>,
) -> Result<Entries, Problem> {
    let installed: HashSet<_> = installed
        .iter()
        .map(|entry| entry.row.id.as_str())
        .collect();
    let records: Vec<CopilotCatalogPlugin> = provider.json(&[
        "plugin",
        "marketplace",
        "browse",
        COPILOT_MARKETPLACE,
        "--json",
    ])?;
    let mut rows = Vec::new();
    for record in records {
        if !part(&record.name) || record.marketplace != COPILOT_MARKETPLACE {
            return Err(BAD_DATA);
        }
        let id = format!("{}@{COPILOT_MARKETPLACE}", record.name);
        if !installed.contains(id.as_str()) {
            let mut entry = Entry::new(id, record.name);
            entry.row.source = Some(record.marketplace);
            entry.repository = Some(origin.as_str().to_owned());
            entry.row.scope = Some("user".to_owned());
            entry.row.description = record
                .description
                .as_deref()
                .and_then(|value| text(value, 500));
            entry.row.actions.push(PluginAction::Install);
            rows.push(entry);
        }
    }
    Ok(Entries {
        rows,
        notice: Some("Source: Copilot CLI’s default awesome-copilot marketplace."),
    })
}

fn toggle(enabled: bool) -> PluginAction {
    if enabled {
        PluginAction::Disable
    } else {
        PluginAction::Enable
    }
}
