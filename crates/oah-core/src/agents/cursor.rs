// Cursor 어댑터: macOS·Windows·Linux 앱 번들과 CLI(cursor·cursor-agent)로 설치를 확인하고, API 키·cursor-agent status·로컬 인증 설정으로 로그인 상태를 본다.
//! Cursor adapter: detects Cursor IDE bundles and verified `cursor`/`cursor-agent` CLIs across macOS, Linux,
//! and Windows (never trusting bare `agent`, N-7), and checks sign-in via `CURSOR_API_KEY`, `cursor-agent status`,
//! or local auth configuration without retaining credentials.

use super::adapters::{AgentAdapter, profile};
use super::capability::Os;
use super::cli::DEADLINE;
use super::detection::{Detection, SignIn, Status};
use super::probe::{Probe, Resolution, Resolved};
use super::problem::AgentError;
use super::steps::{first_line, resolve_agent_command, strip_ansi};
use crate::config::AgentId;
use crate::dto::display_path;
use crate::paths::{Env, user_home};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The macOS application bundle of DESIGN-C2 §4.2.
const MACOS_BUNDLE: &str = "/Applications/Cursor.app";

pub(crate) struct Cursor;

fn installations(probe: &dyn Probe) -> Vec<PathBuf> {
    let env = probe.env();
    match probe.os() {
        Os::Macos => std::iter::once(PathBuf::from(MACOS_BUNDLE))
            .chain(
                user_home(env)
                    .ok()
                    .map(|home| home.join("Applications/Cursor.app")),
            )
            .collect(),
        Os::Windows => [
            ("LOCALAPPDATA", &["Programs", "cursor", "Cursor.exe"][..]),
            ("ProgramFiles", &["cursor", "Cursor.exe"][..]),
            ("ProgramFiles(x86)", &["cursor", "Cursor.exe"][..]),
        ]
        .into_iter()
        .filter_map(|(var, relative)| {
            env.var(var)
                .map(Path::new)
                .filter(|root| root.is_absolute())
                .map(|root| {
                    let mut found = root.to_path_buf();
                    found.extend(relative);
                    found
                })
        })
        .collect(),
        Os::Linux => {
            let mut paths = vec![
                PathBuf::from("/usr/bin/cursor"),
                PathBuf::from("/usr/share/cursor/cursor"),
                PathBuf::from("/opt/Cursor/cursor"),
            ];
            if let Ok(home) = user_home(env) {
                paths.push(home.join(".local/bin/cursor"));
                paths.push(home.join(".local/bin/cursor-agent"));
            }
            paths
        }
    }
}

fn bundle_version(probe: &dyn Probe, bundle: &Path) -> Option<String> {
    if probe.os() != Os::Macos {
        return None;
    }
    let plist = probe.read_file(&bundle.join("Contents/Info.plist"))?;
    let key = "<key>CFBundleShortVersionString</key>";
    let after_key = plist.split_once(key)?.1;
    let after_open = after_key.split_once("<string>")?.1;
    let version = after_open.split_once("</string>")?.0.trim();
    (!version.is_empty()).then(|| version.to_owned())
}

fn resolve_cursor_agent(probe: &dyn Probe) -> Option<Resolved> {
    let resolution = match resolve_agent_command(probe, "cursor-agent") {
        Resolution::Missing if matches!(probe.os(), Os::Macos | Os::Linux) => user_home(probe.env())
            .ok()
            .map(|home| probe.resolve_in("cursor-agent", &home.join(".local/bin")))
            .unwrap_or(Resolution::Missing),
        other => other,
    };
    let Resolution::Found(program) = resolution else {
        return None;
    };
    let help = probe.run(&program, &["--help"], DEADLINE).ok()?;
    if help.exit == Some(0) && help.stdout.contains("Cursor Agent") {
        Some(program)
    } else {
        None
    }
}

fn resolve_cursor_cli(probe: &dyn Probe) -> Option<Resolved> {
    let Resolution::Found(program) = resolve_agent_command(probe, "cursor") else {
        return None;
    };
    Some(program)
}

