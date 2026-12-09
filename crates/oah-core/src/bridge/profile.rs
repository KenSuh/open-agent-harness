use super::{BridgeError, session::FORWARDED_ENV};
use crate::fsx;
use crate::paths::{self, Env};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, Item, Table};

const NAME: &str = "oah-gemini-planner";
const SKILL: &str = include_str!("SKILL.md");
const CODEX_TIMEOUT_SECS: i64 = 1_920;
const TOOLS: [&str; 2] = ["bridge_status", "ask_gemini_planner"];

pub(super) fn remote_startup(env: &Env, agent: &str) -> bool {
    let Ok(home) = paths::user_home(env) else {
        return true;
    };
    match agent {
        "claude" => {
            let Ok(profile) = config_dir(env, "CLAUDE_CONFIG_DIR", home.join(".claude")) else {
                return true;
            };
            let account = if env.non_empty("CLAUDE_CONFIG_DIR").is_some() {
                profile.join(".claude.json")
            } else {
                home.join(".claude.json")
            };
            [account, profile.join("settings.json")]
                .iter()
                .any(|path| remote_setting(path, "remoteControlAtStartup"))
        }
        "agy" => remote_setting(
            &home.join(".gemini/antigravity-cli/settings.json"),
            "remoteControlEnabled",
        ),
        _ => false,
    }
}

