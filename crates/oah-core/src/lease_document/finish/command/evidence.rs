use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::gates::guard;
use crate::intent::read::read_only_env;
use crate::lease_document::start::baseline::Git;
use crate::paths::{find_git, native_git_path, user_home};

use super::{FinishInputs, changed_during_finish};
use crate::lease_document::FinishCommandError;

const MAX_PATHS: usize = 65_536;
const LOCK_CHECK_BUDGET: Duration = Duration::from_millis(500);

pub(super) struct Evidence(BTreeMap<PathBuf, Option<Stamp>>);

impl Evidence {
    pub(super) fn collect(inputs: &FinishInputs<'_>, state: &Path) -> io::Result<Self> {
        let mut evidence = Self(BTreeMap::new());
        let root = &inputs.project.root;
        let common = inputs.common_dir;
        let env = read_only_env(inputs.env);
        evidence.watch_tree(root, &[root.join(".git"), state.to_owned()])?;
        evidence.watch_reference(&inputs.project.config_file())?;
        evidence.watch_tree(&state.join("wiki"), &[])?;
        for path in crate::wiki::finish_evidence_roots(&env, root).map_err(io::Error::other)? {
            evidence.watch_reference(&path)?;
            let resolved = crate::lease_document::resolve_with_missing(&path)?;
            if resolved != path
                || !resolved.starts_with(root)
                || resolved.starts_with(root.join(".git"))
            {
                evidence.watch_tree(&resolved, &[root.join(".git"), state.to_owned()])?;
            }
        }
        for path in guard::finish_evidence_paths(
            &env,
            inputs.project,
            inputs.options.task,
            &inputs.declared,
        ) {
            evidence.watch_reference(&path)?;
        }
        let git = Git::new(&env).map_err(io::Error::other)?;
        evidence.watch(&find_git(&env).map_err(io::Error::other)?)?;
        evidence.watch(&root.join(".git"))?;
        let git_paths = git
            .inventory(
                root,
                &[
                    "rev-parse",
                    "--path-format=absolute",
                    "--absolute-git-dir",
                    "--git-path",
                    "index",
                    "--shared-index-path",
                ],
            )
            .map_err(io::Error::other)?;
        let mut lines = git_paths
            .strip_suffix(b"\n")
            .unwrap_or(&git_paths)
            .split(|&byte| byte == b'\n');
        let git_dir = git_path(lines.next())?;
        let index = git_path(lines.next())?;
        if let Some(shared) = lines.next() {
            evidence.watch(&root.join(git_path(Some(shared))?))?;
        }
        if lines.next().is_some() {
            return Err(io::Error::other("ambiguous Git paths"));
        }
        for path in [
            &index,
            &git_dir.join("HEAD"),
            &git_dir.join("gitdir"),
            &git_dir.join("commondir"),
            &git_dir.join("config.worktree"),
            &common.join("config"),
            &common.join("packed-refs"),
            &common.join("shallow"),
            &common.join("info/exclude"),
            &common.join("info/attributes"),
            &common.join("objects/info/alternates"),
        ] {
            evidence.watch(path)?;
        }
        evidence.watch_tree(&common.join("refs"), &[])?;
        evidence.watch_tree(&common.join("reftable"), &[])?;
        evidence.git_config(inputs, &git)?;
        Ok(evidence)
    }

    fn git_config(&mut self, inputs: &FinishInputs<'_>, git: &Git<'_>) -> io::Result<()> {
        let env = inputs.env;
        let root = &inputs.project.root;
        let home = user_home(env).ok();
        let xdg = env
            .non_empty("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|path| path.join(".config")));
        for path in home
            .iter()
            .map(|path| path.join(".gitconfig"))
            .chain(xdg.iter().flat_map(|path| {
                [
                    path.join("git/config"),
                    path.join("git/ignore"),
                    path.join("git/attributes"),
                ]
            }))
            .chain(
                ["GIT_CONFIG_GLOBAL", "GIT_CONFIG_SYSTEM"]
                    .into_iter()
                    .filter_map(|name| env.non_empty(name))
                    .map(PathBuf::from),
            )
        {
            self.watch_reference(&env.cwd().join(path))?;
        }
        let listing = git
            .inventory(
                root,
                &["config", "--null", "--includes", "--show-origin", "--list"],
            )
            .map_err(io::Error::other)?;
        let mut fields = listing
            .strip_suffix(b"\0")
            .unwrap_or(&listing)
            .split(|&byte| byte == 0);
        while let Some(origin) = fields.next().filter(|origin| !origin.is_empty()) {
            let field = fields
                .next()
                .ok_or_else(|| io::Error::other("incomplete Git config origin"))?;
            let origin = origin
                .strip_prefix(b"file:")
                .map(|path| git_path(Some(path)).map(|path| root.join(path)))
                .transpose()?;
            if let Some(path) = &origin {
                self.watch_reference(path)?;
            }
            let Some(separator) = field.iter().position(|&byte| byte == b'\n') else {
                continue;
            };
            let (key, value) = (&field[..separator], &field[separator + 1..]);
            let include =
                key == b"include.path" || key.starts_with(b"includeif.") && key.ends_with(b".path");
            if include || matches!(key, b"core.excludesfile" | b"core.attributesfile") {
                let path = if let Some(path) = value.strip_prefix(b"~/") {
                    home.as_ref()
                        .ok_or_else(|| io::Error::other("cannot resolve Git home path"))?
                        .join(git_path(Some(path))?)
                } else {
                    if value.starts_with(b"~") || value.starts_with(b"%(prefix)/") {
                        return Err(io::Error::other("cannot seal expanded Git config path"));
                    }
                    let base = if include {
                        origin.as_deref().and_then(Path::parent).unwrap_or(root)
                    } else {
                        root
                    };
                    base.join(git_path(Some(value))?)
                };
                self.watch_reference(&path)?;
            }
        }
        Ok(())
    }

    fn watch_tree(&mut self, root: &Path, excluded: &[PathBuf]) -> io::Result<()> {
        let mut pending = vec![root.to_owned()];
        while let Some(path) = pending.pop() {
            if excluded.contains(&path) {
                continue;
            }
            if self
                .watch(&path)?
                .is_some_and(|stamp| stamp.directory && !stamp.redirected)
            {
                for child in fs::read_dir(&path)? {
                    pending.push(child?.path());
                    if pending.len() + self.0.len() > MAX_PATHS {
                        return Err(too_many_paths());
                    }
                }
            }
        }
        Ok(())
    }

    fn watch_reference(&mut self, path: &Path) -> io::Result<()> {
        self.watch(path)?;
        for parent in path.ancestors().skip(1) {
            if fs::symlink_metadata(parent).is_ok_and(|metadata| {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
                }
                #[cfg(not(windows))]
                metadata.is_symlink()
            }) {
                self.watch(parent)?;
            }
        }
        Ok(())
    }

