// Gemini CLI 어댑터: PATH·기본 폴더에서 gemini 를 찾고, 자격 증명 파일을 열지 않고 확정 부재(로그아웃)와 확인 불가(설정·로컬 파일·개인 계정·API 키)를 구분한다.
//! Gemini CLI adapter: detects `gemini` on `PATH` or documented default folders, enforces strict
//! version grammar on stdout, and classifies local sign-in state without opening credential files:
//! - `WorkspaceSignedIn`: reserved for authoritative live Workspace/Business session + org evidence
//! - `SignedOut`: conclusive absence of local credentials, accounts, auth method, and auth env vars
//! - `Unverifiable`: any configured method (`selectedType`), local file presence (including malformed
//!   or personal/consumer accounts), or env var that cannot prove an active Workspace/Business session.

use super::adapters::{AgentAdapter, profile};
use super::capability::Os;
use super::cli::DEADLINE;
use super::detection::{Detection, SignIn, Status};
use super::probe::{Probe, Resolution, Resolved};
use super::problem::{AgentError, Failure};
use super::steps::{
    VersionRun, is_strict_semver_token, resolve_agent_command, run_resolved_version,
};
use crate::config::AgentId;
use crate::dto::display_path;
use crate::paths::{Env, user_home};
use serde_json::Value;
use std::path::PathBuf;

const COMMAND: &str = "gemini";
const VERSION_ARGS: &[&str] = &["--version"];

pub(crate) struct Gemini;

/// Three-way Gemini CLI authentication classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GeminiAuthState {
    /// Confirmed Google Workspace / Business session backed by authoritative session and organization evidence.
    #[allow(dead_code)]
    WorkspaceSignedIn,
    /// Conclusive absence: no local credential/account files, no configured auth method, and no auth env vars.
    SignedOut,
    /// Cannot confirm an active Google Workspace/Business session (personal consumer account, configured
    /// method such as `selectedType`, API key / Vertex env vars, present or unreadable local metadata).
    Unverifiable,
}

fn gemini_version(line: &str) -> bool {
    is_strict_semver_token(line)
        || line
            .strip_prefix("gemini ")
            .is_some_and(is_strict_semver_token)
        || line
            .strip_prefix("gemini-cli ")
            .is_some_and(is_strict_semver_token)
}

pub(crate) fn default_folders(env: &Env, os: Os) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    if matches!(os, Os::Macos | Os::Linux)
        && let Ok(home) = user_home(env)
    {
        folders.push(home.join(".gemini").join("bin"));
        folders.push(home.join(".local").join("bin"));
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

fn gemini_dir(env: &Env) -> Option<PathBuf> {
    if let Some(custom) = env
        .non_empty("GEMINI_CLI_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        return Some(custom.join(".gemini"));
    }
    user_home(env).ok().map(|home| home.join(".gemini"))
}

fn has_auth_env(env: &Env) -> bool {
    [
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "GOOGLE_GENAI_USE_VERTEXAI",
        "GOOGLE_CLOUD_PROJECT",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "CLOUD_SHELL",
    ]
    .iter()
    .any(|var| env.non_empty(var).is_some())
}

/// Classifies Gemini CLI sign-in state conservatively using only the `Probe` seam.
/// Never opens credential/token files (`oauth_creds.json`) or infers Workspace membership from
/// email domains, `selectedType`, or environment configuration alone.
pub(crate) fn classify_auth(probe: &dyn Probe) -> GeminiAuthState {
    let env = probe.env();
    // Environment variables configure a method or key; they do not prove a live Workspace/Business
    // session, nor do they allow concluding the user is signed out.
    if has_auth_env(env) {
        return GeminiAuthState::Unverifiable;
    }

    let Some(dir) = gemini_dir(env) else {
        return GeminiAuthState::Unverifiable;
    };

    // Presence of credential or account files is checked by non-secret metadata only (never opened).
    // Even if malformed, expired, or tied to a personal consumer account, absence is not conclusive
    // and we cannot assert a verified Workspace/Business session without authoritative live evidence.
    if probe.exists(&dir.join("oauth_creds.json"))
        || probe.exists(&dir.join("google_accounts.json"))
    {
        return GeminiAuthState::Unverifiable;
    }

    // `settings.json` is non-secret configuration (`security.auth.selectedType` names a method, not a
    // session, per facts.toml [S9]). If present and unreadable/malformed or carrying any auth method,
    // leave status as Unverifiable rather than promoting to SignedIn or falsely calling SignedOut.
    let settings_path = dir.join("settings.json");
    if probe.exists(&settings_path) {
        let Some(contents) = probe.read_file(&settings_path) else {
            return GeminiAuthState::Unverifiable;
        };
        let Ok(value) = serde_json::from_str::<Value>(contents.trim_start_matches('\u{feff}'))
        else {
            return GeminiAuthState::Unverifiable;
        };
        if let Some(selected) = value.pointer("/security/auth/selectedType") {
            let configured = match selected {
                Value::Null => false,
                Value::String(text) => !text.trim().is_empty(),
                _ => true,
            };
            if configured {
                return GeminiAuthState::Unverifiable;
            }
        }
    }

    GeminiAuthState::SignedOut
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

impl AgentAdapter for Gemini {
    fn id(&self) -> AgentId {
        AgentId::Gemini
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
            VersionRun::Exited { program, exit, .. } if exit != Some(0) => Detection::failed(
                self.id(),
                None,
                shown(env, &program),
                failed(VERSION_ARGS, Failure::Exit(exit)),
            ),
            VersionRun::Exited {
                program, version, ..
            } => {
                let source = shown(env, &program);
                let validated = version.filter(|line| gemini_version(line));
                Detection::found(self.id(), Status::Ok, validated, source.unwrap_or_default())
            }
        }
    }

    fn sign_in(&self, probe: &dyn Probe, detection: &Detection) -> Result<SignIn, AgentError> {
        if detection.status != Status::Ok {
            return Ok(SignIn::Unknown);
        }
        match classify_auth(probe) {
            GeminiAuthState::WorkspaceSignedIn => Ok(SignIn::SignedIn),
            GeminiAuthState::SignedOut => Ok(SignIn::SignedOut {
                login: profile(self.id()).login,
            }),
            GeminiAuthState::Unverifiable => Ok(SignIn::Unknown),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_strict_gemini_version_strings() {
        assert!(gemini_version("0.72.1"));
        assert!(gemini_version("gemini 0.72.1"));
        assert!(gemini_version("gemini-cli 1.0.0-rc.1"));
        let synthetic_env = format!("{}={}", "GEMINI_API_KEY", "test-sentinel-value");
        assert!(!gemini_version(&synthetic_env));
        assert!(!gemini_version("error: failed to read config"));
    }
}
