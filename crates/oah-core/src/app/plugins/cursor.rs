use super::{BAD_DATA, Entries, Entry, Problem, Session, part, text};
use crate::net::{Client, GITHUB_RAW, Request};
use serde::Deserialize;
use std::time::Duration;

pub(super) const REPOSITORY: &str = "cursor/plugins";
const MARKETPLACE: &str =
    "https://raw.githubusercontent.com/cursor/plugins/main/.cursor-plugin/marketplace.json";

#[derive(Deserialize)]
struct Manifest {
    plugins: Vec<Plugin>,
}

#[derive(Deserialize)]
struct Plugin {
    name: String,
    description: Option<String>,
    version: Option<String>,
}

pub(super) fn catalog(session: &Session) -> Result<Entries, Problem> {
    let transport = session.transport();
    let response = Client::new(transport.as_ref())
        .send(&Request::get(
            GITHUB_RAW,
            MARKETPLACE,
            512 * 1024,
            Duration::from_secs(8),
        ))
        .map_err(|_| Problem::Failed("Cursor’s public plugin catalog could not be reached."))?;
    if response.status != 200 {
        return Err(Problem::Failed(
            "Cursor’s public plugin catalog could not be read.",
        ));
    }
    let manifest: Manifest = serde_json::from_slice(&response.body).map_err(|_| BAD_DATA)?;
    let mut seen = std::collections::HashSet::new();
    let mut rows = Vec::new();
    for plugin in manifest.plugins {
        if !part(&plugin.name) || !seen.insert(plugin.name.clone()) {
            return Err(BAD_DATA);
        }
        let mut entry = Entry::new(plugin.name.clone(), plugin.name);
        entry.row.source = Some(format!("github.com/{REPOSITORY}"));
        entry.row.description = plugin
            .description
            .as_deref()
            .and_then(|value| text(value, 500));
        entry.row.version = plugin.version.as_deref().and_then(|value| text(value, 120));
        rows.push(entry);
    }
    Ok(Entries {
        rows,
        notice: Some("Install and manage these plugins from Cursor’s Marketplace."),
    })
}
