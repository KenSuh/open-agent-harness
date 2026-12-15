use super::super::{Failure, channels, contains, inputs, os_error, resolved, scratch, snapshot};
use crate::{
    fsx::open_regular,
    paths::{Env, find_git},
    proc::{
        self,
        resolve::{self, Resolution, Rule},
        tree::{TreeError, TreeRun, run_tree_quiet},
    },
    tasks::CancelToken,
};
use inputs::TestRule;
use snapshot::{Entry, Tree};
use std::{
    ffi::OsStr,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

pub(super) enum Status {
    Passed,
    Failed,
    TimedOut,
}

impl Status {
    pub(super) fn snapshot(&self) -> &'static str {
        match self {
            Self::Passed => "passes (oracle-invalid)",
            Self::Failed => "fails",
            Self::TimedOut => "timed out (oracle-invalid)",
        }
    }

    pub(super) fn variant(&self) -> &'static str {
        match self {
            Self::Passed => "fixed",
            Self::Failed => "not-fixed",
            Self::TimedOut => "timed-out",
        }
    }
}

pub(super) struct CaseWorkspace(channels::CaseChannels);

fn workspace_error(path: &Path, error: &io::Error) -> Failure {
    Failure::new(
        "OAH_EVAL_WORKSPACE",
        format!("cannot prepare {}: {}", path.display(), os_error(error)),
    )
}

impl CaseWorkspace {
    pub(super) fn load(env: &Env, folder: PathBuf) -> Result<Self, Failure> {
        let case = inputs::load_case(folder)?;
        let source = scratch(env, "oah-eval-grade-")?;
        let tree = snapshot::load(&case, env, source.environment_path())?;
        Ok(Self(channels::CaseChannels::load(&case, tree)?))
    }

    pub(super) fn test(
        &self,
        env: &Env,
        rule: &TestRule,
        timeout: f64,
        variant: Option<&Path>,
    ) -> Result<Status, Failure> {
        let scratch = scratch(env, "oah-eval-grade-")?;
        let root = resolved(scratch.environment_path());
        let repo = root.join("repo");
        let mut clean = git_env(env)?;
        let git = find_git(&clean).map_err(|_| {
            Failure::new(
                "OAH_EVAL_GIT",
                "git was not found on PATH; install git and run again",
            )
            .with_exit(69)
        })?;
        materialize(&root, &self.0.inputs).map_err(|error| workspace_error(&root, &error))?;
        materialize(&repo, &self.0.snapshot).map_err(|error| workspace_error(&repo, &error))?;
        init_git(&clean, &git, &repo)?;
        if let Some(variant) = variant {
            replace_working_tree(variant, &repo)
                .map_err(|error| workspace_error(variant, &error))?;
        }
        clean.set("OAH_EVAL_INPUTS", root.join("inputs"));
        clean.set("OAH_EVAL_REQUIREMENT", root.join(&self.0.requirement));
        clean.set("OAH_EVAL_OUTPUT", root.join("output"));
        run_test(&clean, rule, timeout, &repo)
    }
}

pub(in crate::eval) fn git_env(env: &Env) -> Result<Env, Failure> {
    let mut clean = Env::new(env.cwd()).map_err(|error| Failure::environment(error.to_string()))?;
    for (key, value) in env.vars() {
        if !key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            clean.set(key, value);
        }
    }
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    clean.set("GIT_CONFIG_GLOBAL", null);
    clean.set("GIT_CONFIG_SYSTEM", null);
    clean.set("GIT_TERMINAL_PROMPT", "0");
    Ok(clean)
}

