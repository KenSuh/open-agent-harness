use super::{
    agent_models::{read_model_setting, valid_model_settings},
    agent_packages::version_word,
    installed::user_skill_paths,
};
use crate::agents::{
    CapabilityName, Check, OpenCodeDetails, OpenCodeQuery, Probe, Resolution, SignIn, SignInCheck,
    Status, installed,
};
use crate::config::{AgentId, ConfigFile, Value as TomlValue};
use crate::dto::{
    CapabilityCheckDto as ResultDto, CapabilityCheckReason as Reason, CapabilityCheckState as State,
};
use crate::fsx::links::{self, Entry};
use crate::fsx::{RegularOpenError, open_regular};
use crate::paths::{Env, user_home};
use serde_json::Value;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

const CONFIG_LIMIT: u64 = 1024 * 1024;
type SettingCheck = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static [&'static str],
    fn(&Value) -> bool,
);

pub(super) fn check_one(
    check: &Check,
    probe: &dyn Probe,
    name: CapabilityName,
    command: Option<&[String]>,
    opencode_connections: Option<&OpenCodeDetails>,
) -> ResultDto {
    use CapabilityName as Cap;
    let detection = &check.detection;
    let id = detection.agent;
    if installed(detection).is_none() {
        return if detection.status == Status::Missing {
            result(
                if name == Cap::Detect {
                    State::Failed
                } else {
                    State::Unavailable
                },
                Reason::NotInstalled,
            )
        } else {
            result(State::Failed, Reason::DetectionFailed)
        };
    }
    let scoped_details = if id == AgentId::Opencode && check.opencode.is_none() {
        match name {
            Cap::SignIn if opencode_connections.is_none() => {
                check.read_opencode(probe, command, OpenCodeQuery::Connections)
            }
            Cap::ModelRead => check.read_opencode(probe, command, OpenCodeQuery::Model),
            _ => None,
        }
    } else {
        None
    };
    let opencode = match name {
        Cap::SignIn => check
            .opencode
            .as_ref()
            .or(opencode_connections)
            .or(scoped_details.as_ref()),
        _ => check.opencode.as_ref().or(scoped_details.as_ref()),
    };
    match name {
        Cap::Detect if id == AgentId::Antigravity => {
            let Resolution::Found(program) = crate::agents::antigravity::resolve(probe) else {
                return result(State::Failed, Reason::DetectionFailed);
            };
            match probe.run(&program, &["--version"], Duration::from_secs(10)) {
                Ok(run) if run.exit == Some(0) && version_word(&run.stdout).is_some() => {
                    result(State::Verified, Reason::Installed)
                }
                _ => result(State::Failed, Reason::DetectionFailed),
            }
        }
        Cap::Detect => result(State::Verified, Reason::Installed),
        Cap::SignIn => sign_in(check, probe.env(), opencode),
        Cap::SkillsLink => skill_links(probe.env(), id),
        Cap::ModelRead if id == AgentId::Opencode => match opencode {
            Some(details) if details.default_model.is_some() => {
                result(State::Verified, Reason::SettingsVerified)
            }
            Some(details) if details.checked => result(State::Failed, Reason::ReadFailed),
            _ => result(State::Unavailable, Reason::DiscoveryUnavailable),
        },
        Cap::ModelWrite => match valid_model_settings(probe.env(), id) {
            Ok(true) => result(State::Verified, Reason::ModelSettingsValid),
            Ok(false) => result(State::Unavailable, Reason::OperationUnverifiable),
            Err(reason) => result(State::Failed, reason),
        },
        Cap::PackUpdate => pack_update(probe, id),
        Cap::NativeSwitch | Cap::ModelRead | Cap::HookPrompt => {
            local_setting(probe.env(), id, name)
        }
    }
}

fn result(state: State, reason: Reason) -> ResultDto {
    ResultDto {
        state,
        reason,
        revision: None,
    }
}

fn pack_update(probe: &dyn Probe, id: AgentId) -> ResultDto {
    let (command, group, prefix, update): (&str, &str, &[&str], &str) = match id {
        AgentId::Claude => ("claude", "plugin", &[], "update"),
        AgentId::Codex => ("codex", "plugin", &[], "update"),
        AgentId::Gemini => ("gemini", "extensions", &["gemini", "extensions"], "update"),
        AgentId::Opencode => ("opencode", "plugin", &[], "update"),
        AgentId::Antigravity => ("agy", "plugin", &[], "update"),
        AgentId::Grok => ("grok", "plugin", &[], "update"),
        AgentId::Copilot | AgentId::Cursor => {
            return result(State::Unavailable, Reason::OperationUnverifiable);
        }
    };
    let program = if id == AgentId::Antigravity {
        crate::agents::antigravity::resolve(probe)
    } else if id == AgentId::Grok {
        crate::agents::grok::resolve(probe)
    } else {
        crate::agents::resolve_agent_command(probe, command)
    };
    let Resolution::Found(program) = program else {
        return result(State::Unavailable, Reason::DiscoveryUnavailable);
    };
    match probe.run(&program, &[group, "--help"], Duration::from_secs(10)) {
        Ok(run) if run.exit == Some(0) => {
            let found = run.stdout.lines().chain(run.stderr.lines()).any(|line| {
                let mut words = line.split_whitespace();
                prefix.iter().all(|part| words.next() == Some(*part))
                    && words.next() == Some(update)
            });
            if found {
                result(State::Verified, Reason::UpdateCommandFound)
            } else {
                result(State::Unavailable, Reason::Unsupported)
            }
        }
        Ok(_) => result(State::Unavailable, Reason::OperationUnverifiable),
        Err(_) => result(State::Failed, Reason::PackCheckFailed),
    }
}

