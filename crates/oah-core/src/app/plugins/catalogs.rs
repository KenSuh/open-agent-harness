use super::{BAD_DATA, Entries, Entry, Problem, Provider, part, text};
use crate::dto::PluginAction;
use crate::net::trending::GitHubRepositoryName;
use crate::net::{Client, Request, plugin_catalogs};
use dom_query::Document;
use serde::Deserialize;
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiExtension {
    full_name: String,
    extension_name: String,
    extension_version: Option<String>,
    extension_description: Option<String>,
    repo_description: Option<String>,
}

pub(super) fn gemini(provider: &Provider<'_>, installed: Vec<Entry>) -> Result<Entries, Problem> {
    let body = fetch(provider, &plugin_catalogs::gemini())?;
    let registry: Vec<GeminiExtension> = serde_json::from_slice(&body).map_err(|_| BAD_DATA)?;
    let installed: HashSet<String> = installed
        .into_iter()
        .map(|entry| entry.row.id.to_ascii_lowercase())
        .collect();
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for extension in registry {
        let Some(repo) = GitHubRepositoryName::parse(&extension.full_name) else {
            continue;
        };
        let can_install = part(&extension.extension_name);
        let Some(name) = text(&extension.extension_name, 120) else {
            continue;
        };
        if !seen.insert(extension.full_name.to_ascii_lowercase())
            || installed.contains(&name.to_ascii_lowercase())
        {
            continue;
        }
        let source = repo.https_url();
        let repository = repo.as_str().to_owned();
        let mut entry = Entry::new(extension.full_name, name);
        entry.repository = Some(repository);
        entry.target = source.clone();
        entry.row.source = Some(source);
        entry.row.version = extension
            .extension_version
            .as_deref()
            .and_then(|value| text(value, 120));
        entry.row.description = extension
            .extension_description
            .or(extension.repo_description)
            .as_deref()
            .and_then(|value| text(value, 500));
        entry.row.scope = Some("user".to_owned());
        if can_install {
            entry.row.actions.push(PluginAction::Install);
        }
        rows.push(entry);
    }
    Ok(Entries {
        rows,
        notice: Some("Source: Gemini CLI Extensions gallery."),
    })
}

pub(super) fn antigravity(
    provider: &Provider<'_>,
    installed: Vec<Entry>,
) -> Result<Entries, Problem> {
    let body = fetch(provider, &plugin_catalogs::antigravity())?;
    let html = std::str::from_utf8(&body).map_err(|_| BAD_DATA)?;
    let document = Document::from(html);
    let cards = document.select("[data-mp-explorer] article[data-mp-card]");
    if cards.length() == 0 || cards.length() > 500 {
        return Err(BAD_DATA);
    }
    let installed: HashSet<_> = installed.into_iter().map(|entry| entry.row.id).collect();
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for card in cards.iter() {
        let id = card.attr("data-plugin-id").ok_or(BAD_DATA)?;
        let market = card.attr("data-marketplace").ok_or(BAD_DATA)?;
        if id.is_empty() && market.is_empty() {
            continue;
        }
        if !part(&id)
            || !matches!(
                market.as_ref(),
                "antigravity-plugins-official" | "antigravity-plugins-partners"
            )
        {
            return Err(BAD_DATA);
        }
        if !seen.insert(id.to_string()) {
            return Err(BAD_DATA);
        }
        if installed.contains(id.as_ref()) {
            continue;
        }
        let title = card.select_single(".mp-card-title").text();
        let description = card.select_single(".mp-card-desc").text();
        let mut entry = Entry::new(id.to_string(), text(&title, 120).ok_or(BAD_DATA)?);
        entry.target = format!("{id}@{market}");
        entry.row.source = Some(market.to_string());
        entry.row.description = text(&description, 500);
        entry.row.scope = Some("user".to_owned());
        entry.row.actions.push(PluginAction::Install);
        rows.push(entry);
    }
    if seen.is_empty() {
        return Err(BAD_DATA);
    }
    Ok(Entries {
        rows,
        notice: Some("Source: Google Antigravity Marketplace."),
    })
}

fn fetch(provider: &Provider<'_>, request: &Request) -> Result<Vec<u8>, Problem> {
    let transport = provider.session.transport();
    let failure = Problem::Failed("The public plugin catalog could not be refreshed.");
    let response = Client::new(transport.as_ref())
        .send(request)
        .map_err(|_| failure)?;
    if response.status == 200 {
        Ok(response.body)
    } else {
        Err(failure)
    }
}
