use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use serde::de::{DeserializeOwned, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value as Json;
use serde_json::value::RawValue;

use super::super::inventory::{
    PluginObservation, SkillRoot, SkillSelector, casefold, real_path, same_path, strip,
};
use super::{group_roots, root};
use crate::config::{AgentId, SourceConfig, Table, Value};
use crate::fsx::open_regular;
use crate::paths::{canonical_folder, folder_id};

const PROFILE_LIMIT: u64 = 1 << 20;
const CACHE_ROOT_DEPTH: usize = 4;
const SKILL_DEPTH: usize = 6;
const SKILL_WALK_LIMIT: usize = 10_000;
type Switches = Vec<(SkillSelector, bool)>;

#[derive(Deserialize)]
#[serde(transparent)]
struct Installed(#[serde(deserialize_with = "ordered_plugins")] Vec<(String, Json)>);

fn ordered_plugins<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<(String, Json)>, D::Error> {
    struct Ordered;
    impl<'de> Visitor<'de> for Ordered {
        type Value = Vec<(String, Json)>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a plugin ID map")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut entries = Vec::new();
            let mut positions = HashMap::new();
            while let Some((key, records)) = map.next_entry::<String, Json>()? {
                let next = entries.len();
                let at = *positions.entry(key.clone()).or_insert(next);
                if at == next {
                    entries.push((key, records));
                } else {
                    entries[at].1 = records;
                }
            }
            Ok(entries)
        }
    }
    deserializer.deserialize_map(Ordered)
}

fn read(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, ()> {
    let path = match fs::canonicalize(path) {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    let (file, meta) = open_regular(&path).map_err(|_| ())?;
    if meta.len() > limit {
        return Err(());
    }
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| ())?;
    if bytes.len() as u64 > limit {
        return Err(());
    }
    Ok(Some(bytes))
}

fn read_json<T: DeserializeOwned>(path: &Path, limit: u64) -> Result<Option<T>, ()> {
    read(path, limit)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| ()))
        .transpose()
}

fn installed(claude: &Path, limit: u64) -> Result<Vec<(String, Json)>, ()> {
    let path = claude.join("plugins/installed_plugins.json");
    let Some(bytes) = read(&path, limit)? else {
        return Ok(Vec::new());
    };
    let text = std::str::from_utf8(&bytes).map_err(|_| ())?;
    let Some(top) =
        serde_json::from_str::<Option<HashMap<String, &RawValue>>>(text).map_err(|_| ())?
    else {
        return Ok(Vec::new());
    };
    let plugins = top.get("plugins").ok_or(())?;
    serde_json::from_str::<Installed>(plugins.get())
        .map(|plugins| plugins.0)
        .map_err(|_| ())
}

fn plugin_name(id: &str) -> &str {
    id.split('@').next().unwrap_or_default()
}

fn records(value: &Json) -> impl Iterator<Item = &Json> {
    value.as_array().into_iter().flatten()
}

fn lexical_absolute(cwd: &Path, path: &Path) -> PathBuf {
    let mut absolute = PathBuf::new();
    for part in cwd.join(path).components() {
        if part == Component::ParentDir {
            absolute.pop();
        } else {
            absolute.push(part.as_os_str());
        }
    }
    absolute
}

pub(super) fn claude_installs(
    claude: &Path,
    repo: &Path,
    cwd: &Path,
    label: &impl Fn(&Path) -> String,
) -> Vec<SkillRoot> {
    let repo = lexical_absolute(cwd, repo);
    let mut roots = Vec::new();
    for (id, value) in installed(&cwd.join(claude), u64::MAX).unwrap_or_default() {
        for record in records(&value) {
            let Some(path) = record.get("installPath").and_then(Json::as_str) else {
                continue;
            };
            if record.get("scope").and_then(Json::as_str) != Some("user")
                && !record
                    .get("projectPath")
                    .and_then(Json::as_str)
                    .is_some_and(|target| {
                        same_path(&lexical_absolute(cwd, Path::new(target)), &repo)
                    })
            {
                continue;
            }
            let path = Path::new(path).join("skills");
            roots.push(SkillRoot {
                plugin: plugin_name(&id).into(),
                ..root(path.clone(), "plugin", label(&path))
            });
        }
    }
    roots
}

