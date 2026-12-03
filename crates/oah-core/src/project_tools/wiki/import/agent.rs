use super::super::WikiError;
use crate::Error;
use crate::agents::{Probe, Resolution, Resolved, SystemProbe, resolve_agent_command};
use crate::app::Ctx;
use crate::config::AgentId;
use crate::proc::tree::{TreeError, TreeRun, run_tree_input};
use serde_json::Value;
use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::time::Duration;

const DEADLINE: Duration = Duration::from_secs(120);
const STREAM_LIMIT: usize = 512 * 1024;
const HELP_TIMEOUT: Duration = Duration::from_secs(5);

const CLAUDE_ARGS: &[&str] = &[
    "--print",
    "--restricted",
    "--tools",
    "",
    "--strict-mcp-config",
    "--mcp-config",
    r#"{"mcpServers":{}}"#,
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
    "--skip-git-repo-check",
    "--ephemeral",
    "--sandbox",
    "read-only",
    "--config",
    "mcp_servers={}",
    "--config",
    "project_doc_max_bytes=0",
    "--config",
    "approval_policy=\"never\"",
    "--config",
    "web_search=\"disabled\"",
    "--json",
];

const CODEX_TOOL_AND_HOOK_FEATURES: &[&str] = &[
    "shell_tool",
    "unified_exec",
    "multi_agent",
    "multi_agent_v2",
    "plugins",
    "remote_plugin",
    "apps",
    "hooks",
    "view_image",
    "browser_annotation_api",
    "browser_use",
    "browser_use_external",
    "browser_use_full_cdp_access",
    "in_app_browser",
    "computer_use",
    "image_generation",
    "skill_search",
    "skill_mcp_dependency_install",
    "sleep_tool",
    "goals",
    "code_mode",
    "code_mode_host",
];

#[derive(Clone, Copy)]
pub(super) enum Agent {
    Claude,
    Codex,
}

impl Agent {
    pub(super) fn for_id(id: AgentId) -> Option<Self> {
        match id {
            AgentId::Claude => Some(Self::Claude),
            AgentId::Codex => Some(Self::Codex),
            AgentId::Gemini
            | AgentId::Copilot
            | AgentId::Opencode
            | AgentId::Antigravity
            | AgentId::Cursor => None,
        }
    }

    fn command(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub(super) fn available(self, ctx: &Ctx<'_>) -> Option<Resolved> {
        let probe = SystemProbe::new(ctx.env);
        let Resolution::Found(program) = resolve_agent_command(&probe, self.command()) else {
            return None;
        };
        let help: &[&str] = match self {
            Self::Claude => &["--help"],
            Self::Codex => &["exec", "--help"],
        };
        let help = probe.run(&program, help, HELP_TIMEOUT).ok()?;
        if help.exit != Some(0) {
            return None;
        }
        self.arguments()
            .into_iter()
            .filter(|arg| arg.starts_with("--"))
            .all(|flag| {
                help.stdout
                    .split_whitespace()
                    .any(|word| word.trim_end_matches(',') == flag)
            })
            .then_some(program)
    }

    fn arguments(self) -> Vec<&'static str> {
        match self {
            Self::Claude => CLAUDE_ARGS.to_vec(),
            Self::Codex => CODEX_ARGS
                .iter()
                .copied()
                .chain(
                    CODEX_TOOL_AND_HOOK_FEATURES
                        .iter()
                        .flat_map(|feature| ["--disable", *feature]),
                )
                .chain(["-"])
                .collect(),
        }
    }

    pub(super) fn review(
        self,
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
            .chain(self.arguments().into_iter().map(OsStr::new))
            .collect();
        let env = self.env(ctx);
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
        self.response(&output.stdout).ok_or_else(|| {
            WikiError::ImportInvalid("the selected agent returned no usable document analysis")
                .into()
        })
    }

    fn env(self, ctx: &Ctx<'_>) -> Vec<(OsString, OsString)> {
        let provider: &[&str] = match self {
            Self::Claude => &["CLAUDE_CONFIG_DIR", "ANTHROPIC_API_KEY"],
            Self::Codex => &["CODEX_HOME", "OPENAI_API_KEY"],
        };
        let common = [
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
                (common.contains(&name_upper.as_str()) || provider.contains(&name_upper.as_str()))
                    .then(|| (name.to_owned(), value.to_owned()))
            })
            .collect()
    }

    fn response(self, output: &[u8]) -> Option<String> {
        match self {
            Self::Claude => {
                let reply: Value = serde_json::from_slice(output).ok()?;
                (reply.get("is_error").and_then(Value::as_bool) == Some(false))
                    .then(|| reply.get("result")?.as_str().map(str::to_owned))?
            }
            Self::Codex => {
                let mut answer = None;
                let mut complete = false;
                for line in std::str::from_utf8(output)
                    .ok()?
                    .lines()
                    .filter(|line| !line.is_empty())
                {
                    let event: Value = serde_json::from_str(line).ok()?;
                    match event.get("type")?.as_str()? {
                        "turn.completed" => complete = true,
                        "turn.failed" | "error" => return None,
                        "item.completed" => {
                            let item = event.get("item")?;
                            match item.get("type")?.as_str()? {
                                "agent_message" => {
                                    answer = item.get("text")?.as_str().map(str::to_owned)
                                }
                                "reasoning" | "plan" => {}
                                _ => return None,
                            }
                        }
                        _ => {}
                    }
                }
                if complete { answer } else { None }
            }
        }
    }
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
