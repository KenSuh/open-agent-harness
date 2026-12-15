//! Read-only skill root discovery from the caller's repository, profile and toolkit cache.

use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

use super::inventory::{SkillRoot, casefold, path_spelling, same_path};
use crate::paths::Env;

mod plugins;

/// One unrestricted kit folder, or the exact roots returned by [`kit_roots`].
pub enum KitCache<'a> {
    Directory(&'a Path),
    Roots(&'a [SkillRoot]),
}

#[derive(Default)]
pub struct DefaultRootOptions<'a> {
    pub kit_cache: Option<KitCache<'a>>,
    /// Include the downloaded Codex cache in unscoped inspection.
    pub codex_plugin_cache: bool,
    /// `None` inspects unscoped roots. A named engine only contributes its enabled plugins.
    pub engine: Option<&'a str>,
}

/// Resolve roots in project, kit, user and plugin order using only the supplied profile context.
///
/// Relative profile paths are based on the repository for engine-scoped discovery. Unscoped reads
/// use the invocation directory and return relative roots as supplied. An unreadable engine profile
/// leaves the base roots.
pub fn default_roots(
    repo_root: &Path,
    home: &Path,
    env: &Env,
    options: DefaultRootOptions<'_>,
) -> Vec<SkillRoot> {
    let repo_absolute = env.cwd().join(repo_root);
    let profile_base = if options.engine.is_some() {
        repo_absolute.as_path()
    } else {
        Path::new("")
    };
    let home = profile_base.join(home);
    let profile = |key, default| {
        env.non_empty(key)
            .map_or_else(|| home.join(default), |value| profile_base.join(value))
    };
    let claude = profile("CLAUDE_CONFIG_DIR", ".claude");
    let codex = profile("CODEX_HOME", ".codex");
    let label = |path: &Path| root_label(path, &home, repo_root);
    let mut roots = [".claude/skills", ".agents/skills"]
        .map(|path| root(repo_root.join(path), "project", path.into()))
        .to_vec();
    match options.kit_cache {
        Some(KitCache::Directory(path)) => {
            let path = env.cwd().join(path);
            roots.push(root(path.clone(), "kit", posix(&path)));
        }
        Some(KitCache::Roots(kit)) => roots.extend_from_slice(kit),
        None => (),
    }
    roots.extend(
        [
            claude.join("skills"),
            codex.join("skills"),
            home.join(".agents").join("skills"),
        ]
        .into_iter()
        .map(|path| root(path.clone(), "user", label(&path))),
    );
    match options.engine {
        None => {
            roots.extend(plugins::claude_installs(
                &claude,
                repo_root,
                env.cwd(),
                &label,
            ));
            if options.codex_plugin_cache {
                roots.extend(plugins::codex_cache(&codex, env.cwd(), &label));
            }
        }
        Some("claude") => roots.extend(plugins::claude_enabled(&claude, &repo_absolute, &label)),
        Some("codex") => {
            if let Some((plugins, switches)) = plugins::codex_enabled(&codex, &home, &label) {
                roots.extend(plugins);
                if !switches.is_empty() {
                    for root in &mut roots {
                        root.switches.clone_from(&switches);
                    }
                }
            }
        }
        Some(_) => (),
    }
    roots
}

/// The skill paths relative to one bundled toolkit item, in catalog order.
#[derive(Deserialize)]
pub struct KitCatalogEntry {
    pub name: String,
    pub skills: Vec<String>,
}

/// Discover published kit items, excluding case-insensitive pins.
///
/// Pass `None` for the shipped toolkit catalog. Only declared skill folders are admitted even
/// when a published item contains other files. A relative state directory uses the current folder.
pub fn kit_roots(
    state_dir: &Path,
    pins: &[&str],
    catalog: Option<&[KitCatalogEntry]>,
) -> Vec<SkillRoot> {
    #[derive(Deserialize)]
    struct Catalog {
        bundled: Vec<KitCatalogEntry>,
    }

    let shipped;
    let catalog = match catalog {
        Some(catalog) => catalog,
        None => {
            let Ok(parsed) = serde_json::from_str::<Catalog>(include_str!(
                "../../../../src/oah/templates/toolkit/upstreams.json"
            )) else {
                return Vec::new();
            };
            shipped = parsed;
            &shipped.bundled
        }
    };
    let state = if state_dir.is_absolute() {
        state_dir.to_path_buf()
    } else {
        let Ok(cwd) = std::env::current_dir() else {
            return Vec::new();
        };
        cwd.join(state_dir)
    };
    let cache = state.join("toolkit").join("cache");
    let pins: Vec<_> = pins.iter().map(|pin| casefold(pin)).collect();
    let mut roots = Vec::new();
    for entry in catalog {
        if !matches!(
            Path::new(&entry.name)
                .components()
                .collect::<Vec<_>>()
                .as_slice(),
            [Component::Normal(_)]
        ) || pins.contains(&casefold(&entry.name))
        {
            continue;
        }
        let item = cache.join(&entry.name);
        if !item.join("UPSTREAM.json").is_file() {
            continue;
        }
        let folders = entry.skills.iter().filter_map(|relative| {
            if relative == "." {
                return Some(item.clone());
            }
            let relative = Path::new(relative);
            (!relative.as_os_str().is_empty()
                && relative
                    .components()
                    .all(|part| matches!(part, Component::Normal(_))))
            .then(|| item.join(relative))
        });
        roots.extend(group_roots(folders, "kit", "", posix));
    }
    roots
}

fn root(path: PathBuf, origin: &str, label: String) -> SkillRoot {
    let path = path_spelling(&path);
    SkillRoot {
        path,
        origin: origin.into(),
        label,
        ..SkillRoot::default()
    }
}

fn group_roots(
    folders: impl IntoIterator<Item = PathBuf>,
    origin: &str,
    plugin: &str,
    label: impl Fn(&Path) -> String,
) -> Vec<SkillRoot> {
    let mut roots: Vec<SkillRoot> = Vec::new();
    for folder in folders {
        let (Some(parent), Some(name)) = (folder.parent(), folder.file_name()) else {
            continue;
        };
        if let Some(root) = roots.iter_mut().find(|root| same_path(&root.path, parent)) {
            root.only.push(name.to_string_lossy().into_owned());
        } else {
            roots.push(SkillRoot {
                plugin: plugin.into(),
                only: vec![name.to_string_lossy().into_owned()],
                ..root(parent.into(), origin, label(parent))
            });
        }
    }
    roots
}

fn posix(path: &Path) -> String {
    let text = path.to_string_lossy();
    #[cfg(windows)]
    return text.replace('\\', "/");
    #[cfg(not(windows))]
    text.into_owned()
}

fn root_label(path: &Path, home: &Path, repo: &Path) -> String {
    for (base, prefix) in [(repo, ""), (home, "~/")] {
        let relative = path.strip_prefix(base).ok().or_else(|| {
            if !cfg!(windows) {
                return None;
            }
            let ancestor = path
                .ancestors()
                .find(|ancestor| same_path(ancestor, base))?;
            path.strip_prefix(ancestor).ok()
        });
        if let Some(relative) = relative {
            let text = if relative.as_os_str().is_empty() {
                ".".into()
            } else {
                posix(relative)
            };
            return format!("{prefix}{text}");
        }
    }
    path_spelling(path).to_string_lossy().into_owned()
}
