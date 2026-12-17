use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use crate::gates::guard;
use crate::intent::read::read_only_env;
use crate::lease_document::start::baseline::{Git, UNTRACKED};
use crate::paths::{Env, find_git, native_git_path, user_home};
use crate::proc::{self, Run};

use super::{FinishInputs, StoredLease, changed_during_finish, unverified_evidence};
use crate::lease_document::FinishCommandError;
use crate::wiki::{FinishWikiRead, LeaseWikiMaintenance, WikiError};

#[cfg(test)]
mod tests;
mod wiki;

const MAX_PATHS: usize = 65_536;
const LOCK_CHECK_BUDGET: Duration = Duration::from_millis(500);

pub(super) struct Evidence {
    paths: Paths,
    wiki: wiki::WikiEvidence,
    index: Vec<u8>,
    untracked: Vec<u8>,
}

#[derive(Default)]
struct Paths(BTreeMap<PathBuf, Option<Stamp>>);

impl Evidence {
    pub(super) fn collect(
        inputs: &FinishInputs<'_>,
        state: &Path,
        lease: &StoredLease<'_, '_>,
    ) -> io::Result<Self> {
        let mut evidence = Paths::default();
        let root = &inputs.project.root;
        let common = inputs.common_dir;
        let env = read_only_env(inputs.env);
        evidence.watch_reference(&inputs.project.config_file())?;
        for path in crate::wiki::finish_evidence_state_paths(state) {
            evidence.watch_reference(&path)?;
        }
        let wiki = wiki::WikiEvidence::collect(
            crate::wiki::finish_evidence_roots(&env, root).map_err(io::Error::other)?,
            state.join("wiki"),
            &mut evidence,
        )?;
        for path in &inputs.artifacts {
            if let Ok(path) = relative_git_path(path.as_bytes()) {
                evidence.watch_reference(&root.join(path))?;
            }
        }
        evidence
            .watch_reference(&root.join(format!(".oah/tasks/{}/PACKET.md", inputs.options.task)))?;
        if let Some(raw) = lease.value("design").filter(|&raw| raw != "null") {
            evidence.watch_reference(&state.join("wiki/design-journal.json"))?;
            let record: serde_json::Value = serde_json::from_str(raw).map_err(io::Error::other)?;
            let binding = &record["binding"];
            let project = design_name(&binding["project"])?;
            let design = design_name(&binding["design"])?;
            let registry = root.join(".oah/designs").join(project);
            evidence.watch_reference(&registry.join("project.json"))?;
            let record = registry.join(design);
            evidence.watch_reference(&record)?;
            evidence.watch_tree(&crate::lease_document::resolve_with_missing(&record)?)?;
        }
        let (gate_paths, tool_checkout) = guard::finish_evidence_paths(
            &env,
            inputs.project,
            inputs.options.task,
            &inputs.declared,
        );
        for path in gate_paths {
            evidence.watch_reference(&path)?;
        }
        let program = find_git(&env).map_err(io::Error::other)?;
        let git = Git::new(&env).map_err(io::Error::other)?;
        if let Some(checkout) = tool_checkout {
            evidence.watch_tool_head(&git, &checkout)?;
        }
        evidence.watch_reference(&program)?;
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
            &git_dir.join("info/sparse-checkout"),
            &common.join("HEAD"),
            &common.join("config"),
            &common.join("packed-refs"),
            &common.join("shallow"),
            &common.join("info/exclude"),
            &common.join("info/attributes"),
            &common.join("objects/info/alternates"),
        ] {
            evidence.watch_reference(path)?;
        }
        evidence.watch_tree(&common.join("refs"))?;
        evidence.watch_tree(&common.join("reftable"))?;
        evidence.git_config(inputs, &git)?;
        git_directories(&env, &program, root, |dir, _| {
            evidence.watch_reference(&dir.join(".gitignore"))
        })?;
        let tracked = git
            .inventory(root, &["ls-files", "--stage", "-z"])
            .map_err(io::Error::other)?;
        let mut attribute_dirs = BTreeSet::new();
        for row in nul_paths(&tracked) {
            let tab = row
                .iter()
                .position(|&byte| byte == b'\t')
                .ok_or_else(|| io::Error::other("invalid Git index entry"))?;
            let path = relative_git_path(&row[tab + 1..])?;
            let absolute = root.join(&path);
            evidence.record(&absolute)?;
            for parent in path.ancestors().skip(1) {
                if !attribute_dirs.insert(parent.to_owned()) {
                    break;
                }
                evidence.watch_reference(&root.join(parent).join(".gitattributes"))?;
            }
            if row.starts_with(b"160000 ") {
                evidence.watch_reference(&root.join(".gitmodules"))?;
                if evidence.record(&absolute.join(".git"))?.is_some() {
                    return Err(io::Error::other("cannot verify live submodule inputs"));
                }
            }
        }
        let untracked = git.inventory(root, UNTRACKED).map_err(io::Error::other)?;
        for path in nul_paths(&untracked) {
            evidence.record(&root.join(relative_git_path(path)?))?;
        }
        for (path, _) in inputs.dirty.iter().flatten() {
            evidence.watch_reference(&root.join(relative_git_path(path.as_bytes())?))?;
        }
        Ok(Self {
            paths: evidence,
            wiki,
            index: tracked,
            untracked,
        })
    }

    pub(super) fn verify_wiki(
        &mut self,
        inputs: &FinishInputs<'_>,
    ) -> (Result<LeaseWikiMaintenance, WikiError>, io::Result<()>) {
        let mut failure = None;
        let wiki = inputs.wiki(Some(FinishWikiRead {
            inventory: &self.wiki.inventory,
            observe_output: &mut |path| {
                if failure.is_none() {
                    failure = self.paths.watch_reference(path).err();
                }
            },
        }));
        (wiki, failure.map_or(Ok(()), Err))
    }

    pub(super) fn inventory(&self) -> guard::GitInventory<'_> {
        guard::GitInventory {
            index: &self.index,
            untracked: &self.untracked,
        }
    }

    pub(super) fn watch_design_outputs(
        &mut self,
        root: &Path,
        changed: &[String],
    ) -> io::Result<()> {
        for path in changed {
            self.paths
                .watch_reference(&root.join(relative_git_path(path.as_bytes())?))?;
        }
        Ok(())
    }

    pub(super) fn watch_transport(&mut self, paths: &[PathBuf]) -> io::Result<()> {
        for path in paths {
            self.paths.watch_reference(path)?;
        }
        Ok(())
    }

    pub(super) fn ready(&mut self, inputs: &FinishInputs<'_>) -> Result<(), FinishCommandError> {
        let task = inputs.options.task;
        self.wiki.ready(task)?;
        let root = &inputs.project.root;
        let env = read_only_env(inputs.env);
        let unverified = |error: &dyn std::fmt::Display| unverified_evidence(task, error);
        let program = find_git(&env).map_err(|error| unverified(&error))?;
        git_directories(&env, &program, root, |dir, stamp| {
            self.paths.watch_reference(&dir.join(".gitignore"))?;
            self.paths.insert(dir, Some(stamp))?;
            Ok(())
        })
        .map_err(|error| unverified(&error))?;
        if !self.wiki.fits_with(&self.paths) {
            return Err(unverified(&too_many_paths()));
        }
        let git = Git::new(&env).map_err(|error| unverified(&error))?;
        let current = git
            .inventory(root, UNTRACKED)
            .map_err(|error| unverified(&error))?;
        if current != self.untracked {
            return Err(changed_during_finish(task, "non-ignored worktree paths"));
        }
        Ok(())
    }

    pub(super) fn check(&self, task: &str) -> Result<(), FinishCommandError> {
        let deadline = Some((Instant::now(), LOCK_CHECK_BUDGET));
        self.paths.check(task, deadline)?;
        self.wiki.check(task, deadline)
    }

    pub(super) fn check_before_lock(&self, task: &str) -> Result<(), FinishCommandError> {
        self.paths.check(task, None)?;
        self.wiki.check(task, None)
    }
}

