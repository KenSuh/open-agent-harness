// Grok 어댑터: PATH 또는 ~/.grok/bin·~/.local/bin 의 grok 을 --version 으로 엄격히 확인하고, live `grok models` 응답으로만 로그인 상태를 판정한다.
//! Grok CLI adapter: detects `grok` on `PATH` or in its documented default install folders (`~/.grok/bin`,
//! `~/.local/bin`, Windows `%USERPROFILE%\.grok\bin` / `%LOCALAPPDATA%\grok\bin`), verifies the strict
//! `grok <semver>` version grammar, and checks live `grok models` output without reading credential files
//! or trusting unverified environment variables.

use super::adapters::{AgentAdapter, profile};
use super::capability::Os;
use super::cli::DEADLINE;
use super::detection::{Detection, SignIn, Status};
use super::probe::{Probe, Resolution, Resolved, RunError};
use super::problem::{AgentError, Failure};
use super::steps::{
    VersionRun, is_strict_semver_token, resolve_agent_command, run_resolved_version, strip_ansi,
};
use crate::config::AgentId;
use crate::dto::display_path;
use crate::paths::{Env, user_home};
use std::path::PathBuf;

const COMMAND: &str = "grok";
const VERSION_ARGS: &[&str] = &["--version"];
const MODELS_ARGS: &[&str] = &["models"];

pub(crate) struct Grok;

/// Strict product-specific version grammar for Grok CLI:
/// `grok <semver>` optionally followed by `(<commit>)` and/or `[<channel>]`.
/// Rejects unrelated binaries (e.g. `grok log parser`) and any diagnostic or secret-bearing text.
pub(crate) fn grok_identity(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("grok ") else {
        return false;
    };
    let mut tokens = rest.split_ascii_whitespace();
    let Some(version) = tokens.next() else {
        return false;
    };
    if !is_strict_semver_token(version) {
        return false;
    }
    let extras: Vec<&str> = tokens.collect();
    if extras.len() > 2 {
        return false;
    }
    extras
        .into_iter()
        .all(|token| is_paren_commit_token(token) || is_bracket_channel_token(token))
}

