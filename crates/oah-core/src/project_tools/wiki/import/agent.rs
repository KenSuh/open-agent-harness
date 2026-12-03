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
const ARGS: &[&str] = &[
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

#[derive(Deserialize)]
struct Reply {
    is_error: bool,
    result: Option<String>,
}

pub(super) fn available(ctx: &Ctx<'_>, id: AgentId) -> Option<Resolved> {
    if id != AgentId::Claude {
        return None;
    }
    let probe = SystemProbe::new(ctx.env);
    let Resolution::Found(program) = resolve_agent_command(&probe, "claude") else {
        return None;
    };
    let help = probe.run(&program, &["--help"], HELP_TIMEOUT).ok()?;
    if help.exit != Some(0) {
        return None;
    }
    ARGS.iter()
        .filter(|arg| arg.starts_with("--"))
        .all(|flag| {
            help.stdout
                .split_whitespace()
                .any(|word| word.trim_end_matches(',') == *flag)
        })
        .then_some(program)
}

pub(super) fn review(
    ctx: &Ctx<'_>,
    program: &Resolved,
    scratch: &Path,
    text: &[u8],
) -> Result<String, Error> {
    ctx.cancel.check()?;
    let (first, fixed) = program.argv.split_first().ok_or(WikiError::ImportInvalid(
        "the selected agent cannot be started",
    ))?;
    let args: Vec<_> = fixed
        .iter()
        .map(OsString::as_os_str)
        .chain(ARGS.iter().map(OsStr::new))
        .collect();
    let env = environment(ctx);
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
        Ok(_) | Err(_) => {
            return Err(WikiError::ImportInvalid(
                "the selected agent could not analyze the documents; check its sign-in and try again",
            ).into());
        }
    };
    let invalid =
        WikiError::ImportInvalid("the selected agent returned no usable document analysis");
    let reply: Reply = serde_json::from_slice(&output.stdout).map_err(|_| invalid.clone())?;
    match reply {
        Reply {
            is_error: false,
            result: Some(result),
        } => Ok(result),
        _ => Err(invalid.into()),
    }
}

fn environment(ctx: &Ctx<'_>) -> Vec<(OsString, OsString)> {
    let keys = [
        "CLAUDE_CONFIG_DIR",
        "ANTHROPIC_API_KEY",
        "PATH",
        "HOME",
        "USERPROFILE",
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
    ctx.env
        .vars()
        .filter_map(|(name, value)| {
            let name_upper = name.to_str()?.to_ascii_uppercase();
            keys.contains(&name_upper.as_str())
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
