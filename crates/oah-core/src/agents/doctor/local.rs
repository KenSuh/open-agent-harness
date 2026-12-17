use super::{Status, Tool, ToolStatus};
use crate::config::{SourceConfig, Value};
use crate::paths::{Env, canonical_folder};
use std::fs;
use std::path::{Path, PathBuf};

pub(super) fn gates_in_use(root: &Path) -> bool {
    let oah = root.join(".oah");
    if let Ok(mut tasks) = fs::read_dir(oah.join("tasks"))
        && tasks.any(|task| task.is_ok_and(|entry| entry.path().join("GATES.md").is_file()))
    {
        return true;
    }
    if !oah.join("config.toml").is_file() {
        return false;
    }
    SourceConfig::load(root).is_ok_and(|config| {
        config
            .file()
            .values()
            .get("gates")
            .and_then(Value::as_table)
            .is_some_and(|gates| gates.get("enabled") != Some(&Value::Boolean(false)))
    })
}

fn unlazy_folder(env: &Env, home: &Path, project: Option<&Path>) -> Result<PathBuf, &'static str> {
    let find = |dir: PathBuf| {
        if dir.join("scripts").join("gate-check.mjs").is_file() {
            canonical_folder(&dir).ok()
        } else {
            None
        }
    };
    if let Some(path) = env.non_empty("OAH_UNLAZY_DIR") {
        return find(env.cwd().join(path)).ok_or("OAH_UNLAZY_DIR has no scripts/gate-check.mjs");
    }
    project
        .into_iter()
        .chain(Some(home).filter(|home| home.is_absolute()))
        .flat_map(|root| {
            [".agents", ".claude"].map(|dir| root.join(dir).join("skills").join("unlazy"))
        })
        .find_map(find)
        .ok_or("unlazy not found")
}

fn unlazy_version(folder: &Path) -> Option<String> {
    let package = folder.join("package.json");
    if !package.is_file() {
        return None;
    }
    let manifest: serde_json::Value = serde_json::from_slice(&fs::read(package).ok()?).ok()?;
    let version = manifest.get("version")?.as_str()?;
    (!version.is_empty()).then(|| version.to_owned())
}

pub(super) fn unlazy_status(
    tool: &Tool,
    env: &Env,
    home: &Path,
    project: Option<&Path>,
) -> ToolStatus {
    let (status, version, source, detail) = match unlazy_folder(env, home, project) {
        Ok(folder) => {
            let version = unlazy_version(&folder).unwrap_or_else(|| "unknown version".into());
            let path = folder.display().to_string();
            (Status::Ok, Some(version), Some(path.clone()), path)
        }
        Err(reason) => (Status::Missing, None, None, reason.to_owned()),
    };
    ToolStatus {
        name: tool.name.into(),
        requirement: tool.requirement,
        status,
        version,
        source,
        note: format!("{}; {detail}", tool.purpose),
    }
}
