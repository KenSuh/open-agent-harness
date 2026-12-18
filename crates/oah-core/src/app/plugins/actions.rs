use super::{
    BAD_DATA, Entry, Problem, Provider, Read, STALE, Session, claude, part, provider, qualified,
};
use crate::config::AgentId;
use crate::dto::{
    PluginAction as Action, PluginApplyDto, PluginApplyReq, PluginApplyStatus as Status,
};
use crate::net::trending::GitHubRepositoryName;

pub fn plugin_apply(session: &Session, req: PluginApplyReq) -> PluginApplyDto {
    if !valid_id(&req) {
        return result(Status::Error, Some("The plugin target is invalid."));
    }
    let repository = match req.repository.as_deref() {
        Some(value) => match GitHubRepositoryName::parse(value) {
            Some(repo) if req.action == Action::Install => Some(repo),
            _ => {
                return result(
                    Status::Error,
                    Some("The plugin repository is invalid for this action."),
                );
            }
        },
        None => None,
    };
    if !req
        .revision
        .as_deref()
        .is_some_and(|rev| rev.len() == 16 && rev.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return result(
            Status::Error,
            Some("Refresh the plugin list and confirm the action again."),
        );
    }
    let Ok(_operation) = session.agent_maintenance.try_lock() else {
        return result(
            Status::Unavailable,
            Some("Another agent change is in progress."),
        );
    };
    match provider::with_provider(session, req.agent.0, |provider| {
        apply(provider, &req, repository)
    }) {
        Ok(result) => result,
        Err(problem) => match problem {
            Problem::Unsupported(message) => result(Status::Unsupported, Some(message)),
            Problem::Unavailable(message) => result(Status::Unavailable, Some(message)),
            Problem::Failed(message) => result(Status::Error, Some(message)),
        },
    }
}

fn valid_id(req: &PluginApplyReq) -> bool {
    let id = req.id.as_str();
    match req.agent.0 {
        AgentId::Claude => id.split_once(':').is_some_and(|(base, scope)| {
            qualified(base).is_some() && matches!(scope, "user" | "project" | "local")
        }),
        AgentId::Codex | AgentId::Copilot => qualified(id).is_some(),
        AgentId::Gemini if req.action == Action::Install => {
            GitHubRepositoryName::parse(id).is_some()
        }
        AgentId::Gemini | AgentId::Antigravity | AgentId::Opencode | AgentId::Cursor => part(id),
    }
}

