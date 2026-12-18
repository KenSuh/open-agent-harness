// Copilot CLI 어댑터: 독립 copilot CLI 만 감지하고 JSON-RPC auth.getStatus 로만 로그인 상태를 보며, gh copilot 확장은 별도 도우미로 엄격히 분리한다.
//! GitHub Copilot CLI adapter: detects standalone `copilot` CLI (verifying strict
//! `GitHub Copilot CLI <semver>` version grammar) and checks sign-in exclusively via Copilot-owned
//! JSON-RPC `auth.getStatus` — never reading `hosts.yml` credentials, never conflating generic `gh`
//! auth or third-party extensions with standalone Copilot CLI.

use super::SignInCheck;
use super::adapters::{AgentAdapter, profile};
use super::capability::Os;
use super::cli::DEADLINE;
use super::detection::{Detection, SignIn, Status};
use super::probe::{Probe, Resolution, Resolved, RunError};
use super::problem::{AgentError, Failure};
use super::steps::{
    VersionRun, is_strict_semver_token, resolve_agent_command, run_resolved_version,
};
use crate::config::AgentId;
use crate::dto::display_path;
use crate::paths::{Env, user_home};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(15);
const ARGS: &[&str] = &["--headless", "--stdio", "--no-auto-update"];
const COMMAND: &str = "copilot";
const VERSION_ARGS: &[&str] = &["version"];

pub(crate) struct Copilot;

/// Separate detection record for the official `github/gh-copilot` GitHub CLI extension.
/// Kept strictly distinct from standalone `copilot` CLI installation.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) struct GhCopilotExtension {
    pub version: Option<String>,
    pub source: String,
}

fn copilot_cli(line: &str) -> bool {
    line.strip_prefix("GitHub Copilot CLI ")
        .map(|rest| rest.trim_end_matches('.'))
        .is_some_and(is_strict_semver_token)
}

fn default_folders(env: &Env, os: Os) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    if matches!(os, Os::Macos | Os::Linux)
        && let Ok(home) = user_home(env)
    {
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

fn failed(args: &[&str], failure: Failure) -> AgentError {
    AgentError::ProbeFailed {
        command: format!("{COMMAND} {}", args.join(" ")),
        failure,
    }
}

fn shown(env: &Env, program: &Resolved) -> Option<String> {
    Some(display_path(env, &program.source))
}

/// Detects the official `gh copilot` (`github/gh-copilot`) extension separately from standalone
/// `copilot` CLI. Requires exact tab-delimited identifier and repository matches so third-party
/// extensions like `gh copilot-tools` (`other/gh-copilot-tools`) are never matched.
#[allow(dead_code)]
pub(crate) fn detect_gh_copilot_extension(probe: &dyn Probe) -> Option<GhCopilotExtension> {
    let Resolution::Found(gh) = probe.resolve("gh") else {
        return None;
    };
    let output = probe.run(&gh, &["extension", "list"], DEADLINE).ok()?;
    if output.exit != Some(0) {
        return None;
    }
    let version = parse_gh_copilot_extension_row(&output.stdout)?;
    Some(GhCopilotExtension {
        version,
        source: display_path(probe.env(), &gh.source),
    })
}

fn parse_gh_copilot_extension_row(stdout: &str) -> Option<Option<String>> {
    for line in stdout.lines() {
        let mut cols = line.split('\t').map(str::trim);
        let Some(name) = cols.next() else {
            continue;
        };
        let Some(repo) = cols.next() else {
            continue;
        };
        if name.eq_ignore_ascii_case("gh copilot")
            && repo.eq_ignore_ascii_case("github/gh-copilot")
        {
            let version = cols
                .next()
                .filter(|v| is_strict_semver_token(v))
                .map(|v| format!("gh-copilot {v}"));
            return Some(version);
        }
    }
    None
}

fn rpc(probe: &dyn Probe, method: &'static str) -> Result<Value, RunError> {
    let Resolution::Found(program) = resolve(probe) else {
        return Err(RunError::Launch(
            "GitHub Copilot CLI was not found".to_owned(),
        ));
    };
    let request = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": {} }).to_string();
    let input = format!("Content-Length: {}\r\n\r\n{request}", request.len());
    let result = probe.run_with_input(&program, ARGS, input.as_bytes(), TIMEOUT)?;
    if result.exit != Some(0) {
        return Err(RunError::Launch(
            "the status request did not complete".to_owned(),
        ));
    }
    result_body(&result.stdout)
        .ok_or_else(|| RunError::Launch("the status request returned no usable answer".to_owned()))
}

fn result_body(output: &str) -> Option<Value> {
    let mut remaining = output;
    while !remaining.is_empty() {
        let (header, body) = remaining.split_once("\r\n\r\n")?;
        let mut lengths = header.split("\r\n").filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("Content-Length")
                .then_some(value.trim())
        });
        let length = lengths.next()?.parse::<usize>().ok()?;
        if lengths.next().is_some() {
            return None;
        }
        let frame = body.get(..length)?;
        remaining = body.get(length..)?;
        let value: Value = serde_json::from_str(frame).ok()?;
        if value["jsonrpc"] != "2.0" || value["id"] != 1 {
            continue;
        }
        return value
            .get("result")
            .filter(|result| result.is_object() && value.get("error").is_none())
            .cloned();
    }
    None
}

