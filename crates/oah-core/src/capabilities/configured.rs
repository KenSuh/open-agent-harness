use super::{Engine, Entry, Permission, Schema, Settings, Source, digest, valid_name};
use crate::config::{SourceConfig, Value as Toml};
use crate::lease_document::resolve_with_missing;
use crate::paths::{Env, canonical_folder};
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub(super) const FILE_LIMIT: u64 = 1 << 20;

pub(super) fn read(
    engine: Engine,
    root: &Path,
    env: &Env,
    home: &Path,
    observed: &str,
    expires: &str,
    settings: &Settings,
) -> (Vec<Entry>, bool) {
    let (key, default) = match engine {
        Engine::Claude => ("CLAUDE_CONFIG_DIR", ".claude"),
        Engine::Codex => ("CODEX_HOME", ".codex"),
    };
    let override_path = env.non_empty(key);
    let profile: PathBuf = override_path
        .map_or_else(|| root.join(home).join(default), |path| root.join(path))
        .components()
        .collect();
    let (adapter, target) = match engine {
        Engine::Claude => (
            "configured.claude",
            json!({"engine": engine, "config": profile.to_string_lossy(), "root": root.to_string_lossy()}),
        ),
        Engine::Codex => (
            "configured.codex",
            json!({"engine": engine, "home": profile.to_string_lossy()}),
        ),
    };
    let context = Context {
        adapter,
        target: digest(target),
        observed,
        expires,
        settings,
    };
    match engine {
        Engine::Claude => {
            let account = if override_path.is_some() {
                profile.join(".claude.json")
            } else {
                root.join(home).join(".claude.json")
            };
            claude(&context, root, &profile, &account)
        }
        Engine::Codex => codex(&context, &profile),
    }
}

struct Context<'a> {
    adapter: &'static str,
    target: String,
    observed: &'a str,
    expires: &'a str,
    settings: &'a Settings,
}

impl Context<'_> {
    fn server(
        &self,
        name: &str,
        tool: &str,
        enabled: &'static str,
        approval: &'static str,
        evidence: &[&str],
    ) -> Entry {
        self.entry(
            format!("mcp:{name}/{tool}"),
            "mcp",
            ("yes", enabled, approval),
            self.settings.classes.get(name).cloned(),
            evidence,
        )
    }

    fn plugin(
        &self,
        name: &str,
        installed: bool,
        enabled: &'static str,
        approval: &'static str,
        evidence: &[&str],
    ) -> Entry {
        self.entry(
            format!("plugin:{name}"),
            "plugin",
            (if installed { "yes" } else { "unknown" }, enabled, approval),
            None,
            evidence,
        )
    }

    fn entry(
        &self,
        id: String,
        kind: &'static str,
        (installed, enabled, approval): (&'static str, &'static str, &'static str),
        class: Option<String>,
        evidence: &[&str],
    ) -> Entry {
        let plugin = kind == "plugin";
        let mut entry = Entry {
            version: json!(1),
            id,
            kind: kind.into(),
            target_digest: Value::String(self.target.clone()),
            source: Source {
                adapter: self.adapter.into(),
                host_session_digest: None,
                evidence_digest: Value::String(digest(evidence)),
                observed_at: self.observed.to_owned(),
                expires_at: self.expires.to_owned(),
            },
            schema: Schema {
                kind: if plugin {
                    "plugin-feature"
                } else {
                    "json-schema"
                }
                .into(),
                sha256: None,
                metadata_digest: None,
                provenance: "unknown".into(),
            },
            registered: "yes".into(),
            installed: installed.into(),
            enabled: enabled.into(),
            connection: if plugin { "not-applicable" } else { "unknown" }.into(),
            approval: approval.into(),
            callability: "unknown".into(),
            permission: Permission {
                effects: vec![],
                scope_digest: None,
                policy_digest: None,
                known: false,
            },
            class,
            entry_digest: String::new(),
        };
        entry.entry_digest = digest(&entry);
        entry
    }
}