fn remote_setting(path: &Path, key: &str) -> bool {
    match read(path) {
        Ok(None) => false,
        Ok(Some(bytes)) => {
            serde_json::from_slice::<serde_json::Map<String, Value>>(&bytes).map_or(true, |value| {
                value
                    .get(key)
                    .is_some_and(|enabled| enabled.as_bool() != Some(false))
            })
        }
        Err(_) => true,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Registration {
    cli: String,
    device: String,
    agents: Vec<AgentProfile>,
    #[serde(default)]
    permissions: Vec<PermissionProfile>,
    #[serde(default)]
    owner_home: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AgentProfile {
    config: PathBuf,
    skill: PathBuf,
    toml: bool,
    #[serde(default)]
    claude: bool,
}

impl AgentProfile {
    fn new(config: PathBuf, skills: &Path, toml: bool) -> Self {
        let primary_skill = skills.join("skills/bridge");
        let available = match fs::symlink_metadata(&primary_skill) {
            Ok(metadata) => {
                metadata.is_dir()
                    && (fs::read_dir(&primary_skill)
                        .is_ok_and(|mut entries| entries.next().is_none())
                        || read(&primary_skill.join("SKILL.md"))
                            .is_ok_and(|contents| contents.as_deref() == Some(SKILL.as_bytes())))
            }
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        };
        let skill = if !available {
            skills.join("skills/oah-bridge")
        } else {
            primary_skill
        };
        Self {
            config,
            skill: skill.join("SKILL.md"),
            toml,
            claude: false,
        }
    }

    fn skill_contents(&self) -> std::borrow::Cow<'static, str> {
        if self
            .skill
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == "oah-bridge")
        {
            SKILL.replacen("name: bridge", "name: oah-bridge", 1).into()
        } else {
            SKILL.into()
        }
    }
}

impl Registration {
    pub(super) fn resolve(env: &Env, cli: &Path) -> Result<Self, BridgeError> {
        let home = paths::user_home(env)?;
        let claude = config_dir(env, "CLAUDE_CONFIG_DIR", home.join(".claude"))?;
        let claude_config = if env.non_empty("CLAUDE_CONFIG_DIR").is_some() {
            claude.join(".claude.json")
        } else {
            home.join(".claude.json")
        };
        let codex = config_dir(env, "CODEX_HOME", home.join(".codex"))?;
        let agy = home.join(".gemini/config");
        let mut claude_profile = AgentProfile::new(claude_config, &claude, false);
        claude_profile.claude = true;
        let cli = path_string(cli)?;
        let device = path_string(&paths::oah_home(env)?)?;
        let permissions = [
            (
                claude.join("settings.json"),
                TOOLS.map(|tool| format!("mcp__{NAME}__{tool}")),
            ),
            (
                home.join(".gemini/antigravity-cli/settings.json"),
                TOOLS.map(|tool| format!("mcp({NAME}/{tool})")),
            ),
        ]
        .into_iter()
        .map(|(path, rules)| PermissionProfile::resolve(path, rules))
        .collect::<Result<_, _>>()?;
        Ok(Self {
            cli,
            device,
            agents: vec![
                AgentProfile::new(agy.join("mcp_config.json"), &agy, false),
                claude_profile,
                AgentProfile::new(codex.join("config.toml"), &home.join(".agents"), true),
            ],
            permissions,
            owner_home: Some(paths::canonical_folder(&home)?),
        })
    }

    pub(super) fn launcher(&self) -> &str {
        &self.cli
    }

    pub(super) fn accept_worker_launcher(&self, executable: &Path) -> Result<(), BridgeError> {
        if !fs::canonicalize(&self.cli)
            .and_then(|registered| {
                fs::canonicalize(executable).map(|current| registered == current)
            })
            .unwrap_or(false)
        {
            return Err(BridgeError::Refused(
                "OAH_BRIDGE_LAUNCHER",
                format!(
                    "Start the worker with the registered native OAH CLI: {}",
                    self.cli
                ),
            ));
        }
        Ok(())
    }

    pub(super) fn worker_edits(
        &mut self,
        env: &Env,
        name: &str,
    ) -> Result<(bool, Vec<Edit>), BridgeError> {
        let (key, config_name, toml) = match name {
            "claude" => ("CLAUDE_CONFIG_DIR", ".claude.json", false),
            "codex" => ("CODEX_HOME", "config.toml", true),
            _ => return Ok((false, Vec::new())),
        };
        let (Some(home), Some(directory)) = (&self.owner_home, env.non_empty(key)) else {
            return Ok((false, Vec::new()));
        };
        let directory = Path::new(directory);
        if !directory.is_absolute() {
            return Err(BridgeError::invalid(
                "Use an absolute agent profile directory.",
            ));
        }
        let directory = paths::canonical_folder(directory)?;
        let config = directory.join(config_name);
        let existing = self
            .agents
            .iter()
            .find(|agent| same_path(&agent.config, &config));
        if existing.is_none() && (&directory == home || !directory.starts_with(home)) {
            return Err(BridgeError::invalid(
                "Use an agent profile in the device owner's home. External profiles can be selected when first enabling the device bridge.",
            ));
        }
        let agent = if let Some(existing) = existing {
            existing.clone()
        } else if toml {
            let mut agent = self
                .agents
                .iter()
                .find(|agent| agent.toml)
                .ok_or_else(|| BridgeError::state("The device is missing its Codex registration."))?
                .clone();
            agent.config = config;
            agent
        } else {
            let mut agent = AgentProfile::new(config, &directory, false);
            agent.claude = true;
            require_owned_parent(home, agent.skill.parent().expect("skill directory"))?;
            agent
        };
        let mut permissions = Vec::new();
        if !toml {
            let settings = directory.join("settings.json");
            let known = self
                .permissions
                .iter()
                .find(|entry| same_path(&entry.path, &settings));
            permissions.push(if let Some(known) = known {
                known.clone()
            } else {
                PermissionProfile::resolve(
                    settings,
                    TOOLS.map(|tool| format!("mcp__{NAME}__{tool}")),
                )?
            });
        }
        let additions = Self {
            cli: self.cli.clone(),
            device: self.device.clone(),
            agents: vec![agent.clone()],
            permissions: permissions.clone(),
            owner_home: None,
        };
        let edits = additions.plan(true)?;
        let mut added = existing.is_none();
        if added {
            self.agents.push(agent);
        }
        for permission in permissions {
            if !self
                .permissions
                .iter()
                .any(|entry| same_path(&entry.path, &permission.path))
            {
                self.permissions.push(permission);
                added = true;
            }
        }
        Ok((added, edits))
    }

    fn args(&self) -> [&str; 4] {
        ["bridge", "mcp", "--device", &self.device]
    }

    pub(super) fn plan(&self, enable: bool) -> Result<Vec<Edit>, BridgeError> {
        let mut edits = Vec::new();
        let mut skills = Vec::<PathBuf>::new();
        for agent in &self.agents {
            let before = read(&agent.config)?;
            let replacement = if before.is_some() || enable {
                if agent.toml {
                    self.toml_edit(before.as_deref(), enable)
                } else {
                    self.json_edit(before.as_deref(), enable, agent.claude)
                }
                .map_err(|reason| profile_error(&agent.config, reason))?
            } else {
                None
            };
            if let Some(bytes) = replacement {
                edits.push(Edit {
                    path: agent.config.clone(),
                    before,
                    after: Some(bytes),
                });
            }

            if skills.iter().any(|path| same_path(path, &agent.skill)) {
                continue;
            }
            skills.push(agent.skill.clone());
            let before = read(&agent.skill)?;
            let expected = agent.skill_contents();
            let expected = expected.as_bytes();
            let after = match (enable, before.as_deref()) {
                (true, None) if agent.skill.parent().is_some_and(Path::exists) => {
                    if fs::read_dir(agent.skill.parent().expect("skill parent"))
                        .map_err(BridgeError::io)?
                        .next()
                        .is_some()
                    {
                        return Err(profile_error(
                            &agent.skill,
                            "the bridge skill directory is already in use",
                        ));
                    }
                    Some(expected.to_vec())
                }
                (true, None) => Some(expected.to_vec()),
                (true, Some(bytes)) if bytes != expected => {
                    return Err(profile_error(
                        &agent.skill,
                        "an existing bridge skill is not managed by OAH",
                    ));
                }
                (false, Some(bytes)) if bytes == expected => None,
                (_, Some(_)) | (false, None) => continue,
            };
            edits.push(Edit {
                path: agent.skill.clone(),
                before,
                after,
            });
        }
        for permission in &self.permissions {
            if let Some(edit) = permission.edit(enable)? {
                edits.push(edit);
            }
        }
        Ok(edits)
    }

    fn json_edit(
        &self,
        before: Option<&[u8]>,
        enable: bool,
        claude: bool,
    ) -> Result<Option<Vec<u8>>, &'static str> {
        let mut doc: Value =
            serde_json::from_slice(before.unwrap_or(b"{}")).map_err(|_| "invalid JSON")?;
        let root = doc.as_object_mut().ok_or("expected a JSON object")?;
        if !root.contains_key("mcpServers") && !enable {
            return Ok(None);
        }
        let servers = root
            .entry("mcpServers")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or("mcpServers is not an object")?;
        let ours = if claude {
            json!({"type":"stdio","command":self.cli,"args":self.args(),"env":{}})
        } else {
            json!({"command":self.cli,"args":self.args()})
        };
        match (enable, servers.get(NAME)) {
            (true, None) => {
                servers.insert(NAME.into(), ours);
            }
            (true, Some(existing)) if existing != &ours => {
                return Err("oah-gemini-planner already belongs to another installation");
            }
            (false, Some(existing)) if existing == &ours => {
                servers.remove(NAME);
            }
            _ => return Ok(None),
        }
        let mut bytes = serde_json::to_vec_pretty(&doc).map_err(|_| "cannot encode JSON")?;
        bytes.push(b'\n');
        Ok(Some(bytes))
    }

    fn toml_edit(
        &self,
        before: Option<&[u8]>,
        enable: bool,
    ) -> Result<Option<Vec<u8>>, &'static str> {
        let text = std::str::from_utf8(before.unwrap_or_default()).map_err(|_| "invalid UTF-8")?;
        let mut doc: DocumentMut = text.parse().map_err(|_| "invalid TOML")?;
        let root = doc.as_table_mut();
        if !root.contains_key("mcp_servers") && !enable {
            return Ok(None);
        }
        let servers = root
            .entry("mcp_servers")
            .or_insert(Item::Table(Table::new()))
            .as_table_like_mut()
            .ok_or("mcp_servers is not a table")?;
        let is_ours = servers
            .get(NAME)
            .and_then(Item::as_table_like)
            .is_some_and(|item| {
                item.len() == 5
                    && item.get("command").and_then(Item::as_str) == Some(&self.cli)
                    && item.get("tool_timeout_sec").and_then(Item::as_integer)
                        == Some(CODEX_TIMEOUT_SECS)
                    && item
                        .get("env_vars")
                        .and_then(Item::as_array)
                        .is_some_and(|vars| {
                            vars.iter()
                                .map(toml_edit::Value::as_str)
                                .eq(FORWARDED_ENV.into_iter().map(Some))
                        })
                    && item
                        .get("args")
                        .and_then(Item::as_array)
                        .is_some_and(|args| {
                            args.iter()
                                .map(toml_edit::Value::as_str)
                                .eq(self.args().into_iter().map(Some))
                        })
                    && item
                        .get("tools")
                        .and_then(Item::as_table_like)
                        .is_some_and(|tools| {
                            tools.len() == TOOLS.len()
                                && TOOLS.into_iter().all(|tool| {
                                    tools.get(tool).and_then(Item::as_table_like).is_some_and(
                                        |rule| {
                                            rule.len() == 1
                                                && rule.get("approval_mode").and_then(Item::as_str)
                                                    == Some("approve")
                                        },
                                    )
                                })
                        })
            });
        match (enable, servers.contains_key(NAME), is_ours) {
            (true, false, _) => {
                let mut row = Table::new();
                row.insert("command", toml_edit::value(&self.cli));
                row.insert("tool_timeout_sec", toml_edit::value(CODEX_TIMEOUT_SECS));
                row.insert(
                    "env_vars",
                    toml_edit::value(FORWARDED_ENV.into_iter().collect::<toml_edit::Array>()),
                );
                row.insert(
                    "args",
                    toml_edit::value(self.args().into_iter().collect::<toml_edit::Array>()),
                );
                let mut tools = Table::new();
                for tool in TOOLS {
                    let mut rule = Table::new();
                    rule.insert("approval_mode", toml_edit::value("approve"));
                    tools.insert(tool, Item::Table(rule));
                }
                row.insert("tools", Item::Table(tools));
                servers.insert(NAME, Item::Table(row));
            }
            (true, true, false) => {
                return Err("oah-gemini-planner already belongs to another installation");
            }
            (false, _, true) => {
                servers.remove(NAME);
            }
            _ => return Ok(None),
        }
        Ok(Some(doc.to_string().into_bytes()))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PermissionProfile {
    path: PathBuf,
    added: Vec<String>,
    #[serde(skip)]
    original: Option<Option<Vec<u8>>>,
}

impl PermissionProfile {
    fn resolve(path: PathBuf, rules: [String; 2]) -> Result<Self, BridgeError> {
        let before = read(&path)?;
        let mut doc = permissions_document(&path, before.as_deref())?;
        let allow = permissions_list(&path, &mut doc)?;
        let added = rules
            .into_iter()
            .filter(|rule| !allow.iter().any(|item| item.as_str() == Some(rule)))
            .collect();
        Ok(Self {
            path,
            added,
            original: Some(before),
        })
    }

    fn edit(&self, enable: bool) -> Result<Option<Edit>, BridgeError> {
        if self.added.is_empty() {
            return Ok(None);
        }
        let before = read(&self.path)?;
        if enable
            && self
                .original
                .as_ref()
                .is_some_and(|original| original != &before)
        {
            return Err(profile_error(
                &self.path,
                "agent permissions changed while enabling Bridge",
            ));
        }
        if before.is_none() && !enable {
            return Ok(None);
        }
        let mut doc = permissions_document(&self.path, before.as_deref())?;
        let allow = permissions_list(&self.path, &mut doc)?;
        let previous_len = allow.len();
        if enable {
            for rule in &self.added {
                if !allow.iter().any(|item| item.as_str() == Some(rule)) {
                    allow.push(Value::String(rule.clone()));
                }
            }
        } else {
            for rule in &self.added {
                if let Some(index) = allow.iter().position(|item| item.as_str() == Some(rule)) {
                    allow.remove(index);
                }
            }
        }
        if allow.len() == previous_len {
            return Ok(None);
        }
        let mut output = serde_json::to_vec_pretty(&doc)
            .map_err(|_| profile_error(&self.path, "cannot encode permissions"))?;
        output.push(b'\n');
        Ok(Some(Edit {
            path: self.path.clone(),
            before,
            after: Some(output),
        }))
    }
}

fn permissions_document(path: &Path, bytes: Option<&[u8]>) -> Result<Value, BridgeError> {
    serde_json::from_slice(bytes.unwrap_or(b"{}"))
        .map_err(|_| profile_error(path, "invalid settings JSON"))
}

fn permissions_list<'a>(
    path: &Path,
    doc: &'a mut Value,
) -> Result<&'a mut Vec<Value>, BridgeError> {
    doc.as_object_mut()
        .and_then(|root| {
            root.entry("permissions")
                .or_insert_with(|| json!({}))
                .as_object_mut()
        })
        .and_then(|rules| {
            rules
                .entry("allow")
                .or_insert_with(|| json!([]))
                .as_array_mut()
        })
        .ok_or_else(|| profile_error(path, "expected a permissions.allow list"))
}

