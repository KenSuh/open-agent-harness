use super::super::WikiError;
use crate::Error;
use crate::agents::{Probe, Resolution, Resolved, SystemProbe, resolve_agent_command};
use crate::app::Ctx;
use crate::config::AgentId;
use crate::proc::tree::{TreeError, TreeRun, run_tree_input};
use serde::Deserialize;
use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::time::Duration;

const DEADLINE: Duration = Duration::from_secs(120);
const STREAM_LIMIT: usize = 512 * 1024;
const HELP_TIMEOUT: Duration = Duration::from_secs(5);
const CLAUDE_ARGS: &[&str] = &[
    "--print",
    "--restricted",
    "--safe-mode",
    "--settings",
    r#"{"disableAllHooks":true}"#,
    "--tools",
    "",
    "--strict-mcp-config",
    "--mcp-config",
    r#"{"mcpServers":{}}"#,
    "--disallowed-tools",
    "mcp__*",
    "--disable-slash-commands",
    "--no-chrome",
    "--no-session-persistence",
    "--output-format",
    "json",
];
const CODEX_ARGS: &[&str] = &[
    "exec",
    "--ignore-user-config",
    "--ignore-rules",
    "--ephemeral",
    "--skip-git-repo-check",
    "--sandbox",
    "read-only",
    "--disable",
    "shell_tool",
    "--disable",
    "unified_exec",
    "--disable",
    "apps",
    "--disable",
    "plugins",
    "--disable",
    "image_generation",
    "--disable",
    "view_image",
    "--disable",
    "browser_use",
    "--disable",
    "browser_use_external",
    "--disable",
    "browser_use_full_cdp_access",
    "--disable",
    "computer_use",
    "--disable",
    "in_app_browser",
    "--disable",
    "in_app_local_automation",
    "--disable",
    "hooks",
    "--disable",
    "tool_suggest",
    "--disable",
    "skill_mcp_dependency_install",
    "--disable",
    "code_mode_host",
    "--disable",
    "remote_plugin",
    "--disable",
    "multi_agent",
    "--disable",
    "multi_agent_v2",
    "-c",
    "approval_policy=\"never\"",
    "-c",
    "web_search=\"disabled\"",
    "-c",
    "mcp_servers={}",
    "-c",
    "project_doc_max_bytes=0",
    "--json",
    "-",
];

pub(super) struct ImportAgent {
    id: AgentId,
    program: Resolved,
    args: &'static [&'static str],
}

#[derive(Deserialize)]
struct Reply {
    is_error: bool,
    result: Option<String>,
}

pub(super) fn available(ctx: &Ctx<'_>, id: AgentId) -> Option<ImportAgent> {
    let (command, args, help_args) = match id {
        AgentId::Claude => ("claude", CLAUDE_ARGS, &["--help"][..]),
        AgentId::Codex => ("codex", CODEX_ARGS, &["exec", "--help"][..]),
        _ => return None,
    };
    let probe = SystemProbe::new(ctx.env);
    let Resolution::Found(program) = resolve_agent_command(&probe, command) else {
        return None;
    };
    let help = probe.run(&program, help_args, HELP_TIMEOUT).ok()?;
    if help.exit != Some(0) {
        return None;
    }
    let has_required_flags = args.iter().filter(|arg| arg.starts_with("--")).all(|flag| {
        help.stdout
            .split_whitespace()
            .any(|word| word.trim_end_matches(',') == *flag)
    });
    if !has_required_flags {
        return None;
    }
    if id == AgentId::Codex {
        let mut check: Vec<_> = args
            .windows(2)
            .filter(|pair| pair[0] == "--disable")
            .flatten()
            .copied()
            .collect();
        check.extend(["features", "list"]);
        if probe.run(&program, &check, HELP_TIMEOUT).ok()?.exit != Some(0) {
            return None;
        }
    }
    Some(ImportAgent { id, program, args })
}

