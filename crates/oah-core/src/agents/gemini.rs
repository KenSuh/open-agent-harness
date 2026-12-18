// Gemini CLI 어댑터: PATH·기본 폴더에서 gemini 를 찾고, Google Workspace/Business 세션·로그아웃·확인 불가(개인 계정 포함) 세 상태를 구분한다.
//! Gemini CLI adapter: detects `gemini` on `PATH` or documented default folders, and classifies local
//! auth state into three distinct outcomes without retaining any email or token:
//! - `WorkspaceSignedIn` (confirmed Google Workspace / Business or Vertex AI / Cloud Shell session)
//! - `SignedOut` (no credentials or active session)
//! - `Unverifiable` (personal consumer account such as `@gmail.com`, API key only, or ambiguous state)

use super::adapters::{AgentAdapter, profile};
use super::capability::Os;
use super::cli::DEADLINE;
use super::detection::{Detection, SignIn, Status};
use super::probe::{Probe, Resolution, Resolved};
use super::problem::{AgentError, Failure};
use super::steps::{VersionRun, resolve_agent_command, run_resolved_version};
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
    /// Confirmed Google Workspace / Business (or Vertex AI / Cloud Shell) session.
    WorkspaceSignedIn,
    /// Explicitly not logged in (no OAuth credentials, no active account, no enterprise env).
    SignedOut,
    /// Cannot confirm a Workspace/Business session (e.g., personal consumer account, API key only, or unreadable metadata).
    Unverifiable,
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

fn read_json(probe: &dyn Probe, path: &std::path::Path) -> Option<Value> {
    let contents = probe.read_file(path)?;
    serde_json::from_str(contents.trim_start_matches('\u{feff}')).ok()
}

fn is_truthy_env(env: &Env, name: &str) -> bool {
    env.non_empty(name)
        .and_then(|v| v.to_str())
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

/// Classifies an email address as a Google Workspace / Business domain (non-consumer) without storing it.
fn is_workspace_email(email: &str) -> bool {
    let trimmed = email.trim();
    let Some((local, domain)) = trimmed.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') || !domain.contains('.') {
        return false;
    }
    let lower = domain.to_ascii_lowercase();
    !matches!(lower.as_str(), "gmail.com" | "googlemail.com")
}

fn has_oauth_token(oauth: &Value) -> bool {
    let Some(map) = oauth.as_object() else {
        return false;
    };
    ["access_token", "refresh_token", "id_token"]
        .iter()
        .any(|key| {
            map.get(*key)
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty())
        })
}

/// Classifies Gemini CLI sign-in state using only the `Probe` seam (env + local config files).
pub(crate) fn classify_auth(probe: &dyn Probe) -> GeminiAuthState {
    let env = probe.env();
    // 1. Enterprise Vertex AI environment configuration.
    if is_truthy_env(env, "GOOGLE_GENAI_USE_VERTEXAI")
        && (env.non_empty("GOOGLE_CLOUD_PROJECT").is_some()
            || env.non_empty("GOOGLE_APPLICATION_CREDENTIALS").is_some())
    {
        return GeminiAuthState::WorkspaceSignedIn;
    }

    let Some(dir) = gemini_dir(env) else {
        return if env.non_empty("GEMINI_API_KEY").is_some()
            || env.non_empty("GOOGLE_API_KEY").is_some()
        {
            GeminiAuthState::Unverifiable
        } else {
            GeminiAuthState::SignedOut
        };
    };

    let settings = read_json(probe, &dir.join("settings.json"));
    let selected_type = settings
        .as_ref()
        .and_then(|v| v.pointer("/security/auth/selectedType"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Enterprise auth methods selected in settings.json.
    if matches!(
        selected_type,
        Some("vertex-ai" | "cloud-shell" | "compute-default-credentials")
    ) {
        return GeminiAuthState::WorkspaceSignedIn;
    }

    let oauth_path = dir.join("oauth_creds.json");
    let oauth_exists = probe.exists(&oauth_path);
    let oauth_json = read_json(probe, &oauth_path);
    let oauth_valid = oauth_json.as_ref().is_some_and(has_oauth_token);

    let accounts_path = dir.join("google_accounts.json");
    let accounts_json = read_json(probe, &accounts_path);
    let active_account = accounts_json
        .as_ref()
        .and_then(|v| v.get("active"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if oauth_valid {
        return match active_account {
            Some(email) if is_workspace_email(email) => GeminiAuthState::WorkspaceSignedIn,
            // Personal consumer accounts (@gmail.com / @googlemail.com) or missing account metadata:
            // Gemini CLI's Workspace/Business flow does not confirm a Business/Workspace session here.
            _ => GeminiAuthState::Unverifiable,
        };
    }

    // OAuth file exists on disk but could not be read or parsed -> cannot verify safely.
    if oauth_exists && oauth_json.is_none() {
        return GeminiAuthState::Unverifiable;
    }

    // API key in environment or selected in settings without an active Workspace OAuth session.
    if env.non_empty("GEMINI_API_KEY").is_some()
        || env.non_empty("GOOGLE_API_KEY").is_some()
        || selected_type == Some("gemini-api-key")
    {
        return GeminiAuthState::Unverifiable;
    }

    // Active account listed without readable OAuth credentials.
    if active_account.is_some() {
        return GeminiAuthState::Unverifiable;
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
                Detection::found(self.id(), Status::Ok, version, source.unwrap_or_default())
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
    fn distinguishes_workspace_domains_from_consumer_domains() {
        assert!(is_workspace_email("alice@acme.example"));
        assert!(is_workspace_email("bob@corp.test"));
        assert!(!is_workspace_email(&format!("user@{}", "gmail.com")));
        assert!(!is_workspace_email(&format!("user@{}", "GMAIL.COM")));
        assert!(!is_workspace_email(&format!("user@{}", "googlemail.com")));
        assert!(!is_workspace_email("not-an-email"));
        assert!(!is_workspace_email("@acme.example"));
        assert!(!is_workspace_email("user@localhost"));
    }
}