pub(super) fn codex_cache(
    codex: &Path,
    cwd: &Path,
    label: &impl Fn(&Path) -> String,
) -> Vec<SkillRoot> {
    let cache = codex.join("plugins/cache");
    let mut found = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(relative) = pending.pop() {
        let Ok(children) = fs::read_dir(cwd.join(&cache).join(&relative)) else {
            continue;
        };
        for child in children.flatten() {
            let name = child.file_name();
            if name.as_encoded_bytes().first() == Some(&b'.') || !child.path().is_dir() {
                continue;
            }
            let below = relative.join(&name);
            if name == "skills" {
                found.push(below);
            } else if below.components().count() < CACHE_ROOT_DEPTH {
                pending.push(below);
            }
        }
    }
    found.sort_by_cached_key(|relative| {
        relative
            .iter()
            .map(|part| casefold(&part.to_string_lossy()))
            .collect::<Vec<_>>()
    });
    found
        .into_iter()
        .map(|relative| {
            let parts: Vec<_> = relative.iter().collect();
            let plugin = match parts.len() {
                1 => String::new(),
                2 => parts[0].to_string_lossy().into_owned(),
                _ => parts[1].to_string_lossy().into_owned(),
            };
            let path = cache.join(relative);
            SkillRoot {
                plugin,
                ..root(path.clone(), "plugin-cache", label(&path))
            }
        })
        .collect()
}

fn claude_settings(claude: &Path, repo: &Path) -> Result<HashMap<String, bool>, ()> {
    let mut enabled = HashMap::new();
    for path in [
        claude.join("settings.json"),
        repo.join(".claude/settings.json"),
        repo.join(".claude/settings.local.json"),
    ] {
        match read_json(&path, PROFILE_LIMIT)? {
            None | Some(Json::Null) => (),
            Some(Json::Object(data)) => {
                if let Some(plugins) = data.get("enabledPlugins").and_then(Json::as_object) {
                    enabled.extend(
                        plugins
                            .iter()
                            .filter_map(|(key, value)| Some((key.clone(), value.as_bool()?))),
                    );
                }
            }
            _ => return Err(()),
        }
    }
    Ok(enabled)
}