fn is_paren_commit_token(token: &str) -> bool {
    token
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .is_some_and(|inner| {
            (4..=40).contains(&inner.len())
                && inner
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn is_bracket_channel_token(token: &str) -> bool {
    token
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .is_some_and(|inner| {
            (1..=24).contains(&inner.len())
                && inner
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
        })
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

fn indicates_signed_out(text: &str) -> bool {
    let lower = strip_ansi(text).to_ascii_lowercase();
    [
        "you are not authenticated",
        "not authenticated",
        "not logged in",
        "not signed in",
        "unauthenticated",
        "unauthorized",
        "authentication required",
        "login required",
        "run grok login",
        "run `grok login`",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Extracts structured `(model_id, is_recommended)` entries from `grok models` output strictly
/// under the `Available models:` section after stripping ANSI sequences. Rejects headerless
/// bullets (`- Run grok login`), standalone `Default model:` lines, and arbitrary prose.
pub(crate) fn parse_available_models(stdout: &str) -> Vec<(String, bool)> {
    let plain = strip_ansi(stdout);
    let mut in_available_section = false;
    let mut seen = std::collections::BTreeSet::new();
    let mut models = Vec::new();
    for line in plain.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if in_available_section {
                in_available_section = false;
            }
            continue;
        }
        if trimmed.eq_ignore_ascii_case("available models:") {
            in_available_section = true;
            continue;
        }
        if !in_available_section {
            continue;
        }
        if let Some((model_id, recommended)) = parse_model_list_entry(trimmed)
            && seen.insert(model_id.to_owned())
        {
            models.push((model_id.to_owned(), recommended));
        }
    }
    models
}

/// Requires an explicit `Available models:` section header followed by at least one structured model ID
/// entry (e.g. `* grok-4.5 (default)` or `- grok-4.6`). Rejects headerless bullets (`- Run grok login`),
/// standalone `Default model:` lines, and arbitrary prose.
fn indicates_authenticated_model_list(stdout: &str) -> bool {
    !parse_available_models(stdout).is_empty()
}

fn parse_model_list_entry(trimmed: &str) -> Option<(&str, bool)> {
    let (recommended, body) = if let Some(rest) = trimmed.strip_prefix("* ") {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix("- ") {
        (false, rest)
    } else if let Some(rest) = trimmed.strip_prefix("• ") {
        (false, rest)
    } else {
        (false, trimmed)
    };
    let body = body.trim();
    if body.is_empty() {
        return None;
    }
    let mut parts = body.split_ascii_whitespace();
    let model_id = parts.next()?;
    if !is_model_identifier(model_id) {
        return None;
    }
    // Any trailing annotation on the same line must be parenthetical metadata such as `(default)`,
    // never free-form prose sentences like `Run grok login`.
    let trailing_ok = parts.all(|token| {
        token
            .strip_prefix('(')
            .and_then(|s| s.strip_suffix(')'))
            .is_some_and(|inner| {
                !inner.is_empty()
                    && inner.len() <= 32
                    && inner
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            })
    });
    trailing_ok.then_some((model_id, recommended))
}

fn is_model_identifier(token: &str) -> bool {
    if !(2..=80).contains(&token.len()) || !token.is_ascii() {
        return false;
    }
    let valid_chars = token
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'/'));
    let has_alpha = token.bytes().any(|b| b.is_ascii_alphabetic());
    let has_version_or_sep = token
        .bytes()
        .any(|b| b.is_ascii_digit() || matches!(b, b'-' | b'/' | b':'));
    valid_chars && has_alpha && has_version_or_sep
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
        let Resolution::Found(program) = resolve(probe) else {
            return Ok(SignIn::Unknown);
        };
        match probe.run(&program, MODELS_ARGS, DEADLINE) {
            Ok(output) => {
                if indicates_signed_out(&output.stdout) || indicates_signed_out(&output.stderr) {
                    Ok(SignIn::SignedOut {
                        login: profile(self.id()).login,
                    })
                } else if output.exit == Some(0)
                    && indicates_authenticated_model_list(&output.stdout)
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
    fn recognizes_strict_grok_version_grammar_and_rejects_diagnostics() {
        assert!(grok_identity("grok 1.0.112"));
        assert!(grok_identity("grok 1.0.112 (87734434fd21) [stable]"));
        assert!(grok_identity("grok 2.0.31 (a1b2c3d4e5f6) [stable]"));
        assert!(grok_identity("grok 1.2.0-beta.1 [beta]"));
        assert!(!grok_identity("grok log parser"));
        let synthetic_env = format!("{}={}", "XAI_API_KEY", "test-sentinel-value");
        assert!(!grok_identity(&format!("grok 1.0.112 {synthetic_env}")));
        assert!(!grok_identity("other-tool 1.0.0"));
        assert!(!grok_identity(&synthetic_env));
    }

    #[test]
    fn parses_authenticated_models_conservatively() {
        assert!(indicates_signed_out(
            "You are not authenticated.\n\nDefault model: grok-4.5"
        ));
        assert!(indicates_signed_out("- Run grok login"));
        assert!(!indicates_signed_out(
            "Default model: grok-4.5\nAvailable models:\n  * grok-4.5 (default)"
        ));
        assert!(indicates_authenticated_model_list(
            "Default model: grok-4.5\nAvailable models:\n  * grok-4.5 (default)"
        ));
        assert!(indicates_authenticated_model_list(
            "Default model: grok-4.5\nAvailable models:\n  - grok-4.6"
        ));
        assert!(indicates_authenticated_model_list(
            "Default model: grok-5-beta\nAvailable models:\n  * grok-5-beta (default)\n  - grok-4.6"
        ));
        assert!(!indicates_authenticated_model_list("- Run grok login"));
        assert!(!indicates_authenticated_model_list(
            "Default model: grok-4.5\n"
        ));
        assert!(!indicates_authenticated_model_list("Available models:\n"));
        assert!(!indicates_authenticated_model_list(
            "Available models:\n  - Run grok login\n"
        ));
    }
}
