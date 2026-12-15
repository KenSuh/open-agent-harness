use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::fsx::open_regular;
use crate::fsx::skill_publish::{Folder, ProjectRoot};
use crate::paths::{Env, canonical_folder, find_git, native_git_path, user_home};
use crate::proc::{
    Output,
    tree::{TreeError, TreeRun, run_tree_input},
};
use crate::tasks::CancelToken;

use super::super::wiki_state::git_marker;
use super::{Error, git_format, lower_hex};

const META_LIMIT: usize = 16 << 10;
pub(super) const TREE_LIMIT: usize = 16 << 20;
const STDERR_LIMIT: usize = 16 << 10;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Store {
    pub(super) common: PathBuf,
    stamp: String,
}

pub(super) struct Git<'a> {
    program: PathBuf,
    env: Vec<(OsString, OsString)>,
    root: &'a Path,
    dir: PathBuf,
    pin: Folder,
    common: PathBuf,
    cancel: &'a CancelToken,
    deadline: Instant,
}

impl<'a> Git<'a> {
    pub(super) fn open(
        env: &Env,
        root: &'a Path,
        common: &Path,
        cancel: &'a CancelToken,
        deadline: Instant,
    ) -> Result<Self, Error> {
        let common = canonical_folder(common).map_err(|_| Error::Worktree)?;
        let dir = worktree_git_dir(root, &common)?;
        let home = user_home(env).map_err(|_| Error::Worktree)?;
        let pin = ProjectRoot::open(&dir, &home)
            .and_then(|root| root.folder())
            .map_err(|_| Error::Worktree)?;
        let reader = Self {
            program: find_git(env).map_err(|_| Error::GitUnavailable)?,
            env: git_env(env),
            root,
            dir,
            pin,
            common,
            cancel,
            deadline,
        };
        reader.verify()?;
        Ok(reader)
    }

    pub(super) fn verify(&self) -> Result<(), Error> {
        if worktree_git_dir(self.root, &self.common)? != self.dir {
            return Err(Error::Worktree);
        }
        let actual = self.required(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
        let actual = path_from_bytes(line(&actual)?)?;
        if !actual.is_absolute()
            || canonical_folder(&actual).map_err(|_| Error::Worktree)? != self.common
        {
            return Err(Error::Worktree);
        }
        Ok(())
    }

    pub(super) fn store(&self) -> Result<Store, Error> {
        Ok(Store {
            common: self.common.clone(),
            stamp: self.pin.stamp().map_err(|_| Error::Worktree)?,
        })
    }

    pub(super) fn format(&self) -> Result<Vec<u8>, Error> {
        self.required(&["rev-parse", "--show-object-format"])
    }

    pub(super) fn blobs(&self, input: &[u8], limit: usize) -> Result<Vec<u8>, Error> {
        let output = self.run_input(&["cat-file", "--batch"], limit, input)?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(Error::GitFailed)
        }
    }

    pub(super) fn head(&self) -> Result<String, Error> {
        let output = self.run(&["rev-parse", "--verify", "--quiet", "HEAD"], META_LIMIT)?;
        if output.status.success() {
            let head = object_id(&output.stdout)?;
            if self.peel(&head, "commit")?.as_deref() != Some(&head) {
                return Err(Error::GitOutput);
            }
            return Ok(head);
        }
        if quiet_exit_one(&output) {
            let reference = self.required(&["symbolic-ref", "--quiet", "HEAD"])?;
            let reference = std::str::from_utf8(line(&reference)?).map_err(|_| Error::GitOutput)?;
            if !reference.starts_with("refs/heads/") {
                return Err(Error::GitOutput);
            }
            let refs = self.required(&[
                "for-each-ref",
                "--count=1",
                "--format=%(refname)",
                "--",
                reference,
            ])?;
            if refs.is_empty() {
                return Err(Error::NoSnapshot);
            }
        }
        Err(Error::GitFailed)
    }

