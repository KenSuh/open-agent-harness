//! Verified local agent sign-in discovery across all 8 [`AgentFamily`] variants.
//!
//! Uses `crate::agents` through the [`Probe`] seam only. Never trusts unverified
//! sign-in status: `Unknown`, `SignedOut`, `NotInstalled`, and `ProbeFailed` are
//! all excluded from the signed-in pool (fail-closed).

use super::filter::AgentFamily;
use crate::agents::{
    Configured, JsonAuthClassification, Probe, Resolution, SignIn, SignInCheck, SignInEvidence,
    Status, check_sign_in, classify_json_auth_object, copilot, detect, is_negative_sign_in_text,
    opencode, profile, verify_affirmative_sign_in,
};
use crate::config::AgentId;
use crate::error::Coded;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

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
    /// Verified provider identifiers for multi-provider agents (e.g., OpenCode).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub verified_providers: BTreeSet<String>,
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

    /// Return verified OpenCode provider IDs confirmed signed in (fail-closed empty set otherwise).
    pub fn verified_opencode_providers(&self) -> BTreeSet<String> {
        self.state_for(AgentFamily::OpenCode)
            .filter(|state| state.sign_in == AgentSignInState::SignedIn)
            .map(|state| state.verified_providers.clone())
            .unwrap_or_default()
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
    let agent_id = family
        .to_agent_id()
        .expect("every AgentFamily maps to a first-class AgentId");

    let detection = detect(agent_id, probe, command);
    match detection.status {
        Status::Missing => {
            return AgentRuntimeState {
                agent: family,
                installed: false,
                sign_in: AgentSignInState::NotInstalled,
                version: None,
                detail: Some("not installed".to_owned()),
                verified_providers: BTreeSet::new(),
            };
        }
        Status::UnsupportedShim | Status::Error => {
            return AgentRuntimeState {
                agent: family,
                installed: false,
                sign_in: AgentSignInState::ProbeFailed,
                version: detection.version,
                detail: detection.problem.map(|p| p.message()),
                verified_providers: BTreeSet::new(),
            };
        }
        Status::TooOld => {
            return AgentRuntimeState {
                agent: family,
                installed: true,
                sign_in: AgentSignInState::ProbeFailed,
                version: detection.version,
                detail: Some("agent CLI is too old".to_owned()),
                verified_providers: BTreeSet::new(),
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
                let providers = with_configured_probe(agent_id, probe, command, |p| {
                    opencode::read_verified_providers(p)
                });
                match providers {
                    Some(providers) if !providers.is_empty() => AgentRuntimeState {
                        agent: family,
                        installed: true,
                        sign_in: AgentSignInState::SignedIn,
                        version: detection.version,
                        detail: None,
                        verified_providers: providers,
                    },
                    Some(_) => AgentRuntimeState {
                        agent: family,
                        installed: true,
                        sign_in: AgentSignInState::SignedOut,
                        version: detection.version,
                        detail: Some("no verified opencode provider connections".into()),
                        verified_providers: BTreeSet::new(),
                    },
                    None => AgentRuntimeState {
                        agent: family,
                        installed: true,
                        sign_in: AgentSignInState::Unknown,
                        version: detection.version,
                        detail: Some("opencode connection state unknown".into()),
                        verified_providers: BTreeSet::new(),
                    },
                }
            } else {
                AgentRuntimeState {
                    agent: family,
                    installed: true,
                    sign_in: AgentSignInState::Unknown,
                    version: detection.version,
                    detail: Some("opencode sign-in status unknown".into()),
                    verified_providers: BTreeSet::new(),
                }
            }
        }
        AgentId::Claude => probe_claude_strict(probe, command, detection.version),
        AgentId::Codex => probe_codex_strict(probe, command, detection.version),
        AgentId::Antigravity => {
            let check = check_sign_in(agent_id, probe, command, &detection);
            map_sign_in_check(family, detection.version, check)
        }
        AgentId::Gemini | AgentId::Cursor | AgentId::Grok => {
            let check = check_sign_in(agent_id, probe, command, &detection);
            map_sign_in_check(family, detection.version, check)
        }
    }
}

