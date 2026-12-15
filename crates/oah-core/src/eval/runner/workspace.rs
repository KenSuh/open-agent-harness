use super::super::{
    Failure,
    channels::{self, CaseChannels, Grader},
    contains, file_error,
    grade::workspace::{git_env, materialize},
    inputs::{self, Case},
    resolved, scratch,
    snapshot::{self, read_bounded},
};
use crate::{
    fsx::{open_regular, scratch::ScratchDirectory},
    paths::{Env, find_git},
    proc,
    review::json::sha256_hex,
};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};

pub(super) struct Workspace {
    _owned: ScratchDirectory,
    pub root: PathBuf,
    pub commit: String,
}

struct Git {
    env: Env,
    program: PathBuf,
}

impl Git {
    fn new(env: &Env) -> Result<Self, Failure> {
        let env = git_env(env)?
            .with("GIT_AUTHOR_NAME", "oah eval")
            .with("GIT_AUTHOR_EMAIL", "eval@oah.invalid")
            .with("GIT_COMMITTER_NAME", "oah eval")
            .with("GIT_COMMITTER_EMAIL", "eval@oah.invalid")
            .with("GIT_AUTHOR_DATE", "2000-01-01T00:00:00+00:00")
            .with("GIT_COMMITTER_DATE", "2000-01-01T00:00:00+00:00");
        let program = find_git(&env).map_err(|_| {
            Failure::new(
                "OAH_EVAL_GIT",
                "git was not found on PATH; install git and run again",
            )
            .with_exit(69)
        })?;
        Ok(Self { env, program })
    }

    fn run(
        &self,
        cwd: &Path,
        args: &[&str],
        limit: usize,
        stdin: Option<&[u8]>,
    ) -> Result<Vec<u8>, Failure> {
        let fail = |detail| {
            Failure::new("OAH_EVAL_GIT", format!(
            "git {} failed in {}: {detail}; check that git works and the folder is writable, then run again",
            args[0], cwd.display(),
        )).with_exit(69)
        };
        let result = proc::run_args_in(
            &self.env,
            &self.program,
            args,
            Duration::from_secs(300),
            limit,
            Some(cwd),
            stdin,
        )
        .map_err(|error| fail(error.to_string()))?;
        if !result.status.success() {
            let stderr = if result.stderr.is_empty() {
                &result.stdout
            } else {
                &result.stderr
            };
            return Err(fail(
                String::from_utf8_lossy(stderr)
                    .trim()
                    .lines()
                    .next_back()
                    .unwrap_or("no output")
                    .to_owned(),
            ));
        }
        Ok(result.stdout)
    }

    fn text(&self, cwd: &Path, args: &[&str], stdin: Option<&[u8]>) -> Result<String, Failure> {
        String::from_utf8(self.run(cwd, args, 16 << 20, stdin)?)
            .map_err(|_| channels::refusal("git-blob", true))
    }
}

