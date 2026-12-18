use super::{BAD_DATA, Problem, STALE, Session};
use crate::agents::{
    Probe, Resolution, Resolved, RunError, SystemProbe, antigravity, first_line, profile,
    resolve_agent_command,
};
use crate::config::AgentId;
use crate::paths::{Env, user_home};
use crate::proc::Output;
use crate::proc::tree::{TreeError, TreeRun, run_tree};
use crate::tasks::CancelToken;
use serde::de::DeserializeOwned;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) const READ_DEADLINE: Duration = Duration::from_secs(12);
const WRITE_DEADLINE: Duration = Duration::from_secs(75);
const MAX_OUTPUT: usize = 16 * 1024 * 1024;
pub(super) const TIMEOUT: Problem =
    Problem::Failed("The agent’s plugin command did not finish in time.");

#[derive(Debug, Hash)]
pub(super) struct Location {
    directory: PathBuf,
    selection: Option<u64>,
    project_id: Option<String>,
}

pub(super) struct Provider<'a> {
    pub(super) session: &'a Session,
    pub(super) location: Location,
    pub(super) agent: AgentId,
    pub(super) program: Resolved,
    pub(super) version: String,
}

pub(super) fn with_provider<T>(
    session: &Session,
    agent: AgentId,
    work: impl FnOnce(&Provider<'_>) -> Result<T, Problem>,
) -> Result<T, Problem> {
    let env = session.env();
    let home = user_home(env)
        .map_err(|_| Problem::Unavailable("The user profile could not be located."))?;
    let location = match project_scope_applies(agent)
        .then(|| session.project_pin())
        .flatten()
    {
        Some(pin) => Location {
            directory: pin.root,
            selection: Some(pin.selection),
            project_id: Some(pin.project_id),
        },
        None => Location {
            directory: home,
            selection: None,
            project_id: None,
        },
    };
    let probe = SystemProbe::in_directory(env, &location.directory);
    let (program, version) = prepare(&probe, agent)?;
    work(&Provider {
        session,
        location,
        agent,
        program,
        version,
    })
}

fn prepare(probe: &dyn Probe, agent: AgentId) -> Result<(Resolved, String), Problem> {
    let resolution = if agent == AgentId::Antigravity {
        antigravity::resolve(probe)
    } else if agent == AgentId::Grok {
        crate::agents::grok::resolve(probe)
    } else {
        resolve_agent_command(probe, profile(agent).command.unwrap_or("cursor-agent"))
    };
    let program = match resolution {
        Resolution::Found(program) => program,
        Resolution::Missing
            if agent == AgentId::Cursor
                && crate::agents::adapter(agent).detect(probe).source.is_some() =>
        {
            return Err(Problem::Unsupported(
                "Cursor’s installed plugin state is managed in Cursor. OAH has no verified read interface for it.",
            ));
        }
        Resolution::Missing => {
            return Err(Problem::Unavailable(
                "The agent’s executable is not installed or available to OAH.",
            ));
        }
        Resolution::UnsupportedShim { .. } => {
            return Err(Problem::Unsupported(
                "OAH cannot run this agent’s launcher without a shell.",
            ));
        }
    };
    let version_args: &[&str] = match agent {
        AgentId::Copilot => &["version"],
        _ => &["--version"],
    };
    let output = probe
        .run(&program, version_args, READ_DEADLINE)
        .map_err(run_problem)?;
    if output.exit != Some(0) {
        return Err(Problem::Failed("The agent’s version could not be read."));
    }
    let version = first_line(&output.stdout)
        .or_else(|| first_line(&output.stderr))
        .ok_or(Problem::Failed("The agent did not report a version."))?;
    if !supported_version(agent, &version) {
        return Err(Problem::Unsupported(
            "This agent version has no verified plugin interface in OAH.",
        ));
    }
    Ok((program, version))
}

fn supported_version(agent: AgentId, version: &str) -> bool {
    let (version, minimum) = match agent {
        AgentId::Codex => (version.strip_prefix("codex-cli "), [0, 172, 0]),
        AgentId::Claude => (version.strip_suffix(" (Claude Code)"), [2, 1, 285]),
        AgentId::Gemini => (Some(version), [0, 71, 1]),
        AgentId::Antigravity => (Some(version), [1, 5, 21]),
        AgentId::Copilot => (
            version
                .strip_prefix("GitHub Copilot CLI ")
                .and_then(|v| v.split_whitespace().next())
                .map(|token| token.strip_suffix('.').unwrap_or(token)),
            [1, 0, 85],
        ),
        AgentId::Opencode | AgentId::Cursor | AgentId::Grok => return true,
    };
    let Some(version) = version else {
        return false;
    };
    let version = version.split(['-', '+']).next().unwrap_or_default();
    let mut parts = version
        .trim_start_matches('v')
        .split('.')
        .map(str::parse::<u64>);
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(Ok(major)), Some(Ok(minor)), Some(Ok(patch)), None) => {
            [major, minor, patch] >= minimum
        }
        _ => false,
    }
}

fn project_scope_applies(agent: AgentId) -> bool {
    !matches!(agent, AgentId::Gemini | AgentId::Antigravity)
}