const STRICT_STATUS_DEADLINE: Duration = Duration::from_secs(10);

fn probe_claude_strict(
    probe: &dyn Probe,
    command: Option<&[String]>,
    version: Option<String>,
) -> AgentRuntimeState {
    with_configured_probe(AgentId::Claude, probe, command, |p| {
        let Resolution::Found(program) = crate::agents::resolve_agent_command(p, "claude") else {
            return AgentRuntimeState {
                agent: AgentFamily::Claude,
                installed: true,
                sign_in: AgentSignInState::Unknown,
                version: version.clone(),
                detail: Some("claude command unavailable for status probe".into()),
                verified_providers: BTreeSet::new(),
            };
        };
        let output = match p.run(&program, &["auth", "status"], STRICT_STATUS_DEADLINE) {
            Ok(out) => out,
            Err(err) => {
                return AgentRuntimeState {
                    agent: AgentFamily::Claude,
                    installed: true,
                    sign_in: AgentSignInState::ProbeFailed,
                    version: version.clone(),
                    detail: Some(format!("claude auth status probe failed: {err:?}")),
                    verified_providers: BTreeSet::new(),
                };
            }
        };
        if output.exit != Some(0) {
            return AgentRuntimeState {
                agent: AgentFamily::Claude,
                installed: true,
                sign_in: AgentSignInState::SignedOut,
                version: version.clone(),
                detail: Some("signed out (claude auth login)".into()),
                verified_providers: BTreeSet::new(),
            };
        }
        if is_negative_sign_in_text(&output.stderr) {
            return AgentRuntimeState {
                agent: AgentFamily::Claude,
                installed: true,
                sign_in: AgentSignInState::SignedOut,
                version,
                detail: Some("signed out (claude auth login)".into()),
                verified_providers: BTreeSet::new(),
            };
        }
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&output.stdout) {
            return match classify_json_auth_object(&map) {
                JsonAuthClassification::Affirmative => AgentRuntimeState {
                    agent: AgentFamily::Claude,
                    installed: true,
                    sign_in: AgentSignInState::SignedIn,
                    version,
                    detail: None,
                    verified_providers: BTreeSet::new(),
                },
                JsonAuthClassification::Negative => AgentRuntimeState {
                    agent: AgentFamily::Claude,
                    installed: true,
                    sign_in: AgentSignInState::SignedOut,
                    version,
                    detail: Some("signed out (claude auth login)".into()),
                    verified_providers: BTreeSet::new(),
                },
                JsonAuthClassification::ConflictingOrInvalid => AgentRuntimeState {
                    agent: AgentFamily::Claude,
                    installed: true,
                    sign_in: AgentSignInState::Unknown,
                    version,
                    detail: Some(
                        "claude auth status had conflicting or non-boolean sign-in flags (fail-closed)"
                            .into(),
                    ),
                    verified_providers: BTreeSet::new(),
                },
                JsonAuthClassification::NoFlags => AgentRuntimeState {
                    agent: AgentFamily::Claude,
                    installed: true,
                    sign_in: AgentSignInState::Unknown,
                    version,
                    detail: Some("claude auth status lacked affirmative loggedIn=true".into()),
                    verified_providers: BTreeSet::new(),
                },
            };
        }
        if is_negative_sign_in_text(&output.stdout) || is_negative_sign_in_text(&output.stderr) {
            return AgentRuntimeState {
                agent: AgentFamily::Claude,
                installed: true,
                sign_in: AgentSignInState::SignedOut,
                version,
                detail: Some("signed out (claude auth login)".into()),
                verified_providers: BTreeSet::new(),
            };
        }
        AgentRuntimeState {
            agent: AgentFamily::Claude,
            installed: true,
            sign_in: AgentSignInState::Unknown,
            version,
            detail: Some("claude auth status output was ambiguous (fail-closed)".into()),
            verified_providers: BTreeSet::new(),
        }
    })
}