pub(crate) fn sign_in(probe: &dyn Probe) -> SignInCheck {
    match rpc(probe, "auth.getStatus") {
        Ok(result) => match result["isAuthenticated"].as_bool() {
            Some(true) => SignInCheck::Checked(SignIn::SignedIn),
            Some(false) => SignInCheck::Checked(SignIn::SignedOut {
                login: profile(AgentId::Copilot).login,
            }),
            None => SignInCheck::Checked(SignIn::Unknown),
        },
        Err(error) => SignInCheck::Failed(AgentError::ProbeFailed {
            command: "copilot auth.getStatus".to_owned(),
            failure: match error {
                RunError::TimedOut => Failure::TimedOut(TIMEOUT),
                RunError::Launch(_) => {
                    Failure::Launch("the Copilot status probe returned no usable answer".to_owned())
                }
            },
        }),
    }
}

pub(crate) fn models(probe: &dyn Probe) -> Result<Vec<String>, RunError> {
    let result = rpc(probe, "models.list")?;
    let array = result["models"]
        .as_array()
        .ok_or_else(|| RunError::Launch("the Copilot model request returned no list".to_owned()))?;
    Ok(array
        .iter()
        .filter(|model| {
            model["policy"]["state"]
                .as_str()
                .is_none_or(|state| state == "enabled")
        })
        .filter_map(|model| model["id"].as_str().map(str::to_owned))
        .collect())
}

impl AgentAdapter for Copilot {
    fn id(&self) -> AgentId {
        AgentId::Copilot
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
                if !version.as_deref().is_some_and(copilot_cli) {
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
        match rpc(probe, "auth.getStatus") {
            Ok(result) => Ok(match result["isAuthenticated"].as_bool() {
                Some(true) => SignIn::SignedIn,
                Some(false) => SignIn::SignedOut {
                    login: profile(self.id()).login,
                },
                None => SignIn::Unknown,
            }),
            Err(_) => Ok(SignIn::Unknown),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(value: &Value) -> String {
        let body = value.to_string();
        format!("Content-Length: {}\r\n\r\n{body}", body.len())
    }

    #[test]
    fn reads_the_matching_response_after_a_notification_and_rejects_invalid_framing() {
        let notice = frame(&json!({"jsonrpc":"2.0","method":"debug"}));
        let answer = frame(&json!({"jsonrpc":"2.0","id":1,"result":{"isAuthenticated":true}}));
        let error = frame(&json!({"jsonrpc":"2.0","id":1,"error":{"code":-32602}}));
        assert_eq!(
            result_body(&(notice + &answer)),
            Some(json!({"isAuthenticated":true}))
        );
        let with_type = answer.replacen(
            "Content-Length: ",
            "Content-Type: application/json\r\ncontent-length: ",
            1,
        );
        assert_eq!(
            result_body(&with_type),
            Some(json!({"isAuthenticated":true}))
        );
        assert!(result_body(&format!("Content-Length: 1\r\n{answer}")).is_none());
        assert!(result_body(&answer[..answer.len() - 1]).is_none());
        assert!(result_body(&error).is_none());
    }

    #[test]
    fn matches_only_exact_official_gh_copilot_extension_identifier() {
        assert_eq!(
            parse_gh_copilot_extension_row("gh copilot\tgithub/gh-copilot\tv1.0.5\n"),
            Some(Some("gh-copilot v1.0.5".to_owned()))
        );
        assert_eq!(
            parse_gh_copilot_extension_row("gh copilot-tools\tother/gh-copilot-tools\tv1.0.0\n"),
            None
        );
        assert_eq!(
            parse_gh_copilot_extension_row("gh copilot\tother/gh-copilot\tv1.0.0\n"),
            None
        );
    }

    #[test]
    fn validates_strict_copilot_cli_version_grammar() {
        assert!(copilot_cli("GitHub Copilot CLI 1.0.117"));
        assert!(copilot_cli("GitHub Copilot CLI 1.0.2."));
        assert!(!copilot_cli("GitHub Copilot CLI error: TOKEN=secret"));
        assert!(!copilot_cli("GitHub Copilot CLI unknown"));
    }
}