fn sign_in(check: &Check, env: &Env, opencode: Option<&OpenCodeDetails>) -> ResultDto {
    if check.detection.agent == AgentId::Gemini {
        return match &check.sign_in {
            SignInCheck::Checked(SignIn::SignedIn) => {
                result(State::Verified, Reason::WorkspaceSignedIn)
            }
            SignInCheck::Checked(SignIn::SignedOut { .. }) => {
                result(State::Failed, Reason::SignedOut)
            }
            SignInCheck::Failed(_) => result(State::Failed, Reason::SignInFailed),
            SignInCheck::Checked(SignIn::Unknown) | SignInCheck::NotChecked => {
                let setting = local_setting(env, AgentId::Gemini, CapabilityName::SignIn);
                match setting.state {
                    State::Verified => result(State::Unavailable, Reason::AuthMethodConfigured),
                    State::Failed => setting,
                    State::Unavailable => result(State::Unavailable, Reason::SignInUnverifiable),
                }
            }
        };
    }
    match &check.sign_in {
        SignInCheck::Checked(SignIn::SignedIn) => return result(State::Verified, Reason::SignedIn),
        SignInCheck::Checked(SignIn::SignedOut { .. }) => {
            return result(State::Failed, Reason::SignedOut);
        }
        SignInCheck::Failed(_) => return result(State::Failed, Reason::SignInFailed),
        SignInCheck::Checked(SignIn::Unknown) | SignInCheck::NotChecked => {}
    }
    if let Some(details) = opencode.filter(|details| details.checked) {
        return match details.saved_connections {
            Some(0) => result(State::Unavailable, Reason::NoSavedConnections),
            Some(_) => result(State::Unavailable, Reason::SavedConnections),
            None => result(State::Failed, Reason::SignInFailed),
        };
    }
    result(State::Unavailable, Reason::SignInUnconfirmed)
}

fn skill_links(env: &Env, id: AgentId) -> ResultDto {
    match inspect_links(env, id) {
        Ok(LinkHealth::Ready) => result(State::Verified, Reason::LinksHealthy),
        Ok(LinkHealth::Broken) => result(State::Failed, Reason::BrokenLinks),
        Ok(LinkHealth::Empty) => result(State::Unavailable, Reason::NoLinks),
        Err(_) => result(State::Failed, Reason::ReadFailed),
    }
}

enum LinkHealth {
    Ready,
    Broken,
    Empty,
}

fn inspect_links(env: &Env, id: AgentId) -> io::Result<LinkHealth> {
    let mut found = false;
    for root in user_skill_paths(env, id).map_err(|_| io::ErrorKind::InvalidInput)? {
        let entries = match fs::read_dir(root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            if entry.file_name().as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let path = entry.path();
            if !matches!(
                links::inspect(&path).map_err(io::Error::other)?,
                Entry::Symlink { .. } | Entry::Junction { .. }
            ) {
                continue;
            }
            match fs::metadata(path.join("SKILL.md")) {
                Ok(meta) if meta.is_file() => found = true,
                Ok(_) => return Ok(LinkHealth::Broken),
                Err(error) if broken_link(&error) => {
                    return Ok(LinkHealth::Broken);
                }
                Err(error) => return Err(error),
            }
        }
    }
    Ok(if found {
        LinkHealth::Ready
    } else {
        LinkHealth::Empty
    })
}

fn broken_link(error: &io::Error) -> bool {
    #[cfg(unix)]
    let loop_code = Some(rustix::io::Errno::LOOP.raw_os_error());
    #[cfg(windows)]
    let loop_code = {
        const ERROR_CANT_RESOLVE_FILENAME: i32 = 1921;
        Some(ERROR_CANT_RESOLVE_FILENAME)
    };
    #[cfg(not(any(unix, windows)))]
    let loop_code: Option<i32> = None;
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    ) || (loop_code.is_some() && error.raw_os_error() == loop_code)
}