impl Workspace {
    pub(super) fn build(
        env: &Env,
        source: &Path,
        case: &Case,
        files: &CaseChannels,
        config: Option<&str>,
        grader: &Grader,
    ) -> Result<Self, Failure> {
        let owned = scratch(env, "oah-eval-ws-")?;
        let root = resolved(owned.environment_path());
        grader.separate(&root)?;
        let repo = root.join("repo");
        let git = Git::new(env)?;
        let mut init = vec!["init", "-q", "--template=", "--initial-branch=main"];
        if case.format == "bundle" && case.commit.len() == 64 {
            init.push("--object-format=sha256");
        }
        materialize(&root, &files.inputs).map_err(|error| prepare_error(&root, &error))?;
        git.text(&repo, &init, None)?;
        git.text(&repo, &["config", "core.autocrlf", "false"], None)?;

        let mut history = BTreeSet::from([case.commit.clone()]);
        let tree = if case.format == "bundle" {
            let bare = source.join("history.git");
            let tree = git.text(
                &bare,
                &["rev-parse", &format!("{}^{{tree}}", case.commit)],
                None,
            )?;
            let tree = tree.trim().to_owned();
            let retained = git.text(
                &bare,
                &["rev-list", "--objects", "--no-object-names", &tree],
                None,
            )?;
            let all = git.text(
                &bare,
                &[
                    "cat-file",
                    "--batch-all-objects",
                    "--batch-check=%(objectname)",
                ],
                None,
            )?;
            let retained_set: BTreeSet<_> = retained.lines().collect();
            history.extend(
                all.lines()
                    .filter(|id| !retained_set.contains(id))
                    .map(str::to_owned),
            );
            let prefix = repo.join(".git/objects/pack/pack");
            git.text(
                &bare,
                &["pack-objects", "-q", "--revs", &prefix.to_string_lossy()],
                Some(format!("{tree}\n").as_bytes()),
            )?;
            tree
        } else {
            materialize(&repo, &files.snapshot).map_err(|error| prepare_error(&repo, &error))?;
            #[cfg(windows)]
            git.text(&repo, &["config", "core.filemode", "false"], None)?;
            git.text(&repo, &["add", "-A", "-f"], None)?;
            #[cfg(windows)]
            for (name, entry) in &files.snapshot {
                if matches!(entry, snapshot::Entry::File(_, true)) {
                    git.text(&repo, &["update-index", "--chmod=+x", "--", name], None)?;
                }
            }
            git.text(&repo, &["write-tree"], None)?.trim().to_owned()
        };
        let commit = git
            .text(&repo, &["commit-tree", &tree], Some(b"Starting snapshot\n"))?
            .trim()
            .to_owned();
        git.text(&repo, &["update-ref", "refs/heads/main", &commit], None)?;
        git.text(&repo, &["reset", "-q", "--hard", &commit], None)?;
        if let Some(config) = config {
            inject_config(&repo, config).map_err(|_| Failure::new(
                "OAH_EVAL_ISOLATION",
                "the injected config destination is unsafe or unwritable; replace snapshot links and special files with regular directories/files, then run again",
            ))?;
        }
        check_workspace(case, grader, &root, &repo, &git, &history)?;
        Ok(Self {
            _owned: owned,
            root,
            commit,
        })
    }

    pub(super) fn set_runtime(&self, env: &mut Env, files: &CaseChannels) {
        env.set("OAH_EVAL_INPUTS", self.root.join("inputs"));
        env.set("OAH_EVAL_REQUIREMENT", self.root.join(&files.requirement));
        env.set("OAH_EVAL_OUTPUT", self.root.join("output"));
    }
}

fn prepare_error(path: &Path, error: &io::Error) -> Failure {
    Failure::new(
        "OAH_EVAL_WORKSPACE",
        format!(
            "cannot prepare {}: {}",
            path.display(),
            file_error(path, error)
        ),
    )
}