    pub(super) fn commit(&self, head: &str, requested: Option<&str>) -> Result<String, Error> {
        let Some(commit) = requested.filter(|&commit| commit != head) else {
            return Ok(head.to_owned());
        };
        if !lower_hex(commit, head.len()) || self.peel(commit, "commit")?.as_deref() != Some(commit)
        {
            return Err(Error::NoSnapshot);
        }
        let output = self.run(&["merge-base", "--is-ancestor", commit, head], META_LIMIT)?;
        if output.status.success() && output.stdout.is_empty() {
            Ok(commit.to_owned())
        } else if quiet_exit_one(&output) {
            Err(Error::NoSnapshot)
        } else {
            Err(Error::GitFailed)
        }
    }

    pub(super) fn tree(&self, commit: &str) -> Result<String, Error> {
        self.peel(commit, "tree")?
            .filter(|tree| tree.len() == commit.len())
            .ok_or(Error::GitOutput)
    }

    pub(super) fn list(&self, tree: &str, prefix: &str, limit: usize) -> Result<Vec<u8>, Error> {
        let output = self.run(
            &[
                "ls-tree",
                "-r",
                "-z",
                "-l",
                "--full-tree",
                tree,
                "--",
                prefix,
            ],
            limit,
        )?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(Error::GitFailed)
        }
    }

    fn peel(&self, oid: &str, kind: &str) -> Result<Option<String>, Error> {
        let revision = format!("{oid}^{{{kind}}}");
        let output = self.run(&["rev-parse", "--verify", "--quiet", &revision], META_LIMIT)?;
        if output.status.success() {
            object_id(&output.stdout).map(Some)
        } else if quiet_exit_one(&output) {
            Ok(None)
        } else {
            Err(Error::GitFailed)
        }
    }

    fn required(&self, args: &[&str]) -> Result<Vec<u8>, Error> {
        let output = self.run(args, META_LIMIT)?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(Error::GitFailed)
        }
    }

    fn run(&self, args: &[&str], stdout_limit: usize) -> Result<Output, Error> {
        self.run_input(args, stdout_limit, &[])
    }

    fn run_input(&self, args: &[&str], stdout_limit: usize, input: &[u8]) -> Result<Output, Error> {
        self.pin.check().map_err(|_| Error::Worktree)?;
        let deadline = super::remaining(self.cancel, self.deadline)?;
        let mut argv = vec![
            OsStr::new("--no-pager"),
            OsStr::new("--literal-pathspecs"),
            OsStr::new("-c"),
            OsStr::new("core.fsmonitor=false"),
            OsStr::new("-c"),
            OsStr::new("core.commitGraph=false"),
            OsStr::new("-c"),
            OsStr::new("advice.graftFileDeprecated=false"),
            OsStr::new("--git-dir"),
            self.dir.as_os_str(),
            OsStr::new("--work-tree"),
            self.root.as_os_str(),
        ];
        argv.extend(args.iter().map(OsStr::new));
        let output = run_git(
            &TreeRun {
                program: &self.program,
                args: &argv,
                env: &self.env,
                cwd: self.root,
                deadline,
                stdout_limit,
                stderr_limit: STDERR_LIMIT,
                grace: Duration::ZERO,
            },
            self.cancel,
            input,
        )?;
        super::remaining(self.cancel, self.deadline)?;
        self.pin.check().map_err(|_| Error::Worktree)?;
        if output.stderr.is_empty() {
            Ok(output)
        } else {
            Err(Error::GitFailed)
        }
    }
}

pub(in crate::project_tools) fn run_git(
    run: &TreeRun<'_>,
    cancel: &CancelToken,
    input: &[u8],
) -> Result<Output, Error> {
    run_tree_input(run, cancel, input).map_err(|error| match error {
        TreeError::Cancelled => Error::Cancelled,
        TreeError::Timeout => Error::TimedOut,
        TreeError::TooLarge => Error::GitOutputLimit,
        TreeError::NotAbsolute | TreeError::Spawn(_) => Error::GitUnavailable,
        TreeError::Wait(_) => Error::GitFailed,
    })
}

