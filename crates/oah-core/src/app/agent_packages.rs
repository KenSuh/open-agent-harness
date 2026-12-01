use super::{
    Session,
    agent_checks::{config_home, read_config},
};
use crate::agents::{
    Detection, Os, Probe, Resolution, Resolved, RunOutput, Status, antigravity, detect, installed,
    profile,
};
use crate::config::AgentId;
use crate::dto::{
    AgentMaintenanceAction as Action, AgentMaintenanceReason as Reason, AgentMaintenanceReq,
    AgentMaintenanceResult as ResultDto, AgentMaintenanceState as State, AgentUpdateMode,
    AgentUpdateOffer,
};
use crate::net::{Client, Transport, claude_release_channel};
use crate::paths::user_home;
use serde_json::Value;
use std::collections::hash_map::RandomState;
use std::ffi::OsString;
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};
use std::time::Duration;

const QUERY: Duration = Duration::from_secs(25);
const INSTALL: Duration = Duration::from_secs(900);
const NPM_REGISTRY: &str = "--registry=https://registry.npmjs.org";
const WINGET_NO_APPLICATIONS_FOUND: i32 = -1_978_335_212;

#[derive(Clone, Copy, Hash)]
enum Package {
    Brew(&'static str, &'static str),
    Winget(&'static str),
    Npm(&'static str, &'static str),
}

fn packages(agent: AgentId, os: Os) -> &'static [Package] {
    use AgentId::*;
    use Package::*;
    match (agent, os) {
        (Claude, Os::Macos) => &[
            Brew("--cask", "claude-code"),
            Brew("--cask", "claude-code@latest"),
        ],
        (Codex, Os::Macos) => &[
            Brew("--cask", "codex"),
            Npm(
                "@openai/codex",
                "--@openai:registry=https://registry.npmjs.org",
            ),
        ],
        (Gemini, Os::Macos) => &[
            Brew("--formula", "gemini-cli"),
            Npm(
                "@google/gemini-cli",
                "--@google:registry=https://registry.npmjs.org",
            ),
        ],
        (Opencode, Os::Macos) => &[Brew("--formula", "opencode")],
        (Antigravity, Os::Macos) => &[Brew("--cask", "antigravity-cli")],
        (Cursor, Os::Macos) => &[Brew("--cask", "cursor")],
        (Claude, Os::Windows) => &[Winget("Anthropic.ClaudeCode")],
        (Codex, Os::Windows) => &[
            Winget("OpenAI.Codex"),
            Npm(
                "@openai/codex",
                "--@openai:registry=https://registry.npmjs.org",
            ),
        ],
        (Opencode, Os::Windows) => &[Winget("Anomaly.OpenCode")],
        (Antigravity, Os::Windows) => &[Winget("Google.AntigravityCLI")],
        (Cursor, Os::Windows) => &[Winget("Anysphere.Cursor")],
        (Copilot, Os::Windows) => &[
            Winget("GitHub.Copilot"),
            Npm(
                "@github/copilot",
                "--@github:registry=https://registry.npmjs.org",
            ),
        ],
        (Copilot, _) => &[Npm(
            "@github/copilot",
            "--@github:registry=https://registry.npmjs.org",
        )],
        (Gemini, _) => &[Npm(
            "@google/gemini-cli",
            "--@google:registry=https://registry.npmjs.org",
        )],
        (Codex, Os::Linux) => &[Npm(
            "@openai/codex",
            "--@openai:registry=https://registry.npmjs.org",
        )],
        _ => &[],
    }
}

struct Manager {
    program: Resolved,
    package: Package,
}

impl Manager {
    fn find(probe: &dyn Probe, package: Package) -> Option<Self> {
        let command = match package {
            Package::Brew(..) => "brew",
            Package::Winget(..) => "winget",
            Package::Npm(..) => "npm",
        };
        let Resolution::Found(program) = probe.resolve(command) else {
            return None;
        };
        Some(Self { program, package })
    }

    fn output(&self, probe: &dyn Probe, args: &[&str], deadline: Duration) -> Result<String, ()> {
        let out = probe.run(&self.program, args, deadline).map_err(|_| ())?;
        (out.exit == Some(0)).then_some(out.stdout).ok_or(())
    }