fn inject_config(repo: &Path, text: &str) -> io::Result<()> {
    let parent = repo.join(".oah");
    match parent.symlink_metadata() {
        Ok(meta) if inputs::linked(&meta) || !meta.is_dir() => {
            remove(&parent, &meta)?;
            fs::create_dir(&parent)?;
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(&parent)?,
        Err(error) => return Err(error),
    }
    let path = parent.join("config.toml");
    match path.symlink_metadata() {
        Ok(meta) => remove(&path, &meta)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .create_new(true)
        .write(true)
        .open(path)?
        .write_all(text.as_bytes())
}

fn remove(path: &Path, meta: &fs::Metadata) -> io::Result<()> {
    if !inputs::linked(meta) && meta.is_dir() {
        return fs::remove_dir_all(path);
    }
    #[cfg(windows)]
    if std::os::windows::fs::FileTypeExt::is_symlink_dir(&meta.file_type()) || meta.is_dir() {
        return fs::remove_dir(path);
    }
    fs::remove_file(path)
}

fn check_workspace(
    case: &Case,
    grader: &Grader,
    root: &Path,
    repo: &Path,
    git: &Git,
    history: &BTreeSet<String>,
) -> Result<(), Failure> {
    let isolation = |detail| {
        Failure::new(
            "OAH_EVAL_ISOLATION",
            format!(
                "the workspace for case {} is not isolated: {detail}. No variant was started. Remove these from the case folder or its snapshot, then run again.",
                case.id,
            ),
        )
    };
    if repo
        .join(".git/objects/info/alternates")
        .symlink_metadata()
        .is_ok()
    {
        return Err(isolation(
            "the repository borrows objects from elsewhere (.git/objects/info/alternates)".into(),
        ));
    }
    let listing = git.text(
        repo,
        &[
            "cat-file",
            "--batch-all-objects",
            "--batch-check=%(objectname) %(objecttype)",
        ],
        None,
    )?;
    let mut leaked = BTreeSet::new();
    for entry in listing.lines() {
        let (id, kind) = entry
            .split_once(' ')
            .ok_or_else(|| channels::refusal("git-blob", true))?;
        if history.contains(id) {
            leaked.insert(id);
        }
        if kind == "blob" {
            let data = git.run(repo, &["cat-file", "blob", id], snapshot::MAX_FILE, None)?;
            if channels::history(&data) {
                return Err(channels::history_refusal("git-blob"));
            }
            grader.scan("git-blob", &data)?;
        }
    }
    if let Some(first) = leaked.first() {
        return Err(isolation(format!(
            "{} object(s) from the original history, such as {first}",
            leaked.len()
        )));
    }
    let digest =
        inputs::file_digest(&case.snapshot).map_err(|_| channels::refusal("working-file", true))?;
    for path in inputs::sorted_paths(root).map_err(|_| channels::refusal("working-file", true))? {
        scan_working(&path, &path, grader, &digest)?;
    }
    Ok(())
}

fn scan_working(root: &Path, path: &Path, grader: &Grader, digest: &str) -> Result<(), Failure> {
    let unchecked = || channels::refusal("working-file", true);
    grader.scan("working-file", path.to_string_lossy().as_bytes())?;
    let meta = path.symlink_metadata().map_err(|_| unchecked())?;
    if inputs::linked(&meta) {
        let target = fs::read_link(path).map_err(|_| unchecked())?;
        grader.scan(
            "working-file",
            target.to_str().ok_or_else(unchecked)?.as_bytes(),
        )?;
        let canonical = crate::paths::canonical_folder(path).map_err(|_| unchecked())?;
        if !contains(root, &canonical) || !canonical.is_file() {
            return Err(unchecked());
        }
    } else if meta.is_dir() {
        for child in inputs::sorted_paths(path).map_err(|_| unchecked())? {
            scan_working(root, &child, grader, digest)?;
        }
    } else {
        let (file, _) = open_regular(path).map_err(|_| unchecked())?;
        let data = read_bounded(file).map_err(|_| unchecked())?;
        if sha256_hex(&data) == digest {
            return Err(channels::refusal("working-file", false));
        }
        grader.scan("working-file", &data)?;
    }
    Ok(())
}

pub(super) fn copy_result_tree(source: &Path, target: &Path) -> io::Result<()> {
    if source
        .symlink_metadata()
        .map(|meta| !meta.is_dir() || inputs::linked(&meta))?
    {
        return Err(io::Error::other(
            "a saved workspace or output root must be a regular directory",
        ));
    }
    fs::create_dir(target)?;
    for path in inputs::sorted_paths(source)? {
        let dest = target.join(path.file_name().expect("directory entry has a name"));
        let meta = path.symlink_metadata()?;
        if inputs::linked(&meta) {
            if !meta.file_type().is_symlink() {
                return Err(io::Error::other("cannot copy a reparse point"));
            }
            let link = fs::read_link(&path)?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(link, dest)?;
            #[cfg(windows)]
            if std::os::windows::fs::FileTypeExt::is_symlink_dir(&meta.file_type()) {
                std::os::windows::fs::symlink_dir(link, dest)?;
            } else {
                std::os::windows::fs::symlink_file(link, dest)?;
            }
        } else if meta.is_dir() {
            copy_result_tree(&path, &dest)?;
        } else {
            let (mut file, meta) = open_regular(&path)
                .map_err(|_| io::Error::other("saved workspace entry is not a regular file"))?;
            let mut output = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dest)?;
            io::copy(&mut file, &mut output)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                output.set_permissions(fs::Permissions::from_mode(
                    meta.permissions().mode() & 0o777,
                ))?;
            }
            #[cfg(not(unix))]
            let _ = meta;
        }
    }
    Ok(())
}