pub(super) fn bounded_bytes(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let read = || {
        if !fs::metadata(path)?.is_file() {
            return Err(io::Error::other("configuration is not a regular file"));
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(
            &mut options,
            rustix::fs::OFlags::NONBLOCK.bits() as i32,
        );
        let file = options.open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("configuration is not a regular file"));
        }
        let mut data = Vec::new();
        file.take(FILE_LIMIT + 1).read_to_end(&mut data)?;
        if data.len() as u64 > FILE_LIMIT {
            return Err(io::Error::other("configuration exceeds 1 MiB"));
        }
        Ok(data)
    };
    match read() {
        Ok(data) => Ok(Some(data)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_json(path: &Path) -> Result<Value, ()> {
    match bounded_bytes(path).map_err(|_| ())? {
        Some(data) => serde_json::from_slice(&data).map_err(|_| ()),
        None => Ok(Value::Null),
    }
}

fn observe_json(path: &Path, complete: &mut bool) -> Value {
    read_json(path).unwrap_or_else(|()| {
        *complete = false;
        Value::Null
    })
}

fn names(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, _)| name.as_str())
}

fn name_list(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn add_server(
    found: &mut BTreeMap<String, Entry>,
    context: &Context<'_>,
    name: &str,
    enabled: &'static str,
    approval: &'static str,
    evidence: &[&str],
) {
    if valid_name(name, true) {
        let entry = context.server(name, "*", enabled, approval, evidence);
        found.insert(entry.id.clone(), entry);
    }
}

fn claude(
    context: &Context<'_>,
    root: &Path,
    profile: &Path,
    account: &Path,
) -> (Vec<Entry>, bool) {
    let mut settings_readable = true;
    let layers = [
        profile.join("settings.json"),
        root.join(".claude/settings.json"),
        root.join(".claude/settings.local.json"),
    ]
    .map(|path| observe_json(&path, &mut settings_readable));
    settings_readable &= layers
        .iter()
        .all(|layer| layer.is_null() || layer.is_object());
    let mut complete = settings_readable;
    let account = observe_json(account, &mut complete);
    let project = &account["projects"][root.to_string_lossy().as_ref()];
    let mut found = BTreeMap::new();
    for name in names(&account["mcpServers"]) {
        add_server(&mut found, context, name, "yes", "allowed", &["user", name]);
    }
    let local_disabled: BTreeSet<_> = name_list(&project["disabledMcpServers"]).collect();
    for name in names(&project["mcpServers"]) {
        let enabled = if local_disabled.contains(name) {
            "no"
        } else {
            "yes"
        };
        add_server(
            &mut found,
            context,
            name,
            enabled,
            "allowed",
            &["local", name],
        );
    }
    let merged = layers.iter().chain(std::iter::once(project));
    let enabled: BTreeSet<_> = merged
        .clone()
        .flat_map(|layer| name_list(&layer["enabledMcpjsonServers"]))
        .collect();
    let disabled: BTreeSet<_> = merged
        .clone()
        .flat_map(|layer| name_list(&layer["disabledMcpjsonServers"]))
        .collect();
    let all = merged
        .clone()
        .any(|layer| layer["enableAllProjectMcpServers"].as_bool() == Some(true));
    let inventory = observe_json(&root.join(".mcp.json"), &mut complete);
    for name in names(&inventory["mcpServers"]) {
        let (state, approval) = if disabled.contains(name) {
            ("no", "denied")
        } else if all || enabled.contains(name) {
            ("yes", "allowed")
        } else {
            ("yes", "pending")
        };
        add_server(
            &mut found,
            context,
            name,
            state,
            approval,
            &["project", name],
        );
    }

    let enabled_plugins: BTreeMap<_, _> = layers
        .iter()
        .filter_map(|layer| layer["enabledPlugins"].as_object())
        .flatten()
        .filter_map(|(id, enabled)| enabled.as_bool().map(|enabled| (id.as_str(), enabled)))
        .collect();
    let registry = claude_registry(&profile.join("plugins/installed_plugins.json"));
    complete &= registry.is_ok();
    if let Ok(Some(plugins)) = registry {
        let project_root = resolve_path(root).unwrap_or_else(|_| root.to_owned());
        for (id, installs) in plugins.0 {
            let short = id.split('@').next().unwrap_or(&id);
            if !valid_name(short, false) {
                continue;
            }
            let Some(path) = claude_install(&installs, &project_root) else {
                continue;
            };
            let enabled = if !settings_readable {
                "unknown"
            } else if enabled_plugins.get(id.as_str()) == Some(&true) {
                "yes"
            } else {
                "no"
            };
            let approval = if enabled == "yes" {
                "allowed"
            } else {
                "unknown"
            };
            let plugin = context.plugin(short, path.is_some(), enabled, approval, &["plugin", &id]);
            found.insert(plugin.id.clone(), plugin);
            if let Some(path) = path.filter(|_| enabled == "yes") {
                let servers = observe_json(&path.join(".mcp.json"), &mut complete);
                let manifest =
                    observe_json(&path.join(".claude-plugin/plugin.json"), &mut complete);
                let names: BTreeSet<_> = names(&servers["mcpServers"])
                    .chain(names(&manifest["mcpServers"]))
                    .collect();
                for name in names {
                    add_server(
                        &mut found,
                        context,
                        &format!("plugin_{short}_{name}"),
                        "yes",
                        "allowed",
                        &["plugin", &id, name],
                    );
                }
            }
        }
    }
    (found.into_values().collect(), complete)
}

struct OrderedPlugins(Vec<(String, Value)>);

impl<'de> Deserialize<'de> for OrderedPlugins {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct InFileOrder;

        impl<'de> Visitor<'de> for InFileOrder {
            type Value = OrderedPlugins;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a map of plugin installs")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut records = Vec::<(String, Value)>::new();
                let mut positions = BTreeMap::<String, usize>::new();
                while let Some((key, value)) = map.next_entry::<String, Value>()? {
                    if let Some(&position) = positions.get(&key) {
                        records[position].1 = value;
                    } else {
                        positions.insert(key.clone(), records.len());
                        records.push((key, value));
                    }
                }
                Ok(OrderedPlugins(records))
            }
        }

        deserializer.deserialize_map(InFileOrder)
    }
}