    fn releases(
        &self,
        probe: &dyn Probe,
        id: AgentId,
        detection: &Detection,
    ) -> Result<Option<Versions>, ()> {
        match self.package {
            Package::Brew(kind, token) => {
                let raw = self.output(probe, &["info", "--json=v2", kind, token], QUERY)?;
                let versions = brew_versions(&raw, kind, token)?;
                let alongside_brew = id == AgentId::Cursor
                    || agent_command(probe, id)
                        .is_some_and(|cmd| cmd.source.parent() == self.program.source.parent());
                Ok(versions.filter(|entry| alongside_brew && same_installed(entry, detection)))
            }
            Package::Winget(id) => {
                let output = probe
                    .run(
                        &self.program,
                        &[
                            "list",
                            "--id",
                            id,
                            "--exact",
                            "--source",
                            "winget",
                            "--disable-interactivity",
                            "--accept-source-agreements",
                        ],
                        QUERY,
                    )
                    .map_err(|_| ())?;
                let versions = winget_versions(&output, id)?;
                Ok(versions.filter(|entry| same_installed(entry, detection)))
            }
            Package::Npm(package, registry) => {
                let Some(command) = agent_command(probe, id) else {
                    return Ok(None);
                };
                let root = self.output(probe, &["root", "--global"], QUERY)?;
                let root = Path::new(root.trim()).join(package);
                let path = command
                    .argv
                    .last()
                    .map(Path::new)
                    .unwrap_or(&command.source);
                if !root.is_absolute() || !inside(path, &root) {
                    return Ok(None);
                }
                let json = self.output(
                    probe,
                    &["list", "--global", "--depth=0", "--json", package],
                    QUERY,
                )?;
                let installed = serde_json::from_str::<Value>(&json)
                    .map_err(|_| ())?
                    .get("dependencies")
                    .and_then(|v| v.get(package))
                    .and_then(|v| v.get("version"))
                    .and_then(Value::as_str)
                    .and_then(stable_version)
                    .ok_or(())?
                    .to_owned();
                let available = self.npm_latest(probe, package, registry)?;
                let versions = Versions {
                    installed,
                    available: Some(available),
                };
                Ok(same_installed(&versions, detection).then_some(versions))
            }
        }
    }

    fn npm_latest(&self, probe: &dyn Probe, package: &str, registry: &str) -> Result<String, ()> {
        let raw = self.output(
            probe,
            &[
                "view",
                "--global",
                "--json",
                NPM_REGISTRY,
                registry,
                package,
                "dist-tags.latest",
            ],
            QUERY,
        )?;
        let version = serde_json::from_str::<String>(&raw).map_err(|_| ())?;
        stable_version(&version).map(str::to_owned).ok_or(())
    }

    fn apply(&self, probe: &dyn Probe, version: Option<&str>) -> Result<(), ()> {
        let verb = if version.is_some() {
            "upgrade"
        } else {
            "install"
        };
        match self.package {
            Package::Brew(kind, token) => {
                let mut args = vec![verb, kind];
                if kind == "--cask" && verb == "upgrade" {
                    args.push("--greedy");
                }
                args.push(token);
                run_installer(probe, &self.program, &args)?;
            }
            Package::Winget(id) => {
                let mut args = vec![
                    verb,
                    "--id",
                    id,
                    "--exact",
                    "--source",
                    "winget",
                    "--disable-interactivity",
                    "--silent",
                    "--accept-source-agreements",
                    "--accept-package-agreements",
                ];
                if let Some(version) = version {
                    args.extend(["--version", version]);
                }
                run_installer(probe, &self.program, &args)?;
            }
            Package::Npm(package, registry) => {
                let version = match version {
                    Some(version) => version.to_owned(),
                    None => self.npm_latest(probe, package, registry)?,
                };
                let target = format!("{package}@{version}");
                run_installer(
                    probe,
                    &self.program,
                    &[
                        "install",
                        "--global",
                        "--ignore-scripts",
                        "--no-audit",
                        "--no-fund",
                        NPM_REGISTRY,
                        registry,
                        &target,
                    ],
                )?;
            }
        }
        Ok(())
    }
}

fn run_installer(probe: &dyn Probe, program: &Resolved, args: &[&str]) -> Result<(), ()> {
    let result = probe
        .run_installer(program, args, INSTALL)
        .map_err(|_| ())?;
    (result.exit == Some(0)).then_some(()).ok_or(())
}