impl Paths {
    fn watch_tool_head(&mut self, git: &Git<'_>, checkout: &Path) -> io::Result<()> {
        self.watch_reference(&checkout.join(".git"))?;
        let paths = git
            .inventory(
                checkout,
                &[
                    "rev-parse",
                    "--path-format=absolute",
                    "--absolute-git-dir",
                    "--git-common-dir",
                ],
            )
            .map_err(io::Error::other)?;
        let mut paths = paths
            .strip_suffix(b"\n")
            .unwrap_or(&paths)
            .split(|&byte| byte == b'\n');
        let git_dir = git_path(paths.next())?;
        let common = git_path(paths.next())?;
        if paths.next().is_some() || !git_dir.is_absolute() || !common.is_absolute() {
            return Err(io::Error::other(
                "cannot identify the gate tool's Git checkout",
            ));
        }
        for path in [
            git_dir.join("HEAD"),
            git_dir.join("commondir"),
            common.join("packed-refs"),
            common.join("config"),
        ] {
            self.watch_reference(&path)?;
        }
        self.watch_tree(&common.join("refs"))?;
        self.watch_tree(&common.join("reftable"))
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
            self.watch_reference(&root.join(path))?;
        }
        for name in ["GIT_CONFIG_SYSTEM", "GIT_ATTR_SYSTEM", "GIT_ATTR_GLOBAL"] {
            let result = git
                .run(root, &["var", name], 64 * 1024)
                .map_err(io::Error::other)?;
            if result.status.success() {
                for path in result
                    .stdout
                    .split(|&byte| byte == b'\n')
                    .filter(|path| !path.is_empty())
                {
                    self.watch_reference(&root.join(git_path(Some(path))?))?;
                }
            }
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

    fn watch_tree(&mut self, root: &Path) -> io::Result<()> {
        let mut pending = vec![root.to_owned()];
        while let Some(path) = pending.pop() {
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
        let stamp = stamp(path)?;
        self.insert(path, stamp)?;
        Ok(stamp)
    }

    fn insert(&mut self, path: &Path, stamp: Option<Stamp>) -> io::Result<()> {
        if self.0.len() >= MAX_PATHS && !self.0.contains_key(path) {
            return Err(too_many_paths());
        }
        self.0.entry(path.to_owned()).or_insert(stamp);
        Ok(())
    }

    fn check(
        &self,
        task: &str,
        deadline: Option<(Instant, Duration)>,
    ) -> Result<(), FinishCommandError> {
        for (path, expected) in &self.0 {
            check_revision(path, *expected, false, false, task, deadline)?;
        }
        Ok(())
    }
}

fn check_revision(
    path: &Path,
    mut expected: Option<Stamp>,
    follow: bool,
    identity_only: bool,
    task: &str,
    deadline: Option<(Instant, Duration)>,
) -> Result<(), FinishCommandError> {
    let mut current = stamp_at(path, follow).map_err(|error| unverified_evidence(task, &error))?;
    if deadline.is_some_and(|(start, budget)| start.elapsed() >= budget) {
        return Err(unverified_evidence(
            task,
            &"metadata check exceeded its time budget",
        ));
    }
    if identity_only {
        current = current.map(Stamp::identity_only);
        expected = expected.map(Stamp::identity_only);
    }
    if current != expected {
        return Err(changed_during_finish(
            task,
            &format!("evidence input {}", path.display()),
        ));
    }
    Ok(())
}

fn design_name(value: &serde_json::Value) -> io::Result<&str> {
    let name = value.as_str().unwrap_or_default();
    if !name.contains(['/', '\\'])
        && matches!(
            Path::new(name).components().next(),
            Some(Component::Normal(_))
        )
    {
        Ok(name)
    } else {
        Err(io::Error::other("invalid Design path"))
    }
}

fn git_directories(
    env: &Env,
    program: &Path,
    root: &Path,
    mut observe: impl FnMut(&Path, Stamp) -> io::Result<()>,
) -> io::Result<()> {
    let mut level = vec![root.to_owned()];
    let env = env
        .clone()
        .without("GIT_LITERAL_PATHSPECS")
        .without("GIT_GLOB_PATHSPECS")
        .without("GIT_NOGLOB_PATHSPECS")
        .without("GIT_ICASE_PATHSPECS");
    while !level.is_empty() {
        let mut next = Vec::new();
        let mut batch = Vec::new();
        let mut names = Vec::new();
        for dir in level.drain(..) {
            let current = metadata_stamp(&dir)?;
            if !current.directory || (dir != root && current.redirected) {
                return Err(io::Error::other(format!(
                    "cannot witness directory {}",
                    dir.display()
                )));
            }
            observe(&dir, current)?;
            if dir != root && stamp(&dir.join(".git"))?.is_some() {
                continue;
            }
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let name = entry.file_name();
                if name.eq_ignore_ascii_case(".git") || !entry.file_type()?.is_dir() {
                    continue;
                }
                let path = entry.path();
                let relative = path.strip_prefix(root).map_err(io::Error::other)?;
                let mut git_name = b".".to_vec();
                for part in relative {
                    #[cfg(windows)]
                    if part.to_str().is_none() {
                        return Err(io::Error::other(
                            "directory path cannot be represented in Git",
                        ));
                    }
                    git_name.push(b'/');
                    git_name.extend_from_slice(part.as_encoded_bytes());
                }
                if names.len() + git_name.len() + 1 > 128 * 1024 {
                    keep_unignored(&env, program, root, &mut names, &mut batch, &mut next)?;
                }
                names.extend_from_slice(&git_name);
                names.push(0);
                batch.push((git_name, path));
            }
        }
        keep_unignored(&env, program, root, &mut names, &mut batch, &mut next)?;
        level = next;
    }
    Ok(())
}

fn keep_unignored(
    env: &Env,
    program: &Path,
    root: &Path,
    names: &mut Vec<u8>,
    batch: &mut Vec<(Vec<u8>, PathBuf)>,
    next: &mut Vec<PathBuf>,
) -> io::Result<()> {
    if names.is_empty() {
        return Ok(());
    }
    let output = proc::run_buffered_input(
        env,
        &Run {
            program,
            args: &["check-ignore", "--no-index", "-z", "--stdin"],
            deadline: Duration::from_secs(30),
            limit: names.len(),
        },
        root,
        std::mem::take(names),
    )
    .map_err(|error| io::Error::other(error.to_string()))?;
    if !matches!(output.status.code(), Some(0 | 1)) || !output.stderr.is_empty() {
        return Err(io::Error::other(format!(
            "git check-ignore failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let ignored: BTreeSet<_> = nul_paths(&output.stdout).collect();
    next.extend(
        batch
            .drain(..)
            .filter_map(|(name, path)| (!ignored.contains(name.as_slice())).then_some(path)),
    );
    if next.len() > MAX_PATHS {
        return Err(too_many_paths());
    }
    Ok(())
}

fn relative_git_path(bytes: &[u8]) -> io::Result<PathBuf> {
    let path = git_path(Some(bytes))?;
    if path
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        Ok(path)
    } else {
        Err(io::Error::other("invalid relative Git path"))
    }
}

fn nul_paths(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes
        .split(|&byte| byte == 0)
        .filter(|path| !path.is_empty())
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
    io::Error::other("too many verification inputs to attest")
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

impl Stamp {
    fn identity_only(self) -> Self {
        Self {
            times: (0, 0, 0, 0),
            len: 0,
            mode: 0,
            ..self
        }
    }
}

fn stamp(path: &Path) -> io::Result<Option<Stamp>> {
    stamp_at(path, false)
}

fn stamp_at(path: &Path, follow: bool) -> io::Result<Option<Stamp>> {
    match metadata_stamp_at(path, follow) {
        Ok(stamp) => Ok(Some(stamp)),
        Err(error) if missing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn metadata_stamp(path: &Path) -> io::Result<Stamp> {
    metadata_stamp_at(path, false)
}

#[cfg(unix)]
fn metadata_stamp_at(path: &Path, follow: bool) -> io::Result<Stamp> {
    use std::os::unix::fs::MetadataExt;
    let metadata = if follow {
        fs::metadata(path)
    } else {
        fs::symlink_metadata(path)
    }?;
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
fn metadata_stamp_at(path: &Path, follow: bool) -> io::Result<Stamp> {
    use std::mem::{MaybeUninit, size_of};
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FileBasicInfo, GetFileInformationByHandleEx,
    };
    let flags = if follow {
        FILE_FLAG_BACKUP_SEMANTICS
    } else {
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
    };
    let file = fs::OpenOptions::new()
        .read(true)
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(flags)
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
