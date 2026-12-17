use std::ffi::OsStr;
use std::io;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use crate::app::Ctx;
use crate::config::WikiIndexDevice;
use crate::fsx::skill_publish::{Content, Folder};
use crate::paths::{self, ProjectKind};
use crate::proc::tree::{TreeError, TreeRun, run_tree};

use super::super::wiki_generation_mirror::Prepared;
use super::super::wiki_index_probe::{
    REJECTED, ToolDirectories, child_env, external_path, inside, program, qualify_command,
    trusted_git,
};
use super::super::wiki_index_status::GIT;
use super::super::wiki_ollama_metadata::CheckedModel;
use super::super::wiki_state_acquisition::check_generation_child;
use super::super::wiki_state_decode::decode_state_record;
use super::{Phase, Reason, Refusal};

const CONFIG_LIMIT: usize = 1024 * 1024;
const STDOUT_LIMIT: usize = 8 * 1024 * 1024;
const STDERR_LIMIT: usize = 1024 * 1024;

pub(super) struct QualifiedCommand {
    root: PathBuf,
    common: PathBuf,
    index_path: PathBuf,
    program: PathBuf,
    executable: PathBuf,
    entry: Option<PathBuf>,
    git: PathBuf,
    invocation: Vec<String>,
}

impl QualifiedCommand {
    pub(super) fn select(
        ctx: &Ctx<'_>,
        index_path: &Path,
        device: &WikiIndexDevice,
        worktree: &Path,
    ) -> Result<Self, Reason> {
        let project = ctx.session.project().ok_or(Reason::Generation)?.project;
        let ProjectKind::Git { common_dir: common } = project.kind else {
            return Err(Reason::Generation);
        };
        let root = paths::canonical_folder(&project.root).map_err(|_| Reason::Generation)?;
        if root != worktree {
            return Err(Reason::Generation);
        }
        let in_repo = |candidate: &Path| inside(candidate, &root) || inside(candidate, &common);
        if in_repo(index_path) {
            return Err(Reason::Generation);
        }
        let forbidden = |candidate: &Path| in_repo(candidate) || inside(candidate, index_path);
        let env = external_path(ctx.env, &root, &common);
        let git = trusted_git(&env, &forbidden).ok_or(Reason::Setup(GIT))?;
        let program = program(&env, device).map_err(Reason::Setup)?;
        let entry = (!device.bun_entry.is_empty()).then(|| Path::new(&device.bun_entry));
        let (executable, entry) =
            qualify_command(&program, entry, &forbidden).map_err(Reason::Setup)?;
        let text = |path: &Path| {
            path.to_str()
                .map(str::to_owned)
                .ok_or(Reason::Setup(REJECTED))
        };
        let mut invocation = vec![text(&executable)?];
        if let Some(entry) = entry.as_deref() {
            invocation.extend(["run".into(), text(entry)?]);
        }
        Ok(Self {
            root,
            common,
            index_path: index_path.to_owned(),
            program,
            executable,
            entry,
            git,
            invocation,
        })
    }

    pub(super) fn invocation(&self) -> &[String] {
        &self.invocation
    }

    fn forbidden(&self, path: &Path) -> bool {
        inside(path, &self.root) || inside(path, &self.common) || inside(path, &self.index_path)
    }
}

pub(super) struct Command<'a> {
    ctx: Ctx<'a>,
    prepared: &'a Prepared,
    qualified: &'a QualifiedCommand,
    path: PathBuf,
    base_url: String,
    deadline: Instant,
}

impl<'a> Command<'a> {
    pub(super) fn bind(
        ctx: &Ctx<'a>,
        prepared: &'a Prepared,
        qualified: &'a QualifiedCommand,
        worktree: &Path,
        endpoint: SocketAddr,
        deadline: Instant,
    ) -> Result<Self, Reason> {
        let generations = qualified.index_path.join("generations");
        if prepared.path().parent() != Some(generations.as_path()) || worktree != qualified.root {
            return Err(Reason::Generation);
        }
        let path = prepared.path().to_owned();
        #[cfg(windows)]
        let path = paths::simplify_verbatim(path);
        let command = Self {
            ctx: *ctx,
            prepared,
            qualified,
            path,
            base_url: format!("http://{endpoint}/v1"),
            deadline,
        };
        command.check_layout()?;
        Ok(command)
    }

    pub(super) fn generation_path(&self) -> &Path {
        &self.path
    }

    pub(super) fn reset_home(&self) -> Result<(), Reason> {
        self.check_layout()?;
        let directory = self.prepared.directory();
        if directory
            .entry_kind("home")
            .map_err(|_| Reason::Generation)?
            .is_some()
        {
            drop(self.private_folder("home")?);
            std::fs::remove_dir_all(self.path.join("home")).map_err(|_| Reason::Generation)?;
        }
        let home = directory
            .create_staging_folder("home")
            .map_err(|_| Reason::Generation)?;
        private(&home)
    }

