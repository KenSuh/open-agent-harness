use super::{Entries, Entry, MetaIdentity, Problem, Provider, Read, part};
use crate::app::agent_checks::{config_home, read_config};
use crate::dto::PluginInstallation;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::hash::BuildHasher;
use std::io::ErrorKind;
#[cfg(windows)]
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

const LIMIT: usize = 200;
const PROJECT_SCOPE: &str = "project";
const READ_FAILED: Problem = Problem::Failed("OpenCode’s plugin declarations could not be read.");
const PASSIVE_NOTICE: &str = "These are OpenCode configuration declarations. Installation and enablement could not be verified without loading the plugin runtime.";

#[derive(Default, Deserialize)]
#[serde(default)]
struct Config {
    plugin: Vec<Declaration>,
    plugins: Vec<Declaration>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Declaration {
    Spec(String),
    Package { package: String },
    Legacy((String, serde::de::IgnoredAny)),
}

type Declarations = BTreeMap<(&'static str, String), Item>;

struct Item {
    name: String,
    source: &'static str,
    install_root: PathBuf,
    project_id: Option<String>,
    stable_id: String,
}

struct DeclarationOrigin<'a> {
    scope: &'static str,
    source: &'static str,
    install_root: &'a Path,
    project_id: Option<&'a str>,
    id_prefix: &'static str,
}

pub(super) fn read(provider: &Provider<'_>, view: Read) -> Result<Entries, Problem> {
    if view == Read::Catalog {
        return Err(Problem::Unsupported(
            "OpenCode’s plugins come from package registries or local configuration. OAH has no verified native catalog.",
        ));
    }
    let env = provider.env();
    let global = if let Some(value) = env.non_empty("OPENCODE_CONFIG_DIR") {
        provider.directory().join(value)
    } else {
        config_home(env, "XDG_CONFIG_HOME", &[".config"])
            .map_err(|_| READ_FAILED)?
            .join("opencode")
    };
    let mut known = Declarations::new();
    read_directory(&mut known, &global, "user", &global, None)?;
    if let Some(project) = provider.selected_project() {
        let project_id = provider.project_context().map(|(id, _)| id);
        read_configs(
            &mut known,
            project,
            PROJECT_SCOPE,
            project,
            project_id.as_deref(),
        )?;
        read_directory(
            &mut known,
            &project.join(".opencode"),
            PROJECT_SCOPE,
            project,
            project_id.as_deref(),
        )?;
    }
    if let Some(path) = env.non_empty("OPENCODE_CONFIG") {
        let config_file = provider.directory().join(path);
        read_file(&mut known, &config_file, "profile", &config_file, None)?;
    }
    if let Some(content) = env.non_empty("OPENCODE_CONFIG_CONTENT") {
        let content = content.to_str().ok_or(READ_FAILED)?;
        parse_config(
            &mut known,
            content,
            DeclarationOrigin {
                scope: "profile",
                source: "OPENCODE_CONFIG_CONTENT",
                install_root: &global,
                project_id: None,
                id_prefix: "inline",
            },
        )?;
    }
    if known.is_empty() {
        return Err(Problem::Unsupported(
            "No OpenCode plugin declarations were found in the available configuration. OAH cannot inspect the live runtime safely.",
        ));
    }
    let rows = known
        .into_iter()
        .map(|((scope, spec), item)| {
            let identity =
                provider
                    .session
                    .agent_update_key
                    .hash_one(("opencode-config", scope, spec));
            let mut entry = Entry::new(format!("configured-{identity:016x}"), item.name);
            entry.row.scope = Some(scope.to_owned());
            entry.row.source = Some(item.source.to_owned());
            entry.row.installation = Some(PluginInstallation::Configured);
            entry.meta_identity = Some(MetaIdentity {
                scope: Some(scope.to_owned()),
                install_root: item.install_root,
                project_id: item.project_id,
                stable_id: item.stable_id,
                usage_observable: false,
            });
            entry
        })
        .collect();
    Ok(Entries {
        rows,
        notice: Some(PASSIVE_NOTICE),
    })
}

fn read_directory(
    known: &mut Declarations,
    directory: &Path,
    scope: &'static str,
    install_root: &Path,
    project_id: Option<&str>,
) -> Result<(), Problem> {
    read_configs(known, directory, scope, install_root, project_id)?;
    for dir_name in ["plugin", "plugins"] {
        let folder = directory.join(dir_name);
        if scope == PROJECT_SCOPE && !project_directory_present(&folder)? {
            continue;
        }
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(_) => return Err(READ_FAILED),
        };
        for (index, entry) in entries.take(LIMIT + 1).enumerate() {
            if index == LIMIT {
                return Err(READ_FAILED);
            }
            let entry = entry.map_err(|_| READ_FAILED)?;
            let kind = entry.file_type().map_err(|_| READ_FAILED)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if kind.is_dir()
                || kind.is_symlink()
                || (kind.is_file()
                    && matches!(
                        entry.path().extension().and_then(|ext| ext.to_str()),
                        Some("js" | "ts")
                    ))
            {
                let source = "OpenCode local plugin directory";
                let spec = format!("{}:{name}", folder.display());
                let safe_name = super::text(&name, 120).ok_or(READ_FAILED)?;
                known.insert(
                    (scope, spec),
                    Item {
                        name: safe_name,
                        source,
                        install_root: install_root.to_path_buf(),
                        project_id: project_id.map(str::to_owned),
                        stable_id: format!("dir:{dir_name}:{name}"),
                    },
                );
            }
        }
    }
    if known.len() > LIMIT {
        return Err(READ_FAILED);
    }
    Ok(())
}

