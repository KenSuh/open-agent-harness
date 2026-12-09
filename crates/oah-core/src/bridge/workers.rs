mod process;

use super::{BridgeError, device_file, read_device, save_device};
use crate::{
    fsx::{self, FileLock, LockOptions},
    paths::{self, Env, ProjectKind},
    proc::resolve::{self, Resolution, Resolved, Rule},
};
use serde::{Deserialize, Serialize};
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Scope {
    Repository(PathBuf),
    Folder(PathBuf),
}

#[derive(Debug, Clone, Copy)]
pub enum WorkerAccess {
    Status,
    Allow,
    Revoke,
}

#[derive(Serialize)]
pub struct WorkerStatus {
    root: PathBuf,
    allowed: bool,
}

#[derive(Serialize, Deserialize)]
struct Launch {
    scope: Scope,
    created: u64,
}

struct LaunchFile(PathBuf);

impl Drop for LaunchFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

const SUPPORTED: bool = cfg!(any(target_os = "macos", windows));

pub fn worker_access(env: &Env, action: WorkerAccess) -> Result<WorkerStatus, BridgeError> {
    if !SUPPORTED {
        return Err(BridgeError::invalid(
            "Gemini Bridge workers require local macOS or Windows.",
        ));
    }
    let file = device_file(env)?;
    let _lock = match action {
        WorkerAccess::Status => None,
        WorkerAccess::Allow | WorkerAccess::Revoke => {
            if !super::session::interactive_owner(env) {
                return Err(BridgeError::invalid(
                    "Change worker access from a supported local interactive terminal.",
                ));
            }
            std::fs::create_dir_all(device_folder(&file)).map_err(BridgeError::io)?;
            Some(FileLock::acquire(&file, LockOptions::default())?)
        }
    };
    let (root, scope) = project_scope(env)?;
    let mut state = read_device(&file)?;
    let allowed = state.worker_projects.contains(&scope);
    match action {
        WorkerAccess::Allow if !allowed => state.worker_projects.push(scope.clone()),
        WorkerAccess::Revoke if allowed => state.worker_projects.retain(|entry| entry != &scope),
        _ => return Ok(WorkerStatus { root, allowed }),
    }
    state.generation = state.generation.wrapping_add(1);
    save_device(&file, &state)?;
    Ok(WorkerStatus {
        root,
        allowed: state.worker_projects.contains(&scope),
    })
}

pub fn run_worker(env: &Env, agent: &str, args: &[OsString]) -> Result<ExitStatus, BridgeError> {
    if !matches!(agent, "claude" | "codex" | "agy") {
        return Err(BridgeError::invalid(
            "Choose Claude Code, Codex or Antigravity.",
        ));
    }
    let Resolved { argv, .. } = resolve_command(env, agent)?;
    let (program, prefix) = argv
        .split_first()
        .ok_or_else(|| BridgeError::invalid("The agent command is empty."))?;
    let _launch = if remote_or_relocated(args) {
        None
    } else {
        enroll(env)?
    };
    Command::new(program)
        .args(prefix)
        .args(args)
        .current_dir(env.cwd())
        .status()
        .map_err(BridgeError::io)
}

fn remote_or_relocated(args: &[OsString]) -> bool {
    args.iter().any(|argument| {
        let text = argument.to_string_lossy();
        let flag = text.split('=').next().unwrap_or_default();
        matches!(
            flag,
            "--remote"
                | "--remote-control"
                | "--remote-agent"
                | "--cloud"
                | "--environment"
                | "--teleport"
                | "--remote-auth-token-env"
                | "--cd"
                | "remote-control"
                | "cloud"
        ) || (flag.starts_with("-C") && !flag.starts_with("--"))
    })
}

fn enroll(env: &Env) -> Result<Option<LaunchFile>, BridgeError> {
    if !SUPPORTED {
        return Ok(None);
    }
    let file = device_file(env)?;
    let state = read_device(&file)?;
    if !state.enabled || state.worker_projects.is_empty() {
        return Ok(None);
    }
    let Ok((_, scope)) = project_scope(env) else {
        return Ok(None);
    };
    if !state.worker_projects.contains(&scope) {
        return Ok(None);
    }
    let lineage = process::lineage();
    let Some(owner) = lineage
        .first()
        .filter(|owner| owner.pid == std::process::id())
    else {
        return Err(BridgeError::invalid(
            "OAH could not verify the local agent launcher.",
        ));
    };
    let path = receipt_path(&file, owner.pid);
    let receipt = Launch {
        scope,
        created: owner.created,
    };
    let contents = serde_json::to_vec(&receipt)
        .map_err(|_| BridgeError::state("Cannot encode local worker receipt."))?;
    fsx::write_atomic(&path, &contents)?;
    Ok(Some(LaunchFile(path)))
}