fn init_git(env: &Env, git: &Path, repo: &Path) -> Result<(), Failure> {
    let env = env
        .clone()
        .with("GIT_AUTHOR_DATE", "2000-01-01T00:00:00+00:00")
        .with("GIT_COMMITTER_DATE", "2000-01-01T00:00:00+00:00");
    let checked = |args: &[&str], input| {
        let failed = |detail| {
            Failure::new("OAH_EVAL_GIT", format!(
            "git {} failed in {}: {detail}; check that git works and the folder is writable, then run again",
            args[0], repo.display()
        )).with_exit(69)
        };
        let result = proc::run_args_in(
            &env,
            git,
            args,
            Duration::from_secs(300),
            1 << 20,
            Some(repo),
            input,
        )
        .map_err(|error| failed(error.to_string()))?;
        if !result.status.success() {
            return Err(failed(
                String::from_utf8_lossy(&result.stderr)
                    .trim()
                    .lines()
                    .next_back()
                    .unwrap_or("no output")
                    .to_owned(),
            ));
        }
        Ok(String::from_utf8_lossy(&result.stdout).trim().to_owned())
    };
    checked(
        &["init", "-q", "--template=", "--initial-branch=main"],
        None,
    )?;
    checked(&["config", "core.autocrlf", "false"], None)?;
    checked(&["add", "-f", "-A", "--", "."], None)?;
    let tree = checked(&["write-tree"], None)?;
    let commit = checked(
        &[
            "-c",
            "user.name=oah eval",
            "-c",
            "user.email=eval@oah.invalid",
            "-c",
            "commit.gpgSign=false",
            "commit-tree",
            &tree,
        ],
        Some(b"Starting snapshot\n".as_slice()),
    )?;
    checked(&["update-ref", "refs/heads/main", &commit], None)?;
    checked(&["reset", "-q", "--hard", &commit], None)?;
    Ok(())
}

pub(in crate::eval) fn materialize(root: &Path, tree: &Tree) -> io::Result<()> {
    for (name, entry) in tree {
        #[cfg(windows)]
        crate::review::identity::portable_paths(std::slice::from_ref(name))
            .map_err(io::Error::other)?;
        let path = root.join(name);
        match entry {
            Entry::Directory => fs::create_dir(&path)?,
            Entry::File(bytes, executable) => {
                let mut file = create(&path)?;
                file.write_all(bytes)?;
                set_exec(&file, *executable)?;
            }
            Entry::Link(_) => {}
        }
    }
    for (name, entry) in tree {
        if let Entry::Link(target) = entry {
            create_link(root, &root.join(name), Path::new(target))?;
        }
    }
    Ok(())
}

fn create(path: &Path) -> io::Result<fs::File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

fn set_exec(file: &fs::File, executable: bool) -> io::Result<()> {
    #[cfg(unix)]
    if executable {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = file.metadata()?.permissions();
        perms.set_mode(perms.mode() | 0o111);
        file.set_permissions(perms)?;
    }
    #[cfg(not(unix))]
    let _ = (file, executable);
    Ok(())
}

fn unsafe_link() -> io::Error {
    io::Error::other("workspace links must stay inside the copied files")
}

fn create_link(root: &Path, path: &Path, target: &Path) -> io::Result<()> {
    let parent = path.parent().expect("workspace link has a parent");
    let mut destination = parent.to_path_buf();
    for component in target.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(name) if !snapshot::git_metadata(&name.to_string_lossy()) => {
                #[cfg(windows)]
                crate::review::identity::portable_paths(&[name.to_string_lossy().into_owned()])
                    .map_err(io::Error::other)?;
                destination.push(name);
            }
            Component::ParentDir if destination != root => {
                destination.pop();
            }
            _ => return Err(unsafe_link()),
        }
    }
    if destination == root {
        return Err(unsafe_link());
    }
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, path);
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(target, path)
}