pub(super) struct PackageProbes<'a> {
    pub(super) manager: &'a dyn Probe,
    pub(super) device: &'a dyn Probe,
}

pub(super) fn package_action(
    req: &AgentMaintenanceReq,
    probes: PackageProbes<'_>,
    session: &Session,
) -> ResultDto {
    let confirmation = if req.action == Action::Update {
        let Some(offer) = req.update_offer.as_deref().filter(|id| id.len() == 16) else {
            return stale_offer();
        };
        Some(offer)
    } else {
        None
    };
    let id = req.agent.0;
    let PackageProbes {
        manager: probe,
        device,
    } = probes;
    let detection = maintenance_detection(id, device);
    let managers: Vec<_> = packages(id, probe.os())
        .iter()
        .copied()
        .filter_map(|pkg| Manager::find(probe, pkg))
        .collect();
    if req.action == Action::Install {
        return match detection.status {
            Status::Missing => match managers.first() {
                Some(manager) => apply(manager, None, probe, device, id),
                None => ResultDto::stopped(State::Unavailable, Reason::ManagerUnavailable),
            },
            Status::Error | Status::UnsupportedShim => {
                ResultDto::stopped(State::Unavailable, Reason::DistributionUnverified)
            }
            _ => ResultDto::stopped(State::Done, Reason::Installed),
        };
    }
    let update = UpdateCheck {
        confirmation,
        key: &session.agent_update_key,
        detection: &detection,
        device,
    };
    if installed(&detection).is_none() {
        return update.stopped(State::Unavailable, Reason::NotInstalled);
    }
    let mut query_failed = false;
    for manager in &managers {
        let versions = match manager.releases(probe, id, &detection) {
            Ok(Some(versions)) => versions,
            Ok(None) => continue,
            Err(()) => {
                query_failed = true;
                continue;
            }
        };
        return update.complete(
            UpdateCandidate {
                distribution: Distribution::Package(manager.package),
                program: &manager.program,
                versions,
            },
            |version| apply(manager, Some(version), probe, device, id),
        );
    }
    if id == AgentId::Claude
        && let Some(program) = native_claude(probe)
    {
        return update_native_claude(&update, &program, probe, session.transport().as_ref());
    }
    if query_failed {
        return update.stopped(State::Failed, Reason::UpdateCheckFailed);
    }
    update.stopped(
        State::Unavailable,
        if managers.is_empty() {
            Reason::ManagerUnavailable
        } else {
            Reason::DistributionUnverified
        },
    )
}

#[derive(Hash)]
enum Distribution {
    Package(Package),
    NativeClaude { stable: bool },
}

struct UpdateCandidate<'a> {
    distribution: Distribution,
    program: &'a Resolved,
    versions: Versions,
}

struct UpdateCheck<'a> {
    confirmation: Option<&'a str>,
    key: &'a RandomState,
    detection: &'a Detection,
    device: &'a dyn Probe,
}

impl UpdateCheck<'_> {
    fn stopped(&self, state: State, reason: Reason) -> ResultDto {
        match self.confirmation {
            Some(_) => stale_offer(),
            None => ResultDto::stopped(state, reason),
        }
    }

    fn complete(
        &self,
        candidate: UpdateCandidate<'_>,
        apply: impl FnOnce(&str) -> ResultDto,
    ) -> ResultDto {
        let UpdateCandidate {
            distribution,
            program,
            versions,
        } = candidate;
        let Some(available) = versions
            .available
            .filter(|v| is_upgrade(&versions.installed, v))
        else {
            return match self.confirmation {
                Some(_) => stale_offer(),
                None => ResultDto {
                    current_version: Some(versions.installed),
                    ..ResultDto::new(State::UpToDate)
                },
            };
        };
        let mode = match distribution {
            Distribution::Package(Package::Brew(..)) => AgentUpdateMode::HomebrewCurrent,
            Distribution::Package(Package::Winget(..) | Package::Npm(..))
            | Distribution::NativeClaude { .. } => AgentUpdateMode::ExactVersion,
        };
        let agent = self.detection.agent;
        let source = self.detection.source.as_deref().map(Path::new);
        let launcher = agent_command(self.device, agent);
        let id = format!(
            "{:016x}",
            self.key.hash_one((
                agent,
                distribution,
                program_identity(program),
                source,
                source.and_then(|path| path.canonicalize().ok()),
                launcher.as_ref().map(program_identity),
                &versions.installed,
                &available,
            ))
        );
        match self.confirmation {
            Some(confirmed) if confirmed == id => apply(&available),
            Some(_) => stale_offer(),
            None => ResultDto {
                current_version: Some(versions.installed),
                available_version: Some(available),
                update_offer: Some(AgentUpdateOffer { id, mode }),
                ..ResultDto::new(State::Available)
            },
        }
    }
}