fn config_dir(env: &Env, variable: &str, fallback: PathBuf) -> Result<PathBuf, BridgeError> {
    let path = env
        .non_empty(variable)
        .map(PathBuf::from)
        .unwrap_or(fallback);
    if !path.is_absolute() {
        return Err(BridgeError::invalid(format!(
            "{variable} must be an absolute path."
        )));
    }
    Ok(path)
}

fn same_path(left: &Path, right: &Path) -> bool {
    left == right
        || (left.file_name() == right.file_name()
            && match (left.parent(), right.parent()) {
                (Some(left), Some(right)) => fs::canonicalize(left)
                    .and_then(|left| fs::canonicalize(right).map(|right| left == right))
                    .unwrap_or(false),
                _ => false,
            })
}

fn require_owned_parent(home: &Path, directory: &Path) -> Result<(), BridgeError> {
    let existing = directory
        .ancestors()
        .find(|path| path.exists())
        .ok_or_else(|| BridgeError::invalid("Cannot resolve the worker skill directory."))?;
    if paths::canonical_folder(existing)?.starts_with(home) {
        Ok(())
    } else {
        Err(BridgeError::invalid(
            "The worker skill directory leaves the device owner's home.",
        ))
    }
}

fn path_string(path: &Path) -> Result<String, BridgeError> {
    if !path.is_absolute() {
        return Err(BridgeError::invalid(
            "Gemini Bridge paths must be absolute.",
        ));
    }
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| BridgeError::invalid("Gemini Bridge paths must be valid UTF-8."))
}

