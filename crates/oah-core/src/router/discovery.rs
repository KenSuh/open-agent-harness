//! Verified local agent sign-in discovery across all 8 [`AgentFamily`] variants.
//!
//! Uses `crate::agents` through the [`Probe`] seam only. Never trusts unverified
//! sign-in status: `Unknown`, `SignedOut`, `NotInstalled`, and `ProbeFailed` are
//! all excluded from the signed-in pool (fail-closed).

use super::filter::AgentFamily;
use crate::agents::{
    Configured, OpenCodeQuery, Probe, Resolution, SignIn, SignInCheck, Status, check_sign_in,
    copilot, detect, opencode, profile,
};
use crate::config::AgentId;
use crate::error::Coded;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Verified sign-in state for one agent family.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentSignInState {
    SignedIn,
    SignedOut,
    Unknown,
    NotInstalled,
    ProbeFailed,
}

/// Verified runtime probe state for a single agent family.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AgentRuntimeState {
    pub agent: AgentFamily,
    pub installed: bool,
    pub sign_in: AgentSignInState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Snapshot of verified local agent probe states across inspected families.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct AgentDiscoveryReport {
    pub states: Vec<AgentRuntimeState>,
}

impl AgentDiscoveryReport {
    /// Return ONLY the agent families confirmed to be signed in.
    ///
    /// Unknown, signed-out, missing, and failed probes are excluded fail-closed.
    pub fn signed_in_agents(&self) -> BTreeSet<AgentFamily> {
        self.states
            .iter()
            .filter(|state| state.sign_in == AgentSignInState::SignedIn)
            .map(|state| state.agent)
            .collect()
    }

    pub fn state_for(&self, agent: AgentFamily) -> Option<&AgentRuntimeState> {
        self.states.iter().find(|state| state.agent == agent)
    }
}

/// Discover verified local installation and sign-in state for all 8 [`AgentFamily`] variants
/// (or a single requested `only_agent`) through the [`Probe`] seam.
pub fn discover_agents(
    probe: &dyn Probe,
    configured_commands: &BTreeMap<AgentFamily, Vec<String>>,
    only_agent: Option<AgentFamily>,
) -> AgentDiscoveryReport {
    let families: Vec<AgentFamily> = match only_agent {
        Some(agent) => vec![agent],
        None => AgentFamily::ALL.to_vec(),
    };
    let mut states = Vec::with_capacity(families.len());
    for family in families {
        let cmd = configured_commands.get(&family).map(Vec::as_slice);
        states.push(probe_family(family, probe, cmd));
    }
    AgentDiscoveryReport { states }
}

fn probe_family(
    family: AgentFamily,
    probe: &dyn Probe,
    command: Option<&[String]>,
) -> AgentRuntimeState {
    let Some(agent_id) = family.to_agent_id() else {
        // Grok: built-in 8th family. Probe executable on PATH (or configured command);
        // without a verified sign-in status protocol it reports Unknown (fail-closed).
        return probe_grok(probe, command);
    };

    let detection = detect(agent_id, probe, command);
    match detection.status {
        Status::Missing => {
            return AgentRuntimeState {
                agent: family,
                installed: false,
                sign_in: AgentSignInState::NotInstalled,
                version: None,
                detail: Some("not installed".to_owned()),
            };
        }
        Status::UnsupportedShim | Status::Error => {
            return AgentRuntimeState {
                agent: family,
                installed: false,
                sign_in: AgentSignInState::ProbeFailed,
                version: detection.version,
                detail: detection.problem.map(|p| p.message()),
            };
        }
        Status::TooOld => {
            return AgentRuntimeState {
                agent: family,
                installed: true,
                sign_in: AgentSignInState::ProbeFailed,
                version: detection.version,
                detail: Some("agent CLI is too old".to_owned()),
            };
        }
        Status::Ok | Status::NotSignedIn | Status::SignInUnknown => {}
    }

    match agent_id {
        AgentId::Copilot => {
            let check = with_configured_probe(agent_id, probe, command, copilot::sign_in);
            map_sign_in_check(family, detection.version, check)
        }
        AgentId::Opencode => {
            if opencode::supports(&detection) {
                let details = with_configured_probe(agent_id, probe, command, |p| {
                    opencode::read(p, OpenCodeQuery::Connections)
                });
                let sign_in = match details.saved_connections {
                    Some(n) if n > 0 => AgentSignInState::SignedIn,
                    Some(0) => AgentSignInState::SignedOut,
                    _ => AgentSignInState::Unknown,
                };
                AgentRuntimeState {
                    agent: family,
                    installed: true,
                    sign_in,
                    version: detection.version,
                    detail: match sign_in {
                        AgentSignInState::SignedOut => Some("no saved opencode connections".into()),
                        AgentSignInState::Unknown => Some("opencode connection state unknown".into()),
                        _ => None,
                    },
                }
            } else {
                AgentRuntimeState {
                    agent: family,
                    installed: true,
                    sign_in: AgentSignInState::Unknown,
                    version: detection.version,
                    detail: Some("opencode sign-in status unknown".into()),
                }
            }
        }
        AgentId::Claude | AgentId::Codex | AgentId::Antigravity => {
            let check = check_sign_in(agent_id, probe, command, &detection);
            map_sign_in_check(family, detection.version, check)
        }
        AgentId::Gemini | AgentId::Cursor => {
            let check = check_sign_in(agent_id, probe, command, &detection);
            map_sign_in_check(family, detection.version, check)
        }
    }
}

