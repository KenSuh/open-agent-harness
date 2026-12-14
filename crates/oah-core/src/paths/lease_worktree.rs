//! Read-only Git identity check for the worktree recorded in a lease.

use super::{Env, absolute_in, canonical_folder, find_git, native_git_path};
use crate::proc;
use std::ffi::OsStr;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

const GIT_TIMEOUT: Duration = Duration::from_secs(30);
const GIT_OUTPUT_LIMIT: usize = 16 * 1024 * 1024;

/// The observation that prevented verification of the recorded worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LeaseWorktreeError {
    /// The recorded path is missing, inaccessible, or unusable as a directory.
    NotDirectory,
    /// Git did not supply an unambiguous absolute root or common directory.
    GitProbe,
    /// One of the directories could not be resolved.
    UnresolvedPath,
    /// The recorded path has a different resolved root or an incompatible root spelling.
    RootMismatch,
    /// Git's common directory has a different resolved location or spelling.
    CommonDirMismatch,
    /// Git did not supply a usable worktree registration list.
    RegistrationUnavailable,
    /// The recorded spelling is absent from the list.
    NotRegistered,
}

impl fmt::Display for LeaseWorktreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotDirectory => "cannot open the recorded worktree as a directory",
            Self::GitProbe => "cannot determine the recorded worktree's Git paths",
            Self::UnresolvedPath => "cannot resolve a worktree identity path",
            Self::RootMismatch => "the recorded path is not the Git worktree root",
            Self::CommonDirMismatch => "the recorded worktree belongs to another repository",
            Self::RegistrationUnavailable => {
                "cannot determine the current Git worktree registrations"
            }
            Self::NotRegistered => "the recorded path is not registered as a Git worktree",
        })
    }
}

impl std::error::Error for LeaseWorktreeError {}

/// Verifies the recorded path against the caller's independently discovered Git common directory.
/// Relative inputs are interpreted from [`Env::cwd`]. On Unix, both the root and common directory
/// comparisons expand symlinks and preserve case and Unicode spelling of ordinary components.
/// On Windows, both comparisons require matching path components alongside filesystem resolution.
/// Junction and alternate path forms still need runtime parity checks.
/// Registration compares the recorded spelling using native path components without resolving links.
/// Git root and common-directory probes require unambiguous UTF-8. Unix registration fields
/// retain native bytes, with non-UTF-8 Python parity still unverified.
/// This is an observation of Git and the filesystem at the time of the check.
///
/// # Errors
///
/// Returns [`LeaseWorktreeError`] for a mismatch or an inconclusive filesystem or Git probe.
pub fn verify_lease_worktree(
    env: &Env,
    recorded: &Path,
    expected_common_dir: &Path,
) -> Result<(), LeaseWorktreeError> {
    let worktree = absolute_in(env, recorded);
    if !worktree.is_absolute() || !worktree.is_dir() {
        return Err(LeaseWorktreeError::NotDirectory);
    }
    let expected_common_dir = absolute_in(env, expected_common_dir);
    if !expected_common_dir.is_absolute() {
        return Err(LeaseWorktreeError::UnresolvedPath);
    }

    let git = Git {
        env,
        executable: find_git(env).map_err(|_| LeaseWorktreeError::GitProbe)?,
    };
    let root = git.path(&worktree, &["rev-parse", "--show-toplevel"])?;
    if !same_resolved_directory(&root, &worktree)? {
        return Err(LeaseWorktreeError::RootMismatch);
    }
    let common_dir = git.path(
        &root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    if !same_resolved_directory(&common_dir, &expected_common_dir)? {
        return Err(LeaseWorktreeError::CommonDirMismatch);
    }

    let registrations = git
        .output(&worktree, &["worktree", "list", "--porcelain", "-z"])
        .ok_or(LeaseWorktreeError::RegistrationUnavailable)?;
    if !contains_registration(&registrations, &worktree)? {
        return Err(LeaseWorktreeError::NotRegistered);
    }
    Ok(())
}

fn same_resolved_directory(reported: &Path, expected: &Path) -> Result<bool, LeaseWorktreeError> {
    // A filesystem can rewrite component spelling during canonicalization. The Python verifier
    // compares resolved spellings, so physical agreement alone cannot establish identity.
    let physical_path =
        |path: &Path| canonical_folder(path).map_err(|_| LeaseWorktreeError::UnresolvedPath);
    if physical_path(reported)? != physical_path(expected)? {
        return Ok(false);
    }
    if reported == expected {
        return Ok(true);
    }
    #[cfg(unix)]
    {
        let resolved_spelling = |path: &Path| -> Result<PathBuf, LeaseWorktreeError> {
            let mut spelling = PathBuf::new();
            let mut links_left = 40;
            resolve_spelling_components(path, &mut spelling, &mut links_left)?;
            Ok(spelling)
        };
        Ok(resolved_spelling(reported)? == resolved_spelling(expected)?)
    }
    #[cfg(not(unix))]
    Ok(false)
}

#[cfg(unix)]
fn resolve_spelling_components(
    path: &Path,
    spelling: &mut PathBuf,
    links_left: &mut u8,
) -> Result<(), LeaseWorktreeError> {
    use crate::fsx::links::{Entry, inspect};
    use LeaseWorktreeError::UnresolvedPath;
    use std::path::Component;

    for component in path.components() {
        match component {
            Component::RootDir => spelling.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                spelling.pop();
            }
            Component::Prefix(_) => return Err(UnresolvedPath),
            Component::Normal(name) => {
                spelling.push(name);
                match inspect(spelling).map_err(|_| UnresolvedPath)? {
                    Entry::Directory => {}
                    Entry::Symlink { target } => {
                        *links_left = links_left.checked_sub(1).ok_or(UnresolvedPath)?;
                        spelling.pop();
                        resolve_spelling_components(&target, spelling, links_left)?;
                    }
                    Entry::Missing | Entry::Junction { .. } | Entry::File | Entry::Other => {
                        return Err(UnresolvedPath);
                    }
                }
            }
        }
    }
    Ok(())
}

