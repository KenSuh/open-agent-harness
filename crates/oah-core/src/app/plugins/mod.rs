mod actions;
mod catalogs;
mod claude;
mod codex;
mod cursor;
mod local;
mod opencode;
mod provider;

pub use actions::plugin_apply;

use super::Session;
use super::skill_plugin_meta::{extract_plugin_summary, lookup_table, plugin_meta_key};
use crate::config::AgentId;
use crate::dto::{
    PluginAction, PluginDto, PluginInstallation, PluginListDto, PluginListStatus,
    PluginsDiscoverReq, PluginsInstalledReq,
};
use crate::net::trending::GitHubRepositoryName;
use provider::Provider;
use std::collections::HashSet;
use std::hash::BuildHasher;

const RESULT_LIMIT: usize = 100;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Read {
    Installed,
    Catalog,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Problem {
    Unsupported(&'static str),
    Unavailable(&'static str),
    Failed(&'static str),
}

impl Problem {
    fn list(self) -> PluginListDto {
        let (status, message) = match self {
            Self::Unsupported(message) => (PluginListStatus::Unsupported, message),
            Self::Unavailable(message) => (PluginListStatus::Unavailable, message),
            Self::Failed(message) => (PluginListStatus::Error, message),
        };
        PluginListDto {
            status,
            message: Some(message.to_owned()),
            plugins: Vec::new(),
        }
    }
}

const BAD_DATA: Problem = Problem::Failed("The agent returned unreadable plugin data.");
const STALE: Problem = Problem::Failed(
    "This plugin or its scope changed. Refresh the list and confirm the action again.",
);

#[derive(Debug, Default)]
struct Entries {
    rows: Vec<Entry>,
    notice: Option<&'static str>,
}

impl Entries {
    fn matching(mut self, repository: GitHubRepositoryName<'_>, view: Read) -> Self {
        self.rows
            .retain(|entry| entry.matches_repository(repository));
        if view == Read::Installed {
            for entry in &mut self.rows {
                entry.row.installation = Some(PluginInstallation::Installed);
                entry.row.actions.clear();
            }
        }
        self
    }
}

#[derive(Debug)]
struct Entry {
    row: PluginDto,
    target: String,
    receipt: u64,
    content_revision: Option<String>,
    repository: Option<String>,
}

impl Entry {
    fn new(id: String, name: String) -> Self {
        Self {
            target: id.clone(),
            receipt: 0,
            content_revision: None,
            repository: None,
            row: PluginDto {
                id,
                name,
                source: None,
                version: None,
                scope: None,
                enabled: None,
                description: None,
                actions: Vec::new(),
                installation: None,
                revision: None,
                meta_key: None,
                summary: None,
                labels: Vec::new(),
                usage: None,
            },
        }
    }

    fn offer_update_if_verifiable(&mut self) {
        if self.row.version.is_some() || self.content_revision.is_some() {
            self.row.actions.push(PluginAction::Update);
        }
    }

    fn matches_repository(&self, repository: GitHubRepositoryName<'_>) -> bool {
        self.repository
            .as_deref()
            .is_some_and(|source| source.eq_ignore_ascii_case(repository.as_str()))
    }
}

pub fn plugins_installed(session: &Session, req: PluginsInstalledReq) -> PluginListDto {
    list(session, req.agent.0, Read::Installed, "", None)
}

pub fn plugins_discover(session: &Session, req: PluginsDiscoverReq) -> PluginListDto {
    if req.query.len() > 256 || req.query.chars().any(char::is_control) {
        return Problem::Failed(
            "Enter a plugin search of up to 256 bytes without control characters.",
        )
        .list();
    }
    let repository = match req.repository.as_deref() {
        Some(value) => match GitHubRepositoryName::parse(value) {
            Some(repository) => Some(repository),
            None => return Problem::Failed("Enter a GitHub repository as owner/name.").list(),
        },
        None => None,
    };
    list(
        session,
        req.agent.0,
        Read::Catalog,
        req.query.trim(),
        repository,
    )
}

fn list(
    session: &Session,
    agent: AgentId,
    view: Read,
    query: &str,
    repository: Option<GitHubRepositoryName<'_>>,
) -> PluginListDto {
    let result = match (agent, view, repository) {
        (AgentId::Cursor, Read::Catalog, None) => cursor::catalog(session).map(|e| (e, None)),
        (AgentId::Cursor, Read::Catalog, Some(repo))
            if repo.as_str().eq_ignore_ascii_case(cursor::REPOSITORY) =>
        {
            cursor::catalog(session).map(|e| (e, None))
        }
        (AgentId::Cursor | AgentId::Antigravity | AgentId::Opencode, _, Some(_)) => {
            Err(Problem::Unsupported(repository_guidance(agent)))
        }
        (_, _, Some(repo)) => provider::with_provider(session, agent, |provider| {
            let project_context = provider.project_context();
            provider
                .read_repository(repo, view, None)
                .map(|entries| (entries, project_context))
        }),
        (_, _, None) => provider::with_provider(session, agent, |provider| {
            let project_context = provider.project_context();
            provider
                .read(view)
                .map(|entries| (entries, project_context))
        }),
    };
    let (entries, project_context) = match result {
        Ok(value) => value,
        Err(problem) => return problem.list(),
    };
    let query = query.to_lowercase();
    let plugins = entries
        .rows
        .into_iter()
        .map(|entry| entry.row)
        .filter(|row| {
            repository.is_some()
                || query.is_empty()
                || [
                    Some(row.name.as_str()),
                    Some(row.id.as_str()),
                    row.source.as_deref(),
                    row.description.as_deref(),
                ]
                .into_iter()
                .flatten()
                .any(|text| text.to_lowercase().contains(&query))
        });
    let mut plugins: Vec<_> = match view {
        Read::Installed => plugins.collect(),
        Read::Catalog => plugins.take(RESULT_LIMIT).collect(),
    };
    if view == Read::Installed {
        let home = crate::paths::user_home(session.env()).unwrap_or_default();
        let table = lookup_table(session.env());
        for plugin in &mut plugins {
            plugin.summary = Some(extract_plugin_summary(
                plugin.description.as_deref(),
                plugin.source.as_deref(),
                &plugin.name,
            ));
            let (install_root, project_id) = match (plugin.scope.as_deref(), project_context.as_ref()) {
                (Some("project" | "local"), Some((id, root))) => (root.as_path(), Some(id.as_str())),
                _ => (home.as_path(), None),
            };
            let key = plugin_meta_key(
                agent,
                plugin.scope.as_deref(),
                install_root,
                project_id,
                &plugin.id,
            );
            plugin.meta_key = Some(key.clone());
            match &table {
                Some(table) => {
                    let (labels, usage) = table.get(&key).cloned().unwrap_or_default();
                    plugin.labels = labels;
                    plugin.usage = Some(usage);
                }
                None => {
                    plugin.labels = Vec::new();
                    plugin.usage = None;
                }
            }
        }
    }
    let notice = if repository.is_some() && plugins.is_empty() {
        Some(repository_guidance(agent))
    } else {
        entries.notice
    };
    PluginListDto {
        status: PluginListStatus::Ready,
        message: notice.map(str::to_owned),
        plugins,
    }
}

impl Provider<'_> {
    fn read(&self, view: Read) -> Result<Entries, Problem> {
        let entries = match self.agent {
            AgentId::Claude => claude::read(self, view),
            AgentId::Codex => codex::read(self, view),
            AgentId::Gemini | AgentId::Copilot | AgentId::Antigravity => local::read(self, view),
            AgentId::Opencode => opencode::read(self, view),
            AgentId::Cursor => Err(Problem::Unsupported(
                "Cursor’s installed plugin state is managed in Cursor. OAH has no verified read interface for it.",
            )),
        }?;
        self.bind(entries, None)
    }

    fn read_repository(
        &self,
        repository: GitHubRepositoryName<'_>,
        view: Read,
        approved_install: Option<&Entry>,
    ) -> Result<Entries, Problem> {
        let entries = match self.agent {
            AgentId::Claude => claude::repository(self, repository, view, approved_install),
            AgentId::Codex => codex::repository(self, repository, view),
            AgentId::Gemini | AgentId::Copilot => local::repository(self, repository, view),
            AgentId::Opencode | AgentId::Antigravity | AgentId::Cursor => {
                Err(Problem::Unsupported(repository_guidance(self.agent)))
            }
        }?;
        self.bind(entries, Some(repository))
    }

    fn bind(
        &self,
        mut entries: Entries,
        repository: Option<GitHubRepositoryName<'_>>,
    ) -> Result<Entries, Problem> {
        let repository = repository.map(|repo| repo.as_str().to_ascii_lowercase());
        let mut seen = HashSet::new();
        for entry in &mut entries.rows {
            if !seen.insert(entry.row.id.clone()) {
                return Err(BAD_DATA);
            }
            if !entry.row.actions.is_empty() {
                let key = self.session.agent_update_key.hash_one((
                    "plugin",
                    self.agent,
                    &self.program.source,
                    &self.version,
                    &self.location,
                    &entry.row.id,
                    &entry.target,
                    &entry.row.version,
                    entry.row.enabled,
                    &entry.row.actions,
                    entry.receipt,
                    &repository,
                ));
                entry.row.revision = Some(format!("{key:016x}"));
            }
        }
        Ok(entries)
    }
}

fn repository_guidance(agent: AgentId) -> &'static str {
    match agent {
        AgentId::Claude => "Check this repository in Claude Code’s plugin marketplace.",
        AgentId::Codex => "Check this repository in the Codex plugin marketplace.",
        AgentId::Gemini => "Check this repository in the Gemini CLI Extensions gallery.",
        AgentId::Copilot => "Check this repository in GitHub Copilot CLI’s plugin marketplaces.",
        AgentId::Opencode => "Check the repository’s OpenCode plugin installation instructions.",
        AgentId::Antigravity => "Check this repository in the Google Antigravity Marketplace.",
        AgentId::Cursor => "Check this repository in Cursor’s Marketplace.",
    }
}

fn github_origin(url: &str) -> Option<GitHubRepositoryName<'_>> {
    let name = url.strip_prefix("https://github.com/")?;
    GitHubRepositoryName::parse(name.strip_suffix(".git").unwrap_or(name))
}

fn part(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
}

fn qualified(selector: &str) -> Option<(&str, &str)> {
    selector
        .split_once('@')
        .filter(|(name, market)| part(name) && part(market))
}

fn text(value: &str, limit: usize) -> Option<String> {
    let bounded: String = value
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(limit)
        .collect();
    (!bounded.is_empty()).then_some(bounded)
}