fn probe_grok(probe: &dyn Probe, command: Option<&[String]>) -> AgentRuntimeState {
    let resolution = match command.and_then(|parts| parts.first()) {
        Some(custom) => {
            let configured = Configured {
                inner: probe,
                name: "grok",
                command: command.expect("checked Some"),
            };
            configured.resolve(custom)
        }
        None => probe.resolve("grok"),
    };
    match resolution {
        Resolution::Missing => AgentRuntimeState {
            agent: AgentFamily::Grok,
            installed: false,
            sign_in: AgentSignInState::NotInstalled,
            version: None,
            detail: Some("grok executable not found".into()),
        },
        Resolution::UnsupportedShim { reason, .. } => AgentRuntimeState {
            agent: AgentFamily::Grok,
            installed: false,
            sign_in: AgentSignInState::ProbeFailed,
            version: None,
            detail: Some(reason),
        },
        Resolution::Found(_) => AgentRuntimeState {
            agent: AgentFamily::Grok,
            installed: true,
            // No verified non-interactive Grok CLI sign-in status protocol yet -> fail closed.
            sign_in: AgentSignInState::Unknown,
            version: None,
            detail: Some("grok sign-in status is unverified (fail-closed)".into()),
        },
    }
}

fn with_configured_probe<R>(
    id: AgentId,
    probe: &dyn Probe,
    command: Option<&[String]>,
    run: impl FnOnce(&dyn Probe) -> R,
) -> R {
    match (command, profile(id).command) {
        (Some(command), Some(name)) => run(&Configured {
            inner: probe,
            name,
            command,
        }),
        _ => run(probe),
    }
}