fn probe_codex_strict(
    probe: &dyn Probe,
    command: Option<&[String]>,
    version: Option<String>,
) -> AgentRuntimeState {
    with_configured_probe(AgentId::Codex, probe, command, |p| {
        let Resolution::Found(program) = crate::agents::resolve_agent_command(p, "codex") else {
            return AgentRuntimeState {
                agent: AgentFamily::Codex,
                installed: true,
                sign_in: AgentSignInState::Unknown,
                version: version.clone(),
                detail: Some("codex command unavailable for status probe".into()),
                verified_providers: BTreeSet::new(),
            };
        };
        let output = match p.run(&program, &["login", "status"], STRICT_STATUS_DEADLINE) {
            Ok(out) => out,
            Err(err) => {
                return AgentRuntimeState {
                    agent: AgentFamily::Codex,
                    installed: true,
                    sign_in: AgentSignInState::ProbeFailed,
                    version: version.clone(),
                    detail: Some(format!("codex login status probe failed: {err:?}")),
                    verified_providers: BTreeSet::new(),
                };
            }
        };
        match verify_affirmative_sign_in(output.exit, &output.stdout, &output.stderr) {
            SignInEvidence::SignedIn => AgentRuntimeState {
                agent: AgentFamily::Codex,
                installed: true,
                sign_in: AgentSignInState::SignedIn,
                version,
                detail: None,
                verified_providers: BTreeSet::new(),
            },
            SignInEvidence::SignedOut => AgentRuntimeState {
                agent: AgentFamily::Codex,
                installed: true,
                sign_in: AgentSignInState::SignedOut,
                version,
                detail: Some("signed out (codex login)".into()),
                verified_providers: BTreeSet::new(),
            },
            SignInEvidence::Unknown => AgentRuntimeState {
                agent: AgentFamily::Codex,
                installed: true,
                sign_in: AgentSignInState::Unknown,
                version,
                detail: Some(
                    "codex login status output was ambiguous or conflicting (fail-closed)".into(),
                ),
                verified_providers: BTreeSet::new(),
            },
        }
    })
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
            verified_providers: BTreeSet::new(),
        },
        SignInCheck::Checked(SignIn::SignedOut { login }) => AgentRuntimeState {
            agent: family,
            installed: true,
            sign_in: AgentSignInState::SignedOut,
            version,
            detail: Some(format!("signed out ({})", login.text)),
            verified_providers: BTreeSet::new(),
        },
        SignInCheck::Checked(SignIn::Unknown) | SignInCheck::NotChecked => AgentRuntimeState {
            agent: family,
            installed: true,
            sign_in: AgentSignInState::Unknown,
            version,
            detail: Some("sign-in state unknown (fail-closed)".into()),
            verified_providers: BTreeSet::new(),
        },
        SignInCheck::Failed(err) => AgentRuntimeState {
            agent: family,
            installed: true,
            sign_in: AgentSignInState::ProbeFailed,
            version,
            detail: Some(err.message()),
            verified_providers: BTreeSet::new(),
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
            let (root, fake_home) = if cfg!(windows) {
                (Path::new("C:\\"), "C:\\fake-home")
            } else {
                (Path::new("/"), "/fake-home")
            };
            Self {
                env: Env::new(root)
                    .unwrap()
                    .with("HOME", fake_home)
                    .with("USERPROFILE", fake_home),
                binaries: BTreeMap::new(),
                outputs: BTreeMap::new(),
                rpc_outputs: BTreeMap::new(),
                existing_paths: BTreeSet::new(),
            }
        }

        fn add_bin(&mut self, name: &str) {
            self.binaries.insert(
                name.to_owned(),
                PathBuf::from(format!("/usr/local/bin/{name}")),
            );
        }

        fn add_output(&mut self, bin: &str, args: &[&str], exit: i32, stdout: &str) {
            self.add_output_with_stderr(bin, args, exit, stdout, "");
        }

        fn add_output_with_stderr(
            &mut self,
            bin: &str,
            args: &[&str],
            exit: i32,
            stdout: &str,
            stderr: &str,
        ) {
            self.outputs.insert(
                (
                    bin.to_owned(),
                    args.iter().map(|s| (*s).to_owned()).collect(),
                ),
                RunOutput {
                    exit: Some(exit),
                    stdout: stdout.to_owned(),
                    stderr: stderr.to_owned(),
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

        fn add_path(&mut self, path: impl Into<PathBuf>) {
            self.existing_paths.insert(path.into());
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
        probe.add_output("agy", &["login", "--status"], 0, "Signed in\n");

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

        // 6. OpenCode: signed in via verified provider connection
        probe.add_bin("opencode");
        probe.add_output("opencode", &["--version"], 0, "opencode 2.6.1\n");
        probe.add_output(
            "opencode",
            &["auth", "list", "--format", "json", "--log-level", "error"],
            0,
            r#"[{"id":"openai","connections":[{"type":"credential"}]}]"#,
        );

        // 7. Gemini: installed with unverifiable local credentials -> must fail closed!
        probe.add_bin("gemini");
        probe.add_output("gemini", &["--version"], 0, "0.5.0\n");
        let fake_home = if cfg!(windows) {
            PathBuf::from("C:\\fake-home")
        } else {
            PathBuf::from("/fake-home")
        };
        probe.add_path(fake_home.join(".gemini").join("oauth_creds.json"));

        // 8. Grok: installed with ambiguous `grok models` output -> must fail closed!
        probe.add_bin("grok");
        probe.add_output("grok", &["--version"], 0, "grok 1.0.112\n");
        probe.add_output("grok", &["models"], 0, "Default model: grok-4.5\n");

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
        assert!(report.verified_opencode_providers().contains("openai"));
    }

    #[test]
    fn rejects_negative_or_ambiguous_exit_zero_status_and_isolates_opencode_providers() {
        use crate::agents::signed_in;
        use crate::router::{RouterInput, filter::CandidateModel, route};

        // Generic v0.4 doctor parser rejects negative phrases and conflicting/false JSON flags.
        assert!(!signed_in(Some(0), "Not logged in\n"));
        assert!(!signed_in(Some(0), "Logged out\n"));
        assert!(!signed_in(Some(0), "Not authenticated\n"));
        assert!(!signed_in(Some(0), "Authenticated: false\n"));
        assert!(!signed_in(Some(0), "Not currently logged in\n"));
        assert!(!signed_in(Some(0), r#"{"loggedIn":false}"#));
        assert!(!signed_in(
            Some(0),
            r#"{"loggedIn":true,"authenticated":false}"#
        ));
        assert!(signed_in(Some(0), "Logged in using ChatGPT\n"));
        assert!(signed_in(Some(0), r#"{"loggedIn":true}"#));

        // Strict affirmative parser rejects negatives, conflicts, empty JSON objects, and unknown text.
        assert_eq!(
            verify_affirmative_sign_in(Some(0), "Authenticated: false\n", ""),
            SignInEvidence::SignedOut
        );
        assert_eq!(
            verify_affirmative_sign_in(Some(0), "Not currently logged in\n", ""),
            SignInEvidence::SignedOut
        );
        assert_eq!(
            verify_affirmative_sign_in(Some(0), r#"{"loggedIn":true,"authenticated":false}"#, ""),
            SignInEvidence::Unknown
        );
        assert_eq!(
            verify_affirmative_sign_in(Some(0), r#"{"loggedIn":false}"#, ""),
            SignInEvidence::SignedOut
        );
        assert_eq!(
            verify_affirmative_sign_in(Some(0), "Status unknown\n", ""),
            SignInEvidence::Unknown
        );
        assert_eq!(
            verify_affirmative_sign_in(Some(0), "{}", ""),
            SignInEvidence::Unknown
        );
        assert_eq!(
            verify_affirmative_sign_in(Some(0), "", ""),
            SignInEvidence::Unknown
        );
        assert_eq!(
            verify_affirmative_sign_in(Some(0), "", "Logged in using ChatGPT\n"),
            SignInEvidence::SignedIn
        );
        assert_eq!(
            verify_affirmative_sign_in(Some(0), "Logged in\n", "Not logged in\n"),
            SignInEvidence::Unknown
        );

        // Codex exit-0 negative, conflicting, empty, or unknown replies must fail closed.
        for (stdout, expected) in [
            ("Not logged in\n", AgentSignInState::SignedOut),
            ("Authenticated: false\n", AgentSignInState::SignedOut),
            ("Not currently logged in\n", AgentSignInState::SignedOut),
            (r#"{"loggedIn":false}"#, AgentSignInState::SignedOut),
            (
                r#"{"loggedIn":true,"authenticated":false}"#,
                AgentSignInState::Unknown,
            ),
            ("Status unknown\n", AgentSignInState::Unknown),
            ("", AgentSignInState::Unknown),
            ("status: pending", AgentSignInState::Unknown),
            ("{}", AgentSignInState::Unknown),
        ] {
            let mut probe = FakeProbe::new();
            probe.add_bin("codex");
            probe.add_output("codex", &["--version"], 0, "codex-cli 0.178.0\n");
            probe.add_output("codex", &["login", "status"], 0, stdout);
            let report = discover_agents(&probe, &BTreeMap::new(), Some(AgentFamily::Codex));
            assert_eq!(
                report.state_for(AgentFamily::Codex).unwrap().sign_in,
                expected,
                "codex stdout={stdout:?}"
            );
            assert!(
                !report.signed_in_agents().contains(&AgentFamily::Codex),
                "codex stdout={stdout:?} must never be treated as signed in"
            );
        }

        // Codex affirmative response on stderr alone when stdout is empty is accepted.
        {
            let mut probe = FakeProbe::new();
            probe.add_bin("codex");
            probe.add_output("codex", &["--version"], 0, "codex-cli 0.178.0\n");
            probe.add_output_with_stderr(
                "codex",
                &["login", "status"],
                0,
                "",
                "Logged in using ChatGPT\n",
            );
            let report = discover_agents(&probe, &BTreeMap::new(), Some(AgentFamily::Codex));
            assert_eq!(
                report.state_for(AgentFamily::Codex).unwrap().sign_in,
                AgentSignInState::SignedIn
            );
            assert!(report.signed_in_agents().contains(&AgentFamily::Codex));
        }

        // Claude exit-0 empty object `{}`, conflicting JSON flags, or negative text -> fail-closed
        for (stdout, expected) in [
            ("{}", AgentSignInState::Unknown),
            (
                r#"{"loggedIn":true,"authenticated":false}"#,
                AgentSignInState::Unknown,
            ),
            (r#"{"loggedIn":false}"#, AgentSignInState::SignedOut),
            ("Not logged in\n", AgentSignInState::SignedOut),
            ("Authenticated: false\n", AgentSignInState::SignedOut),
            ("Not currently logged in\n", AgentSignInState::SignedOut),
            ("Status unknown\n", AgentSignInState::Unknown),
            ("", AgentSignInState::Unknown),
        ] {
            let mut probe = FakeProbe::new();
            probe.add_bin("claude");
            probe.add_output("claude", &["--version"], 0, "2.1.329 (Claude Code)\n");
            probe.add_output("claude", &["auth", "status"], 0, stdout);
            let report = discover_agents(&probe, &BTreeMap::new(), Some(AgentFamily::Claude));
            assert_eq!(
                report.state_for(AgentFamily::Claude).unwrap().sign_in,
                expected,
                "claude stdout={stdout:?}"
            );
            assert!(!report.signed_in_agents().contains(&AgentFamily::Claude));
        }

        // Antigravity exit-0 requires affirmative auth evidence; negative JSON, conflicts, empty
        // objects, and arbitrary unknown text must fail closed.
        for (stdout, expected) in [
            (r#"{"loggedIn":false}"#, AgentSignInState::SignedOut),
            (
                r#"{"loggedIn":true,"authenticated":false}"#,
                AgentSignInState::Unknown,
            ),
            ("Status unknown\n", AgentSignInState::Unknown),
            ("{}", AgentSignInState::Unknown),
            ("", AgentSignInState::Unknown),
            ("Authenticated: false\n", AgentSignInState::SignedOut),
            ("Not currently logged in\n", AgentSignInState::SignedOut),
            ("Not logged in\n", AgentSignInState::SignedOut),
        ] {
            let mut probe = FakeProbe::new();
            probe.add_bin("agy");
            probe.add_output("agy", &["login", "--help"], 0, "  --status  show status\n");
            probe.add_output("agy", &["login", "--status"], 0, stdout);
            let report = discover_agents(&probe, &BTreeMap::new(), Some(AgentFamily::Antigravity));
            assert_eq!(
                report.state_for(AgentFamily::Antigravity).unwrap().sign_in,
                expected,
                "antigravity stdout={stdout:?}"
            );
            assert!(
                !report
                    .signed_in_agents()
                    .contains(&AgentFamily::Antigravity)
            );
        }

        // OpenCode: empty connection objects `{}` or missing provider id must NOT count as signed in.
        for payload in [
            r#"[{"connections":[{}]}]"#,
            r#"[{"id":"provider-a","connections":[{}]}]"#,
            r#"[{"connections":[{"type":"credential"}]}]"#,
        ] {
            let mut probe = FakeProbe::new();
            probe.add_bin("opencode");
            probe.add_output("opencode", &["--version"], 0, "opencode 2.6.1\n");
            probe.add_output(
                "opencode",
                &["auth", "list", "--format", "json", "--log-level", "error"],
                0,
                payload,
            );
            let report = discover_agents(&probe, &BTreeMap::new(), Some(AgentFamily::OpenCode));
            assert!(!report.signed_in_agents().contains(&AgentFamily::OpenCode));
            assert!(report.verified_opencode_providers().is_empty());
        }

        // OpenCode cross-provider isolation: connection for provider-a must NEVER admit provider-b/model!
        let mut probe = FakeProbe::new();
        probe.add_bin("opencode");
        probe.add_output("opencode", &["--version"], 0, "opencode 2.6.1\n");
        probe.add_output(
            "opencode",
            &["auth", "list", "--format", "json", "--log-level", "error"],
            0,
            r#"[{"id":"provider-a","connections":[{"type":"credential"}]}]"#,
        );
        let report = discover_agents(&probe, &BTreeMap::new(), Some(AgentFamily::OpenCode));
        let signed_in_set = report.signed_in_agents();
        let verified_providers = report.verified_opencode_providers();
        assert!(signed_in_set.contains(&AgentFamily::OpenCode));
        assert_eq!(
            verified_providers,
            BTreeSet::from(["provider-a".to_owned()])
        );

        let make_oc = |model_id: &str| CandidateModel {
            agent: AgentFamily::OpenCode,
            model_id: model_id.to_owned(),
            supported_efforts: vec!["low".into(), "medium".into(), "high".into()],
            max_allowed_effort: None,
            config_allowed: true,
            supports_tools: Some(true),
            supports_vision: Some(false),
            supports_structured_output: Some(true),
            context_window: Some(128_000),
            max_output_tokens: Some(16_384),
            shared_context_window: true,
            available: Some(true),
            marked_dead: Some(false),
            task_quality: 0.85,
            capability: 0.85,
            estimated_cost: 0.4,
            speed: 0.7,
            reliability: 0.9,
            curated_order: 0.8,
        };

        // Only provider-b/model in catalog -> MUST fail closed!
        let err = route(
            &RouterInput {
                prompt: "Hello",
                verified_opencode_providers: verified_providers.clone(),
                ..RouterInput::default()
            },
            &[make_oc("provider-b/model"), make_oc("unqualified-model")],
            &signed_in_set,
        )
        .unwrap_err();
        assert_eq!(err.code, "OAH_ROUTER_NO_ELIGIBLE_CANDIDATE");

        // Adding provider-a/model selects ONLY provider-a/model and rejects provider-b/model.
        let routed = route(
            &RouterInput {
                prompt: "Hello",
                verified_opencode_providers: verified_providers,
                ..RouterInput::default()
            },
            &[
                make_oc("provider-b/model"),
                make_oc("unqualified-model"),
                make_oc("provider-a/model"),
            ],
            &signed_in_set,
        )
        .expect("connected provider-a/model must route");
        assert_eq!(routed.selected.model_id, "provider-a/model");
        assert!(
            routed
                .rejected
                .iter()
                .any(|r| r.model_id == "provider-b/model"
                    && r.reason == "opencode_provider_not_signed_in")
        );
        assert!(
            routed
                .rejected
                .iter()
                .any(|r| r.model_id == "unqualified-model"
                    && r.reason == "opencode_provider_unqualified")
        );
    }

    #[test]
    fn grok_cursor_and_gemini_reuse_verified_core_probes() {
        // Grok signed in via `grok models` Available models section
        let mut grok_in = FakeProbe::new();
        grok_in.add_bin("grok");
        grok_in.add_output(
            "grok",
            &["--version"],
            0,
            "grok 1.0.112 (87734434fd21) [stable]\n",
        );
        grok_in.add_output(
            "grok",
            &["models"],
            0,
            "Default model: grok-4.5\nAvailable models:\n  * grok-4.5 (default)\n",
        );
        let report = discover_agents(&grok_in, &BTreeMap::new(), Some(AgentFamily::Grok));
        let state = report.state_for(AgentFamily::Grok).unwrap();
        assert!(state.installed);
        assert_eq!(state.sign_in, AgentSignInState::SignedIn);
        assert!(report.signed_in_agents().contains(&AgentFamily::Grok));

        // Grok signed out
        let mut grok_out = FakeProbe::new();
        grok_out.add_bin("grok");
        grok_out.add_output("grok", &["--version"], 0, "grok 1.0.112\n");
        grok_out.add_output("grok", &["models"], 0, "You are not authenticated.\n");
        let report = discover_agents(&grok_out, &BTreeMap::new(), Some(AgentFamily::Grok));
        assert_eq!(
            report.state_for(AgentFamily::Grok).unwrap().sign_in,
            AgentSignInState::SignedOut
        );
        assert!(!report.signed_in_agents().contains(&AgentFamily::Grok));

        // Foreign `grok` binary is rejected fail-closed
        let mut grok_foreign = FakeProbe::new();
        grok_foreign.add_bin("grok");
        grok_foreign.add_output("grok", &["--version"], 0, "grok log parser\n");
        let report = discover_agents(&grok_foreign, &BTreeMap::new(), Some(AgentFamily::Grok));
        let state = report.state_for(AgentFamily::Grok).unwrap();
        assert!(!state.installed);
        assert_eq!(state.sign_in, AgentSignInState::ProbeFailed);

        // Gemini with clean home (no files, no env) reports SignedOut
        let mut gemini_out = FakeProbe::new();
        gemini_out.add_bin("gemini");
        gemini_out.add_output("gemini", &["--version"], 0, "0.72.1\n");
        let report = discover_agents(&gemini_out, &BTreeMap::new(), Some(AgentFamily::Gemini));
        assert_eq!(
            report.state_for(AgentFamily::Gemini).unwrap().sign_in,
            AgentSignInState::SignedOut
        );
        assert!(!report.signed_in_agents().contains(&AgentFamily::Gemini));

        // Cursor verified `cursor-agent status` signed in
        let mut cursor_in = FakeProbe::new();
        cursor_in.add_bin("cursor-agent");
        cursor_in.add_output("cursor-agent", &["--help"], 0, "Cursor Agent CLI\n");
        cursor_in.add_output("cursor-agent", &["--version"], 0, "2026.02.27-e7d2ef6\n");
        cursor_in.add_output(
            "cursor-agent",
            &["status"],
            0,
            "Logged in as synthetic@example.test\n",
        );
        let report = discover_agents(&cursor_in, &BTreeMap::new(), Some(AgentFamily::Cursor));
        assert_eq!(
            report.state_for(AgentFamily::Cursor).unwrap().sign_in,
            AgentSignInState::SignedIn
        );
        assert!(report.signed_in_agents().contains(&AgentFamily::Cursor));
    }
}
