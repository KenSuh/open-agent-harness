// Grok 어댑터: PATH 또는 ~/.grok/bin·~/.local/bin 의 grok 을 --version 으로 확인하고, API 키 또는 `grok models` 출력으로 로그인 상태를 판정한다.
//! Grok CLI adapter: detects `grok` on `PATH` or in its documented default install folders (`~/.grok/bin`,
//! `~/.local/bin`, Windows `%USERPROFILE%\.grok\bin` / `%LOCALAPPDATA%\grok\bin`), verifies the `grok ` version
//! line, and checks sign-in via `XAI_API_KEY`/`GROK_API_KEY` or `grok models` without retaining credentials.

use super::adapters::{AgentAdapter, profile};
use super::capability::Os;
use super::cli::DEADLINE;
use super::detection::{Detection, SignIn, Status};
use super::probe::{Probe, Resolution, Resolved, RunError};
use super::problem::{AgentError, Failure};
use super::steps::{VersionRun, resolve_agent_command, run_resolved_version, strip_ansi};
use crate::config::AgentId;
use crate::dto::display_path;
use crate::paths::{Env, user_home};
use std::path::PathBuf;

const COMMAND: &str = "grok";
const VERSION_ARGS: &[&str] = &["--version"];
const MODELS_ARGS: &[&str] = &["models"];

pub(crate) struct Grok;

fn grok_identity(line: &str) -> bool {
    line.starts_with("grok ")
}

/// Default install folders for `grok` outside `PATH`.
pub(crate) fn default_folders(env: &Env, os: Os) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    match os {
        Os::Windows => {
            if let Ok(home) = user_home(env) {
                folders.push(home.join(".grok").join("bin"));
            }
            if let Some(local) = env
                .non_empty("LOCALAPPDATA")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
            {
                folders.push(local.join("grok").join("bin"));
            }
        }
        Os::Macos | Os::Linux => {
            if let Ok(home) = user_home(env) {
                folders.push(home.join(".grok").join("bin"));
                folders.push(home.join(".local").join("bin"));
            }
        }
    }
    folders
}

pub(crate) fn resolve(probe: &dyn Probe) -> Resolution {
    match resolve_agent_command(probe, COMMAND) {
        Resolution::Missing => default_folders(probe.env(), probe.os())
            .into_iter()
            .map(|folder| probe.resolve_in(COMMAND, &folder))
            .find(|found| !matches!(found, Resolution::Missing))
            .unwrap_or(Resolution::Missing),
        other => other,
    }
}

fn failed(args: &[&str], failure: Failure) -> AgentError {
    AgentError::ProbeFailed {
        command: format!("{COMMAND} {}", args.join(" ")),
        failure,
    }
}

fn shown(env: &Env, program: &Resolved) -> Option<String> {
    Some(display_path(env, &program.source))
}

fn has_api_key(env: &Env) -> bool {
    env.non_empty("XAI_API_KEY").is_some() || env.non_empty("GROK_API_KEY").is_some()
}

fn has_auth_file(probe: &dyn Probe) -> bool {
    let Ok(home) = user_home(probe.env()) else {
        return false;
    };
    let path = home.join(".grok").join("auth.json");
    let Some(contents) = probe.read_file(&path) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(contents.trim_start_matches('\u{feff}'))
    else {
        return false;
    };
    value.as_object().is_some_and(|map| {
        !map.is_empty()
            && map.values().any(|v| {
                v.as_str().is_some_and(|s| !s.trim().is_empty())
                    || v.as_object().is_some_and(|obj| !obj.is_empty())
            })
    })
}

fn indicates_signed_out(text: &str) -> bool {
    let lower = strip_ansi(text).to_ascii_lowercase();
    [
        "not authenticated",
        "not logged in",
        "not signed in",
        "unauthorized",
        "authentication required",
        "login required",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn indicates_model_list(stdout: &str) -> bool {
    let plain = strip_ansi(stdout);
    plain.lines().any(|line| {
        let trimmed = line.trim();
        trimmed.starts_with("Default model:")
            || trimmed.starts_with("Available models:")
            || trimmed.starts_with("- ")
            || trimmed.starts_with("* ")
    })
}

impl AgentAdapter for Grok {
    fn id(&self) -> AgentId {
        AgentId::Grok
    }

    fn detect(&self, probe: &dyn Probe) -> Detection {
        let env = probe.env();
        match run_resolved_version(probe, resolve(probe), VERSION_ARGS, DEADLINE) {
            VersionRun::Missing => Detection::missing(self.id()),
            VersionRun::UnsupportedShim { path, reason } => {
                let source = Some(display_path(env, &path));
                Detection::failed(
                    self.id(),
                    None,
                    source,
                    AgentError::UnsupportedShim { path, reason },
                )
            }
            VersionRun::Launch { program, reason } => Detection::failed(
                self.id(),
                None,
                shown(env, &program),
                failed(VERSION_ARGS, Failure::Launch(reason)),
            ),
            VersionRun::TimedOut { program } => Detection::failed(
                self.id(),
                None,
                shown(env, &program),
                failed(VERSION_ARGS, Failure::TimedOut(DEADLINE)),
            ),
            VersionRun::Exited {
                program,
                exit,
                version,
            } if exit != Some(0) => Detection::failed(
                self.id(),
                version,
                shown(env, &program),
                failed(VERSION_ARGS, Failure::Exit(exit)),
            ),
            VersionRun::Exited {
                program, version, ..
            } => {
                let source = shown(env, &program);
                if !version.as_deref().is_some_and(grok_identity) {
                    let name = profile(self.id()).name;
                    let problem = AgentError::Unidentified {
                        name,
                        source: program.source,
                    };
                    return Detection::failed(self.id(), None, source, problem);
                }
                Detection::found(self.id(), Status::Ok, version, source.unwrap_or_default())
            }
        }
    }

    fn sign_in(&self, probe: &dyn Probe, detection: &Detection) -> Result<SignIn, AgentError> {
        if detection.status != Status::Ok {
            return Ok(SignIn::Unknown);
        }
        if has_api_key(probe.env()) {
            return Ok(SignIn::SignedIn);
        }
        let Resolution::Found(program) = resolve(probe) else {
            return Ok(SignIn::Unknown);
        };
        match probe.run(&program, MODELS_ARGS, DEADLINE) {
            Ok(output) => {
                if indicates_signed_out(&output.stdout) || indicates_signed_out(&output.stderr) {
                    Ok(SignIn::SignedOut {
                        login: profile(self.id()).login,
                    })
                } else if (output.exit == Some(0) && indicates_model_list(&output.stdout))
                    || has_auth_file(probe)
                {
                    Ok(SignIn::SignedIn)
                } else {
                    Ok(SignIn::Unknown)
                }
            }
            Err(RunError::Launch(reason)) => Err(failed(MODELS_ARGS, Failure::Launch(reason))),
            Err(RunError::TimedOut) => Err(failed(MODELS_ARGS, Failure::TimedOut(DEADLINE))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_grok_version_and_signed_out_output() {
        assert!(grok_identity("grok 1.0.112 (87734434fd21) [stable]"));
        assert!(!grok_identity("other-tool 1.0.0"));
        assert!(indicates_signed_out("You are not authenticated.\n\nDefault model: grok-4.5"));
        assert!(!indicates_signed_out("Default model: grok-4.5\nAvailable models:\n  * grok-4.5 (default)"));
        assert!(indicates_model_list("Default model: grok-4.5\nAvailable models:\n  - grok-4.6"));
    }
}