fn map_sign_in_check(
    family: AgentFamily,
    version: Option<String>,
    check: SignInCheck,
) -> AgentRuntimeState {
    match check {
        SignInCheck::Checked(SignIn::SignedIn) => AgentRuntimeState {
            agent: family,
            installed: true,
            sign_in: AgentSignInState::SignedIn,
            version,
            detail: None,
        },
        SignInCheck::Checked(SignIn::SignedOut { login }) => AgentRuntimeState {
            agent: family,
            installed: true,
            sign_in: AgentSignInState::SignedOut,
            version,
            detail: Some(format!("signed out ({})", login.text)),
        },
        SignInCheck::Checked(SignIn::Unknown) | SignInCheck::NotChecked => AgentRuntimeState {
            agent: family,
            installed: true,
            sign_in: AgentSignInState::Unknown,
            version,
            detail: Some("sign-in state unknown (fail-closed)".into()),
        },
        SignInCheck::Failed(err) => AgentRuntimeState {
            agent: family,
            installed: true,
            sign_in: AgentSignInState::ProbeFailed,
            version,
            detail: Some(err.message()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::{Os, Resolved, RunError, RunOutput};
    use crate::paths::Env;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    struct FakeProbe {
        env: Env,
        binaries: BTreeMap<String, PathBuf>,
        outputs: BTreeMap<(String, Vec<String>), RunOutput>,
        rpc_outputs: BTreeMap<String, RunOutput>,
        existing_paths: BTreeSet<PathBuf>,
    }

    impl FakeProbe {
        fn new() -> Self {
            Self {
                env: Env::new(Path::new("/")).unwrap(),
                binaries: BTreeMap::new(),
                outputs: BTreeMap::new(),
                rpc_outputs: BTreeMap::new(),
                existing_paths: BTreeSet::new(),
            }
        }

        fn add_bin(&mut self, name: &str) {
            self.binaries
                .insert(name.to_owned(), PathBuf::from(format!("/usr/local/bin/{name}")));
        }

        fn add_output(&mut self, bin: &str, args: &[&str], exit: i32, stdout: &str) {
            self.outputs.insert(
                (
                    bin.to_owned(),
                    args.iter().map(|s| (*s).to_owned()).collect(),
                ),
                RunOutput {
                    exit: Some(exit),
                    stdout: stdout.to_owned(),
                    stderr: String::new(),
                },
            );
        }

        fn add_rpc_output(&mut self, bin: &str, exit: i32, stdout: &str) {
            self.rpc_outputs.insert(
                bin.to_owned(),
                RunOutput {
                    exit: Some(exit),
                    stdout: stdout.to_owned(),
                    stderr: String::new(),
                },
            );
        }

        fn add_path(&mut self, path: &str) {
            self.existing_paths.insert(PathBuf::from(path));
        }
    }

    impl Probe for FakeProbe {
        fn env(&self) -> &Env {
            &self.env
        }
        fn os(&self) -> Os {
            Os::Macos
        }
        fn resolve(&self, command: &str) -> Resolution {
            match self.binaries.get(command) {
                Some(path) => Resolution::Found(Resolved {
                    argv: vec![path.clone().into_os_string()],
                    source: path.clone(),
                }),
                None => Resolution::Missing,
            }
        }
        fn resolve_in(&self, _command: &str, _folder: &Path) -> Resolution {
            Resolution::Missing
        }
        fn run(
            &self,
            program: &Resolved,
            args: &[&str],
            _deadline: Duration,
        ) -> Result<RunOutput, RunError> {
            let name = program
                .source
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_owned();
            let key = (name, args.iter().map(|s| (*s).to_owned()).collect());
            self.outputs
                .get(&key)
                .cloned()
                .ok_or_else(|| RunError::Launch("unmocked command".into()))
        }
        fn run_with_input(
            &self,
            program: &Resolved,
            _args: &[&str],
            _input: &[u8],
            _deadline: Duration,
        ) -> Result<RunOutput, RunError> {
            let name = program
                .source
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_owned();
            self.rpc_outputs
                .get(&name)
                .cloned()
                .ok_or_else(|| RunError::Launch("unmocked rpc command".into()))
        }
        fn exists(&self, path: &Path) -> bool {
            self.existing_paths.contains(path)
        }
    }

    #[test]
    fn discovers_all_eight_families_and_fails_closed_on_unknown_or_signed_out() {
        let mut probe = FakeProbe::new();
        // 1. Claude: signed in
        probe.add_bin("claude");
        probe.add_output("claude", &["--version"], 0, "2.1.329 (Claude Code)\n");
        probe.add_output("claude", &["auth", "status"], 0, r#"{"loggedIn":true}"#);

        // 2. Codex: signed out
        probe.add_bin("codex");
        probe.add_output("codex", &["--version"], 0, "codex-cli 0.178.0\n");
        probe.add_output("codex", &["login", "status"], 1, "Not logged in\n");

        // 3. Antigravity: signed in
        probe.add_bin("agy");
        probe.add_output("agy", &["login", "--help"], 0, "  --status  show status\n");
        probe.add_output("agy", &["login", "--status"], 0, "");

        // 4. Cursor: app bundle installed, sign-in unknown -> must fail closed!
        probe.add_path("/Applications/Cursor.app");

        // 5. Copilot: signed in via JSON-RPC auth.getStatus
        probe.add_bin("copilot");
        probe.add_output("copilot", &["version"], 0, "GitHub Copilot CLI 1.0.0\n");
        let copilot_body = r#"{"jsonrpc":"2.0","id":1,"result":{"isAuthenticated":true}}"#;
        let copilot_frame = format!(
            "Content-Length: {}\r\n\r\n{copilot_body}",
            copilot_body.len()
        );
        probe.add_rpc_output("copilot", 0, &copilot_frame);

        // 6. OpenCode: signed in via saved connections
        probe.add_bin("opencode");
        probe.add_output("opencode", &["--version"], 0, "opencode 2.6.1\n");
        probe.add_output(
            "opencode",
            &["auth", "list", "--format", "json", "--log-level", "error"],
            0,
            r#"[{"connections":[{"type":"credential"}]}]"#,
        );

        // 7. Gemini: installed, sign-in unknown -> must fail closed!
        probe.add_bin("gemini");
        probe.add_output("gemini", &["--version"], 0, "0.5.0\n");

        // 8. Grok: installed, sign-in unknown -> must fail closed!
        probe.add_bin("grok");

        let report = discover_agents(&probe, &BTreeMap::new(), None);
        assert_eq!(report.states.len(), 8);

        let signed_in = report.signed_in_agents();
        assert!(signed_in.contains(&AgentFamily::Claude));
        assert!(signed_in.contains(&AgentFamily::Antigravity));
        assert!(signed_in.contains(&AgentFamily::Copilot));
        assert!(signed_in.contains(&AgentFamily::OpenCode));
        assert!(!signed_in.contains(&AgentFamily::Codex));
        assert!(!signed_in.contains(&AgentFamily::Cursor));
        assert!(!signed_in.contains(&AgentFamily::Gemini));
        assert!(!signed_in.contains(&AgentFamily::Grok));

        assert_eq!(
            report.state_for(AgentFamily::Codex).unwrap().sign_in,
            AgentSignInState::SignedOut
        );
        assert_eq!(
            report.state_for(AgentFamily::Cursor).unwrap().sign_in,
            AgentSignInState::Unknown
        );
        assert_eq!(
            report.state_for(AgentFamily::Gemini).unwrap().sign_in,
            AgentSignInState::Unknown
        );
        assert_eq!(
            report.state_for(AgentFamily::Grok).unwrap().sign_in,
            AgentSignInState::Unknown
        );
    }
}