fn claude_registry(path: &Path) -> Result<Option<OrderedPlugins>, ()> {
    let Some(data) = bounded_bytes(path).map_err(|_| ())? else {
        return Ok(None);
    };
    let registry: Option<BTreeMap<String, &RawValue>> =
        serde_json::from_slice(&data).map_err(|_| ())?;
    registry
        .map(|root| serde_json::from_str(root.get("plugins").ok_or(())?.get()).map_err(|_| ()))
        .transpose()
}

fn absolute_path(value: &Value) -> Option<PathBuf> {
    let value = value.as_str().filter(|value| !value.contains('\0'))?;
    let path = Path::new(value);
    path.is_absolute().then(|| path.components().collect())
}

fn path_key(path: &Path) -> String {
    if cfg!(windows) {
        path.to_string_lossy().to_lowercase()
    } else {
        path.to_string_lossy().into_owned()
    }
}

fn resolve_path(path: &Path) -> io::Result<PathBuf> {
    let canonical = fs::canonicalize(path);
    #[cfg(windows)]
    let canonical = canonical.map(crate::paths::simplify_verbatim);
    match canonical {
        Ok(path) => Ok(path),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            resolve_with_missing(path)
        }
        Err(error) => Err(error),
    }
}

fn claude_install(installs: &Value, root: &Path) -> Option<Option<PathBuf>> {
    let mut matches = BTreeMap::<_, BTreeMap<_, _>>::new();
    for install in installs.as_array()? {
        let scope = match install["scope"].as_str() {
            Some("user") => 0,
            Some("project") => 1,
            Some("local") => 2,
            _ => continue,
        };
        if scope != 0
            && absolute_path(&install["projectPath"])
                .and_then(|path| resolve_path(&path).ok())
                .is_none_or(|path| path_key(&path) != path_key(root))
        {
            continue;
        }
        if let Some(path) = absolute_path(&install["installPath"]) {
            matches
                .entry(scope)
                .or_default()
                .insert(path_key(&path), path);
        }
    }
    let (_, candidates) = matches.pop_last()?;
    Some(if candidates.len() == 1 {
        candidates.into_values().next().filter(|path| path.is_dir())
    } else {
        None
    })
}

