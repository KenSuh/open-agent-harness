use super::{BAD_DATA, Entries, Entry, Problem, Provider, Read, catalogs, part, text};
use crate::config::AgentId;
use crate::dto::PluginAction;
use crate::net::trending::GitHubRepositoryName;
use serde::Deserialize;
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

pub(super) fn read(provider: &Provider<'_>, view: Read) -> Result<Entries, Problem> {
    let (rows, notice) = match (provider.agent, view) {
        (AgentId::Gemini, Read::Installed) => (gemini(provider)?, None),
        (AgentId::Antigravity, Read::Installed) => (antigravity(provider)?, None),
        (AgentId::Copilot, Read::Installed) => (copilot(provider)?, None),
        (AgentId::Gemini, Read::Catalog) => return catalogs::gemini(provider, gemini(provider)?),
        (AgentId::Antigravity, Read::Catalog) => {
            return catalogs::antigravity(provider, antigravity(provider)?);
        }
        (AgentId::Copilot, Read::Catalog) => return copilot_catalog(provider),
        _ => return Err(BAD_DATA),
    };
    Ok(Entries { rows, notice })
}

fn gemini(provider: &Provider<'_>) -> Result<Vec<Entry>, Problem> {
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
            entry
                .row
                .actions
                .extend([PluginAction::Remove, toggle(extension.is_active)]);
            if let Some(metadata) = extension.install_metadata {
                let source = metadata
                    .source
                    .as_deref()
                    .and_then(|value| value.strip_prefix("https://github.com/"))
                    .and_then(|name| {
                        GitHubRepositoryName::parse(name.strip_suffix(".git").unwrap_or(name))
                    })
                    .map(GitHubRepositoryName::https_url);
                entry.row.source = source.or_else(|| {
                    Some(match metadata.kind.as_str() {
                        "link" => "Linked directory".to_owned(),
                        "local" => "Local extension".to_owned(),
                        "git" | "github-release" => "Git repository".to_owned(),
                        _ => "Gemini CLI".to_owned(),
                    })
                });
                if matches!(metadata.kind.as_str(), "git" | "github-release") {
                    entry.row.actions.push(PluginAction::Update);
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

fn copilot(provider: &Provider<'_>) -> Result<Vec<Entry>, Problem> {
    let records: Vec<CopilotPlugin> = provider.json(&["plugin", "list", "--json"])?;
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
            let mut entry = Entry::new(id, plugin.name);
            entry.row.enabled = Some(plugin.enabled);
            entry.row.version = plugin.version.as_deref().and_then(|value| text(value, 120));
            entry.receipt = provider.session.agent_update_key.hash_one((
                &plugin.source,
                &plugin.installed_from,
                &plugin.root_path,
            ));
            if let Some(market) = market {
                entry.row.source = Some(market);
                entry.row.scope = Some("user".to_owned());
                entry
                    .row
                    .actions
                    .extend([PluginAction::Remove, toggle(plugin.enabled)]);
                if plugin.source != "live" && entry.row.version.is_some() {
                    entry.row.actions.push(PluginAction::Update);
                }
            } else if plugin.source == "builtin" {
                entry.row.scope = Some("built-in".to_owned());
                entry.row.source = Some("GitHub Copilot CLI".to_owned());
            }
            Ok(entry)
        })
        .collect()
}

fn copilot_catalog(provider: &Provider<'_>) -> Result<Entries, Problem> {
    const MARKETPLACE: &str = "awesome-copilot";
    let marketplaces: Vec<CopilotMarketplace> =
        provider.json(&["plugin", "marketplace", "list", "--json"])?;
    if !marketplaces.iter().any(|market| {
        market.name == MARKETPLACE && market.source == "GitHub: github/awesome-copilot"
    }) {
        return Err(Problem::Unsupported(
            "The default GitHub Copilot marketplace is not registered for this profile.",
        ));
    }
    let installed: std::collections::HashSet<_> = copilot(provider)?
        .into_iter()
        .map(|entry| entry.row.id)
        .collect();
    let records: Vec<CopilotCatalogPlugin> =
        provider.json(&["plugin", "marketplace", "browse", MARKETPLACE, "--json"])?;
    let mut rows = Vec::new();
    for record in records {
        if !part(&record.name) || record.marketplace != MARKETPLACE {
            return Err(BAD_DATA);
        }
        let id = format!("{}@{MARKETPLACE}", record.name);
        if !installed.contains(&id) {
            let mut entry = Entry::new(id, record.name);
            entry.row.source = Some(record.marketplace);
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
