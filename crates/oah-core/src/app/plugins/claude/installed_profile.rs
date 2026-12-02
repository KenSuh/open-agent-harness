use super::{Installed, full_git_sha};
use crate::app::agent_checks::{config_home, read_config};
use crate::paths::{Env, canonical_folder, user_home};
use serde::de::{Error, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;

#[derive(Deserialize)]
struct Profile {
    version: u32,
    #[serde(deserialize_with = "unique_plugins")]
    plugins: HashMap<String, Vec<NativeInstall>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NativeInstall {
    scope: String,
    install_path: PathBuf,
    installed_at: String,
    git_commit_sha: Option<String>,
    project_path: Option<PathBuf>,
}

pub(super) fn revision(env: &Env, listed: &Installed) -> Option<String> {
    let path = listed
        .install_path
        .as_deref()
        .filter(|path| path.is_absolute())?;
    let installed_at = listed
        .installed_at
        .as_deref()
        .filter(|installed_at| !installed_at.trim().is_empty())?;
    if listed.scope != "user" || listed.project_path.is_some() {
        return None;
    }
    let records = plugins_dir(env)?.join("installed_plugins.json");
    let contents = read_config(&records).ok()??;
    let mut profile: Profile = serde_json::from_str(&contents).ok()?;
    if profile.version != 2 {
        return None;
    }
    let mut user_rows = profile
        .plugins
        .remove(&listed.id)?
        .into_iter()
        .filter(|row| row.scope == "user");
    let row = user_rows.next()?;
    if user_rows.next().is_some()
        || row.project_path.is_some()
        || row.install_path != path
        || row.installed_at != installed_at
    {
        return None;
    }
    row.git_commit_sha.filter(|sha| full_git_sha(sha))
}

fn plugins_dir(env: &Env) -> Option<PathBuf> {
    let config = config_home(env, "CLAUDE_CONFIG_DIR", &[".claude"]).ok()?;
    let plugins = canonical_folder(&config).ok()?.join("plugins");
    let resolved = canonical_folder(&plugins).ok()?;
    if resolved == plugins {
        return Some(resolved);
    }
    let home = canonical_folder(&user_home(env).ok()?).ok()?;
    let inherited_plugins = home.join(".claude").join("plugins");
    (resolved == inherited_plugins).then_some(resolved)
}

fn unique_plugins<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<HashMap<String, Vec<NativeInstall>>, D::Error> {
    struct Plugins;

    impl<'de> Visitor<'de> for Plugins {
        type Value = HashMap<String, Vec<NativeInstall>>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an object keyed by unique plugin IDs")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut entries: M) -> Result<Self::Value, M::Error> {
            let mut plugins = HashMap::new();
            while let Some((id, records)) = entries.next_entry()? {
                if plugins.insert(id, records).is_some() {
                    return Err(M::Error::custom("duplicate installed plugin ID"));
                }
            }
            Ok(plugins)
        }
    }

    deserializer.deserialize_map(Plugins)
}