fn codex(context: &Context<'_>, home: &Path) -> (Vec<Entry>, bool) {
    let path = home.join("config.toml");
    let data = match bounded_bytes(&path) {
        Ok(Some(data)) => data,
        Ok(None) => return (Vec::new(), true),
        Err(_) => return (Vec::new(), false),
    };
    if data.starts_with(b"\xEF\xBB\xBF") {
        return (Vec::new(), false);
    }
    let Ok(config) = SourceConfig::parse(data, Some(&path), None) else {
        return (Vec::new(), false);
    };
    let config = config.file().values();
    let mut found = Vec::new();
    if let Some(servers) = config.get("mcp_servers").and_then(Toml::as_table) {
        let mut servers: Vec<_> = servers
            .iter()
            .filter(|(name, _)| valid_name(name, true))
            .collect();
        servers.sort_unstable_by_key(|(name, _)| *name);
        for (name, value) in servers {
            let table = value.as_table();
            let enabled = if table
                .and_then(|table| table.get("enabled"))
                .and_then(Toml::as_bool)
                == Some(false)
            {
                "no"
            } else {
                "yes"
            };
            found.push(context.server(name, "*", enabled, "unknown", &["codex", name]));
            if let Some(tools) = table
                .and_then(|table| table.get("disabled_tools"))
                .and_then(Toml::as_array)
            {
                let tools: BTreeSet<_> = tools
                    .iter()
                    .filter_map(Toml::as_str)
                    .filter(|tool| *tool == "*" || valid_name(tool, true))
                    .collect();
                found.extend(tools.into_iter().map(|tool| {
                    context.server(name, tool, "no", "unknown", &["codex", name, tool])
                }));
            }
        }
    }
    if let Some(plugins) = config.get("plugins").and_then(Toml::as_table) {
        let cache = home.join("plugins/cache");
        for (id, value) in plugins.iter() {
            let Some((name, market)) = id.split_once('@') else {
                continue;
            };
            if id.len() > 128 || !valid_name(name, false) || !valid_name(market, false) {
                continue;
            }
            if let Some(enabled) = value
                .as_table()
                .and_then(|table| table.get("enabled"))
                .and_then(Toml::as_bool)
            {
                found.push(context.plugin(
                    id,
                    codex_copy(&cache, market, name).is_some(),
                    if enabled { "yes" } else { "no" },
                    "unknown",
                    &["codex", id],
                ));
            }
        }
    }
    (found, true)
}

fn codex_copy(cache: &Path, market: &str, name: &str) -> Option<()> {
    let plugin_cache = cache.join(market).join(name);
    if !fs::canonicalize(&plugin_cache)
        .ok()?
        .starts_with(fs::canonicalize(cache).ok()?)
    {
        return None;
    }
    let mut versions = fs::read_dir(plugin_cache)
        .ok()?
        .filter_map(|item| match item {
            Ok(item) if item.file_name().to_string_lossy().starts_with('.') => None,
            Ok(item) => match item.file_type() {
                Ok(kind) if !kind.is_dir() => None,
                Ok(_) => Some(Ok(item.path())),
                Err(error) => Some(Err(error)),
            },
            Err(error) => Some(Err(error)),
        });
    let version = canonical_folder(&versions.next()?.ok()?).ok()?;
    if versions.next().is_some() {
        return None;
    }
    let mut data = plugin_manifest(&version, ".codex-plugin")?;
    if data.is_null() {
        data = plugin_manifest(&version, ".claude-plugin")?;
    }
    (data["name"].as_str() == Some(name)).then_some(())
}

fn plugin_manifest(version: &Path, family: &str) -> Option<Value> {
    let path = resolve_path(&version.join(family).join("plugin.json")).ok()?;
    if !path.starts_with(version) {
        return None;
    }
    read_json(&path).ok()
}