struct Git<'a> {
    env: &'a Env,
    executable: PathBuf,
}

impl Git<'_> {
    fn output(&self, cwd: &Path, args: &[&str]) -> Option<Vec<u8>> {
        let mut argv = vec![OsStr::new("-C"), cwd.as_os_str()];
        argv.extend(args.iter().map(OsStr::new));
        let output = proc::run_args(
            self.env,
            &self.executable,
            &argv,
            GIT_TIMEOUT,
            GIT_OUTPUT_LIMIT,
        )
        .ok()?;
        output.status.success().then_some(output.stdout)
    }

    fn path(&self, cwd: &Path, args: &[&str]) -> Result<PathBuf, LeaseWorktreeError> {
        use LeaseWorktreeError::GitProbe;

        // Each rev-parse call emits one path. An interior newline can belong to that path.
        let stdout = self.output(cwd, args).ok_or(GitProbe)?;
        let bytes = stdout.strip_suffix(b"\n").ok_or(GitProbe)?;
        let bytes = if cfg!(windows) {
            bytes.strip_suffix(b"\r").unwrap_or(bytes)
        } else {
            bytes
        };
        // Released Python decodes these probes with replacement and strips whitespace.
        // A path that would change under that transformation cannot establish parity.
        let text = std::str::from_utf8(bytes).map_err(|_| GitProbe)?;
        let stripped =
            text.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c));
        if stripped != text || bytes.contains(&0) {
            return Err(GitProbe);
        }
        let path = native_git_path(bytes).map_err(|_| GitProbe)?;
        if !path.is_absolute() {
            return Err(GitProbe);
        }
        Ok(path)
    }
}

fn contains_registration(stdout: &[u8], worktree: &Path) -> Result<bool, LeaseWorktreeError> {
    use LeaseWorktreeError::RegistrationUnavailable;

    // Each record starts with a worktree field and ends with an empty field.
    let stdout = stdout.strip_suffix(b"\0").ok_or(RegistrationUnavailable)?;
    let mut fields = stdout.split(|byte| *byte == 0);
    let mut found = false;
    while let Some(field) = fields.next() {
        let path = field
            .strip_prefix(b"worktree ")
            .ok_or(RegistrationUnavailable)?;
        let path = native_git_path(path).map_err(|_| RegistrationUnavailable)?;
        if !path.is_absolute() {
            return Err(RegistrationUnavailable);
        }
        let end = fields
            .by_ref()
            .find(|field| field.is_empty() || field.starts_with(b"worktree "));
        if !end.is_some_and(<[u8]>::is_empty) {
            return Err(RegistrationUnavailable);
        }

        if path == worktree && has_double_slash_root(&path) == has_double_slash_root(worktree) {
            if found {
                return Err(RegistrationUnavailable);
            }
            found = true;
        }
    }
    Ok(found)
}

fn has_double_slash_root(path: &Path) -> bool {
    let bytes = path.as_os_str().as_encoded_bytes();
    // POSIX pathlib distinguishes a root of exactly two slashes from a single slash.
    cfg!(unix) && bytes.starts_with(b"//") && !bytes.starts_with(b"///")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_registrations_do_not_establish_identity() {
        let root = if cfg!(windows) {
            "C:/recorded"
        } else {
            "/recorded"
        };
        for stdout in [
            format!("worktree {root}\0HEAD abc\0"),
            format!("worktree {root}\0\0worktree relative\0\0"),
            format!("HEAD abc\0worktree {root}\0\0"),
            format!("worktree {root}\0\0worktree {root}\0\0"),
        ] {
            assert_eq!(
                contains_registration(stdout.as_bytes(), Path::new(root)),
                Err(LeaseWorktreeError::RegistrationUnavailable),
                "{stdout:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_non_utf8_registration_preserves_its_bytes() {
        use std::os::unix::ffi::OsStrExt;

        let stdout = b"worktree /main\0HEAD abc\0\0worktree /bad-\xff\0HEAD def\0\0";
        let native = Path::new(OsStr::from_bytes(b"/bad-\xff"));
        assert_eq!(contains_registration(stdout, native), Ok(true));
        assert_eq!(
            contains_registration(stdout, Path::new("/bad-\u{fffd}")),
            Ok(false)
        );
    }
}
