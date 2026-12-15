use std::ffi::OsStr;
use std::io;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use crate::app::Ctx;
use crate::config::WikiIndexDevice;
use crate::fsx::skill_publish::{Content, Folder};
use crate::paths::{self, ProjectKind};
use crate::proc::tree::{TreeError, TreeRun, run_tree};

use super::super::wiki_generation_mirror::Prepared;
use super::super::wiki_index_probe::{
    ToolDirectories, child_env, external_path, inside, program, qualify_command, trusted_git,
};
use super::super::wiki_ollama_metadata::CheckedModel;
use super::super::wiki_state_acquisition::check_generation_child;
use super::super::wiki_state_decode::decode_state_record;
use super::{Phase, Reason, Refusal};

const CONFIG_LIMIT: usize = 1024 * 1024;
const STDOUT_LIMIT: usize = 8 * 1024 * 1024;
const STDERR_LIMIT: usize = 1024 * 1024;

pub(super) struct Command<'a> {
    ctx: Ctx<'a>,
    prepared: &'a Prepared,
    path: PathBuf,
    root: PathBuf,
    common: PathBuf,
    program: PathBuf,
    executable: PathBuf,
    entry: Option<PathBuf>,
    git: PathBuf,
    base_url: String,
}

impl<'a> Command<'a> {
    pub(super) fn select(
        ctx: &Ctx<'a>,
        prepared: &'a Prepared,
        device: &WikiIndexDevice,
        worktree: &Path,
        endpoint: SocketAddr,
    ) -> Result<Self, Reason> {
        if ctx.cancel.is_cancelled() {
            return Err(Reason::Cancelled);
        }
        let project = ctx.session.project().ok_or(Reason::Generation)?.project;
        let ProjectKind::Git { common_dir: common } = project.kind else {
            return Err(Reason::Generation);
        };
        let root = paths::canonical_folder(&project.root).map_err(|_| Reason::Generation)?;
        if root != worktree {
            return Err(Reason::Generation);
        }
        let path = prepared.path().to_owned();
        #[cfg(windows)]
        let path = paths::simplify_verbatim(path);
        let in_repo = |candidate: &Path| inside(candidate, &root) || inside(candidate, &common);
        if in_repo(&path) {
            return Err(Reason::Generation);
        }
        let forbidden = |candidate: &Path| in_repo(candidate) || inside(candidate, &path);
        let env = external_path(ctx.env, &root, &common);
        let git = trusted_git(&env, &forbidden).ok_or(Reason::Setup("OAH_WIKI_INDEX_GIT"))?;
        let program = program(&env, device).map_err(|(code, _)| Reason::Setup(code))?;
        let entry = (!device.bun_entry.is_empty()).then(|| Path::new(&device.bun_entry));
        let (executable, entry) = qualify_command(&program, entry, &forbidden)
            .map_err(|(code, _)| Reason::Setup(code))?;
        let command = Self {
            ctx: *ctx,
            prepared,
            path,
            root,
            common,
            program,
            executable,
            entry,
            git,
            base_url: format!("http://{endpoint}/v1"),
        };
        command.check_layout()?;
        Ok(command)
    }

    pub(super) fn generation_path(&self) -> &Path {
        &self.path
    }

    pub(super) fn reset_home(&self) -> Result<(), Reason> {
        self.check_layout()?;
        drop(self.private_folder("home")?);
        std::fs::remove_dir_all(self.path.join("home")).map_err(|_| Reason::Generation)?;
        let home = self
            .prepared
            .directory()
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
        let forbidden = |path: &Path| {
            inside(path, &self.root) || inside(path, &self.common) || inside(path, &self.path)
        };
        let (executable, entry) = qualify_command(&self.program, self.entry.as_deref(), &forbidden)
            .map_err(|(code, _)| error(Reason::Setup(code)))?;
        if executable != self.executable || entry != self.entry {
            return Err(error(Reason::Setup("OAH_WIKI_INDEX_TOOL_REJECTED")));
        }
        let env = child_env(
            self.ctx.env,
            ToolDirectories {
                work_parent: &self.path,
                home: &self.path.join("home"),
                tmp: scratch.path(),
                git_config: Some(&self.path.join("gitconfig")),
            },
            [&self.program, &self.executable, &self.git],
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
                deadline: timeout,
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
        if self.ctx.cancel.is_cancelled() {
            return Err(Reason::Cancelled);
        }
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