fn quiet_exit_one(output: &Output) -> bool {
    output.status.code() == Some(1) && output.stdout.is_empty()
}

fn line(bytes: &[u8]) -> Result<&[u8], Error> {
    let bytes = bytes.strip_suffix(b"\n").ok_or(Error::GitOutput)?;
    single_line(bytes)
}

fn single_line(bytes: &[u8]) -> Result<&[u8], Error> {
    let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
    if bytes.is_empty() || bytes.iter().any(|byte| matches!(byte, 0 | b'\n' | b'\r')) {
        return Err(Error::GitOutput);
    }
    Ok(bytes)
}

fn object_id(bytes: &[u8]) -> Result<String, Error> {
    let oid = std::str::from_utf8(line(bytes)?).map_err(|_| Error::GitOutput)?;
    git_format(oid).ok_or(Error::GitOutput)?;
    Ok(oid.to_owned())
}

fn path_from_bytes(bytes: &[u8]) -> Result<PathBuf, Error> {
    native_git_path(bytes).map_err(|_| Error::Worktree)
}

fn read_marker(path: &Path) -> Result<Vec<u8>, Error> {
    let (file, _) = open_regular(path).map_err(|_| Error::Worktree)?;
    let mut bytes = Vec::new();
    file.take((META_LIMIT + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Worktree)?;
    if bytes.len() > META_LIMIT {
        return Err(Error::Worktree);
    }
    let end = bytes
        .iter()
        .rposition(|b| !matches!(b, b'\n' | b'\r'))
        .ok_or(Error::Worktree)?;
    bytes.truncate(end + 1);
    single_line(&bytes).map_err(|_| Error::Worktree)?;
    Ok(bytes)
}

fn worktree_git_dir(root: &Path, common: &Path) -> Result<PathBuf, Error> {
    let marker = root.join(".git");
    if git_marker(root).map_err(|_| Error::Worktree)?.is_dir() {
        return (marker == common).then_some(marker).ok_or(Error::Worktree);
    }

    let target = read_marker(&marker)?;
    let target = target.strip_prefix(b"gitdir: ").ok_or(Error::Worktree)?;
    if target.is_empty() {
        return Err(Error::Worktree);
    }
    let dir =
        canonical_folder(&root.join(path_from_bytes(target)?)).map_err(|_| Error::Worktree)?;
    if dir.parent() != Some(common.join("worktrees").as_path()) {
        return Err(Error::Worktree);
    }

    let backlink = dir.join(path_from_bytes(&read_marker(&dir.join("gitdir"))?)?);
    let backlink_root =
        canonical_folder(backlink.parent().ok_or(Error::Worktree)?).map_err(|_| Error::Worktree)?;
    if backlink.file_name() != Some(OsStr::new(".git")) || backlink_root != root {
        return Err(Error::Worktree);
    }
    Ok(dir)
}

pub(in crate::project_tools) fn git_env(env: &Env) -> Vec<(OsString, OsString)> {
    let keep = [
        "PATH",
        "SYSTEMROOT",
        "SYSTEMDRIVE",
        "WINDIR",
        "TEMP",
        "TMP",
        "TMPDIR",
    ];
    let null = if cfg!(windows) { "nul" } else { "/dev/null" };
    keep.into_iter()
        .filter_map(|name| env.var(name).map(|value| (name.into(), value.to_owned())))
        .chain(
            [
                ("LC_ALL", "C"),
                ("GIT_CONFIG_NOSYSTEM", "1"),
                ("GIT_CONFIG_GLOBAL", null),
                ("GIT_NO_REPLACE_OBJECTS", "1"),
                ("GIT_GRAFT_FILE", null),
                ("GIT_NO_LAZY_FETCH", "1"),
                ("GIT_OPTIONAL_LOCKS", "0"),
                ("GIT_TERMINAL_PROMPT", "0"),
                ("GIT_ALLOW_PROTOCOL", ""),
            ]
            .into_iter()
            .map(|(name, value)| (name.into(), value.into())),
        )
        .collect()
}
