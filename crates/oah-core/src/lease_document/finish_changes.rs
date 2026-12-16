use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::intent::read::read_only_env;
use crate::paths::{Env, verify_lease_worktree};

use super::LeaseWriteError;
use super::start::baseline::{DIFF, Git, UNKNOWN, path_names};

/// List changes since lease start in its registered worktree, independent of the caller's checkout.
/// `common_dir` is the caller's independently discovered Git common directory. Pass the dirty
/// baseline in stored member order, or `None` for a lease without a baseline.
/// The result lists committed changes first, then staged, unstaged and untracked. With a baseline,
/// it also considers gitlinks and then the remaining baseline paths. Each path occurs once.
pub fn lease_changed_files(
    env: &Env,
    common_dir: &Path,
    recorded_worktree: &Path,
    head_at_start: Option<&str>,
    dirty_at_start: Option<&[(String, String)]>,
    scope: &[String],
) -> Result<Vec<String>, LeaseWriteError> {
    lease_changed_files_with_untracked(
        env,
        common_dir,
        recorded_worktree,
        head_at_start,
        dirty_at_start,
        scope,
        None,
    )
}

pub(super) fn lease_changed_files_with_untracked(
    env: &Env,
    common_dir: &Path,
    recorded_worktree: &Path,
    head_at_start: Option<&str>,
    dirty_at_start: Option<&[(String, String)]>,
    scope: &[String],
    untracked: Option<&[u8]>,
) -> Result<Vec<String>, LeaseWriteError> {
    let env = read_only_env(env);
    let root = env.cwd().join(recorded_worktree);
    let invalid_worktree = || {
        LeaseWriteError::new(
            "OAH_LEASE_WORKTREE_INVALID",
            format!(
                "recorded worktree {} is missing or no longer belongs to this repository; \
                 restore that worktree before finishing, or explicitly release the lease",
                recorded_worktree.display()
            ),
        )
    };
    if !root.is_dir() {
        return Err(invalid_worktree());
    }
    let git = Git::new(&env)?.with_untracked(&root, untracked);
    verify_lease_worktree(&env, recorded_worktree, common_dir).map_err(|_| invalid_worktree())?;
    let current_head = git.head(&root)?;
    let committed = match (head_at_start, current_head.as_deref()) {
        (Some(_), None) => {
            return Err(LeaseWriteError::new(
                "OAH_LEASE_WORKTREE_INVALID",
                format!(
                    "{}: HEAD disappeared since lease start; \
                     restore the recorded worktree history before finishing",
                    recorded_worktree.display()
                ),
            ));
        }
        (Some(start), Some(head)) if is_git_oid(start) => {
            git.inventory(&root, &[DIFF, &[start, head, "--"]].concat())?
        }
        (Some(_), Some(_)) => {
            return Err(LeaseWriteError::new(
                "OAH_GIT_MISSING",
                format!(
                    "git failed while listing changes in {}: the recorded HEAD is not a Git object ID",
                    root.display()
                ),
            ));
        }
        (None, Some(head)) => {
            git.inventory(&root, &["ls-tree", "-r", "--name-only", "-z", head])?
        }
        (None, None) => Vec::new(),
    };

    let mut seen = HashSet::new();
    let mut changed: Vec<_> = path_names(&committed)
        .filter(|name| seen.insert(name.clone()))
        .collect();
    if let Some(baseline) = dirty_at_start {
        let requested: Vec<_> = baseline.iter().map(|(path, _)| path.clone()).collect();
        let prior: HashMap<_, _> = baseline
            .iter()
            .map(|(path, hash)| (path.as_str(), hash))
            .collect();
        let (candidates, current) = git.snapshot_paths(&root, Some(&requested), scope)?;
        changed.extend(candidates.into_iter().chain(requested).filter(|name| {
            if !seen.insert(name.clone()) {
                return false;
            }
            prior.get(name.as_str()).is_none_or(|digest| {
                digest.as_str() == UNKNOWN
                    || current.as_ref().and_then(|paths| paths.get(name)) != Some(*digest)
            })
        }));
    } else {
        changed.extend(
            git.dirty_paths(&root)?
                .into_iter()
                .filter(|name| seen.insert(name.clone())),
        );
    }
    Ok(changed)
}

/// Check whether `path` was present in the recorded HEAD's tree. Use the same worktree verified by
/// [`lease_changed_files`]. An unborn start or an unavailable object returns `false`.
pub fn lease_path_existed_at_start(
    env: &Env,
    recorded_worktree: &Path,
    head_at_start: Option<&str>,
    path: &str,
) -> Result<bool, LeaseWriteError> {
    let Some(head) = head_at_start.filter(|head| is_git_oid(head)) else {
        return Ok(false);
    };
    let env = read_only_env(env);
    let root = env.cwd().join(recorded_worktree);
    let object = format!("{head}:{path}");
    let output = Git::new(&env)?.run(&root, &["cat-file", "-e", &object], 64 * 1024)?;
    Ok(output.status.success())
}

fn is_git_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}
