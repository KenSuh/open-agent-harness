use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::tools::{ToolError, Unlazy};
use crate::fsx::{Fingerprint, open_regular};
use crate::paths::{Env, find_git};
use crate::{VERSION, proc};

const EXECUTION_ENV: [&str; 7] = [
    "PATH",
    "UNLAZY_SHELL",
    "OAH_NODE",
    "ComSpec",
    "PATHEXT",
    "NODE_OPTIONS",
    "NODE_PATH",
];
const GIT_LIMIT: usize = 32 * 1024 * 1024;
const NATIVE_MANIFEST_VERSION: u8 = 2;

#[derive(Debug)]
pub struct Manifest {
    files: Vec<(String, &'static str, String)>,
    environment: BTreeMap<String, Option<String>>,
}

pub(crate) struct GitInventory<'a> {
    pub(crate) index: &'a [u8],
    pub(crate) untracked: &'a [u8],
}

impl Manifest {
    pub fn digest_for(&self, prefixes: Option<&[String]>) -> String {
        let prefixes = prefixes.map(|prefixes| {
            let mut sorted: Vec<_> = prefixes.iter().map(String::as_str).collect();
            sorted.sort_unstable();
            sorted
        });
        let files: Vec<_> = self
            .files
            .iter()
            .filter(|(path, _, _)| {
                prefixes.as_ref().is_none_or(|prefixes| {
                    prefixes.iter().any(|prefix| {
                        path == prefix
                            || path
                                .strip_prefix(prefix.trim_end_matches('/'))
                                .is_some_and(|rest| rest.starts_with('/'))
                    })
                })
            })
            .collect();
        digest_json(&json!({
            "v": NATIVE_MANIFEST_VERSION,
            "prefixes": prefixes.map_or_else(|| json!("*"), |prefixes| json!(prefixes)),
            "environment": self.environment.iter().collect::<Vec<_>>(),
            "files": files,
        }))
    }
}

pub(super) fn digest_json(value: &Value) -> String {
    let mut value = value.clone();
    value.sort_all_objects();
    Fingerprint::of(&serde_json::to_vec(&value).expect("JSON value")).to_hex()
}

pub(super) fn collect(
    root: &Path,
    env: &Env,
    excludes: &BTreeSet<String>,
    env_names: &[&str],
    unlazy: &Unlazy,
) -> Result<Manifest, ToolError> {
    collect_with_inventory(root, env, excludes, env_names, unlazy, None)
}

pub(super) fn collect_with_inventory(
    root: &Path,
    env: &Env,
    excludes: &BTreeSet<String>,
    env_names: &[&str],
    unlazy: &Unlazy,
    inventory: Option<GitInventory<'_>>,
) -> Result<Manifest, ToolError> {
    let git =
        find_git(env).map_err(|error| ToolError::new(error.kind().code(), error.to_string()))?;
    let files = collect_files(root, env, &git, excludes, inventory)?;
    let executable = std::env::current_exe().map_err(|error| uncovered(error.to_string()))?;
    let shell = resolve_shell(env);
    let mut environment = BTreeMap::from([
        ("platform".to_owned(), Some(std::env::consts::OS.to_owned())),
        ("tool:oah".to_owned(), Some(VERSION.to_owned())),
        ("tool:unlazy".to_owned(), Some(unlazy.input_identity())),
        (
            "runtime:oah-native".to_owned(),
            Some(command_identity(env, &[executable.into_os_string()])?),
        ),
        (
            "runtime:git".to_owned(),
            Some(command_identity(env, &[git.into_os_string()])?),
        ),
        (
            "runtime:node".to_owned(),
            Some(command_identity(env, unlazy.node())?),
        ),
        (
            "runtime:shell".to_owned(),
            shell
                .map(|shell| command_identity(env, &[shell]))
                .transpose()?,
        ),
    ]);
    let node_names = env.vars().filter_map(|(name, _)| {
        let name = name.to_str()?;
        let name = if cfg!(windows) {
            name.to_ascii_uppercase()
        } else {
            name.to_owned()
        };
        name.starts_with("NODE_").then_some(name)
    });
    for name in EXECUTION_ENV
        .into_iter()
        .chain(env_names.iter().copied())
        .map(str::to_owned)
        .chain(node_names)
    {
        let value = env
            .var(&name)
            .map(|value| Fingerprint::of(value.as_encoded_bytes()).to_hex());
        environment.insert(format!("env:{name}"), value);
    }
    Ok(Manifest { files, environment })
}