fn apply(
    provider: &Provider<'_>,
    req: &PluginApplyReq,
    repository: Option<GitHubRepositoryName<'_>>,
) -> Result<PluginApplyDto, Problem> {
    let view = match req.action {
        Action::Install => Read::Catalog,
        Action::Enable | Action::Disable | Action::Update | Action::Remove => Read::Installed,
    };
    let before = match repository {
        Some(repo) => provider.read_repository(repo, view, None)?,
        None => provider.read(view)?,
    };
    let entry = before
        .rows
        .iter()
        .find(|item| item.row.id == req.id)
        .ok_or(STALE)?;
    if !entry.row.actions.contains(&req.action) {
        return Err(Problem::Unsupported(
            "The selected agent does not offer that action for this plugin.",
        ));
    }
    if entry.row.revision != req.revision {
        return Err(STALE);
    }
    provider.verify_selection()?;
    let args = arguments(provider.agent, entry, req.action)?;
    let claude_update = provider.agent == AgentId::Claude && req.action == Action::Update;
    if claude_update {
        claude::refresh_plugin_marketplace(provider, &entry.target)?;
        let refreshed = provider.read(Read::Installed)?;
        if !refreshed
            .rows
            .iter()
            .any(|current| current.row.id == req.id && current.row.revision == req.revision)
        {
            return Err(STALE);
        }
        provider.verify_selection()?;
    }
    let output = provider.apply(&args)?;
    let claude_outcome = if claude_update {
        claude::update_outcome(entry, &output.stdout)?
    } else {
        None
    };
    let after = match repository {
        Some(repo) => provider.read_repository(repo, Read::Installed, Some(entry)),
        None => provider.read(Read::Installed),
    };
    let after = after.map_err(|_| {
        Problem::Failed(
            "The command finished, but OAH could not verify the agent’s current plugin state.",
        )
    })?;
    let native_id = match (provider.agent, req.action) {
        (AgentId::Gemini, Action::Install) => entry.row.name.as_str(),
        _ => &req.id,
    };
    let current = after.rows.iter().find(|item| item.row.id == native_id);
    let verified = match req.action {
        Action::Install => current.is_some_and(|row| match repository {
            Some(repo) => row.matches_repository(repo),
            None => row.row.source == entry.row.source,
        }),
        Action::Remove => current.is_none() && after.notice.is_none(),
        Action::Enable => current.is_some_and(|row| row.row.enabled == Some(true)),
        Action::Disable => current.is_some_and(|row| row.row.enabled == Some(false)),
        Action::Update => {
            let current = current.ok_or(BAD_DATA)?;
            let version = entry.row.version.as_ref().zip(current.row.version.as_ref());
            let revision = entry
                .content_revision
                .as_ref()
                .zip(current.content_revision.as_ref());
            if version.is_none() && revision.is_none() {
                return Err(Problem::Failed(
                    "The agent did not report an installed version or revision to verify the update.",
                ));
            }
            if version.is_none_or(|(a, b)| a == b) && revision.is_none_or(|(a, b)| a == b) {
                let message = match claude_outcome {
                    Some(claude::UpdateOutcome::Updated) => {
                        return Err(Problem::Failed(
                            "Claude Code reported an update, but OAH could not verify a new installed version or revision.",
                        ));
                    }
                    Some(claude::UpdateOutcome::UpToDate) => {
                        "Claude Code reports this plugin is already up to date in the refreshed marketplace."
                    }
                    None => "The installed plugin version and revision are unchanged.",
                };
                return Ok(result(Status::Unchanged, Some(message)));
            }
            true
        }
    };
    if verified {
        if matches!(req.action, Action::Install | Action::Enable | Action::Update) {
            crate::app::skill_plugin_meta::record_plugin_invocation(
                provider.session.env(),
                provider.agent,
                native_id,
            );
        }
        Ok(result(
            Status::Applied,
            claude_update
                .then_some("Restart Claude Code to use the updated plugin in open sessions."),
        ))
    } else {
        Err(Problem::Failed(
            "The agent’s plugin state did not confirm the requested change.",
        ))
    }
}

fn arguments(agent: AgentId, entry: &Entry, action: Action) -> Result<Vec<&str>, Problem> {
    let verb = match action {
        Action::Install => {
            if agent == AgentId::Codex {
                "add"
            } else {
                "install"
            }
        }
        Action::Enable => "enable",
        Action::Disable => "disable",
        Action::Update => "update",
        Action::Remove => {
            if agent == AgentId::Codex {
                "remove"
            } else {
                "uninstall"
            }
        }
    };
    let selector = entry.target.as_str();
    match agent {
        AgentId::Codex | AgentId::Copilot if qualified(selector).is_some() => {
            Ok(vec!["plugin", verb, selector])
        }
        AgentId::Claude if qualified(selector).is_some() => {
            let scope = entry
                .row
                .scope
                .as_deref()
                .filter(|v| matches!(*v, "user" | "project" | "local"))
                .ok_or(BAD_DATA)?;
            Ok(vec!["plugin", verb, "--json", "--scope", scope, selector])
        }
        AgentId::Antigravity if action == Action::Install && qualified(selector).is_some() => {
            Ok(vec!["plugin", "install", selector])
        }
        AgentId::Antigravity if part(selector) => Ok(vec!["plugin", verb, selector]),
        AgentId::Gemini if action == Action::Install => {
            let name = GitHubRepositoryName::parse(&entry.row.id).ok_or(BAD_DATA)?;
            if name.https_url() != selector {
                return Err(BAD_DATA);
            }
            Ok(vec![
                "extensions",
                "install",
                "--consent",
                "--skip-settings",
                selector,
            ])
        }
        AgentId::Gemini if part(selector) => {
            let mut args = vec!["extensions", verb];
            if matches!(action, Action::Enable | Action::Disable) {
                args.extend(["--scope", "User"]);
            }
            args.push(selector);
            Ok(args)
        }
        AgentId::Claude
        | AgentId::Codex
        | AgentId::Copilot
        | AgentId::Antigravity
        | AgentId::Gemini => Err(BAD_DATA),
        AgentId::Opencode | AgentId::Cursor => Err(Problem::Unsupported(
            "The selected agent does not offer native plugin actions in OAH.",
        )),
    }
}

fn result(status: Status, message: Option<&str>) -> PluginApplyDto {
    PluginApplyDto {
        status,
        message: message.map(str::to_owned),
    }
}