fn local_setting(env: &Env, id: AgentId, capability: CapabilityName) -> ResultDto {
    match inspect_setting(env, id, capability) {
        Ok(Some(true)) => result(State::Verified, Reason::SettingsVerified),
        Ok(Some(false)) => result(State::Unavailable, Reason::NoConfiguration),
        Ok(None) => result(State::Unavailable, Reason::DiscoveryUnavailable),
        Err(Reason::InvalidConfiguration) => result(State::Failed, Reason::InvalidConfiguration),
        Err(_) => result(State::Failed, Reason::ReadFailed),
    }
}

fn inspect_setting(
    env: &Env,
    id: AgentId,
    capability: CapabilityName,
) -> Result<Option<bool>, Reason> {
    use AgentId as Agent;
    use CapabilityName as Cap;
    if id == Agent::Codex && capability == Cap::ModelRead {
        return match read_model_setting(env, id)? {
            Some(model) => valid_text(Some(&model)).map(Some),
            None => Ok(Some(false)),
        };
    }
    if id == Agent::Codex && capability == Cap::NativeSwitch {
        let path = config_home(env, "CODEX_HOME", &[".codex"])?.join("config.toml");
        let Some(contents) = read_config(&path)? else {
            return Ok(Some(false));
        };
        let document = ConfigFile::from_bytes(&path, Some(contents.into_bytes()))
            .map_err(|_| Reason::InvalidConfiguration)?;
        let Some(skills) = document.values().get("skills") else {
            return Ok(Some(false));
        };
        let skills = skills.as_table().ok_or(Reason::InvalidConfiguration)?;
        let Some(config) = skills.get("config") else {
            return Ok(Some(false));
        };
        let entries = config.as_array().ok_or(Reason::InvalidConfiguration)?;
        if entries.iter().all(valid_codex_skill_setting) {
            return Ok(Some(!entries.is_empty()));
        }
        return Err(Reason::InvalidConfiguration);
    }

    if id == Agent::Opencode && capability == Cap::NativeSwitch {
        return opencode_config(env)?
            .map(|path| json_setting(&path, &["permission", "skill"], skill_permission))
            .transpose();
    }
    let (variable, default, file, keys, shape): SettingCheck = match (id, capability) {
        (Agent::Claude, Cap::ModelRead) => (
            "CLAUDE_CONFIG_DIR",
            &[".claude"],
            "settings.json",
            &["model"],
            text,
        ),
        (Agent::Claude, Cap::NativeSwitch) => (
            "CLAUDE_CONFIG_DIR",
            &[".claude"],
            "settings.json",
            &["skillOverrides"],
            Value::is_object,
        ),
        (Agent::Claude, Cap::HookPrompt) => (
            "CLAUDE_CONFIG_DIR",
            &[".claude"],
            "settings.json",
            &["hooks", "UserPromptSubmit"],
            configured_hooks,
        ),
        (Agent::Codex, Cap::HookPrompt) => (
            "CODEX_HOME",
            &[".codex"],
            "hooks.json",
            &["hooks", "UserPromptSubmit"],
            configured_hooks,
        ),
        (Agent::Gemini, Cap::SignIn) => (
            "",
            &[".gemini"],
            "settings.json",
            &["security", "auth", "selectedType"],
            text,
        ),
        (Agent::Gemini, Cap::ModelRead) => {
            ("", &[".gemini"], "settings.json", &["model", "name"], text)
        }
        (Agent::Gemini, Cap::NativeSwitch) => (
            "",
            &[".gemini"],
            "settings.json",
            &["skills", "disabled"],
            string_array,
        ),
        (Agent::Gemini, Cap::HookPrompt) => (
            "",
            &[".gemini"],
            "settings.json",
            &["hooks", "BeforeAgent"],
            configured_hooks,
        ),
        (Agent::Copilot, Cap::ModelRead) => (
            "COPILOT_HOME",
            &[".copilot"],
            "settings.json",
            &["model"],
            text,
        ),
        (Agent::Copilot, Cap::NativeSwitch) => (
            "COPILOT_HOME",
            &[".copilot"],
            "settings.json",
            &["disabledSkills"],
            string_array,
        ),
        (Agent::Antigravity, Cap::ModelRead) => (
            "",
            &[".gemini", "antigravity-cli"],
            "settings.json",
            &["model"],
            text,
        ),
        _ => return Ok(None),
    };
    let directory = if id == Agent::Gemini {
        gemini_home(env)?.join(".gemini")
    } else {
        config_home(env, variable, default)?
    };
    let path = directory.join(file);
    json_setting(&path, keys, shape).map(Some)
}