fn collect_files(
    root: &Path,
    env: &Env,
    git: &Path,
    excludes: &BTreeSet<String>,
    inventory: Option<GitInventory<'_>>,
) -> Result<Vec<(String, &'static str, String)>, ToolError> {
    let utf8 = |bytes| {
        std::str::from_utf8(bytes).map_err(|_| uncovered("git listed a non-UTF-8 input path"))
    };
    let index;
    let untracked;
    let (index, untracked) = if let Some(inventory) = inventory {
        (utf8(inventory.index)?, utf8(inventory.untracked)?)
    } else {
        index = git_list(root, env, git, &["ls-files", "-z", "--stage"])?;
        untracked = git_list(
            root,
            env,
            git,
            &["ls-files", "-z", "--others", "--exclude-standard"],
        )?;
        (index.as_str(), untracked.as_str())
    };
    let mut paths = BTreeMap::new();
    for record in index.split_terminator('\0') {
        let Some((meta, name)) = record.split_once('\t') else {
            return Err(uncovered("git returned an invalid index entry"));
        };
        let Some((mode, _)) = meta.split_once(' ') else {
            return Err(uncovered("git returned an invalid index mode"));
        };
        paths.entry(name).or_insert(Some(mode));
    }
    for name in untracked.split_terminator('\0') {
        paths.entry(name).or_insert(None);
    }
    paths
        .into_iter()
        .filter(|(name, _)| !generated(name) && !excludes.contains(*name))
        .map(|(name, mode)| {
            let (mode, hash) = file_entry(root, name, mode)?;
            Ok((name.to_owned(), mode, hash))
        })
        .collect()
}

fn git_list(root: &Path, env: &Env, git: &Path, args: &[&str]) -> Result<String, ToolError> {
    let args: Vec<_> = [OsStr::new("-C"), root.as_os_str()]
        .into_iter()
        .chain(args.iter().map(OsStr::new))
        .collect();
    let error = |detail: &str| {
        ToolError::new(
            "OAH_GIT_MISSING",
            format!(
                "git failed while listing gate inputs in {}: {detail}",
                root.display()
            ),
        )
    };
    let listing = proc::run_args(env, git, &args, Duration::from_secs(10), GIT_LIMIT)
        .map_err(|failure| error(&failure.to_string()))?;
    if !listing.status.success() {
        return Err(error(String::from_utf8_lossy(&listing.stderr).trim()));
    }
    String::from_utf8(listing.stdout).map_err(|_| uncovered("git listed a non-UTF-8 input path"))
}

fn generated(path: &str) -> bool {
    path.starts_with(".unlazy/")
        || path == ".unlazy-hook-state.json"
        || path
            .strip_prefix(".oah/tasks/")
            .is_some_and(|tail| tail.ends_with("/GATES.md") || tail.ends_with("/GATES.summary.md"))
}

fn file_entry(
    root: &Path,
    name: &str,
    index_mode: Option<&str>,
) -> Result<(&'static str, String), ToolError> {
    if index_mode == Some("160000") {
        return Err(uncovered(format!(
            "submodule {name} has live inputs that oah cannot verify; move the task to a worktree without submodules before checking or finishing its gates"
        )));
    }
    let relative = Path::new(name);
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(uncovered(format!(
            "git listed an invalid input path {name:?}"
        )));
    }
    let path = root.join(relative);
    let fail = |error: io::Error| uncovered(format!("cannot read gate input {name:?}: {error}"));
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(("deleted", String::new()));
        }
        Err(error) => return Err(fail(error)),
    };
    if metadata.is_symlink() {
        let target = fs::read_link(&path).map_err(fail)?;
        return Ok((
            "120000",
            Fingerprint::of(target.as_os_str().as_encoded_bytes()).to_hex(),
        ));
    }
    if metadata.is_dir() {
        return Ok(("040000", String::new()));
    }
    let (file, metadata) = open_regular(&path).map_err(|error| match error {
        crate::fsx::RegularOpenError::Inspect(error)
        | crate::fsx::RegularOpenError::Open(error) => fail(error),
    })?;
    Ok((
        file_mode(&metadata, index_mode),
        hash_file(file).map_err(fail)?,
    ))
}