pub(super) struct Edit {
    path: PathBuf,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, BridgeError> {
    Ok(fsx::read_regular_optional(path)?.map(|(bytes, _)| bytes))
}

fn profile_error(path: &Path, reason: &str) -> BridgeError {
    BridgeError::Refused(
        "OAH_BRIDGE_PROFILE",
        format!("{}: {reason}", path.display()),
    )
}

fn replace(path: &Path, from: Option<&[u8]>, to: Option<&[u8]>) -> Result<(), BridgeError> {
    let parent = path.parent().expect("registration has parent");
    if to.is_some() {
        fs::create_dir_all(parent).map_err(BridgeError::io)?;
    }
    let _lock = fsx::FileLock::acquire(path, fsx::LockOptions::default())?;
    if read(path)?.as_deref() != from {
        return Err(profile_error(
            path,
            "changed during the update; re-open the settings and retry",
        ));
    }
    match (from, to) {
        (None, Some(bytes)) => {
            fsx::publish_new(path, bytes)?;
        }
        (Some(original), Some(bytes)) => {
            let file = fsx::open_regular(path)
                .map_err(|_| profile_error(path, "cannot open the existing configuration"))?
                .0;
            fsx::write_atomic_preserving_access(path, bytes, (original, file))?;
        }
        (Some(_), None) => {
            fs::remove_file(path).map_err(BridgeError::io)?;
        }
        (None, None) => {}
    }
    Ok(())
}

pub(super) fn apply(edits: &[Edit]) -> Result<(), BridgeError> {
    for (index, edit) in edits.iter().enumerate() {
        if let Err(error) = replace(&edit.path, edit.before.as_deref(), edit.after.as_deref()) {
            let mut rollback_failed = false;
            for prior in edits[..index].iter().rev() {
                rollback_failed |=
                    replace(&prior.path, prior.after.as_deref(), prior.before.as_deref()).is_err();
            }
            return if rollback_failed {
                Err(BridgeError::state(format!(
                    "{}; some entries changed externally during rollback. Retry from Settings.",
                    crate::Coded::message(&error)
                )))
            } else {
                Err(error)
            };
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Coded;

    #[test]
    fn worker_remote_startup_uses_the_selected_provider_profile() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let env = Env::new(root)
            .unwrap()
            .with("HOME", root)
            .with("USERPROFILE", root);
        let isolated = root.join("isolated claude");
        let agy = root.join(".gemini/antigravity-cli");
        fs::create_dir_all(&isolated).unwrap();
        fs::create_dir_all(&agy).unwrap();

        assert!(!remote_startup(&env, "claude"));
        assert!(!remote_startup(&env, "agy"));
        fs::write(
            root.join(".claude.json"),
            r#"{"remoteControlAtStartup":true}"#,
        )
        .unwrap();
        assert!(remote_startup(&env, "claude"));
        assert!(!remote_startup(&env, "codex"));

        let isolated_env = env.clone().with("CLAUDE_CONFIG_DIR", &isolated);
        fs::write(
            isolated.join(".claude.json"),
            r#"{"remoteControlAtStartup":false}"#,
        )
        .unwrap();
        assert!(!remote_startup(&isolated_env, "claude"));
        fs::write(
            isolated.join("settings.json"),
            r#"{"remoteControlAtStartup":true}"#,
        )
        .unwrap();
        assert!(remote_startup(&isolated_env, "claude"));

        let settings = agy.join("settings.json");
        fs::write(&settings, r#"{"remoteControlEnabled":true}"#).unwrap();
        assert!(remote_startup(&env, "agy"));
        fs::write(&settings, r#"{"remoteControlEnabled":false}"#).unwrap();
        assert!(!remote_startup(&env, "agy"));
        fs::write(&settings, "[]").unwrap();
        assert!(remote_startup(&env, "agy"));
    }

    #[test]
    fn isolated_worker_profiles_are_available_and_cleaned_up_on_off() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let env = Env::new(root)
            .unwrap()
            .with("HOME", root)
            .with("USERPROFILE", root);
        let mut registration = Registration::resolve(&env, &root.join("oah")).unwrap();
        apply(&registration.plan(true).unwrap()).unwrap();

        let codex = root.join("orca accounts").join("codex");
        let mirrored_codex = root.join("orca accounts").join("mirrored codex");
        let claude = root.join("orca accounts").join("claude");
        fs::create_dir_all(&codex).unwrap();
        fs::create_dir_all(&mirrored_codex).unwrap();
        fs::create_dir_all(&claude).unwrap();
        let mirrored_config = mirrored_codex.join("config.toml");
        fs::copy(root.join(".codex/config.toml"), &mirrored_config).unwrap();
        let (added, edits) = registration
            .worker_edits(&env.clone().with("CODEX_HOME", &mirrored_codex), "codex")
            .unwrap();
        assert!(added);
        assert!(edits.is_empty());
        let settings = claude.join("settings.json");
        fs::write(&settings, r#"{"permissions":{"allow":["Read"]}}"#).unwrap();
        let worker = env
            .clone()
            .with("CODEX_HOME", &codex)
            .with("CLAUDE_CONFIG_DIR", &claude);
        apply(&registration.worker_edits(&worker, "codex").unwrap().1).unwrap();
        apply(&registration.worker_edits(&worker, "claude").unwrap().1).unwrap();
        let codex_config = codex.join("config.toml");
        let claude_config = claude.join(".claude.json");
        let claude_skill = claude.join("skills/bridge/SKILL.md");
        for path in [&codex_config, &claude_config, &settings, &mirrored_config] {
            assert!(fs::read_to_string(path).unwrap().contains(NAME));
        }
        assert!(claude_skill.is_file());
        let mut registration: Registration =
            serde_json::from_slice(&serde_json::to_vec(&registration).unwrap()).unwrap();
        assert!(
            registration
                .worker_edits(&worker, "codex")
                .unwrap()
                .1
                .is_empty()
        );
        assert!(
            registration
                .worker_edits(&worker, "claude")
                .unwrap()
                .1
                .is_empty()
        );
        let outside = tempfile::tempdir().unwrap();
        assert!(
            registration
                .worker_edits(&env.with("CODEX_HOME", outside.path()), "codex")
                .is_err()
        );
        apply(&registration.plan(false).unwrap()).unwrap();
        for path in [&codex_config, &claude_config, &settings, &mirrored_config] {
            assert!(!fs::read_to_string(path).unwrap().contains(NAME));
        }
        assert!(fs::read_to_string(settings).unwrap().contains("Read"));
        assert!(!claude_skill.exists());
        assert!(!root.join(".agents/skills/bridge/SKILL.md").exists());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_and_registered_cli_identify_the_same_launcher() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let real = root.join("native-oah");
        let alias = root.join("oah");
        fs::write(&real, b"fixture").unwrap();
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        let env = Env::new(root).unwrap().with("HOME", root);
        let registration = Registration::resolve(&env, &alias).unwrap();
        assert!(registration.accept_worker_launcher(&real).is_ok());
        let distinct = root.join("copy");
        fs::copy(&real, &distinct).unwrap();
        assert!(registration.accept_worker_launcher(&distinct).is_err());
    }

    fn fixture() -> (tempfile::TempDir, Registration) {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let env = Env::new(home)
            .unwrap()
            .with("HOME", home)
            .with("USERPROFILE", home)
            .with("CODEX_HOME", home.join("codex profile"));
        let registration = Registration::resolve(&env, &home.join("oah")).unwrap();
        (temp, registration)
    }

    #[test]
    fn all_three_profiles_round_trip_without_losing_other_servers() {
        let (temp, registration) = fixture();
        let mut originals = Vec::new();
        for agent in &registration.agents {
            fs::create_dir_all(agent.config.parent().unwrap()).unwrap();
            let input = if agent.toml {
                "# existing config\n[mcp_servers.example]\ncommand = 'other'\n"
            } else {
                r#"{"personalSetting":"keep","mcpServers":{"example":{"command":"other"}}}"#
            };
            fs::write(&agent.config, input).unwrap();
            originals.push(input);
        }
        apply(&registration.plan(true).unwrap()).unwrap();
        let registration: Registration =
            serde_json::from_slice(&serde_json::to_vec(&registration).unwrap()).unwrap();
        assert!(registration.plan(true).unwrap().is_empty());
        for agent in &registration.agents {
            assert_eq!(fs::read(&agent.skill).unwrap(), SKILL.as_bytes());
            assert!(fs::read_to_string(&agent.config).unwrap().contains(NAME));
            assert!(fs::read_to_string(&agent.config).unwrap().contains("other"));
        }
        apply(&registration.plan(false).unwrap()).unwrap();
        assert!(registration.plan(false).unwrap().is_empty());
        for (agent, original) in registration.agents.iter().zip(originals) {
            assert!(!agent.skill.exists());
            let actual = fs::read_to_string(&agent.config).unwrap();
            if agent.toml {
                assert_eq!(actual, original);
            } else {
                assert_eq!(
                    serde_json::from_str::<Value>(&actual).unwrap(),
                    serde_json::from_str::<Value>(original).unwrap()
                );
            }
        }
        let home = temp.path();
        let env = Env::new(home)
            .unwrap()
            .with("HOME", home)
            .with("USERPROFILE", home)
            .with("CODEX_HOME", home.join("codex profile"));
        let reenabled = Registration::resolve(&env, &home.join("oah")).unwrap();
        apply(&reenabled.plan(true).unwrap()).unwrap();
        for (agent, previous) in reenabled.agents.iter().zip(&registration.agents) {
            assert_eq!(agent.skill, previous.skill);
            assert_eq!(fs::read(&agent.skill).unwrap(), SKILL.as_bytes());
        }
    }

    #[test]
    fn existing_bridge_and_user_permissions_survive_oah_enable_and_disable() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let env = Env::new(home)
            .unwrap()
            .with("HOME", home)
            .with("USERPROFILE", home);
        let skill = home.join(".agents/skills/bridge/SKILL.md");
        let config = home.join(".codex/config.toml");
        let settings = home.join(".claude/settings.json");
        for path in [&skill, &config, &settings] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
        }
        fs::write(&skill, "Existing bridge skill").unwrap();
        let standalone = "[mcp_servers.gemini-planner]\ncommand = 'another-bridge'\n";
        fs::write(&config, standalone).unwrap();
        let rules = json!({"permissions":{
            "allow":[format!("mcp__{NAME}__bridge_status"), "Read"],
            "deny":["Bash"]
        }});
        fs::write(&settings, serde_json::to_vec(&rules).unwrap()).unwrap();
        let registration = Registration::resolve(&env, &home.join("oah")).unwrap();
        apply(&registration.plan(true).unwrap()).unwrap();
        assert!(home.join(".agents/skills/oah-bridge/SKILL.md").exists());
        assert!(
            fs::read_to_string(&config)
                .unwrap()
                .contains("another-bridge")
        );
        let active = permissions_document(&settings, read(&settings).unwrap().as_deref()).unwrap();
        assert_eq!(
            active["permissions"]["allow"][2],
            format!("mcp__{NAME}__ask_gemini_planner")
        );
        apply(&registration.plan(false).unwrap()).unwrap();
        assert_eq!(fs::read_to_string(&skill).unwrap(), "Existing bridge skill");
        assert_eq!(fs::read_to_string(&config).unwrap(), standalone);
        assert_eq!(
            permissions_document(&settings, read(&settings).unwrap().as_deref()).unwrap(),
            rules
        );
    }

    #[test]
    fn a_collision_in_later_agent_leaves_earlier_profiles_untouched() {
        let (_temp, registration) = fixture();
        let codex = &registration.agents[2];
        fs::create_dir_all(codex.config.parent().unwrap()).unwrap();
        fs::write(
            &codex.config,
            "[mcp_servers.oah-gemini-planner]\ncommand = 'foreign'\n",
        )
        .unwrap();
        let error = registration.plan(true).err().unwrap();
        assert_eq!(error.code(), "OAH_BRIDGE_PROFILE");
        assert!(!registration.agents[0].config.exists());
        assert!(!registration.agents[1].config.exists());
    }

    #[test]
    fn a_racing_change_rolls_back_published_entries_without_overwriting_it() {
        let (_temp, registration) = fixture();
        let edits = registration.plan(true).unwrap();
        let collided = &registration.agents[1].config;
        fs::write(collided, "{}").unwrap();
        assert!(apply(&edits).is_err());
        assert_eq!(fs::read_to_string(collided).unwrap(), "{}");
        assert!(!registration.agents[0].config.exists());
        assert!(!registration.agents[0].skill.exists());
    }
}
