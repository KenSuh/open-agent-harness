mod installed_profile;
mod marketplaces;

use super::provider::READ_DEADLINE;
use super::{
    BAD_DATA, Entries, Entry, MetaIdentity, Problem, Provider, Read, github_origin, part,
    qualified, text,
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
    approved_install: Option<&Entry>,
) -> Result<Entries, Problem> {
    let mut sources = RepositorySources::read(provider, repo)?;
    let catalog = read_catalog(provider)?;
    let mut available = catalog_rows(provider, &catalog.available, Some(&sources))?;
    let catalog_proof: HashMap<_, _> = available
        .iter()
        .map(|entry| (entry.target.as_str(), entry.matches_repository(repo)))
        .collect();
    let mut rows = installed_rows(provider, &catalog.installed)?;
    for entry in &mut rows {
        let (name, market) = qualified(&entry.target).ok_or(BAD_DATA)?;
        let pin = installed_pin(provider, approved_install, entry, &catalog.installed);
        if pin == Some(false) {
            continue;
        }
        let verified = match catalog_proof.get(entry.target.as_str()) {
            Some(&matches) => matches,
            None => sources
                .manifest_match(provider, market, name)
                .unwrap_or(pin == Some(true)),
        };
        if verified {
            entry.repository = Some(repo.as_str().to_owned());
        }
    }
    let mut matches = Entries { rows, notice: None }.matching(repo, Read::Installed);
    if view == Read::Catalog {
        available.retain(|entry| entry.matches_repository(repo));
        exclude_user_installs(&mut available, &catalog.installed);
        for entry in &mut available {
            let (name, market) = qualified(&entry.target).ok_or(BAD_DATA)?;
            if entry.content_revision.is_none()
                && sources.manifest_match(provider, market, name) != Some(true)
            {
                entry.row.actions.clear();
            }
        }
        matches.rows.extend(available);
    }
    Ok(matches)
}

fn installed_pin(
    provider: &Provider<'_>,
    approved_install: Option<&Entry>,
    entry: &Entry,
    installed: &[Installed],
) -> Option<bool> {
    let approval = approved_install.filter(|approved| approved.row.id == entry.row.id)?;
    let expected = approval
        .content_revision
        .as_deref()
        .filter(|sha| full_git_sha(sha))?;
    let record = installed
        .iter()
        .find(|record| record.id == entry.target && record.scope == "user")?;
    if record
        .git_commit_sha
        .as_deref()
        .is_some_and(|sha| full_git_sha(sha) && !expected.eq_ignore_ascii_case(sha))
    {
        return Some(false);
    }
    let actual = installed_profile::revision(provider.env(), record)?;
    Some(expected.eq_ignore_ascii_case(&actual))
}

fn full_git_sha(sha: &str) -> bool {
    sha.len() == 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn mutable_source(market: &str) -> bool {
    !matches!(market, "builtin" | "inline" | "synced" | "skills-dir")
}

pub(super) fn refresh_plugin_marketplace(
    provider: &Provider<'_>,
    target: &str,
) -> Result<(), Problem> {
    const REFRESH_FAILED: Problem = Problem::Failed(
        "Claude Code could not refresh this plugin's marketplace. No plugin update was attempted.",
    );
    let (_, market) = qualified(target).ok_or(BAD_DATA)?;
    if !mutable_source(market) {
        return Err(BAD_DATA);
    }
    let help = provider
        .run(
            &["plugin", "marketplace", "update", "--help"],
            READ_DEADLINE,
        )
        .map_err(|_| REFRESH_FAILED)?;
    let json = help
        .stdout
        .split(|byte| byte.is_ascii_whitespace())
        .any(|word| word == b"--json");
    let mut args = vec!["plugin", "marketplace", "update"];
    if json {
        args.push("--json");
    }
    args.push(market);
    let output = provider.apply(&args).map_err(|_| REFRESH_FAILED)?;
    if json
        && !plugin_reply(&output.stdout).is_some_and(|reply| {
            reply.command.as_deref() == Some("marketplace-update")
                && reply.marketplace.as_deref() == Some(market)
                && reply.succeeded()
        })
    {
        return Err(REFRESH_FAILED);
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginReply {
    command: Option<String>,
    outcome: Option<String>,
    marketplace: Option<String>,
    plugin_id: Option<String>,
    scope: Option<String>,
    update_outcome: Option<String>,
    #[serde(default)]
    refresh_failed: bool,
}

impl PluginReply {
    fn succeeded(&self) -> bool {
        self.outcome.as_deref() == Some("ok") && !self.refresh_failed
    }
}

fn plugin_reply(stdout: &[u8]) -> Option<PluginReply> {
    let stdout = std::str::from_utf8(stdout).ok()?.trim();
    serde_json::from_str(stdout)
        .ok()
        .or_else(|| serde_json::from_str(stdout.lines().next_back()?).ok())
}

pub(super) enum UpdateOutcome {
    Updated,
    UpToDate,
}

pub(super) fn update_outcome(
    entry: &Entry,
    stdout: &[u8],
) -> Result<Option<UpdateOutcome>, Problem> {
    let Some(reply) =
        plugin_reply(stdout).filter(|reply| reply.command.as_deref() == Some("update"))
    else {
        return Ok(None);
    };
    if !reply.succeeded() {
        return Err(Problem::Failed(
            "The agent’s plugin command reported a failure.",
        ));
    }
    if reply.plugin_id.as_deref() != Some(entry.target.as_str()) || reply.scope != entry.row.scope {
        return Ok(None);
    }
    Ok(match reply.update_outcome.as_deref() {
        Some("updated") => Some(UpdateOutcome::Updated),
        Some("up_to_date") => Some(UpdateOutcome::UpToDate),
        _ => None,
    })
}

fn installed_rows(provider: &Provider<'_>, records: &[Installed]) -> Result<Vec<Entry>, Problem> {
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    let claude_root = provider.config_root("CLAUDE_CONFIG_DIR", &[".claude"]);
    let project_context = provider.project_context();
    for record in records {
        let project_scope = matches!(record.scope.as_str(), "local" | "project");
        if project_scope {
            let project = record.project_path.as_deref().ok_or(BAD_DATA)?;
            if Some(project) != provider.selected_project() {
                continue;
            }
        }
        let (name, source) = qualified(&record.id).ok_or(BAD_DATA)?;
        if !seen.insert((record.id.as_str(), record.scope.as_str())) {
            return Err(BAD_DATA);
        }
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
        let (install_root, project_id) = if project_scope {
            let root = record
                .project_path
                .clone()
                .or_else(|| project_context.as_ref().map(|(_, root)| root.clone()))
                .unwrap_or_else(|| claude_root.clone());
            (root, project_context.as_ref().map(|(id, _)| id.clone()))
        } else {
            (claude_root.clone(), None)
        };
        entry.meta_identity = Some(MetaIdentity {
            scope: entry.row.scope.clone(),
            install_root,
            project_id,
            stable_id: record.id.clone(),
            usage_observable: true,
        });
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
            && let Some(proof) = sources.proof(&record.marketplace_name, &record.source)
        {
            entry.repository = Some(sources.repository.as_str().to_owned());
            entry.content_revision = proof.git_sha;
        }
        entry.receipt = provider
            .session
            .agent_update_key
            .hash_one(record.source.get());
        rows.push(entry);
    }
    Ok(rows)
}
