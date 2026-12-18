use super::{
    BAD_DATA, Entries, Entry, MetaIdentity, Problem, Provider, Read, github_origin, part,
    provider::TIMEOUT, qualified, text,
};
use crate::dto::PluginAction;
use crate::net::trending::GitHubRepositoryName;
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::BuildHasher;
use std::time::{Duration, Instant};

const CATALOG_TIMEOUT: Duration = Duration::from_secs(12);
const LOCAL_BUDGET: Duration = Duration::from_secs(12);
const LOCAL_NOTICE: &str =
    "Only configured local Codex marketplaces were read. The full plugin registry did not respond.";

#[derive(Deserialize)]
struct List {
    installed: Vec<Plugin>,
    available: Vec<Plugin>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Plugin {
    plugin_id: String,
    name: String,
    marketplace_name: String,
    version: Option<String>,
    installed: bool,
    enabled: bool,
    install_policy: String,
    source: Box<RawValue>,
    marketplace_source: Option<Box<RawValue>>,
}

#[derive(Deserialize)]
struct Markets {
    marketplaces: Vec<Market>,
}

#[derive(Deserialize)]
struct Market {
    name: String,
}

#[derive(Deserialize)]
struct GitSource<'a> {
    source: &'a str,
    url: &'a str,
}

fn list_args(view: Read) -> (Vec<&'static str>, Duration) {
    let mut args = vec!["plugin", "list", "--json"];
    if view == Read::Catalog {
        args.push("--available");
    }
    let timeout = match view {
        Read::Installed => Duration::from_secs(4),
        Read::Catalog => CATALOG_TIMEOUT,
    };
    (args, timeout)
}

fn listing(
    provider: &Provider<'_>,
    args: &[&str],
    timeout: Duration,
) -> Result<(List, bool), Problem> {
    let output = provider.run(args, timeout)?;
    let list = serde_json::from_slice(&output.stdout).map_err(|_| BAD_DATA)?;
    let incomplete = output
        .stderr
        .split(|&byte| byte == b'\n')
        .any(|line| line.starts_with(b"Warning: failed to list remote marketplace plugins"));
    Ok((list, incomplete))
}

pub(super) fn read(provider: &Provider<'_>, view: Read) -> Result<Entries, Problem> {
    let (args, timeout) = list_args(view);
    match listing(provider, &args, timeout) {
        Ok((list, incomplete)) => {
            let rows = entries(provider, list, view)?;
            if incomplete && rows.is_empty() {
                return Err(Problem::Failed(LOCAL_NOTICE));
            }
            Ok(Entries {
                rows,
                notice: incomplete.then_some(LOCAL_NOTICE),
            })
        }
        Err(TIMEOUT) => local_markets(provider, &args, view),
        Err(error) => Err(error),
    }
}

pub(super) fn repository(
    provider: &Provider<'_>,
    repo: GitHubRepositoryName<'_>,
    view: Read,
) -> Result<Entries, Problem> {
    let (args, timeout) = list_args(view);
    let (list, incomplete) = match listing(provider, &args, timeout) {
        Err(TIMEOUT) if view == Read::Installed => {
            let matches = local_markets(provider, &args, view)?.matching(repo, view);
            return if matches.rows.is_empty() {
                Err(TIMEOUT)
            } else {
                Ok(matches)
            };
        }
        result => result?,
    };
    if incomplete && view == Read::Installed {
        return Err(Problem::Failed(LOCAL_NOTICE));
    }
    let catalog = if view == Read::Catalog && !incomplete {
        let installed_ids = list
            .installed
            .iter()
            .map(|item| item.plugin_id.as_str())
            .collect();
        rows(provider, list.available, Read::Catalog, &installed_ids)?
    } else {
        Vec::new()
    };
    let mut matches = Entries {
        rows: rows(provider, list.installed, Read::Installed, &HashSet::new())?,
        notice: incomplete.then_some(LOCAL_NOTICE),
    }
    .matching(repo, Read::Installed);
    matches.rows.extend(
        catalog
            .into_iter()
            .filter(|entry| entry.matches_repository(repo)),
    );
    if incomplete && matches.rows.is_empty() {
        return Err(Problem::Failed(LOCAL_NOTICE));
    }
    Ok(matches)
}