#[derive(Hash)]
struct ProgramIdentity<'a> {
    source: &'a Path,
    target: Option<PathBuf>,
    argv: &'a [OsString],
    targets: Vec<Option<PathBuf>>,
}

fn program_identity(program: &Resolved) -> ProgramIdentity<'_> {
    ProgramIdentity {
        source: &program.source,
        target: program.source.canonicalize().ok(),
        argv: &program.argv,
        targets: program
            .argv
            .iter()
            .map(Path::new)
            .map(|path| path.canonicalize().ok())
            .collect(),
    }
}

fn stale_offer() -> ResultDto {
    ResultDto::stopped(State::Unavailable, Reason::UpdateOfferStale)
}

fn apply(
    manager: &Manager,
    version: Option<&str>,
    probe: &dyn Probe,
    device: &dyn Probe,
    id: AgentId,
) -> ResultDto {
    if manager.apply(probe, version).is_err() {
        return ResultDto::stopped(State::Failed, Reason::InstallerFailed);
    }
    let detection = maintenance_detection(id, device);
    let package_version = if id == AgentId::Cursor && installed(&detection).is_some() {
        manager
            .releases(probe, id, &detection)
            .ok()
            .flatten()
            .map(|releases| releases.installed)
    } else {
        None
    };
    finish_install(&detection, version, package_version)
}

fn finish_install(
    detection: &Detection,
    version: Option<&str>,
    package_version: Option<String>,
) -> ResultDto {
    if installed(detection).is_none() {
        return ResultDto::stopped(State::Failed, Reason::InstallUnconfirmed);
    }
    let current_version = detection
        .version
        .as_deref()
        .and_then(version_word)
        .map(str::to_owned)
        .or(package_version);
    if let Some(expected) = version
        && current_version
            .as_deref()
            .is_none_or(|current| is_upgrade(current, expected))
    {
        return ResultDto::stopped(State::Failed, Reason::InstallUnconfirmed);
    }
    ResultDto {
        current_version,
        ..ResultDto::new(State::Done)
    }
}

fn maintenance_detection(id: AgentId, probe: &dyn Probe) -> Detection {
    let mut detection = detect(id, probe, None);
    if id == AgentId::Antigravity
        && installed(&detection).is_some()
        && let Resolution::Found(command) = antigravity::resolve(probe)
        && let Ok(version) = probe.run(&command, &["--version"], QUERY)
        && version.exit == Some(0)
    {
        detection.version = version_word(&version.stdout).map(str::to_owned);
    }
    detection
}

fn native_claude(probe: &dyn Probe) -> Option<Resolved> {
    let home = user_home(probe.env()).ok()?;
    let program = agent_command(probe, AgentId::Claude)?;
    let local = home.join(".local");
    let windows = probe.os() == Os::Windows;
    let launcher = local
        .join("bin")
        .join(if windows { "claude.exe" } else { "claude" });
    let is_launcher = program.source == launcher
        || (windows
            && std::fs::canonicalize(&program.source).is_ok_and(|source| {
                std::fs::canonicalize(&launcher).is_ok_and(|launcher| source == launcher)
            }));
    if !is_launcher {
        return None;
    }
    let versions = local.join("share").join("claude").join("versions");
    let recognized = if windows {
        std::fs::symlink_metadata(&launcher).is_ok_and(|entry| entry.is_file()) && versions.is_dir()
    } else {
        inside(&launcher, &versions)
    };
    recognized.then_some(program)
}