fn has_local_auth(probe: &dyn Probe) -> bool {
    let Ok(home) = user_home(probe.env()) else {
        return false;
    };
    let candidates = [
        home.join(".cursor/cli-config.json"),
        home.join(".config/cursor/auth.json"),
    ];
    for path in candidates {
        let Some(contents) = probe.read_file(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(contents.trim_start_matches('\u{feff}'))
        else {
            continue;
        };
        if has_auth_field(&value) {
            return true;
        }
    }
    false
}

fn has_auth_field(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    for key in ["accessToken", "authToken", "apiKey", "token", "refreshToken"] {
        if map
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
        {
            return true;
        }
    }
    if let Some(auth) = map.get("auth") {
        return has_auth_field(auth);
    }
    false
}

fn parse_status_output(exit: Option<i32>, stdout: &str, stderr: &str) -> Option<bool> {
    let combined = format!("{}\n{}", strip_ansi(stdout), strip_ansi(stderr)).to_ascii_lowercase();
    if [
        "not logged in",
        "not signed in",
        "not authenticated",
        "logged out",
        "login required",
    ]
    .iter()
    .any(|needle| combined.contains(needle))
    {
        return Some(false);
    }
    if exit == Some(0)
        && ["logged in", "signed in", "authenticated"]
            .iter()
            .any(|needle| combined.contains(needle))
    {
        return Some(true);
    }
    None
}

fn has_api_key(env: &Env) -> bool {
    env.non_empty("CURSOR_API_KEY").is_some()
}

impl AgentAdapter for Cursor {
    fn id(&self) -> AgentId {
        AgentId::Cursor
    }

    fn detect(&self, probe: &dyn Probe) -> Detection {
        let env = probe.env();
        if let Some(path) = installations(probe)
            .into_iter()
            .find(|path| probe.exists(path))
        {
            let version = bundle_version(probe, &path);
            return Detection::found(
                self.id(),
                Status::Ok,
                version,
                display_path(env, &path),
            );
        }
        if let Some(program) = resolve_cursor_cli(probe) {
            let version = probe
                .run(&program, &["--version"], DEADLINE)
                .ok()
                .filter(|out| out.exit == Some(0))
                .and_then(|out| first_line(&out.stdout));
            return Detection::found(
                self.id(),
                Status::Ok,
                version,
                display_path(env, &program.source),
            );
        }
        if let Some(program) = resolve_cursor_agent(probe) {
            let version = probe
                .run(&program, &["--version"], DEADLINE)
                .ok()
                .filter(|out| out.exit == Some(0))
                .and_then(|out| first_line(&out.stdout));
            return Detection::found(
                self.id(),
                Status::Ok,
                version,
                display_path(env, &program.source),
            );
        }
        Detection::missing(self.id())
    }

    fn sign_in(&self, probe: &dyn Probe, detection: &Detection) -> Result<SignIn, AgentError> {
        if detection.status != Status::Ok {
            return Ok(SignIn::Unknown);
        }
        if has_api_key(probe.env()) {
            return Ok(SignIn::SignedIn);
        }
        if let Some(program) = resolve_cursor_agent(probe)
            && let Ok(output) = probe.run(&program, &["status"], DEADLINE)
            && let Some(signed_in) = parse_status_output(output.exit, &output.stdout, &output.stderr)
        {
            return Ok(if signed_in {
                SignIn::SignedIn
            } else {
                SignIn::SignedOut {
                    login: profile(self.id()).login,
                }
            });
        }
        if has_local_auth(probe) {
            return Ok(SignIn::SignedIn);
        }
        Ok(SignIn::Unknown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cursor_agent_status_text_without_retaining_account_details() {
        assert_eq!(
            parse_status_output(Some(0), "Logged in as synthetic@example.test\n", ""),
            Some(true)
        );
        assert_eq!(
            parse_status_output(Some(1), "Not logged in. Run cursor-agent login.", ""),
            Some(false)
        );
        assert_eq!(parse_status_output(Some(0), "", ""), None);
    }
}