fn project_directory_present(path: &Path) -> Result<bool, Problem> {
    // Inspect parents first because symlink_metadata only avoids following the last component.
    let ancestors: Vec<_> = path.ancestors().collect();
    for directory in ancestors.into_iter().rev() {
        match fs::symlink_metadata(directory) {
            Ok(metadata) if metadata.is_dir() => {
                #[cfg(windows)]
                if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Err(READ_FAILED);
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            _ => return Err(READ_FAILED),
        }
    }
    Ok(true)
}

fn read_configs(
    known: &mut Declarations,
    directory: &Path,
    scope: &'static str,
    install_root: &Path,
    project_id: Option<&str>,
) -> Result<(), Problem> {
    for name in ["opencode.json", "opencode.jsonc", "tui.json", "tui.jsonc"] {
        read_file(
            known,
            &directory.join(name),
            scope,
            install_root,
            project_id,
        )?;
    }
    Ok(())
}

fn read_file(
    known: &mut Declarations,
    path: &Path,
    scope: &'static str,
    install_root: &Path,
    project_id: Option<&str>,
) -> Result<(), Problem> {
    if scope == PROJECT_SCOPE && !project_directory_present(path.parent().ok_or(READ_FAILED)?)? {
        return Ok(());
    }
    let Some(contents) = read_config(path).map_err(|_| READ_FAILED)? else {
        return Ok(());
    };
    let source = match path.file_name().and_then(|name| name.to_str()) {
        Some("opencode.json") => "opencode.json",
        Some("opencode.jsonc") => "opencode.jsonc",
        Some("tui.json") => "tui.json",
        Some("tui.jsonc") => "tui.jsonc",
        _ => "OPENCODE_CONFIG",
    };
    parse_config(
        known,
        &contents,
        DeclarationOrigin {
            scope,
            source,
            install_root,
            project_id,
            id_prefix: "decl",
        },
    )
}

fn parse_config(
    known: &mut Declarations,
    content: &str,
    origin: DeclarationOrigin<'_>,
) -> Result<(), Problem> {
    let config: Config = jsonc_parser::parse_to_serde_value(
        content.trim_start_matches('\u{feff}'),
        &Default::default(),
    )
    .map_err(|_| READ_FAILED)?;
    for declaration in config.plugin.into_iter().chain(config.plugins) {
        let spec = match declaration {
            Declaration::Spec(spec)
            | Declaration::Package { package: spec }
            | Declaration::Legacy((spec, _)) => spec,
        };
        if spec.len() > 1024 || known.len() >= LIMIT {
            return Err(READ_FAILED);
        }
        let target = spec
            .trim_start_matches('@')
            .split('@')
            .next()
            .unwrap_or_default();
        let name = if spec.starts_with('@')
            && target
                .split_once('/')
                .is_some_and(|(scope, package)| part(scope) && part(package))
        {
            format!("@{target}")
        } else if part(target) {
            target.to_owned()
        } else {
            "OpenCode plugin declaration".to_owned()
        };
        let stable_id = format!("{}:{spec}", origin.id_prefix);
        known.insert(
            (origin.scope, spec),
            Item {
                name,
                source: origin.source,
                install_root: origin.install_root.to_path_buf(),
                project_id: origin.project_id.map(str::to_owned),
                stable_id,
            },
        );
    }
    Ok(())
}