fn update_native_claude(
    update: &UpdateCheck<'_>,
    program: &Resolved,
    probe: &dyn Probe,
    transport: &dyn Transport,
) -> ResultDto {
    fn versions(
        probe: &dyn Probe,
        detection: &Detection,
        transport: &dyn Transport,
    ) -> Result<(bool, Versions), ()> {
        let installed = detection
            .version
            .as_deref()
            .and_then(version_word)
            .ok_or(())?;
        let settings = config_home(probe.env(), "CLAUDE_CONFIG_DIR", &[".claude"])
            .map_err(|_| ())?
            .join("settings.json");
        let settings = read_config(&settings).map_err(|_| ())?;
        let settings = settings
            .as_deref()
            .map(|text| serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')))
            .transpose()
            .map_err(|_| ())?;
        let stable = match settings.as_ref().and_then(|v| v.get("autoUpdatesChannel")) {
            None => false,
            Some(channel) if channel.as_str() == Some("stable") => true,
            Some(channel) if channel.as_str() == Some("latest") => false,
            Some(_) => return Err(()),
        };
        let answer = Client::new(transport)
            .send(&claude_release_channel(stable))
            .map_err(|_| ())?;
        if answer.status != 200 {
            return Err(());
        }
        let raw = std::str::from_utf8(&answer.body).map_err(|_| ())?;
        let available = stable_version(raw.trim()).ok_or(())?;
        Ok((
            stable,
            Versions {
                installed: installed.to_owned(),
                available: Some(available.to_owned()),
            },
        ))
    }
    let Ok((stable, versions)) = versions(update.device, update.detection, transport) else {
        return update.stopped(State::Failed, Reason::UpdateCheckFailed);
    };
    update.complete(
        UpdateCandidate {
            distribution: Distribution::NativeClaude { stable },
            program,
            versions,
        },
        |expected| {
            if run_installer(probe, program, &["install", expected]).is_err() {
                return ResultDto::stopped(State::Failed, Reason::InstallerFailed);
            }
            let after = maintenance_detection(AgentId::Claude, update.device);
            finish_install(&after, Some(expected), None)
        },
    )
}

fn agent_command(probe: &dyn Probe, id: AgentId) -> Option<Resolved> {
    let command = profile(id).command?;
    let resolution = if id == AgentId::Antigravity {
        antigravity::resolve(probe)
    } else {
        crate::agents::resolve_agent_command(probe, command)
    };
    match resolution {
        Resolution::Found(program) => Some(program),
        _ => None,
    }
}

fn inside(path: &Path, root: &Path) -> bool {
    match (path.canonicalize(), root.canonicalize()) {
        (Ok(path), Ok(root)) => path.starts_with(root),
        _ => false,
    }
}

struct Versions {
    installed: String,
    available: Option<String>,
}

fn brew_versions(raw: &str, kind: &str, token: &str) -> Result<Option<Versions>, ()> {
    let data: Value = serde_json::from_str(raw).map_err(|_| ())?;
    let (category, identity) = if kind == "--cask" {
        ("casks", "token")
    } else {
        ("formulae", "name")
    };
    let rows = data.get(category).and_then(Value::as_array).ok_or(())?;
    let row = rows
        .iter()
        .find(|row| row.get(identity).and_then(Value::as_str) == Some(token))
        .ok_or(())?;
    let versions = if kind == "--cask" {
        (row["installed"].as_str(), row["version"].as_str())
    } else {
        (
            row["installed"]
                .as_array()
                .and_then(|entries| entries.last())
                .and_then(|entry| entry["version"].as_str()),
            row["versions"]["stable"].as_str(),
        )
    };
    let installed = versions.0.map(|raw| {
        raw.rsplit_once('_')
            .filter(|(_, revision)| kind == "--formula" && revision.parse::<u64>().is_ok())
            .map_or(raw, |(version, _)| version)
    });
    Ok(installed.and_then(version_word).map(|installed| Versions {
        installed: installed.to_owned(),
        available: versions.1.and_then(version_word).map(str::to_owned),
    }))
}

fn winget_versions(output: &RunOutput, id: &str) -> Result<Option<Versions>, ()> {
    match output.exit {
        Some(0) => {}
        Some(WINGET_NO_APPLICATIONS_FOUND) => return Ok(None),
        _ => return Err(()),
    }
    let mut candidates = output.stdout.lines().filter_map(|line| {
        let (_, fields) = line.split_once(id)?;
        if !fields.starts_with(char::is_whitespace)
            || !line.split_whitespace().any(|field| field == id)
        {
            return None;
        }
        let mut fields = fields.split_whitespace();
        let installed = stable_version(fields.next()?)?.to_owned();
        let available = fields.next().and_then(stable_version).map(str::to_owned);
        Some(Versions {
            installed,
            available,
        })
    });
    let first = candidates.next();
    Ok(first.filter(|_| candidates.next().is_none()))
}

pub(super) fn version_word(text: &str) -> Option<&str> {
    text.split_whitespace().find_map(|word| {
        let word = word.strip_suffix('.').unwrap_or(word);
        stable_version(word.split_once(',').map_or(word, |(version, _)| version))
    })
}

fn stable_version(word: &str) -> Option<&str> {
    let numbers = word.strip_prefix('v').unwrap_or(word);
    let mut parts = numbers.split('.');
    (word.len() <= 32
        && (0..3).all(|_| parts.next().is_some_and(|part| part.parse::<u64>().is_ok()))
        && parts.all(|part| part.parse::<u64>().is_ok())
        && numbers
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.'))
    .then_some(word)
}

fn numeric_version(word: &str) -> impl Iterator<Item = u64> + '_ {
    word.trim_start_matches('v')
        .split('.')
        .filter_map(|part| part.parse().ok())
}

fn is_upgrade(current: &str, available: &str) -> bool {
    numeric_version(current)
        .cmp(numeric_version(available))
        .is_lt()
}

fn same_installed(versions: &Versions, detection: &Detection) -> bool {
    detection
        .version
        .as_deref()
        .and_then(version_word)
        .is_none_or(|seen| numeric_version(seen).eq(numeric_version(&versions.installed)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_native_claude_recognizes_the_launcher_when_path_uses_different_case() {
        use crate::{agents::SystemProbe, paths::Env};

        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("Profile");
        let bin = home.join(".local").join("bin");
        let launcher = bin.join("claude.exe");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(
            home.join(".local")
                .join("share")
                .join("claude")
                .join("versions"),
        )
        .unwrap();
        std::fs::write(&launcher, []).unwrap();
        let path_bin = temp.path().join("profile").join(".local").join("bin");
        let env = Env::new(&home)
            .unwrap()
            .with("USERPROFILE", &home)
            .with("PATH", &path_bin);
        let probe = SystemProbe::new(&env);
        assert_eq!(
            agent_command(&probe, AgentId::Claude).unwrap().source,
            path_bin.join("claude.exe")
        );
        assert!(native_claude(&probe).is_some());
    }

    #[test]
    fn winget_reports_unmanaged_installs_differently_from_a_broken_query() {
        let row = "Cursor  Anysphere.Cursor  3.0.0  3.1.0  winget";
        let output = |exit| RunOutput {
            exit: Some(exit),
            stdout: row.to_owned(),
            stderr: String::new(),
        };
        let found = winget_versions(&output(0), "Anysphere.Cursor")
            .unwrap()
            .unwrap();
        assert_eq!(found.installed, "3.0.0");
        assert_eq!(found.available.as_deref(), Some("3.1.0"));
        assert!(
            winget_versions(&output(WINGET_NO_APPLICATIONS_FOUND), "Anysphere.Cursor")
                .unwrap()
                .is_none()
        );
        assert!(winget_versions(&output(1), "Anysphere.Cursor").is_err());
    }

    #[test]
    fn cursor_upgrade_requires_the_package_to_report_the_new_version() {
        let detection = Detection::found(
            AgentId::Cursor,
            Status::SignInUnknown,
            None,
            "fixture".into(),
        );
        assert_eq!(
            finish_install(&detection, Some("3.1.0"), None).reason,
            Some(Reason::InstallUnconfirmed)
        );
        assert_eq!(
            finish_install(&detection, Some("3.1.0"), Some("3.0.0".into())).reason,
            Some(Reason::InstallUnconfirmed)
        );
        let installed = finish_install(&detection, Some("3.1.0"), Some("3.1.0".into()));
        assert_eq!(installed.state, State::Done);
        assert_eq!(installed.current_version.as_deref(), Some("3.1.0"));
    }
}