    pub(super) fn check_config(&self, model: &CheckedModel<'_>) -> Result<(), Reason> {
        let home = self.private_folder("home")?;
        let config = home.folder(".gbrain").map_err(|_| Reason::LocalConfig)?;
        let Content::Bytes(bytes) = config
            .read(
                "config.json",
                u64::try_from(CONFIG_LIMIT).map_err(|_| Reason::LocalConfig)?,
            )
            .map_err(|_| Reason::LocalConfig)?
        else {
            return Err(Reason::LocalConfig);
        };
        let data = decode_state_record(&bytes, CONFIG_LIMIT).map_err(|_| Reason::LocalConfig)?;
        let path = super::reply::database_path(&data, model)?;
        let path = PathBuf::from(path);
        #[cfg(windows)]
        let path = paths::simplify_verbatim(path);
        let relative = path
            .strip_prefix(self.path.join("home"))
            .map_err(|_| Reason::LocalConfig)?;
        if relative.as_os_str().is_empty() {
            return Err(Reason::LocalConfig);
        }
        let database = relative
            .components()
            .try_fold(home, |folder, part| match part {
                Component::Normal(name) => folder
                    .folder(name.to_str().ok_or(Reason::LocalConfig)?)
                    .map_err(|_| Reason::LocalConfig),
                _ => Err(Reason::LocalConfig),
            })?;
        database.check().map_err(|_| Reason::LocalConfig)
    }

    pub(super) fn run(
        &self,
        phase: Phase,
        args: &[&OsStr],
        timeout: Duration,
    ) -> Result<Vec<u8>, Refusal> {
        let error = |reason| Refusal { phase, reason };
        self.check_layout().map_err(error)?;
        let directory = self.prepared.directory();
        let work = match directory
            .entry_kind("work")
            .map_err(|_| error(Reason::Generation))?
        {
            None => directory
                .create_staging_folder("work")
                .map_err(|_| error(Reason::Generation))?,
            Some(_) => directory
                .folder_for_security_check("work")
                .map_err(|_| error(Reason::Generation))?,
        };
        private(&work).map_err(error)?;
        let home = self.private_folder("home").map_err(error)?;
        let tmp = self.private_folder("tmp").map_err(error)?;
        let mut builder = tempfile::Builder::new();
        builder.prefix("run-");
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let scratch = builder
            .tempdir_in(self.path.join("tmp"))
            .map_err(|_| error(Reason::Generation))?;
        let name = scratch
            .path()
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(|| error(Reason::Generation))?;
        let scratch_pin = tmp
            .folder_for_security_check(name)
            .map_err(|_| error(Reason::Generation))?;
        private(&scratch_pin).map_err(error)?;
        let qualified = self.qualified;
        let forbidden = |path: &Path| qualified.forbidden(path);
        let (executable, entry) =
            qualify_command(&qualified.program, qualified.entry.as_deref(), &forbidden)
                .map_err(|problem| error(Reason::Setup(problem)))?;
        if executable != qualified.executable || entry != qualified.entry {
            return Err(error(Reason::Setup(REJECTED)));
        }
        let env = child_env(
            self.ctx.env,
            ToolDirectories {
                work_parent: &self.path,
                home: &self.path.join("home"),
                tmp: scratch.path(),
                git_config: Some(&self.path.join("gitconfig")),
            },
            [&qualified.program, &qualified.executable, &qualified.git],
            &self.base_url,
            &forbidden,
        )
        .ok_or_else(|| error(Reason::Generation))?;
        let mut argv = Vec::with_capacity(args.len() + 2);
        if let Some(entry) = &entry {
            argv.extend([OsStr::new("run"), entry.as_os_str()]);
        }
        argv.extend_from_slice(args);
        let output = run_tree(
            &TreeRun {
                program: &executable,
                args: &argv,
                env: &env,
                cwd: &self.path.join("work"),
                deadline: super::remaining(self.ctx.cancel, self.deadline)
                    .map_err(error)?
                    .min(timeout),
                stdout_limit: STDOUT_LIMIT,
                stderr_limit: STDERR_LIMIT,
                grace: Duration::ZERO,
            },
            self.ctx.cancel,
        );
        for folder in [&home, &work, &tmp, &scratch_pin] {
            private(folder).map_err(error)?;
        }
        self.check_layout().map_err(error)?;
        match output {
            Ok(output) if output.status.success() => Ok(output.stdout),
            Ok(output) => Err(error(Reason::ToolExit(output.status.code()))),
            Err(error_kind) => Err(error(process_error(error_kind))),
        }
    }

    fn check_layout(&self) -> Result<(), Reason> {
        super::remaining(self.ctx.cancel, self.deadline)?;
        private(self.prepared.directory())?;
        private(self.prepared.mirror())?;
        self.prepared
            .check_git_config()
            .map_err(|_| Reason::Generation)
    }

    fn private_folder(&self, name: &str) -> Result<Folder, Reason> {
        let folder = self
            .prepared
            .directory()
            .folder_for_security_check(name)
            .map_err(|_| Reason::Generation)?;
        private(&folder)?;
        Ok(folder)
    }
}

fn private(folder: &Folder) -> Result<(), Reason> {
    folder.check().map_err(|_| Reason::Generation)?;
    check_generation_child(folder.handle()).map_err(|_| Reason::Generation)
}

fn process_error(error: TreeError) -> Reason {
    match error {
        TreeError::Cancelled => Reason::Cancelled,
        TreeError::Timeout => Reason::Timeout,
        TreeError::TooLarge => Reason::OutputLimit,
        TreeError::Spawn(error) if error.kind() == io::ErrorKind::NotFound => Reason::MissingTool,
        TreeError::NotAbsolute | TreeError::Spawn(_) | TreeError::Wait(_) => Reason::Process,
    }
}
