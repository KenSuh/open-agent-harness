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
use crate::config::AgentId;
use crate::dto::{
    PluginAction, PluginDto, PluginListDto, PluginListStatus, PluginsDiscoverReq,
    PluginsInstalledReq,
};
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

#[derive(Debug, Default)]
struct Entries {
    rows: Vec<Entry>,
    notice: Option<&'static str>,
}

#[derive(Debug)]
struct Entry {
    row: PluginDto,
    target: String,
    receipt: u64,
    content_revision: Option<String>,
}

impl Entry {
    fn new(id: String, name: String) -> Self {
        Self {
            target: id.clone(),
            receipt: 0,
            content_revision: None,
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
            },
        }
    }

    fn offer_update_if_verifiable(&mut self) {
        if self.row.version.is_some() || self.content_revision.is_some() {
            self.row.actions.push(PluginAction::Update);
        }
    }
}

pub fn plugins_installed(session: &Session, req: PluginsInstalledReq) -> PluginListDto {
    list(session, req.agent.0, Read::Installed, "")
}

pub fn plugins_discover(session: &Session, req: PluginsDiscoverReq) -> PluginListDto {
    if req.query.len() > 256 || req.query.chars().any(char::is_control) {
        return Problem::Failed(
            "Enter a plugin search of up to 256 bytes without control characters.",
        )
        .list();
    }
    list(session, req.agent.0, Read::Catalog, req.query.trim())
}

fn list(session: &Session, agent: AgentId, view: Read, query: &str) -> PluginListDto {
    let result = match (agent, view) {
        (AgentId::Cursor, Read::Catalog) => cursor::catalog(session),
        _ => provider::with_provider(session, agent, |provider| provider.read(view)),
    };
    let entries = match result {
        Ok(entries) => entries,
        Err(problem) => return problem.list(),
    };
    let query = query.to_lowercase();
    let plugins = entries
        .rows
        .into_iter()
        .map(|entry| entry.row)
        .filter(|row| {
            query.is_empty()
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
    let plugins = match view {
        Read::Installed => plugins.collect(),
        Read::Catalog => plugins.take(RESULT_LIMIT).collect(),
    };
    PluginListDto {
        status: PluginListStatus::Ready,
        message: entries.notice.map(str::to_owned),
        plugins,
    }
}

impl Provider<'_> {
    fn read(&self, view: Read) -> Result<Entries, Problem> {
        let mut entries = match self.agent {
            AgentId::Claude => claude::read(self, view),
            AgentId::Codex => codex::read(self, view),
            AgentId::Gemini | AgentId::Copilot | AgentId::Antigravity => local::read(self, view),
            AgentId::Opencode => opencode::read(self, view),
            AgentId::Cursor => Err(Problem::Unsupported(
                "Cursor’s installed plugin state is managed in Cursor. OAH has no verified read interface for it.",
            )),
        }?;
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
                ));
                entry.row.revision = Some(format!("{key:016x}"));
            }
        }
        Ok(entries)
    }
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