pub(super) fn review(
    ctx: &Ctx<'_>,
    agent: &ImportAgent,
    scratch: &Path,
    text: &[u8],
) -> Result<String, Error> {
    ctx.cancel.check()?;
    let (first, fixed) = agent
        .program
        .argv
        .split_first()
        .ok_or(WikiError::ImportInvalid(
            "the selected agent cannot be started",
        ))?;
    let args: Vec<_> = fixed
        .iter()
        .map(OsString::as_os_str)
        .chain(agent.args.iter().map(OsStr::new))
        .collect();
    let env = environment(ctx, agent.id);
    let output = run_tree_input(
        &TreeRun {
            program: Path::new(first),
            args: &args,
            env: &env,
            cwd: scratch,
            deadline: DEADLINE,
            stdout_limit: STREAM_LIMIT,
            stderr_limit: STREAM_LIMIT,
            grace: Duration::from_millis(120),
        },
        ctx.cancel,
        text,
    );
    let output = match output {
        Ok(output) if output.status.success() => output,
        Err(TreeError::Cancelled) => {
            ctx.cancel.check()?;
            return Err(WikiError::ImportInvalid("the selected agent stopped").into());
        }
        Err(TreeError::Timeout) => {
            return Err(WikiError::ImportInvalid("the selected agent timed out").into());
        }
        Ok(output) => {
            if authentication_failed(&output.stdout, &output.stderr) {
                return Err(WikiError::ImportInvalid(
                    "the selected agent is signed out for background use; sign in again or choose another agent",
                ).into());
            }
            return Err(WikiError::ImportInvalid(
                "the selected agent exited before completing the analysis; try again or choose another agent",
            ).into());
        }
        Err(TreeError::TooLarge) => return Err(WikiError::ImportInvalid(
            "the selected agent returned too much output; choose fewer documents or another agent",
        ).into()),
        Err(_) => return Err(WikiError::ImportInvalid(
            "the selected agent could not start or finish; check its installation or choose another agent",
        ).into()),
    };
    let invalid =
        WikiError::ImportInvalid("the selected agent returned no usable document analysis");
    let answer = match agent.id {
        AgentId::Claude => serde_json::from_slice::<Reply>(&output.stdout)
            .ok()
            .and_then(|reply| match reply {
                Reply {
                    is_error: false,
                    result: Some(result),
                } => Some(result),
                _ => None,
            }),
        AgentId::Codex => codex_answer(&output.stdout),
        _ => None,
    };
    answer.ok_or_else(|| invalid.into())
}

fn authentication_failed(stdout: &[u8], stderr: &[u8]) -> bool {
    [stdout, stderr].iter().any(|bytes| {
        let message = String::from_utf8_lossy(bytes).to_ascii_lowercase();
        [
            "not logged in",
            "please run /login",
            "authentication_error",
            "not authenticated",
        ]
        .iter()
        .any(|marker| message.contains(marker))
    })
}

fn codex_answer(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut last = None;
    let mut completed = false;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let event: serde_json::Value = serde_json::from_str(line).ok()?;
        match event.get("type")?.as_str()? {
            "turn.completed" => completed = true,
            "turn.failed" | "error" => return None,
            "item.completed" if event["item"]["type"] == "agent_message" => {
                last = event["item"]["text"].as_str().map(str::to_owned);
            }
            _ => {}
        }
    }
    last.filter(|_| completed)
}

fn environment(ctx: &Ctx<'_>, agent: AgentId) -> Vec<(OsString, OsString)> {
    let keys = [
        "PATH",
        "HOME",
        "USERPROFILE",
        "USER",
        "USERNAME",
        "LOGNAME",
        "APPDATA",
        "LOCALAPPDATA",
        "PROGRAMDATA",
        "SYSTEMROOT",
        "WINDIR",
        "LANG",
        "LC_ALL",
        "TEMP",
        "TMPDIR",
        "TMP",
    ];
    let agent_keys: &[_] = match agent {
        AgentId::Claude => &["CLAUDE_CONFIG_DIR", "ANTHROPIC_API_KEY"],
        AgentId::Codex => &["CODEX_HOME", "OPENAI_API_KEY", "CODEX_API_KEY"],
        _ => &[],
    };
    ctx.env
        .vars()
        .filter_map(|(name, value)| {
            let name_upper = name.to_str()?.to_ascii_uppercase();
            (keys.contains(&name_upper.as_str()) || agent_keys.contains(&name_upper.as_str()))
                .then(|| (name.to_owned(), value.to_owned()))
        })
        .collect()
}

pub(super) fn private_working_directory(project: &Path) -> Result<tempfile::TempDir, Error> {
    let failure =
        WikiError::ImportInvalid("could not prepare a private working folder for the agent");
    let scratch = tempfile::Builder::new()
        .prefix("oah-wiki-agent-")
        .tempdir()
        .map_err(|_| failure.clone())?;
    let resolved = scratch.path().canonicalize().map_err(|_| failure.clone())?;
    if resolved.starts_with(project) || resolved.ancestors().any(|path| path.join(".git").exists())
    {
        return Err(failure.into());
    }
    Ok(scratch)
}