fn local_markets(provider: &Provider<'_>, args: &[&str], view: Read) -> Result<Entries, Problem> {
    let deadline = Instant::now() + LOCAL_BUDGET;
    let markets: Markets = provider.json_output(
        &["plugin", "marketplace", "list", "--json"],
        Duration::from_secs(3),
        false,
    )?;
    let names: BTreeSet<_> = markets
        .marketplaces
        .iter()
        .map(|market| market.name.as_str())
        .collect();
    if names.len() != markets.marketplaces.len() {
        return Err(BAD_DATA);
    }
    if names.len() > 16 {
        return Err(TIMEOUT);
    }
    let mut rows = Vec::new();
    for name in names {
        if !part(name) {
            return Err(BAD_DATA);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(TIMEOUT);
        }
        let mut market_args = args.to_vec();
        market_args.extend(["--marketplace", name]);
        let (list, incomplete) = listing(provider, &market_args, remaining)?;
        if incomplete {
            return Err(Problem::Failed(LOCAL_NOTICE));
        }
        let market_rows = entries(provider, list, view)?;
        if market_rows
            .iter()
            .any(|entry| entry.row.source.as_deref() != Some(name))
        {
            return Err(BAD_DATA);
        }
        rows.extend(market_rows);
    }
    if rows.is_empty() {
        return Err(TIMEOUT);
    }
    Ok(Entries {
        rows,
        notice: Some(LOCAL_NOTICE),
    })
}

fn entries(provider: &Provider<'_>, list: List, view: Read) -> Result<Vec<Entry>, Problem> {
    match view {
        Read::Installed => rows(provider, list.installed, view, &HashSet::new()),
        Read::Catalog => {
            let installed = list
                .installed
                .iter()
                .map(|plugin| plugin.plugin_id.as_str())
                .collect();
            rows(provider, list.available, view, &installed)
        }
    }
}

fn rows(
    provider: &Provider<'_>,
    plugins: Vec<Plugin>,
    view: Read,
    installed: &HashSet<&str>,
) -> Result<Vec<Entry>, Problem> {
    let mut rows: Vec<Entry> = Vec::new();
    let mut first_by_id: HashMap<String, usize> = HashMap::new();
    let codex_root = provider.config_root("CODEX_HOME", &[".codex"]);
    for plugin in plugins {
        let (_, market) = qualified(&plugin.plugin_id).ok_or(BAD_DATA)?;
        if market != plugin.marketplace_name || plugin.installed != (view == Read::Installed) {
            return Err(BAD_DATA);
        }
        if installed.contains(plugin.plugin_id.as_str()) {
            continue;
        }
        if let Some(&index) = first_by_id.get(&plugin.plugin_id) {
            if view == Read::Installed {
                return Err(BAD_DATA);
            }
            let prior = rows.get_mut(index).ok_or(BAD_DATA)?;
            prior.row.actions.clear();
            prior.row.version = None;
            prior.repository = None;
            prior.row.description =
                Some("Codex lists more than one catalog entry with this identifier.".to_owned());
            continue;
        }
        first_by_id.insert(plugin.plugin_id.clone(), rows.len());
        let mut entry = Entry::new(plugin.plugin_id, text(&plugin.name, 120).ok_or(BAD_DATA)?);
        entry.repository = serde_json::from_str::<GitSource<'_>>(plugin.source.get())
            .ok()
            .filter(|source| source.source == "git")
            .and_then(|source| github_origin(source.url))
            .map(|repo| repo.as_str().to_owned());
        entry.row.source = Some(plugin.marketplace_name);
        entry.row.version = plugin.version.as_deref().and_then(|value| text(value, 120));
        entry.row.scope = Some("user".to_owned());
        if plugin.installed {
            entry.row.enabled = Some(plugin.enabled);
        }
        if view == Read::Installed {
            entry.meta_identity = Some(MetaIdentity {
                scope: entry.row.scope.clone(),
                install_root: codex_root.clone(),
                project_id: None,
                stable_id: entry.target.clone(),
                usage_observable: true,
            });
        }
        if plugin.install_policy == "AVAILABLE" {
            entry.row.actions.push(match view {
                Read::Installed => PluginAction::Remove,
                Read::Catalog => PluginAction::Install,
            });
        }
        entry.receipt = provider.session.agent_update_key.hash_one((
            plugin.source.get(),
            plugin.marketplace_source.as_deref().map(RawValue::get),
        ));
        rows.push(entry);
    }
    Ok(rows)
}