pub(super) fn config_home(env: &Env, variable: &str, default: &[&str]) -> Result<PathBuf, Reason> {
    if !variable.is_empty()
        && let Some(value) = env.non_empty(variable)
    {
        let path = PathBuf::from(value);
        return if path.is_absolute() {
            Ok(path)
        } else {
            Err(Reason::ReadFailed)
        };
    }
    let mut path = user_home(env).map_err(|_| Reason::ReadFailed)?;
    path.extend(default);
    Ok(path)
}

pub(super) fn gemini_home(env: &Env) -> Result<PathBuf, Reason> {
    config_home(env, "GEMINI_CLI_HOME", &[])
}

pub(super) fn opencode_config(env: &Env) -> Result<Option<PathBuf>, Reason> {
    if [
        "OPENCODE_CONFIG",
        "OPENCODE_CONFIG_DIR",
        "OPENCODE_CONFIG_CONTENT",
    ]
    .into_iter()
    .any(|variable| env.non_empty(variable).is_some())
    {
        return Ok(None);
    }
    let folder = config_home(env, "XDG_CONFIG_HOME", &[".config"])?.join("opencode");
    match fs::symlink_metadata(folder.join("opencode.jsonc")) {
        Ok(_) => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Ok(Some(folder.join("opencode.json")))
        }
        Err(_) => Err(Reason::ReadFailed),
    }
}

fn json_setting(path: &Path, keys: &[&str], shape: fn(&Value) -> bool) -> Result<bool, Reason> {
    let Some(contents) = read_config(path)? else {
        return Ok(false);
    };
    let value: Value = serde_json::from_str(contents.trim_start_matches('\u{feff}'))
        .map_err(|_| Reason::InvalidConfiguration)?;
    let mut current = &value;
    for key in keys {
        let Some(field) = current
            .as_object()
            .ok_or(Reason::InvalidConfiguration)?
            .get(*key)
        else {
            return Ok(false);
        };
        current = field;
    }
    if current.as_array().is_some_and(Vec::is_empty)
        || current.as_object().is_some_and(serde_json::Map::is_empty)
    {
        return Ok(false);
    }
    if shape(current) {
        Ok(true)
    } else {
        Err(Reason::InvalidConfiguration)
    }
}

pub(super) fn read_config(path: &Path) -> Result<Option<String>, Reason> {
    read_config_snapshot(path).map(|snapshot| snapshot.map(|(contents, _)| contents))
}

pub(super) fn read_config_snapshot(path: &Path) -> Result<Option<(String, fs::File)>, Reason> {
    let (file, metadata) = match open_regular(path) {
        Ok(file) => file,
        Err(RegularOpenError::Inspect(error) | RegularOpenError::Open(error))
            if error.kind() == io::ErrorKind::NotFound =>
        {
            return Ok(None);
        }
        Err(_) => return Err(Reason::ReadFailed),
    };
    if metadata.len() > CONFIG_LIMIT {
        return Err(Reason::ReadFailed);
    }
    let mut contents = String::new();
    (&file)
        .take(CONFIG_LIMIT + 1)
        .read_to_string(&mut contents)
        .map_err(|_| Reason::ReadFailed)?;
    if contents.len() as u64 > CONFIG_LIMIT {
        return Err(Reason::ReadFailed);
    }
    Ok(Some((contents, file)))
}

fn text(value: &Value) -> bool {
    valid_text(value.as_str()).is_ok()
}

fn valid_codex_skill_setting(value: &TomlValue) -> bool {
    let Some(table) = value.as_table() else {
        return false;
    };
    table.len() == 2
        && table
            .get("path")
            .or_else(|| table.get("name"))
            .and_then(TomlValue::as_str)
            .is_some_and(|selector| !selector.trim().is_empty())
        && table.get("enabled").and_then(TomlValue::as_bool).is_some()
}

fn valid_text(value: Option<&str>) -> Result<bool, Reason> {
    let Some(value) = value else {
        return Err(Reason::InvalidConfiguration);
    };
    if value.trim().is_empty() || value.len() > 160 || value.chars().any(char::is_control) {
        return Err(Reason::InvalidConfiguration);
    }
    Ok(true)
}

fn configured_hooks(value: &Value) -> bool {
    value.as_array().is_some_and(|items| {
        items.iter().all(|group| {
            group
                .get("hooks")
                .and_then(Value::as_array)
                .is_some_and(|hooks| {
                    !hooks.is_empty()
                        && hooks.iter().all(|hook| {
                            hook.get("type").is_some_and(text)
                                && hook.as_object().is_some_and(|object| object.len() > 1)
                        })
                })
        })
    })
}

fn string_array(value: &Value) -> bool {
    value.as_array().is_some_and(|items| items.iter().all(text))
}

fn skill_permission(value: &Value) -> bool {
    value.as_object().is_some_and(|items| {
        items
            .values()
            .all(|item| matches!(item.as_str(), Some("ask" | "allow" | "deny")))
    }) || matches!(value.as_str(), Some("ask" | "allow" | "deny"))
}