pub(super) fn authorized(env: &Env) -> bool {
    let Ok(device) = device_file(env) else {
        return false;
    };
    let Ok(state) = read_device(&device) else {
        return false;
    };
    if !SUPPORTED || !state.enabled || state.worker_projects.is_empty() {
        return false;
    }
    let Ok((_, scope)) = project_scope(env) else {
        return false;
    };
    if !state.worker_projects.contains(&scope) {
        return false;
    }
    let Ok(executable) = std::env::current_exe().and_then(std::fs::canonicalize) else {
        return false;
    };
    process::lineage().iter().skip(1).any(|ancestor| {
        read_receipt(&receipt_path(&device, ancestor.pid)).is_some_and(|receipt| {
            receipt.created == ancestor.created
                && receipt.scope == scope
                && std::fs::canonicalize(&ancestor.image).is_ok_and(|path| path == executable)
        })
    })
}

fn read_receipt(path: &Path) -> Option<Launch> {
    let (file, metadata) = fsx::open_regular(path).ok()?;
    if metadata.len() > 64 * 1024 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(65_537).read_to_end(&mut bytes).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn receipt_path(device: &Path, launcher: u32) -> PathBuf {
    device.with_file_name(format!("gemini-worker-{launcher}.json"))
}

fn device_folder(device: &Path) -> &Path {
    device.parent().expect("device file is inside OAH home")
}

fn project_scope(env: &Env) -> Result<(PathBuf, Scope), BridgeError> {
    let mut git_env = env.clone();
    for (key, _) in env.vars() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            git_env.remove(key);
        }
    }
    let project = paths::locate_project(&git_env, env.cwd())?;
    let root = paths::canonical_folder(&project.root)?;
    let scope = match project.kind {
        ProjectKind::Git { common_dir } => {
            let common = paths::canonical_folder(&common_dir)?;
            if !registered_worktree(&git_env, &common, &root)? {
                return Err(BridgeError::invalid(
                    "OAH could not verify this Git worktree's project.",
                ));
            }
            Scope::Repository(common)
        }
        ProjectKind::Folder { .. } => Scope::Folder(root.clone()),
    };
    Ok((root, scope))
}

fn registered_worktree(env: &Env, common: &Path, root: &Path) -> Result<bool, BridgeError> {
    let git = resolve_command(env, "git")?;
    if git.argv.len() != 1 {
        return Ok(false);
    }
    let output = crate::proc::run_args(
        env,
        &git.source,
        &[
            OsStr::new("--git-dir"),
            common.as_os_str(),
            OsStr::new("worktree"),
            OsStr::new("list"),
            OsStr::new("--porcelain"),
            OsStr::new("-z"),
        ],
        Duration::from_secs(5),
        512 * 1024,
    )
    .map_err(|_| BridgeError::invalid("Git could not list its registered worktrees."))?;
    Ok(output.status.success()
        && output.stdout.split(|byte| *byte == 0).any(|field| {
            field
                .strip_prefix(b"worktree ")
                .and_then(|path| std::str::from_utf8(path).ok())
                .and_then(|path| paths::canonical_folder(Path::new(path)).ok())
                .is_some_and(|path| path == root)
        }))
}

fn resolve_command(env: &Env, name: &str) -> Result<Resolved, BridgeError> {
    match resolve::resolve(env, name, Rule::host()) {
        Resolution::Found(program) => Ok(program),
        _ => Err(BridgeError::invalid(format!(
            "Install {name} and add it to PATH."
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_registered_linked_worktree_shares_a_grant_with_its_project() {
        let fixture = tempfile::tempdir().unwrap();
        let main = fixture.path().join("origin");
        let linked = fixture.path().join("linked");
        let impostor = fixture.path().join("impostor");
        std::fs::create_dir(&main).unwrap();
        std::fs::create_dir(&impostor).unwrap();
        let git = |args: &[&OsStr]| {
            let reply = Command::new("git")
                .args(args)
                .current_dir(&main)
                .output()
                .unwrap();
            assert!(
                reply.status.success(),
                "{}",
                String::from_utf8_lossy(&reply.stderr)
            );
        };
        git(&["init".as_ref(), "-q".as_ref()]);
        git(&[
            "-c".as_ref(),
            "user.name=Example".as_ref(),
            "-c".as_ref(),
            "user.email=example@example.com".as_ref(),
            "-c".as_ref(),
            "commit.gpgsign=false".as_ref(),
            "commit".as_ref(),
            "--allow-empty".as_ref(),
            "-m".as_ref(),
            "initial".as_ref(),
        ]);
        git(&[
            "worktree".as_ref(),
            "add".as_ref(),
            "--detach".as_ref(),
            linked.as_os_str(),
        ]);
        std::fs::write(
            impostor.join(".git"),
            format!("gitdir: {}\n", main.join(".git").display()),
        )
        .unwrap();

        let env = |folder: &Path| {
            let mut env = Env::new(folder).unwrap();
            for (key, value) in std::env::vars_os() {
                env.set(key, value);
            }
            env
        };
        assert_eq!(
            project_scope(&env(&main)).unwrap().1,
            project_scope(&env(&linked)).unwrap().1
        );
        assert!(project_scope(&env(&impostor)).is_err());
    }
}