fn part(value: &str) -> bool {
    value.len() <= 128
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn absolute_record(field: Option<&Json>) -> Option<&Path> {
    let text = field?.as_str()?;
    let path = Path::new(text);
    (path.is_absolute() && !text.contains('\0')).then_some(path)
}

fn claude_install_path(value: &Json, project: &Path) -> Option<(PathBuf, &'static str)> {
    let mut best: Option<(u8, &Path, &'static str)> = None;
    let mut ambiguous = false;
    for record in records(value) {
        let (rank, scope) = match record.get("scope").and_then(Json::as_str) {
            Some("user") => (0, "user"),
            Some("project")
                if absolute_record(record.get("projectPath"))
                    .is_some_and(|target| same_path(&real_path(target), project)) =>
            {
                (1, "project")
            }
            Some("local")
                if absolute_record(record.get("projectPath"))
                    .is_some_and(|target| same_path(&real_path(target), project)) =>
            {
                (2, "local")
            }
            _ => continue,
        };
        let Some(path) = absolute_record(record.get("installPath")) else {
            continue;
        };
        match best {
            Some((highest, known, _)) if rank == highest => ambiguous |= !same_path(path, known),
            Some((highest, _, _)) if rank < highest => (),
            _ => {
                best = Some((rank, path, scope));
                ambiguous = false;
            }
        }
    }
    let (_, path, scope) = best?;
    if ambiguous || !path.is_dir() {
        return None;
    }
    Some((canonical_folder(path).ok()?, scope))
}

pub(super) fn claude_enabled(
    claude: &Path,
    repo: &Path,
    label: &impl Fn(&Path) -> String,
) -> Vec<SkillRoot> {
    let (Ok(enabled), Ok(installs)) = (
        claude_settings(claude, repo),
        installed(claude, PROFILE_LIMIT),
    ) else {
        return Vec::new();
    };
    let project = real_path(repo);
    let mut roots = Vec::new();
    for (id, value) in installs {
        let name = plugin_name(&id);
        if !part(name) || enabled.get(&id) != Some(&true) {
            continue;
        }
        let Some((path, scope)) = claude_install_path(&value, &project) else {
            continue;
        };
        let Ok(data) = manifest(&path, ".claude-plugin") else {
            continue;
        };
        let is_project_scope = matches!(scope, "project" | "local");
        let observation = PluginObservation {
            agent: AgentId::Claude,
            scope: scope.to_owned(),
            install_root: if is_project_scope {
                project.clone()
            } else {
                claude.to_path_buf()
            },
            project_id: is_project_scope.then(|| folder_id(&project)),
            plugin_id: id.clone(),
        };
        append_skills(
            &mut roots,
            &path,
            data.as_ref(),
            name,
            Some(observation),
            label,
        );
    }
    roots
}

pub(super) fn codex_enabled(
    codex: &Path,
    home: &Path,
    label: &impl Fn(&Path) -> String,
) -> Option<(Vec<SkillRoot>, Switches)> {
    let config = codex.join("config.toml");
    let bytes = read(&config, PROFILE_LIMIT).ok()??;
    if bytes.starts_with(b"\xef\xbb\xbf") {
        return None;
    }
    let parsed = SourceConfig::parse(bytes, Some(&config), None).ok()?;
    let values = parsed.file().values();
    let cache = codex.join("plugins/cache");
    let mut roots = Vec::new();
    if let Some(table) = values.get("plugins").and_then(Value::as_table) {
        for (id, value) in table.iter() {
            let Some((name, market)) = id.split_once('@') else {
                continue;
            };
            if id.len() > 128
                || !part(name)
                || !part(market)
                || value
                    .as_table()
                    .and_then(|table| table.get("enabled"))
                    .and_then(Value::as_bool)
                    != Some(true)
            {
                continue;
            }
            let Some(path) = codex_copy(&cache, name, market) else {
                continue;
            };
            let data = match manifest(&path, ".codex-plugin") {
                Ok(None) => manifest(&path, ".claude-plugin"),
                found => found,
            };
            if let Ok(Some(data)) = data
                && data.get("name").and_then(Json::as_str) == Some(name)
            {
                let observation = PluginObservation {
                    agent: AgentId::Codex,
                    scope: "user".to_owned(),
                    install_root: codex.to_path_buf(),
                    project_id: None,
                    plugin_id: id.to_owned(),
                };
                append_skills(
                    &mut roots,
                    &path,
                    Some(&data),
                    name,
                    Some(observation),
                    label,
                );
            }
        }
    }
    Some((roots, codex_switches(values, codex, home)))
}

fn codex_copy(cache: &Path, name: &str, market: &str) -> Option<PathBuf> {
    let plugin = cache.join(market).join(name);
    if !within(&real_path(&plugin), &real_path(cache)) {
        return None;
    }
    let versions = fs::read_dir(plugin)
        .ok()?
        .collect::<io::Result<Vec<_>>>()
        .ok()?;
    let mut versions = versions.into_iter().filter(|entry| {
        !entry.file_name().to_string_lossy().starts_with('.')
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
    });
    let path = versions.next()?.path();
    if versions.next().is_some() {
        return None;
    }
    canonical_folder(&path).ok()
}

fn codex_switches(values: &Table, codex: &Path, home: &Path) -> Switches {
    let entries = values
        .get("skills")
        .and_then(Value::as_table)
        .and_then(|table| table.get("config"))
        .and_then(Value::as_array)
        .unwrap_or_default();
    entries
        .iter()
        .filter_map(|entry| {
            let entry = entry.as_table()?;
            let enabled = entry.get("enabled")?.as_bool()?;
            let selector = match (entry.get("name"), entry.get("path")) {
                (Some(name), None) => {
                    let name = strip(name.as_str()?);
                    if name.is_empty() {
                        return None;
                    }
                    SkillSelector::Name(name.into())
                }
                (None, Some(path)) => {
                    let path = path.as_str()?;
                    if strip(path).is_empty() || path.contains('\0') {
                        return None;
                    }
                    let path = Path::new(path);
                    let absolute = path
                        .strip_prefix("~")
                        .map_or_else(|_| codex.join(path), |tail| home.join(tail));
                    SkillSelector::Path(real_path(&absolute))
                }
                _ => return None,
            };
            Some((selector, enabled))
        })
        .collect()
}

fn within(path: &Path, base: &Path) -> bool {
    path.ancestors().any(|ancestor| same_path(ancestor, base))
}

fn manifest(path: &Path, family: &str) -> Result<Option<Json>, ()> {
    let file = path.join(family).join("plugin.json");
    if !within(&real_path(&file), path) {
        return Err(());
    }
    match read_json(&file, PROFILE_LIMIT)? {
        None | Some(Json::Null) => Ok(None),
        value @ Some(Json::Object(_)) => Ok(value),
        _ => Err(()),
    }
}

fn declared_dirs(path: &Path, data: Option<&Json>) -> Vec<PathBuf> {
    let paths = match data.and_then(|data| data.get("skills")) {
        None => vec!["skills"],
        Some(Json::String(path)) => vec![path.as_str()],
        Some(Json::Array(paths)) => paths.iter().filter_map(Json::as_str).collect(),
        _ => return Vec::new(),
    };
    let mut dirs = Vec::new();
    for relative in paths {
        let relative = Path::new(relative);
        if relative.as_os_str().is_empty()
            || relative.has_root()
            || matches!(relative.components().next(), Some(Component::Prefix(_)))
        {
            continue;
        }
        if let Ok(dir) = canonical_folder(&path.join(relative))
            && !same_path(&dir, path)
            && within(&dir, path)
            && dir.is_dir()
            && !dirs.iter().any(|known: &PathBuf| same_path(known, &dir))
        {
            dirs.push(dir);
        }
    }
    dirs
}

fn append_skills(
    roots: &mut Vec<SkillRoot>,
    path: &Path,
    manifest: Option<&Json>,
    name: &str,
    observation: Option<PluginObservation>,
    label: &impl Fn(&Path) -> String,
) {
    let mut found = Vec::new();
    let mut visited = 0;
    'declared: for dir in declared_dirs(path, manifest) {
        let mut pending = vec![(dir, 0)];
        while let Some((folder, depth)) = pending.pop() {
            let Ok(entries) =
                fs::read_dir(&folder).and_then(Iterator::collect::<io::Result<Vec<_>>>)
            else {
                continue;
            };
            visited += 1;
            if visited > SKILL_WALK_LIMIT {
                break 'declared;
            }
            if let Some(skill) = entries
                .iter()
                .find(|entry| entry.file_name() == "SKILL.md" && !entry.path().is_dir())
            {
                if let Ok(skill) = canonical_folder(&skill.path())
                    && within(&skill, path)
                    && skill.is_file()
                {
                    found.push(folder);
                }
            } else if depth < SKILL_DEPTH {
                let mut children: Vec<_> = entries
                    .into_iter()
                    .filter(|entry| {
                        !entry.file_name().to_string_lossy().starts_with('.')
                            && entry.file_type().is_ok_and(|kind| kind.is_dir())
                    })
                    .collect();
                children.sort_by_key(|entry| entry.file_name());
                pending.extend(
                    children
                        .into_iter()
                        .rev()
                        .map(|entry| (entry.path(), depth + 1)),
                );
            }
        }
    }
    if cfg!(windows) {
        found.sort_by_cached_key(|path| {
            path.iter()
                .map(|part| part.to_string_lossy().to_lowercase())
                .collect::<Vec<_>>()
        });
    } else {
        found.sort();
    }
    found.dedup_by(|left, right| same_path(left, right));
    let mut grouped = group_roots(found, "plugin", name, label);
    if let Some(obs) = observation {
        for root in &mut grouped {
            root.plugin_observation = Some(obs.clone());
        }
    }
    roots.extend(grouped);
}