fn file_mode(metadata: &Metadata, index_mode: Option<&str>) -> &'static str {
    #[cfg(unix)]
    let executable = {
        let _ = index_mode;
        mode(metadata) & 0o111 != 0
    };
    #[cfg(not(unix))]
    let executable = {
        let _ = metadata;
        index_mode == Some("100755")
    };
    if executable { "100755" } else { "100644" }
}

#[cfg(unix)]
fn mode(metadata: &Metadata) -> u32 {
    use std::os::unix::fs::MetadataExt;
    metadata.mode()
}

#[cfg(not(unix))]
fn mode(metadata: &Metadata) -> u32 {
    if metadata.permissions().readonly() {
        0o100444
    } else {
        0o100644
    }
}

fn hash_file(mut file: File) -> io::Result<String> {
    let mut digest = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            let mut hex = String::with_capacity(64);
            for byte in digest.finalize() {
                write!(hex, "{byte:02x}").expect("write to String");
            }
            return Ok(hex);
        }
        digest.update(&buffer[..count]);
    }
}

fn command_identity(env: &Env, argv: &[OsString]) -> Result<String, ToolError> {
    let mut parts = Vec::with_capacity(argv.len());
    for (index, part) in argv.iter().enumerate() {
        let path = env.cwd().join(part);
        let fail = |error: io::Error| {
            uncovered(format!(
                "cannot identify runtime {}: {error}",
                path.display()
            ))
        };
        let canonical = match fs::canonicalize(&path) {
            Ok(path) if index == 0 || path.is_file() => path,
            Ok(_) => {
                parts.push(json!([os_digest(part), null, null]));
                continue;
            }
            Err(error)
                if index != 0
                    && matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) =>
            {
                parts.push(json!([os_digest(part), null, null]));
                continue;
            }
            Err(error) => return Err(fail(error)),
        };
        #[cfg(windows)]
        let canonical = crate::paths::simplify_verbatim(canonical);
        let (file, metadata) = open_regular(&canonical).map_err(|error| match error {
            crate::fsx::RegularOpenError::Inspect(error)
            | crate::fsx::RegularOpenError::Open(error) => fail(error),
        })?;
        parts.push(json!([
            os_digest(canonical.as_os_str()),
            mode(&metadata),
            hash_file(file).map_err(fail)?
        ]));
    }
    Ok(digest_json(&json!(parts)))
}

fn os_digest(value: &OsStr) -> String {
    Fingerprint::of(value.as_encoded_bytes()).to_hex()
}

pub(super) fn resolve_shell(env: &Env) -> Option<OsString> {
    let shell = env
        .non_empty("UNLAZY_SHELL")
        .or_else(|| cfg!(windows).then(|| env.non_empty("ComSpec")).flatten())
        .unwrap_or_else(|| OsStr::new(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }));
    let requested = Path::new(shell);
    if requested.is_absolute()
        || shell
            .as_encoded_bytes()
            .iter()
            .any(|byte| matches!(byte, b'/' | b'\\'))
    {
        let path = env.cwd().join(requested);
        return path.is_file().then(|| path.into_os_string());
    }
    let mut names = vec![shell.to_owned()];
    if cfg!(windows)
        && !requested.extension().is_some_and(|ext| {
            !ext.is_empty() && ext.as_encoded_bytes().iter().all(u8::is_ascii_alphanumeric)
        })
    {
        let extensions = env
            .non_empty("PATHEXT")
            .and_then(OsStr::to_str)
            .unwrap_or(".COM;.EXE;.BAT;.CMD");
        for upper in [false, true] {
            names.extend(
                extensions
                    .split(';')
                    .filter(|ext| !ext.is_empty())
                    .map(|ext| {
                        let mut name = shell.to_owned();
                        name.push(if upper {
                            ext.to_ascii_uppercase()
                        } else {
                            ext.to_ascii_lowercase()
                        });
                        name
                    }),
            );
        }
    }
    std::env::split_paths(env.var("PATH")?)
        .filter(|directory| !directory.as_os_str().is_empty())
        .flat_map(|directory| names.iter().map(move |name| directory.join(name)))
        .map(|path| env.cwd().join(path))
        .find(|path| path.is_file())
        .map(PathBuf::into_os_string)
}

pub(super) fn uncovered(detail: impl Into<String>) -> ToolError {
    ToolError::new("OAH_GATES_INPUTS_UNCOVERED", detail)
}