    fn watch(&mut self, path: &Path) -> io::Result<Option<Stamp>> {
        #[cfg(unix)]
        if path == Path::new("/dev/null") {
            return Ok(None);
        }
        #[cfg(windows)]
        if path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("nul"))
        {
            return Ok(None);
        }
        let entry = self.record(path)?;
        match fs::canonicalize(path) {
            #[cfg(windows)]
            Ok(target) => {
                let target = crate::paths::simplify_verbatim(target);
                if target != path {
                    self.record(&target)?;
                }
            }
            #[cfg(not(windows))]
            Ok(target) if target != path => {
                self.record(&target)?;
            }
            #[cfg(not(windows))]
            Ok(_) => {}
            Err(error) if missing(&error) => {}
            Err(error) => return Err(error),
        }
        Ok(entry)
    }

    fn record(&mut self, path: &Path) -> io::Result<Option<Stamp>> {
        if let Some(stamp) = self.0.get(path) {
            return Ok(*stamp);
        }
        if self.0.len() == MAX_PATHS {
            return Err(too_many_paths());
        }
        let stamp = stamp(path)?;
        self.0.insert(path.to_owned(), stamp);
        Ok(stamp)
    }

    pub(super) fn check(&self, task: &str) -> Result<(), FinishCommandError> {
        let start = Instant::now();
        for (path, expected) in &self.0 {
            let current = stamp(path);
            if start.elapsed() >= LOCK_CHECK_BUDGET {
                return Err(changed_during_finish(
                    task,
                    "evidence snapshot (metadata check exceeded its time budget)",
                ));
            }
            if !current.is_ok_and(|now| now == *expected) {
                return Err(changed_during_finish(
                    task,
                    &format!("evidence input {}", path.display()),
                ));
            }
        }
        Ok(())
    }
}

fn git_path(bytes: Option<&[u8]>) -> io::Result<PathBuf> {
    native_git_path(
        bytes
            .filter(|bytes| !bytes.is_empty())
            .ok_or_else(|| io::Error::other("missing Git path"))?,
    )
    .map_err(io::Error::other)
}

fn too_many_paths() -> io::Error {
    io::Error::other("too many paths to seal; use a smaller lease worktree and retry")
}

fn missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    directory: bool,
    redirected: bool,
    identity: (u64, u64),
    times: (i64, i64, i64, i64),
    len: u64,
    mode: u32,
}

fn stamp(path: &Path) -> io::Result<Option<Stamp>> {
    match metadata_stamp(path) {
        Ok(stamp) => Ok(Some(stamp)),
        Err(error) if missing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn metadata_stamp(path: &Path) -> io::Result<Stamp> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::symlink_metadata(path)?;
    Ok(Stamp {
        directory: metadata.is_dir(),
        redirected: metadata.is_symlink(),
        identity: (metadata.dev(), metadata.ino()),
        times: (
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        ),
        len: metadata.len(),
        mode: metadata.mode(),
    })
}

#[cfg(windows)]
fn metadata_stamp(path: &Path) -> io::Result<Stamp> {
    use std::mem::{MaybeUninit, size_of};
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FileBasicInfo, GetFileInformationByHandleEx,
    };
    let file = fs::OpenOptions::new()
        .read(true)
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let information = winapi_util::file::information(&file)?;
    let mut basic = MaybeUninit::<FILE_BASIC_INFO>::uninit();
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            basic.as_mut_ptr().cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let basic = unsafe { basic.assume_init() };
    Ok(Stamp {
        directory: basic.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0,
        redirected: basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0,
        identity: (information.volume_serial_number(), information.file_index()),
        times: (basic.LastWriteTime, 0, basic.ChangeTime, 0),
        len: file.metadata()?.len(),
        mode: basic.FileAttributes,
    })
}
