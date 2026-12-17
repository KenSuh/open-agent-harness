use super::super::{jev_auto, runner::path_outside};
use crate::paths::{self, Env};
use crate::proc::tree::{TreeRun, run_tree};
use crate::review::json::sha256_hex;
use crate::tasks::CancelToken;
use serde::Serialize;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Serialize)]
pub(super) struct Identity {
    pub(super) id: String,
    kind: &'static str,
    path: String,
}

pub(super) struct Project {
    pub(super) identity: Identity,
    pub(super) root: PathBuf,
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    pub(super) common_dir: Option<PathBuf>,
    owned: Vec<PathBuf>,
}

impl Project {
    pub(super) fn find(env: &Env, cancel: &CancelToken, selected: &Path) -> Option<Self> {
        let named = paths::canonical_folder(selected).ok()?;
        let git = git_paths(env, cancel, selected);
        let (kind, anchor, root) = match &git {
            Some((common, top)) => ("git", common, top.clone()),
            None => ("folder", &named, named.clone()),
        };
        let path = comparison_path(anchor);
        let path = path.into_os_string().into_string().ok()?;
        let identity = Identity {
            id: sha256_hex(format!("oah-jev-project\0{kind}\0{path}").as_bytes()),
            kind,
            path,
        };
        let mut owned = vec![comparison_path(&named), comparison_path(&root)];
        if let Some((common, _)) = &git {
            owned.push(comparison_path(common));
        }
        Some(Self {
            identity,
            root,
            #[cfg(any(target_os = "macos", target_os = "linux", windows))]
            common_dir: git.map(|(common, _)| common),
            owned,
        })
    }

    pub(super) fn device_folder(&self, env: &Env) -> Result<Option<PathBuf>, ()> {
        let base = env
            .non_empty("OAH_HOME")
            .or_else(|| env.non_empty(if cfg!(windows) { "USERPROFILE" } else { "HOME" }));
        if base.is_none() {
            return Ok(None);
        }
        let folder = jev_auto::device_folder(env).ok_or(())?;
        let device = comparison_path(&folder);
        if self.owned.iter().any(|owned| device.starts_with(owned)) {
            return Err(());
        }
        Ok(Some(folder))
    }
}

fn comparison_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        let text = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else {
            text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()
        };
        PathBuf::from(text.to_lowercase())
    }
    #[cfg(not(windows))]
    path.to_path_buf()
}

fn git_paths(env: &Env, cancel: &CancelToken, root: &Path) -> Option<(PathBuf, PathBuf)> {
    let mut isolated = Env::new(root).ok()?;
    isolated.set("PATH", path_outside(env.non_empty("PATH")?, root)?);
    for name in [
        "HOME",
        "XDG_CONFIG_HOME",
        "USERPROFILE",
        "SystemRoot",
        "HOMEDRIVE",
        "HOMEPATH",
    ] {
        if let Some(value) = env.var(name) {
            isolated.set(name, value);
        }
    }
    let program = paths::find_git(&isolated).ok()?;
    let program = std::fs::canonicalize(program).ok()?;
    if comparison_path(&program).starts_with(comparison_path(root)) {
        return None;
    }
    let vars: Vec<_> = isolated
        .vars()
        .map(|(name, value)| (name.into(), value.into()))
        .collect();
    let output = run_tree(
        &TreeRun {
            program: &program,
            args: &[
                OsStr::new("rev-parse"),
                OsStr::new("--path-format=absolute"),
                OsStr::new("--git-common-dir"),
                OsStr::new("--show-toplevel"),
            ],
            env: &vars,
            cwd: root,
            deadline: Duration::from_secs(30),
            stdout_limit: 64 * 1024,
            stderr_limit: 64 * 1024,
            grace: Duration::from_millis(250),
        },
        cancel,
    )
    .ok()?;
    if !output.status.success() {
        return None;
    }
    let mut lines = output
        .stdout
        .strip_suffix(b"\n")?
        .split(|&byte| byte == b'\n');
    let mut path = || {
        let line = lines.next()?;
        let result = paths::native_git_path(line.strip_suffix(b"\r").unwrap_or(line)).ok()?;
        result.is_absolute().then_some(result)
    };
    let (common, top) = (path()?, path()?);
    if lines.next().is_some() {
        return None;
    }
    Some((
        paths::canonical_folder(&common).ok()?,
        paths::canonical_folder(&top).ok()?,
    ))
}