pub(super) fn variant_dir(path: &Path) -> Result<bool, Failure> {
    match path.symlink_metadata() {
        Ok(meta) if inputs::linked(&meta) => Err(workspace_error(path, &unsafe_link())),
        Ok(meta) => Ok(meta.is_dir()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(workspace_error(path, &error)),
    }
}

fn replace_working_tree(source: &Path, repo: &Path) -> io::Result<()> {
    for path in inputs::sorted_paths(repo)? {
        if path.file_name() == Some(OsStr::new(".git")) {
            continue;
        }
        let meta = path.symlink_metadata()?;
        if meta.is_dir() && !inputs::linked(&meta) {
            fs::remove_dir_all(path)?;
        } else {
            fs::remove_file(path)?;
        }
    }
    fn copy(root: &Path, source: &Path, dest: &Path, repo: &Path) -> io::Result<()> {
        for path in inputs::sorted_paths(source)? {
            let name = path.file_name().expect("directory entry has a name");
            if snapshot::git_metadata(&name.to_string_lossy()) {
                if source == root && name == ".git" {
                    continue;
                }
                return Err(io::Error::other(
                    "the saved workspace contains embedded Git metadata",
                ));
            }
            #[cfg(windows)]
            crate::review::identity::portable_paths(&[name.to_string_lossy().into_owned()])
                .map_err(io::Error::other)?;
            let target = dest.join(name);
            let meta = path.symlink_metadata()?;
            if inputs::linked(&meta) {
                if !meta.file_type().is_symlink() || path.is_dir() {
                    return Err(unsafe_link());
                }
                let link = fs::read_link(&path)?;
                if let Ok(resolved_path) = crate::paths::canonical_folder(&path)
                    && !contains(root, &resolved_path)
                {
                    return Err(unsafe_link());
                }
                create_link(repo, &target, &link)?;
            } else if meta.is_dir() {
                fs::create_dir(&target)?;
                copy(root, &path, &target, repo)?;
            } else {
                let (mut input, meta) = open_regular(&path)
                    .map_err(|_| io::Error::other("workspace entry is not a regular file"))?;
                let mut output = create(&target)?;
                io::copy(&mut input, &mut output)?;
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
    copy(source, source, repo, repo)
}

fn run_test(env: &Env, rule: &TestRule, timeout: f64, repo: &Path) -> Result<Status, Failure> {
    let fail = |message| Failure::new("OAH_EVAL_COMMAND_MISSING", message).with_exit(69);
    let hint = format!("install it or change the command of test {}", rule.id);
    let python = rule
        .command
        .iter()
        .any(|arg| arg.contains("{python}"))
        .then(|| channels::python(env))
        .flatten();
    let args: Vec<_> = rule
        .command
        .iter()
        .map(|arg| channels::substitute(arg, Path::new(""), python.as_deref()))
        .collect();
    let program = &args[0];
    let mut argv = if program.to_ascii_lowercase().ends_with(".cmd")
        || program.to_ascii_lowercase().ends_with(".bat")
    {
        return Err(fail(format!(
            "test {} names the batch file {program}, which oah never launches; use a native executable or an explicit [\"node.exe\", \"<script>\"] command",
            rule.id
        )));
    } else if Path::new(program).is_absolute() || program.contains(['/', '\\']) {
        let path = repo.join(program);
        if !path.is_file() {
            return Err(fail(format!(
                "test {}: {program} does not exist; {hint}",
                rule.id
            )));
        }
        vec![path.into_os_string()]
    } else {
        match resolve::resolve(env, program, Rule::host()) {
            Resolution::Found(found) => found.argv,
            Resolution::Missing => {
                return Err(fail(format!(
                    "test {}: {program} was not found on PATH; {hint}",
                    rule.id
                )));
            }
            Resolution::UnsupportedShim { path, reason } => {
                return Err(fail(format!(
                    "test {}: {} ({reason})",
                    rule.id,
                    path.display()
                )));
            }
        }
    };
    argv.extend(args.iter().skip(1).map(Into::into));
    let timeout = rule.timeout.unwrap_or(timeout);
    let deadline = Duration::try_from_secs_f64(timeout.max(0.0))
        .ok()
        .filter(|duration| Instant::now().checked_add(*duration).is_some())
        .ok_or_else(|| {
            Failure::new(
                "OAH_EVAL_ORACLE_INVALID",
                format!(
                    "test {}: timeout_seconds is outside the supported range",
                    rule.id
                ),
            )
        })?;
    let run = TreeRun {
        program: Path::new(&argv[0]),
        args: &argv[1..]
            .iter()
            .map(|arg| arg.as_os_str())
            .collect::<Vec<_>>(),
        env: &env
            .vars()
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .collect::<Vec<_>>(),
        cwd: repo,
        deadline,
        stdout_limit: 0,
        stderr_limit: 0,
        grace: Duration::ZERO,
    };
    match run_tree_quiet(&run, &CancelToken::new()) {
        Ok(output) if output.status.success() => Ok(Status::Passed),
        Ok(_) => Ok(Status::Failed),
        Err(TreeError::Timeout) => Ok(Status::TimedOut),
        Err(TreeError::Spawn(error) | TreeError::Wait(error)) => Err(fail(format!(
            "test {} could not start ({}); fix its command",
            rule.id,
            super::super::file_error(run.program, &error)
        ))),
        Err(_) => Err(fail(format!(
            "test {} could not start; fix its command",
            rule.id
        ))),
    }
}