impl Provider<'_> {
    pub(super) fn env(&self) -> &Env {
        self.session.env()
    }

    pub(super) fn selected_project(&self) -> Option<&Path> {
        self.location
            .selection
            .map(|_| self.location.directory.as_path())
    }

    pub(super) fn project_context(&self) -> Option<(String, PathBuf)> {
        self.location
            .project_id
            .as_ref()
            .map(|id| (id.clone(), self.location.directory.clone()))
    }

    pub(super) fn directory(&self) -> &Path {
        &self.location.directory
    }

    /// Resolves the effective profile/config root for a provider, honoring an environment
    /// variable override (resolved against `self.directory()` if relative) or falling back
    /// to `<user_home>/<default_segments...>`.
    pub(super) fn config_root(&self, env_var: &str, default_segments: &[&str]) -> PathBuf {
        if !env_var.is_empty()
            && let Some(value) = self.env().non_empty(env_var)
        {
            let path = PathBuf::from(value);
            return if path.is_absolute() {
                path
            } else {
                self.directory().join(path)
            };
        }
        let mut path = user_home(self.env()).unwrap_or_default();
        path.extend(default_segments);
        path
    }

    pub(super) fn verify_selection(&self) -> Result<(), Problem> {
        if !project_scope_applies(self.agent) {
            return Ok(());
        }
        match (self.location.selection, self.session.project_pin()) {
            (None, None) => Ok(()),
            (Some(selection), Some(current)) if selection == current.selection => {
                let root = current.pin.map_err(|_| Problem::Failed(
                    "OAH cannot verify the open project for this plugin action. Open a different project and try again.",
                ))?;
                root.verify_selection().map_err(|_| STALE)
            }
            _ => Err(STALE),
        }
    }

    pub(super) fn json<T: DeserializeOwned>(&self, args: &[&str]) -> Result<T, Problem> {
        self.json_output(args, READ_DEADLINE, false)
    }

    pub(super) fn json_output<T: DeserializeOwned>(
        &self,
        args: &[&str],
        deadline: Duration,
        json_on_stderr: bool,
    ) -> Result<T, Problem> {
        let output = self.run(args, deadline)?;
        let body = if json_on_stderr && output.stdout.iter().all(u8::is_ascii_whitespace) {
            &output.stderr
        } else {
            &output.stdout
        };
        serde_json::from_slice(body).map_err(|_| BAD_DATA)
    }

    pub(super) fn apply(&self, args: &[&str]) -> Result<Output, Problem> {
        self.run(args, WRITE_DEADLINE)
    }

    pub(super) fn run(&self, args: &[&str], deadline: Duration) -> Result<Output, Problem> {
        let (program, fixed) = self.program.argv.split_first().ok_or(BAD_DATA)?;
        let args: Vec<_> = fixed
            .iter()
            .map(OsString::as_os_str)
            .chain(args.iter().map(OsStr::new))
            .collect();
        let env: Vec<_> = self
            .env()
            .vars()
            .map(|(key, val)| (key.to_os_string(), val.to_os_string()))
            .collect();
        let command = TreeRun {
            program: Path::new(program),
            args: &args,
            env: &env,
            cwd: self.directory(),
            deadline,
            stdout_limit: MAX_OUTPUT,
            stderr_limit: MAX_OUTPUT,
            grace: Duration::from_secs(1),
        };
        let output = run_tree(&command, &CancelToken::new()).map_err(|error| match error {
            TreeError::Timeout => TIMEOUT,
            TreeError::TooLarge => {
                Problem::Failed("The agent returned more plugin data than OAH can read.")
            }
            TreeError::NotAbsolute
            | TreeError::Spawn(_)
            | TreeError::Cancelled
            | TreeError::Wait(_) => {
                Problem::Failed("The agent’s plugin command could not be completed.")
            }
        })?;
        if output.status.success() {
            Ok(output)
        } else {
            Err(Problem::Failed(
                "The agent’s plugin command reported a failure.",
            ))
        }
    }
}

fn run_problem(error: RunError) -> Problem {
    match error {
        RunError::TimedOut => TIMEOUT,
        RunError::Launch(_) => {
            Problem::Failed("The agent’s plugin command could not be completed.")
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/support/fake_agents.rs"]
mod fake_agents;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::Os;
    use fake_agents::FakeProbe;

    #[test]
    fn antigravity_prepares_the_windows_default_executable_outside_path() {
        let local = std::env::temp_dir().join("oah-provider-fixture");
        let bin = local.join("agy").join("bin");
        let executable = bin.join("agy.exe");
        let probe = FakeProbe::new(Os::Windows)
            .env("LOCALAPPDATA", &local.to_string_lossy())
            .located("agy", &bin, &executable.to_string_lossy())
            .run(
                &format!("{} --version", executable.display()),
                Some(0),
                "1.5.21",
                "",
            );
        let (program, version) = prepare(&probe, AgentId::Antigravity).unwrap();
        assert_eq!(program.source, executable);
        assert_eq!(version, "1.5.21");
    }

    #[test]
    fn copilot_windows_version_accepts_one_period_and_enforces_the_floor() {
        for (line, supported) in [
            ("GitHub Copilot CLI 1.0.85.\r\n", true),
            ("GitHub Copilot CLI 1.0.117\r\n", true),
            ("GitHub Copilot CLI 1.0.84.\r\n", false),
            ("GitHub Copilot CLI 1.0.117..\r\n", false),
            ("Some other tool 1.0.117.\r\n", false),
        ] {
            let probe = FakeProbe::new(Os::Windows)
                .program("copilot", "C:\\native\\copilot.exe")
                .run("C:\\native\\copilot.exe version", Some(0), line, "");
            let result = prepare(&probe, AgentId::Copilot);
            if supported {
                assert!(result.is_ok(), "{line:?}: {result:?}");
            } else {
                assert!(matches!(result, Err(Problem::Unsupported(_))), "{line:?}");
            }
        }
    }
}
